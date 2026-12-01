//! Qualified-event scanning, window computation and replay identity extraction.

use super::*;

const OPEN_EVENT: &str = "open";
const MICROS_PER_DAY: f64 = 86_400_000_000.0;

pub(super) fn pending_event_rows(
    conn: &Connection,
    as_of: DateTime<Utc>,
    limit: u32,
) -> Result<Vec<(i64, String)>> {
    let mut statement = conn
        .prepare(
            "SELECT sequence, aggregate_id FROM memory_outbox \
             WHERE status = 'pending' AND available_at <= ?1 \
             AND aggregate_type = 'memory_event' ORDER BY sequence LIMIT ?2",
        )
        .map_err(|error| storage_error("failed to prepare the demand outbox read", &error))?;
    let rows = statement
        .query_map(params![ts_to_micros(as_of), i64::from(limit)], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| storage_error("failed to read pending demand events", &error))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode pending demand events", &error))
}

pub(super) fn fail_outbox(
    tx: &Transaction<'_>,
    sequence: i64,
    code: ErrorCode,
    as_of: DateTime<Utc>,
) -> Result<()> {
    MemoryOutbox.mark_failed(tx, sequence, code.as_str(), None, as_of)
}

// ---------------------------------------------------------------------------
// Event scanning
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct RawEventScan {
    occurred_at: i64,
    session_id: Option<String>,
    event_type: String,
    is_counted: i64,
    promotion_eligible: i64,
    subject_type: String,
    subject_id: Option<String>,
    subject_json: String,
    subject_hash: String,
    security_level: String,
    cloud_policy: String,
    intent: String,
}

fn raw_event_scan_row(row: &Row<'_>) -> rusqlite::Result<RawEventScan> {
    Ok(RawEventScan {
        occurred_at: row.get(0)?,
        session_id: row.get(1)?,
        event_type: row.get(2)?,
        is_counted: row.get(3)?,
        promotion_eligible: row.get(4)?,
        subject_type: row.get(5)?,
        subject_id: row.get(6)?,
        subject_json: row.get(7)?,
        subject_hash: row.get(8)?,
        security_level: row.get(9)?,
        cloud_policy: row.get(10)?,
        intent: row.get(11)?,
    })
}

#[derive(Debug)]
pub(super) struct RawEvent {
    event_type: String,
    intent: String,
    subject_type: String,
    subject_id: Option<String>,
    subject_json: String,
    subject_hash: String,
    is_counted: bool,
    promotion_eligible: bool,
    security_level: String,
    cloud_policy: String,
}

pub(super) fn find_event(conn: &Connection, event_id: &str) -> Result<Option<RawEvent>> {
    let row = conn
        .query_row(
            "SELECT event_type, intent, subject_type, subject_id, subject_json, \
             subject_hash, is_counted, promotion_eligible, security_level, cloud_policy \
             FROM memory_events WHERE id = ?1",
            [event_id],
            |row| {
                Ok(RawEvent {
                    event_type: row.get(0)?,
                    intent: row.get(1)?,
                    subject_type: row.get(2)?,
                    subject_id: row.get(3)?,
                    subject_json: row.get(4)?,
                    subject_hash: row.get(5)?,
                    is_counted: row.get::<_, i64>(6)? != 0,
                    promotion_eligible: row.get::<_, i64>(7)? != 0,
                    security_level: row.get(8)?,
                    cloud_policy: row.get(9)?,
                })
            },
        )
        .optional()
        .map_err(|error| storage_error("failed to read a memory event", &error))?;
    Ok(row)
}

struct ScannedEvent {
    occurred_at: DateTime<Utc>,
    session_id: Option<String>,
    is_counted: bool,
    promotion_eligible: bool,
}

#[derive(Default)]
struct WindowScan {
    raw_event_count: i64,
    qualified_count: i64,
    active_days: BTreeSet<chrono::NaiveDate>,
    sessions: BTreeSet<String>,
    first: Option<DateTime<Utc>>,
    last: Option<DateTime<Utc>>,
    decayed_score: f64,
}

struct WindowParams<'a> {
    intent: &'a str,
    subject_hash: &'a str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    as_of: DateTime<Utc>,
    half_life_days: u32,
    zone: &'a MemoryTimeZone,
}

fn verify_scanned_event(
    raw: &RawEventScan,
    intent: &str,
    subject_hash: &str,
) -> Result<Option<ScannedEvent>> {
    if raw.event_type == OPEN_EVENT {
        return Ok(None);
    }
    if raw.intent != intent || raw.subject_hash != subject_hash {
        return Ok(None);
    }
    let security = match SecurityLevel::parse(&raw.security_level, "security_level") {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    if security == SecurityLevel::Secret {
        return Ok(None);
    }
    if CloudPolicy::parse(&raw.cloud_policy, "cloud_policy").is_err() {
        return Ok(None);
    }
    match MemoryEventType::parse(&raw.event_type) {
        Ok(MemoryEventType::Open) | Err(_) => return Ok(None),
        Ok(_) => {}
    }
    if !subject_matches_hash(&raw.subject_json, &raw.subject_hash)? {
        return Ok(None);
    }
    let occurred_at = ts_from_micros(raw.occurred_at)?;
    Ok(Some(ScannedEvent {
        occurred_at,
        session_id: raw.session_id.clone(),
        is_counted: raw.is_counted != 0,
        promotion_eligible: raw.promotion_eligible != 0,
    }))
}

fn verify_replay_event(raw: &RawEventScan) -> Result<Option<()>> {
    if raw.event_type == OPEN_EVENT {
        return Ok(None);
    }
    match MemoryEventType::parse(&raw.event_type) {
        Ok(MemoryEventType::Open) | Err(_) => return Ok(None),
        Ok(_) => {}
    }
    match SecurityLevel::parse(&raw.security_level, "security_level") {
        Ok(SecurityLevel::Normal | SecurityLevel::Private) => {}
        _ => return Ok(None),
    }
    if CloudPolicy::parse(&raw.cloud_policy, "cloud_policy").is_err() {
        return Ok(None);
    }
    if !subject_matches_hash(&raw.subject_json, &raw.subject_hash)? {
        return Ok(None);
    }
    Ok(Some(()))
}

fn subject_matches_hash(subject_json: &str, subject_hash: &str) -> Result<bool> {
    let Ok(value) = serde_json::from_str::<Value>(subject_json) else {
        return Ok(false);
    };
    let Ok(canonical) = canonical_json(&value) else {
        return Ok(false);
    };
    Ok(sha256_hex(&canonical) == subject_hash)
}

impl DemandProjector {
    pub(super) fn compute_windows(
        &self,
        conn: &Connection,
        entry: &DemandEntry,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        zone: &MemoryTimeZone,
        observation: Option<DateTime<Utc>>,
        watermark: i64,
    ) -> Result<Vec<DemandWindowDto>> {
        let intent = entry.demand_intent()?.as_str().to_owned();
        let subject_hash = entry.demand_subject_hash()?.to_owned();
        let horizon =
            as_of.checked_sub_signed(TimeDelta::days(i64::from(settings.event_retention_days)));
        let mut windows = Vec::with_capacity(DEMAND_WINDOWS.len());
        for days in DEMAND_WINDOWS {
            let (start, end) = window_bounds(as_of, days, zone)?;
            let (previous_start, previous_end) = previous_window_bounds(as_of, days, zone)?;
            let current = self.scan_window(
                conn,
                &WindowParams {
                    intent: &intent,
                    subject_hash: &subject_hash,
                    start,
                    end,
                    as_of,
                    half_life_days: settings.half_life_days,
                    zone,
                },
            )?;
            let previous = self.scan_window(
                conn,
                &WindowParams {
                    intent: &intent,
                    subject_hash: &subject_hash,
                    start: previous_start,
                    end: previous_end,
                    as_of,
                    half_life_days: settings.half_life_days,
                    zone,
                },
            )?;
            let coverage = window_coverage(start, observation, horizon);
            windows.push(DemandWindowDto {
                window_days: days,
                raw_event_count: current.raw_event_count,
                qualified_count: current.qualified_count,
                active_days: i64::try_from(current.active_days.len()).unwrap_or(i64::MAX),
                distinct_sessions: i64::try_from(current.sessions.len()).unwrap_or(i64::MAX),
                retained_window_first: current.first,
                retained_window_last: current.last,
                previous_qualified_count: previous.qualified_count,
                delta: current.qualified_count - previous.qualified_count,
                decayed_score: current.decayed_score,
                half_life_days: settings.half_life_days,
                window_start: start,
                window_end: end,
                time_zone: zone.name().to_owned(),
                as_of,
                observation_started_at: observation,
                backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
                window_coverage: coverage.as_str().to_owned(),
                algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
                event_watermark: watermark,
                settings_hash: settings.settings_hash(),
                computed: true,
            });
        }
        Ok(windows)
    }

    fn scan_window(&self, conn: &Connection, params: &WindowParams<'_>) -> Result<WindowScan> {
        let sql = "SELECT occurred_at, session_id, event_type, is_counted, \
                   promotion_eligible, subject_type, subject_id, subject_json, \
                   subject_hash, security_level, cloud_policy, intent FROM memory_events \
                   WHERE intent = ?1 AND subject_hash = ?2 AND event_type <> 'open' \
                   AND occurred_at >= ?3 AND occurred_at < ?4 \
                   AND security_level IN ('normal', 'private') \
                   AND cloud_policy IN ('local_only', 'cloud_allowed') \
                   ORDER BY occurred_at, id";
        let mut statement = conn
            .prepare(sql)
            .map_err(|error| storage_error("failed to prepare the demand window query", &error))?;
        let rows = statement
            .query_map(
                params![
                    params.intent,
                    params.subject_hash,
                    ts_to_micros(params.start),
                    ts_to_micros(params.end)
                ],
                raw_event_scan_row,
            )
            .map_err(|error| storage_error("failed to read demand window events", &error))?;
        let mut scan = WindowScan::default();
        let half_life = f64::from(params.half_life_days);
        for row in rows {
            let raw = row
                .map_err(|error| storage_error("failed to decode a demand window event", &error))?;
            let Some(event) = verify_scanned_event(&raw, params.intent, params.subject_hash)?
            else {
                continue;
            };
            scan.raw_event_count += 1;
            if !event.is_counted || !event.promotion_eligible {
                continue;
            }
            scan.qualified_count += 1;
            scan.active_days
                .insert(local_day(event.occurred_at, params.zone));
            if let Some(session) = event.session_id.as_deref() {
                if !session.trim().is_empty() {
                    scan.sessions.insert(session.to_owned());
                }
            }
            if scan.first.is_none() {
                scan.first = Some(event.occurred_at);
            }
            scan.last = Some(event.occurred_at);
            let balance = params.as_of.signed_duration_since(event.occurred_at);
            let micros = balance.num_microseconds().unwrap_or(0);
            let age_days = (micros as f64 / MICROS_PER_DAY).max(0.0);
            if half_life > 0.0 {
                scan.decayed_score += 0.5_f64.powf(age_days / half_life);
            }
        }
        Ok(scan)
    }

    pub(super) fn replay_identities(&self, conn: &Connection) -> Result<Vec<DemandIdentity>> {
        let mut statement = conn
            .prepare(
                "SELECT occurred_at, session_id, event_type, is_counted, \
                 promotion_eligible, subject_type, subject_id, subject_json, subject_hash, \
                 security_level, cloud_policy, intent FROM memory_events \
                 WHERE event_type <> 'open' AND is_counted = 1 AND promotion_eligible = 1 \
                 AND security_level IN ('normal', 'private') \
                 AND cloud_policy IN ('local_only', 'cloud_allowed') \
                 ORDER BY occurred_at DESC, id DESC",
            )
            .map_err(|error| storage_error("failed to prepare the demand replay query", &error))?;
        let rows = statement
            .query_map([], raw_event_scan_row)
            .map_err(|error| storage_error("failed to read replay events", &error))?;
        let mut seen = BTreeSet::new();
        let mut identities = Vec::new();
        for row in rows {
            let raw = row
                .map_err(|error| storage_error("failed to decode a demand replay event", &error))?;
            if verify_replay_event(&raw)?.is_none() {
                continue;
            }
            match DemandIdentity::new(
                &raw.intent,
                &raw.subject_type,
                raw.subject_id.as_deref(),
                &raw.subject_json,
                &raw.subject_hash,
            ) {
                Ok(identity) => {
                    if seen.insert((identity.intent.clone(), identity.subject_hash.clone())) {
                        identities.push(identity);
                    }
                }
                // A corrupt event row never enters the projection (fail closed).
                Err(error) if is_validation_error(&error) => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(identities)
    }

    pub(super) fn event_identity(&self, row: &RawEvent) -> Result<Option<DemandIdentity>> {
        let event_type = MemoryEventType::parse(&row.event_type)?;
        if event_type == MemoryEventType::Open {
            return Ok(None);
        }
        let security = SecurityLevel::parse(&row.security_level, "security_level")?;
        if security == SecurityLevel::Secret {
            return Ok(None);
        }
        // Unknown cloud policy values are a validation error: the caller fails
        // the row closed instead of counting it.
        let _ = CloudPolicy::parse(&row.cloud_policy, "cloud_policy")?;
        if !row.is_counted || !row.promotion_eligible {
            return Ok(None);
        }
        DemandIdentity::new(
            &row.intent,
            &row.subject_type,
            row.subject_id.as_deref(),
            &row.subject_json,
            &row.subject_hash,
        )
        .map(Some)
    }
}
