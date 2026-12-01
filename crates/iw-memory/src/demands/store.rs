//! Demand projection storage: entry rows, revisions, rolling window rows and decoding.

use super::*;

const ENTRY_COLUMNS: &str = "id, kind, status, origin, is_derived, title, content, intent, \
     subject_json, subject_hash, security_level, cloud_policy, pinned, user_confirmed_at, \
     confirmed_revision, confirmed_content_hash, confirmed_evidence_epoch, current_revision, \
     content_hash, algorithm_version, evidence_state, evidence_epoch, last_evidence_at, \
     last_activity_at, created_at, updated_at";

const DEMAND_COLUMNS: &str = "entry_id, window_days, raw_event_count, qualified_count, \
     active_days, distinct_sessions, retained_window_first, retained_window_last, \
     previous_qualified_count, delta, decayed_score, half_life_days, window_start, window_end, \
     time_zone, as_of, observation_started_at, backfill_status, window_coverage, \
     algorithm_version, event_watermark, settings_hash";

const DEMAND_UPSERT_SQL: &str = "INSERT INTO memory_demands(entry_id, window_days, \
     raw_event_count, qualified_count, active_days, distinct_sessions, retained_window_first, \
     retained_window_last, previous_qualified_count, delta, decayed_score, half_life_days, \
     window_start, window_end, time_zone, as_of, observation_started_at, backfill_status, \
     window_coverage, algorithm_version, event_watermark, settings_hash, updated_at) VALUES (\
     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, \
     ?20, ?21, ?22, ?23) ON CONFLICT(entry_id, window_days) DO UPDATE SET \
     raw_event_count = excluded.raw_event_count, \
     qualified_count = excluded.qualified_count, \
     active_days = excluded.active_days, \
     distinct_sessions = excluded.distinct_sessions, \
     retained_window_first = excluded.retained_window_first, \
     retained_window_last = excluded.retained_window_last, \
     previous_qualified_count = excluded.previous_qualified_count, \
     delta = excluded.delta, decayed_score = excluded.decayed_score, \
     half_life_days = excluded.half_life_days, window_start = excluded.window_start, \
     window_end = excluded.window_end, time_zone = excluded.time_zone, \
     as_of = excluded.as_of, observation_started_at = excluded.observation_started_at, \
     backfill_status = excluded.backfill_status, window_coverage = excluded.window_coverage, \
     algorithm_version = excluded.algorithm_version, event_watermark = excluded.event_watermark, \
     settings_hash = excluded.settings_hash, updated_at = excluded.updated_at";

// ---------------------------------------------------------------------------
// Entry storage
// ---------------------------------------------------------------------------

pub(super) struct ConfirmationFields {
    user_confirmed_at: Option<DateTime<Utc>>,
    revision: Option<u32>,
    content_hash: Option<String>,
    evidence_epoch: Option<i64>,
}

impl ConfirmationFields {
    pub(super) fn bound(
        confirmed_at: DateTime<Utc>,
        revision: u32,
        content_hash: String,
        evidence_epoch: i64,
    ) -> Self {
        Self {
            user_confirmed_at: Some(confirmed_at),
            revision: Some(revision),
            content_hash: Some(content_hash),
            evidence_epoch: Some(evidence_epoch),
        }
    }

    pub(super) fn cleared() -> Self {
        Self {
            user_confirmed_at: None,
            revision: None,
            content_hash: None,
            evidence_epoch: None,
        }
    }
}

pub(super) struct EntryRevision {
    pub(super) status: MemoryStatus,
    pub(super) pinned: bool,
    pub(super) confirmation: ConfirmationFields,
}

pub(super) fn apply_entry_revision(
    tx: &Transaction<'_>,
    current: &DemandEntry,
    revision: &EntryRevision,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<DemandEntry> {
    let next_revision = current
        .current_revision
        .checked_add(1)
        .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
    let changed = tx
        .execute(
            "UPDATE memory_entries SET current_revision = ?1, status = ?2, pinned = ?3, \
             user_confirmed_at = ?4, confirmed_revision = ?5, confirmed_content_hash = ?6, \
             confirmed_evidence_epoch = ?7, updated_at = ?8 \
             WHERE id = ?9 AND current_revision = ?10",
            params![
                i64::from(next_revision),
                revision.status.as_str(),
                i64::from(u8::from(revision.pinned)),
                revision.confirmation.user_confirmed_at.map(ts_to_micros),
                revision.confirmation.revision.map(i64::from),
                revision.confirmation.content_hash.as_deref(),
                revision.confirmation.evidence_epoch,
                ts_to_micros(now),
                current.entry_id,
                i64::from(current.current_revision),
            ],
        )
        .map_err(|error| storage_error("failed to update a demand entry revision", &error))?;
    if changed == 0 {
        return Err(IwError::new(
            ErrorCode::MemoryRevisionConflict,
            "memory entry revision conflict",
        )
        .with_detail("entry_id", current.entry_id.clone())
        .with_detail("current_revision", current.current_revision));
    }
    let updated = DemandEntry {
        entry_id: current.entry_id.clone(),
        kind: current.kind,
        status: revision.status,
        origin: current.origin,
        is_derived: current.is_derived,
        title: current.title.clone(),
        content: current.content.clone(),
        intent: current.intent,
        subject_json: current.subject_json.clone(),
        subject_hash: current.subject_hash.clone(),
        security_level: current.security_level,
        cloud_policy: current.cloud_policy,
        pinned: revision.pinned,
        user_confirmed_at: revision.confirmation.user_confirmed_at,
        confirmed_revision: revision.confirmation.revision,
        confirmed_content_hash: revision.confirmation.content_hash.clone(),
        confirmed_evidence_epoch: revision.confirmation.evidence_epoch,
        current_revision: next_revision,
        content_hash: current.content_hash.clone(),
        algorithm_version: current.algorithm_version.clone(),
        evidence_state: current.evidence_state,
        evidence_epoch: current.evidence_epoch,
        last_evidence_at: current.last_evidence_at,
        last_activity_at: current.last_activity_at,
        created_at: current.created_at,
        updated_at: now,
    };
    insert_revision(tx, &updated, actor, reason, now)?;
    Ok(updated)
}

pub(super) fn insert_entry(tx: &Transaction<'_>, entry: &DemandEntry) -> Result<()> {
    tx.execute(
        "INSERT INTO memory_entries(id, kind, status, origin, is_derived, title, content, \
         intent, subject_json, subject_hash, security_level, cloud_policy, pinned, \
         user_confirmed_at, confirmed_revision, confirmed_content_hash, \
         confirmed_evidence_epoch, current_revision, content_hash, algorithm_version, \
         evidence_state, evidence_epoch, last_evidence_at, last_activity_at, created_at, \
         updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
         ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
        params![
            entry.entry_id,
            entry.kind.as_str(),
            entry.status.as_str(),
            entry.origin.as_str(),
            i64::from(u8::from(entry.is_derived)),
            entry.title,
            entry.content,
            entry.intent.map(|intent| intent.as_str()),
            entry.subject_json,
            entry.subject_hash.as_deref(),
            entry.security_level.as_str(),
            entry.cloud_policy.as_str(),
            i64::from(u8::from(entry.pinned)),
            entry.user_confirmed_at.map(ts_to_micros),
            entry.confirmed_revision.map(i64::from),
            entry.confirmed_content_hash.as_deref(),
            entry.confirmed_evidence_epoch,
            i64::from(entry.current_revision),
            entry.content_hash,
            entry.algorithm_version.as_deref(),
            entry.evidence_state.as_str(),
            entry.evidence_epoch,
            entry.last_evidence_at.map(ts_to_micros),
            entry.last_activity_at.map(ts_to_micros),
            ts_to_micros(entry.created_at),
            ts_to_micros(entry.updated_at),
        ],
    )
    .map_err(|error| storage_error("failed to insert a demand entry", &error))?;
    Ok(())
}

pub(super) fn insert_revision(
    tx: &Transaction<'_>,
    entry: &DemandEntry,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    let reason = truncate_chars(reason.trim(), 100);
    if reason.is_empty() {
        return Err(IwError::validation(
            "change_reason",
            "change_reason must be text",
        ));
    }
    tx.execute(
        "INSERT INTO memory_entry_revisions(entry_id, revision, kind, status, origin, \
         is_derived, title, content, intent, subject_json, security_level, cloud_policy, \
         pinned, user_confirmed_at, confirmed_revision, confirmed_content_hash, \
         confirmed_evidence_epoch, evidence_state, evidence_epoch, content_hash, actor, \
         change_reason, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, \
         ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        params![
            entry.entry_id,
            i64::from(entry.current_revision),
            entry.kind.as_str(),
            entry.status.as_str(),
            entry.origin.as_str(),
            i64::from(u8::from(entry.is_derived)),
            entry.title,
            entry.content,
            entry.intent.map(|intent| intent.as_str()),
            entry.subject_json,
            entry.security_level.as_str(),
            entry.cloud_policy.as_str(),
            i64::from(u8::from(entry.pinned)),
            entry.user_confirmed_at.map(ts_to_micros),
            entry.confirmed_revision.map(i64::from),
            entry.confirmed_content_hash.as_deref(),
            entry.confirmed_evidence_epoch,
            entry.evidence_state.as_str(),
            entry.evidence_epoch,
            entry.content_hash,
            actor,
            reason,
            ts_to_micros(now),
        ],
    )
    .map_err(|error| storage_error("failed to insert a demand entry revision", &error))?;
    Ok(())
}

pub(super) fn touch_statistics(
    tx: &Transaction<'_>,
    entry_id: &str,
    windows: &[DemandWindowDto],
    _now: DateTime<Utc>,
) -> Result<()> {
    let latest = windows
        .iter()
        .filter_map(|window| window.retained_window_last)
        .max();
    let Some(latest) = latest else {
        return Ok(());
    };
    tx.execute(
        "UPDATE memory_entries SET \
         last_activity_at = CASE WHEN last_activity_at IS NULL OR last_activity_at < ?2 \
         THEN ?2 ELSE last_activity_at END, \
         last_evidence_at = CASE WHEN last_evidence_at IS NULL OR last_evidence_at < ?2 \
         THEN ?2 ELSE last_evidence_at END WHERE id = ?1",
        params![entry_id, ts_to_micros(latest)],
    )
    .map_err(|error| storage_error("failed to refresh demand activity statistics", &error))?;
    Ok(())
}

pub(super) fn find_entry(conn: &Connection, entry_id: &str) -> Result<Option<DemandEntry>> {
    let sql = format!("SELECT {ENTRY_COLUMNS} FROM memory_entries WHERE id = ?1");
    let raw = conn
        .query_row(&sql, [entry_id], raw_entry_row)
        .optional()
        .map_err(|error| storage_error("failed to read a memory entry", &error))?;
    match raw {
        Some(raw) => raw.into_entry().map(Some),
        None => Ok(None),
    }
}

pub(super) fn select_demand_entry_ids(conn: &Connection, limit: u32) -> Result<Vec<String>> {
    let mut statement = conn
        .prepare(
            "SELECT id FROM memory_entries WHERE kind = 'demand' \
             ORDER BY updated_at DESC, id DESC LIMIT ?1",
        )
        .map_err(|error| storage_error("failed to prepare the demand list", &error))?;
    let rows = statement
        .query_map([i64::from(limit)], |row| row.get::<_, String>(0))
        .map_err(|error| storage_error("failed to read demand entry ids", &error))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| storage_error("failed to decode demand entry ids", &error))
}

pub(super) fn select_sorted_demand_entries(
    conn: &Connection,
    driving_days: u32,
    status: Option<MemoryStatus>,
    limit: u32,
) -> Result<Vec<String>> {
    let mut sql = String::from(
        "SELECT e.id FROM memory_entries e \
         LEFT JOIN memory_demands d ON d.entry_id = e.id AND d.window_days = ?1 \
         WHERE e.kind = 'demand'",
    );
    if status.is_some() {
        sql.push_str(" AND e.status = ?3");
    }
    sql.push_str(
        " ORDER BY e.pinned DESC, COALESCE(d.qualified_count, 0) DESC, \
         COALESCE(d.decayed_score, 0) DESC, e.updated_at DESC, e.id DESC LIMIT ?2",
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the demand list", &error))?;
    let rows = match status {
        None => statement
            .query_map(params![driving_days, i64::from(limit)], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| storage_error("failed to read demand entries", &error))?
            .collect::<std::result::Result<Vec<_>, _>>(),
        Some(value) => statement
            .query_map(
                params![driving_days, i64::from(limit), value.as_str()],
                |row| row.get::<_, String>(0),
            )
            .map_err(|error| storage_error("failed to read demand entries", &error))?
            .collect::<std::result::Result<Vec<_>, _>>(),
    };
    rows.map_err(|error| storage_error("failed to decode demand entry ids", &error))
}

pub(super) fn load_demand_rows(
    conn: &Connection,
    entry_ids: &[String],
    window_days: &[u32],
) -> Result<BTreeMap<String, BTreeMap<u32, DemandWindowDto>>> {
    let mut stored: BTreeMap<String, BTreeMap<u32, DemandWindowDto>> = BTreeMap::new();
    if entry_ids.is_empty() || window_days.is_empty() {
        return Ok(stored);
    }
    let entry_placeholders = vec!["?"; entry_ids.len()].join(", ");
    let day_placeholders = vec!["?"; window_days.len()].join(", ");
    let sql = format!(
        "SELECT {DEMAND_COLUMNS} FROM memory_demands \
         WHERE entry_id IN ({entry_placeholders}) AND window_days IN ({day_placeholders})"
    );
    let mut values: Vec<rusqlite::types::Value> = entry_ids
        .iter()
        .map(|value| rusqlite::types::Value::Text(value.clone()))
        .collect();
    values.extend(
        window_days
            .iter()
            .map(|days| rusqlite::types::Value::Integer(i64::from(*days))),
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare the demand window read", &error))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(values), raw_demand_row)
        .map_err(|error| storage_error("failed to read demand windows", &error))?;
    for row in rows {
        let raw = row.map_err(|error| storage_error("failed to decode a demand window", &error))?;
        let (entry_id, window) = raw.into_window()?;
        stored
            .entry(entry_id)
            .or_default()
            .insert(window.window_days, window);
    }
    Ok(stored)
}

pub(super) fn windows_for_entry(
    stored: &BTreeMap<String, BTreeMap<u32, DemandWindowDto>>,
    entry_id: &str,
    fetch_days: &[u32],
    settings: &MemorySettings,
    as_of: DateTime<Utc>,
    zone: &MemoryTimeZone,
    observation: Option<DateTime<Utc>>,
    watermark: i64,
) -> Result<BTreeMap<u32, DemandWindowDto>> {
    let mut by_days = BTreeMap::new();
    for days in fetch_days {
        let window = match stored.get(entry_id).and_then(|rows| rows.get(days)) {
            Some(window) => window.clone(),
            None => placeholder_window(*days, settings, as_of, zone, observation, watermark)?,
        };
        by_days.insert(*days, window);
    }
    Ok(by_days)
}

fn placeholder_window(
    days: u32,
    settings: &MemorySettings,
    as_of: DateTime<Utc>,
    zone: &MemoryTimeZone,
    observation: Option<DateTime<Utc>>,
    watermark: i64,
) -> Result<DemandWindowDto> {
    let (start, end) = window_bounds(as_of, days, zone)?;
    Ok(DemandWindowDto {
        window_days: days,
        raw_event_count: 0,
        qualified_count: 0,
        active_days: 0,
        distinct_sessions: 0,
        retained_window_first: None,
        retained_window_last: None,
        previous_qualified_count: 0,
        delta: 0,
        decayed_score: 0.0,
        half_life_days: settings.half_life_days,
        window_start: start,
        window_end: end,
        time_zone: zone.name().to_owned(),
        as_of,
        observation_started_at: observation,
        backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
        window_coverage: crate::contracts::MemoryCoverage::Partial
            .as_str()
            .to_owned(),
        algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
        event_watermark: watermark,
        settings_hash: settings.settings_hash(),
        computed: false,
    })
}

pub(super) fn upsert_demand_row(
    tx: &Transaction<'_>,
    entry_id: &str,
    window: &DemandWindowDto,
) -> Result<()> {
    tx.execute(
        DEMAND_UPSERT_SQL,
        params![
            entry_id,
            i64::from(window.window_days),
            window.raw_event_count,
            window.qualified_count,
            window.active_days,
            window.distinct_sessions,
            window.retained_window_first.map(ts_to_micros),
            window.retained_window_last.map(ts_to_micros),
            window.previous_qualified_count,
            window.delta,
            window.decayed_score,
            i64::from(window.half_life_days),
            ts_to_micros(window.window_start),
            ts_to_micros(window.window_end),
            window.time_zone,
            ts_to_micros(window.as_of),
            window.observation_started_at.map(ts_to_micros),
            window.backfill_status,
            window.coverage_value(),
            window.algorithm_version,
            window.event_watermark,
            window.settings_hash,
            ts_to_micros(window.as_of),
        ],
    )
    .map_err(|error| storage_error("failed to upsert a demand window", &error))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Row decoding
// ---------------------------------------------------------------------------

struct RawEntryRow {
    id: String,
    kind: String,
    status: String,
    origin: String,
    is_derived: i64,
    title: String,
    content: String,
    intent: Option<String>,
    subject_json: String,
    subject_hash: Option<String>,
    security_level: String,
    cloud_policy: String,
    pinned: i64,
    user_confirmed_at: Option<i64>,
    confirmed_revision: Option<i64>,
    confirmed_content_hash: Option<String>,
    confirmed_evidence_epoch: Option<i64>,
    current_revision: i64,
    content_hash: String,
    algorithm_version: Option<String>,
    evidence_state: String,
    evidence_epoch: i64,
    last_evidence_at: Option<i64>,
    last_activity_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

fn raw_entry_row(row: &Row<'_>) -> rusqlite::Result<RawEntryRow> {
    Ok(RawEntryRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        status: row.get(2)?,
        origin: row.get(3)?,
        is_derived: row.get(4)?,
        title: row.get(5)?,
        content: row.get(6)?,
        intent: row.get(7)?,
        subject_json: row.get(8)?,
        subject_hash: row.get(9)?,
        security_level: row.get(10)?,
        cloud_policy: row.get(11)?,
        pinned: row.get(12)?,
        user_confirmed_at: row.get(13)?,
        confirmed_revision: row.get(14)?,
        confirmed_content_hash: row.get(15)?,
        confirmed_evidence_epoch: row.get(16)?,
        current_revision: row.get(17)?,
        content_hash: row.get(18)?,
        algorithm_version: row.get(19)?,
        evidence_state: row.get(20)?,
        evidence_epoch: row.get(21)?,
        last_evidence_at: row.get(22)?,
        last_activity_at: row.get(23)?,
        created_at: row.get(24)?,
        updated_at: row.get(25)?,
    })
}

impl RawEntryRow {
    fn into_entry(self) -> Result<DemandEntry> {
        let current_revision =
            u32::try_from(self.current_revision).map_err(|_| corrupt("current_revision"))?;
        let confirmed_revision = self
            .confirmed_revision
            .map(|value| u32::try_from(value).map_err(|_| corrupt("confirmed_revision")))
            .transpose()?;
        Ok(DemandEntry {
            entry_id: self.id,
            kind: MemoryKind::parse(&self.kind)?,
            status: MemoryStatus::parse(&self.status)?,
            origin: ActorKind::parse(&self.origin, "origin")?,
            is_derived: self.is_derived != 0,
            title: self.title,
            content: self.content,
            intent: self
                .intent
                .as_deref()
                .map(MemoryIntent::parse)
                .transpose()?,
            subject_json: self.subject_json,
            subject_hash: self.subject_hash,
            security_level: SecurityLevel::parse(&self.security_level, "security_level")?,
            cloud_policy: CloudPolicy::parse(&self.cloud_policy, "cloud_policy")?,
            pinned: self.pinned != 0,
            user_confirmed_at: ts_from_micros_opt(self.user_confirmed_at)?,
            confirmed_revision,
            confirmed_content_hash: self.confirmed_content_hash,
            confirmed_evidence_epoch: self.confirmed_evidence_epoch,
            current_revision,
            content_hash: self.content_hash,
            algorithm_version: self.algorithm_version,
            evidence_state: MemoryEvidenceState::parse(&self.evidence_state)?,
            evidence_epoch: self.evidence_epoch,
            last_evidence_at: ts_from_micros_opt(self.last_evidence_at)?,
            last_activity_at: ts_from_micros_opt(self.last_activity_at)?,
            created_at: ts_from_micros(self.created_at)?,
            updated_at: ts_from_micros(self.updated_at)?,
        })
    }
}

struct RawDemandRow {
    entry_id: String,
    window_days: i64,
    raw_event_count: i64,
    qualified_count: i64,
    active_days: i64,
    distinct_sessions: i64,
    retained_window_first: Option<i64>,
    retained_window_last: Option<i64>,
    previous_qualified_count: i64,
    delta: i64,
    decayed_score: f64,
    half_life_days: i64,
    window_start: i64,
    window_end: i64,
    time_zone: String,
    as_of: i64,
    observation_started_at: Option<i64>,
    backfill_status: String,
    window_coverage: String,
    algorithm_version: String,
    event_watermark: i64,
    settings_hash: String,
}

fn raw_demand_row(row: &Row<'_>) -> rusqlite::Result<RawDemandRow> {
    Ok(RawDemandRow {
        entry_id: row.get(0)?,
        window_days: row.get(1)?,
        raw_event_count: row.get(2)?,
        qualified_count: row.get(3)?,
        active_days: row.get(4)?,
        distinct_sessions: row.get(5)?,
        retained_window_first: row.get(6)?,
        retained_window_last: row.get(7)?,
        previous_qualified_count: row.get(8)?,
        delta: row.get(9)?,
        decayed_score: row.get(10)?,
        half_life_days: row.get(11)?,
        window_start: row.get(12)?,
        window_end: row.get(13)?,
        time_zone: row.get(14)?,
        as_of: row.get(15)?,
        observation_started_at: row.get(16)?,
        backfill_status: row.get(17)?,
        window_coverage: row.get(18)?,
        algorithm_version: row.get(19)?,
        event_watermark: row.get(20)?,
        settings_hash: row.get(21)?,
    })
}

impl RawDemandRow {
    fn into_window(self) -> Result<(String, DemandWindowDto)> {
        let window_days = u32::try_from(self.window_days).map_err(|_| corrupt("window_days"))?;
        let half_life_days =
            u32::try_from(self.half_life_days).map_err(|_| corrupt("half_life_days"))?;
        let coverage = crate::contracts::MemoryCoverage::parse(&self.window_coverage)?;
        if !matches!(
            self.backfill_status.as_str(),
            "none" | "partial" | "complete"
        ) {
            return Err(corrupt("backfill_status"));
        }
        Ok((
            self.entry_id,
            DemandWindowDto {
                window_days,
                raw_event_count: self.raw_event_count,
                qualified_count: self.qualified_count,
                active_days: self.active_days,
                distinct_sessions: self.distinct_sessions,
                retained_window_first: ts_from_micros_opt(self.retained_window_first)?,
                retained_window_last: ts_from_micros_opt(self.retained_window_last)?,
                previous_qualified_count: self.previous_qualified_count,
                delta: self.delta,
                decayed_score: self.decayed_score,
                half_life_days,
                window_start: ts_from_micros(self.window_start)?,
                window_end: ts_from_micros(self.window_end)?,
                time_zone: self.time_zone,
                as_of: ts_from_micros(self.as_of)?,
                observation_started_at: ts_from_micros_opt(self.observation_started_at)?,
                backfill_status: self.backfill_status,
                window_coverage: coverage.as_str().to_owned(),
                algorithm_version: self.algorithm_version,
                event_watermark: self.event_watermark,
                settings_hash: self.settings_hash,
                computed: true,
            },
        ))
    }
}

fn corrupt(field: &str) -> IwError {
    IwError::new(
        ErrorCode::MemoryError,
        "stored memory projection is invalid",
    )
    .with_detail("field", field)
}
