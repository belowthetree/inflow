//! M6 T2 demand projection tests: 7/30/90 rolling windows, decay, thresholds,
//! the deterministic state machine, suppression/reject priority, revision
//! separation, rebuild/apply idempotency and real-DB durability.
//!
//! Every test opens a real SQLite database inside an
//! [`inflow_testkit::TempDataDir`]; nothing touches the user's real data directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{params, Connection, Transaction};
use serde_json::{Map, Value};
use uuid::Uuid;

use inflow_domain::{ErrorCode, IwError, Result as IwResult};
use inflow_memory::{
    demand_suppression_signature, sha256_hex, subject_hash, subject_json, DemandEntry,
    DemandIdentity, DemandItemDto, DemandListDto, DemandListQuery, DemandProjector,
    DemandWindowDto, EventDto, EventRequest, HighFrequencyThresholds, MemoryEventService,
    MemoryFeedbackAction, MemorySettings, MemoryStatus, DEMAND_ALGORITHM_VERSION,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, minute, 0)
        .single()
        .expect("valid test timestamp")
}

fn now() -> DateTime<Utc> {
    utc(2026, 11, 27, 12, 0)
}

fn filter(kind: &str, value: &str) -> Map<String, Value> {
    let mut item = Map::new();
    item.insert("type".to_owned(), Value::String(kind.to_owned()));
    item.insert("value".to_owned(), Value::String(value.to_owned()));
    item
}

fn contract_filters() -> Vec<Map<String, Value>> {
    vec![filter("category", "contract")]
}

fn invoice_filters() -> Vec<Map<String, Value>> {
    vec![filter("tag", "invoice")]
}

fn weak_filters() -> Vec<Map<String, Value>> {
    vec![filter("tag", "weak")]
}

fn pinned_filters() -> Vec<Map<String, Value>> {
    vec![filter("tag", "pinned")]
}

fn enabled_settings() -> MemorySettings {
    MemorySettings {
        demand_collection_enabled: true,
        time_zone: "UTC".to_owned(),
        ..MemorySettings::default()
    }
}

fn relaxed_settings() -> MemorySettings {
    MemorySettings {
        demand_collection_enabled: true,
        time_zone: "UTC".to_owned(),
        high_frequency: HighFrequencyThresholds::new(30, 1, 1, 1).expect("relaxed thresholds"),
        ..MemorySettings::default()
    }
}

fn window(item: &DemandItemDto, days: u32) -> &DemandWindowDto {
    item.windows
        .iter()
        .find(|window| window.window_days == days)
        .unwrap_or_else(|| panic!("window {days} is missing from the payload"))
}

fn strong_events(harness: &mut Harness) {
    for (index, days) in [20_i64, 15, 10, 5, 1].into_iter().enumerate() {
        harness.record_days(days, Some(&format!("s{}", index % 3)));
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Harness {
    dir: Option<TempDataDir>,
    data_dir: PathBuf,
    db: Option<Db>,
    service: MemoryEventService,
    projector: DemandProjector,
    settings: MemorySettings,
    counter: u32,
}

impl Harness {
    fn new() -> Self {
        Self::with_settings(enabled_settings())
    }

    fn with_settings(settings: MemorySettings) -> Self {
        let dir = TempDataDir::new();
        let data_dir = dir.path().to_path_buf();
        let db = Db::open(data_dir.join("infoworld.db")).expect("open a fresh database");
        let service = MemoryEventService::new(&data_dir);
        let projector = DemandProjector::new(&data_dir);
        Self {
            dir: Some(dir),
            data_dir,
            db: Some(db),
            service,
            projector,
            settings,
            counter: 0,
        }
    }

    fn db(&self) -> &Db {
        self.db.as_ref().expect("database is open")
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn write<T>(&self, body: impl FnOnce(&Transaction<'_>) -> IwResult<T>) -> T {
        self.db().write(body).expect("write transaction")
    }

    fn read<T>(&self, body: impl FnOnce(&Connection) -> IwResult<T>) -> T {
        self.db().read(body).expect("read transaction")
    }

    fn close_database(&mut self) {
        self.db.take();
    }

    fn reopen_database(&mut self) {
        self.db = Some(Db::open(self.data_dir.join("infoworld.db")).expect("reopen database"));
    }

    // -- writes -------------------------------------------------------
    fn record_at(
        &mut self,
        filters: &[Map<String, Value>],
        event_type: &str,
        session: Option<&str>,
        occurred_at: DateTime<Utc>,
        observed_now: DateTime<Utc>,
    ) -> Option<EventDto> {
        self.counter += 1;
        let mut request = EventRequest::new(format!("action-{:04}", self.counter), event_type);
        request.session_id = session.map(str::to_owned);
        request.filters = filters.to_vec();
        request.occurred_at = Some(occurred_at);
        self.write(|tx| {
            self.service
                .record(tx, &request, &self.settings, observed_now)
        })
    }

    fn record_days(&mut self, days_ago: i64, session: Option<&str>) -> Option<EventDto> {
        let occurred = now() - chrono::TimeDelta::days(days_ago);
        self.record_at(&contract_filters(), "search", session, occurred, occurred)
    }

    fn record_with_query(
        &mut self,
        occurred_at: DateTime<Utc>,
        session: Option<&str>,
        query: &str,
    ) -> Option<EventDto> {
        self.counter += 1;
        let mut request = EventRequest::new(format!("action-{:04}", self.counter), "search");
        request.session_id = session.map(str::to_owned);
        request.filters = contract_filters();
        request.occurred_at = Some(occurred_at);
        request.query_text = Some(query.to_owned());
        self.write(|tx| {
            self.service
                .record(tx, &request, &self.settings, occurred_at)
        })
    }

    fn ensure(
        &self,
        filters: &[Map<String, Value>],
        intent: &str,
        at: DateTime<Utc>,
    ) -> Option<DemandEntry> {
        let identity = identity_for(filters, intent);
        self.write(|tx| self.projector.ensure_entry(tx, &identity, at))
    }

    fn refresh(&self, entry_id: &str, at: DateTime<Utc>) -> DemandItemDto {
        self.write(|tx| {
            self.projector
                .refresh_entry(tx, entry_id, &self.settings, at)
        })
    }

    fn feedback(
        &self,
        entry_id: &str,
        action: MemoryFeedbackAction,
        expected_revision: u32,
        at: DateTime<Utc>,
    ) -> IwResult<DemandEntry> {
        self.db().write(|tx| {
            self.projector
                .apply_feedback(tx, entry_id, action, expected_revision, "user", at)
        })
    }

    fn get(&self, entry_id: &str, windows: &[u32], at: DateTime<Utc>) -> IwResult<DemandItemDto> {
        self.db().read(|conn| {
            self.projector
                .get_demand(conn, entry_id, &self.settings, windows, at)
        })
    }

    fn list(&self, query: &DemandListQuery, at: DateTime<Utc>) -> DemandListDto {
        self.read(|conn| self.projector.list_demands(conn, &self.settings, query, at))
    }

    fn entry(&self, entry_id: &str) -> DemandEntry {
        self.read(|conn| {
            self.projector
                .get_entry(conn, entry_id)
                .map(|entry| entry.expect("entry exists"))
        })
    }

    // -- raw helpers --------------------------------------------------
    fn count(&self, table: &str) -> i64 {
        self.read(|conn| {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| IwError::storage(error.to_string()))
        })
    }

    fn demand_updated_at(&self, entry_id: &str, days: u32) -> DateTime<Utc> {
        let micros: i64 = self.read(|conn| {
            conn.query_row(
                "SELECT updated_at FROM memory_demands WHERE entry_id = ?1 AND window_days = ?2",
                params![entry_id, i64::from(days)],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        });
        DateTime::from_timestamp_micros(micros).expect("valid stored timestamp")
    }

    fn stored_demand_rows(&self, entry_id: &str) -> BTreeMap<u32, (i64, i64, f64)> {
        self.read(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT window_days, qualified_count, previous_qualified_count, \
                     decayed_score FROM memory_demands WHERE entry_id = ?1",
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([entry_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, f64>(3)?,
                    ))
                })
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows
                .into_iter()
                .map(|(days, qualified, previous, decayed)| {
                    (days as u32, (qualified, previous, decayed))
                })
                .collect())
        })
    }

    fn revisions(&self, entry_id: &str) -> Vec<RevisionRow> {
        self.read(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT revision, status, change_reason, actor, pinned, \
                     user_confirmed_at, confirmed_revision, confirmed_content_hash, \
                     confirmed_evidence_epoch, title, content, content_hash, subject_json \
                     FROM memory_entry_revisions WHERE entry_id = ?1 ORDER BY revision",
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([entry_id], |row| {
                    Ok(RevisionRow {
                        revision: row.get::<_, i64>(0)? as u32,
                        status: row.get(1)?,
                        change_reason: row.get(2)?,
                        actor: row.get(3)?,
                        pinned: row.get::<_, i64>(4)? != 0,
                        user_confirmed_at: row.get(5)?,
                        confirmed_revision: row.get(6)?,
                        confirmed_content_hash: row.get(7)?,
                        confirmed_evidence_epoch: row.get(8)?,
                        title: row.get(9)?,
                        content: row.get(10)?,
                        content_hash: row.get(11)?,
                        subject_json: row.get(12)?,
                    })
                })
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
    }

    fn audit_operations(&self) -> Vec<String> {
        self.read(|conn| {
            let mut statement = conn
                .prepare("SELECT operation FROM memory_audit ORDER BY created_at, id")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
    }

    fn pending_event_count(&self) -> i64 {
        self.read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM memory_outbox WHERE status = 'pending' \
                 AND aggregate_type = 'memory_event'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
    }

    fn demands_checkpoint(&self) -> i64 {
        self.read(|conn| {
            inflow_memory::MemoryOutbox.checkpoint(conn, inflow_memory::PROJECTION_DEMANDS)
        })
    }

    fn outbox_head(&self) -> i64 {
        self.read(|conn| {
            conn.query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM memory_outbox",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
    }

    fn insert_suppression(&self, filters: &[Map<String, Value>], intent: &str) -> String {
        let encoded = subject_json(filters).expect("canonical subject");
        let signature = demand_suppression_signature(self.data_dir(), intent, &encoded)
            .expect("demand suppression signature");
        let suppression_id = Uuid::now_v7().to_string();
        let stamp = ts_to_micros(now());
        self.write(|tx| {
            tx.execute(
                "INSERT INTO memory_suppressions(id, signature, key_id, algorithm_version, \
                 reason_code, forgotten_at, created_at) VALUES (?1, ?2, ?3, ?4, 'forget', ?5, ?5)",
                params![
                    suppression_id,
                    signature.signature,
                    signature.key_id,
                    signature.algorithm_version,
                    stamp
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        });
        suppression_id
    }

    fn delete_entry(&self, entry_id: &str) {
        self.write(|tx| {
            tx.execute("DELETE FROM memory_entries WHERE id = ?1", [entry_id])
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        });
    }

    fn exec_unchecked(&self, sql: &str, values: &[&str]) {
        let connection = Connection::open(self.db().path()).expect("open a raw connection");
        connection
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .expect("ignore check constraints on the raw connection");
        let parameters: Vec<&dyn rusqlite::ToSql> = values
            .iter()
            .map(|value| value as &dyn rusqlite::ToSql)
            .collect();
        connection
            .execute(sql, parameters.as_slice())
            .expect("unchecked raw update");
    }

    fn event_ids(&self) -> Vec<String> {
        self.read(|conn| {
            let mut statement = conn
                .prepare("SELECT id FROM memory_events ORDER BY occurred_at, id")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // Close SQLite before the temporary directory is removed.
        self.db.take();
        drop(self.dir.take());
    }
}

struct RevisionRow {
    revision: u32,
    status: String,
    change_reason: String,
    actor: String,
    pinned: bool,
    user_confirmed_at: Option<i64>,
    confirmed_revision: Option<i64>,
    confirmed_content_hash: Option<String>,
    confirmed_evidence_epoch: Option<i64>,
    title: String,
    content: String,
    content_hash: String,
    subject_json: String,
}

fn identity_for(filters: &[Map<String, Value>], intent: &str) -> DemandIdentity {
    let encoded = subject_json(filters).expect("canonical subject json");
    let hash = subject_hash(filters).expect("subject hash");
    let (subject_type, subject_id) = filters
        .first()
        .and_then(|filter| {
            Some((
                filter.get("type")?.as_str()?.to_owned(),
                filter.get("value")?.as_str()?.to_owned(),
            ))
        })
        .unwrap_or_else(|| ("unknown".to_owned(), String::new()));
    let subject_id = if subject_id.is_empty() {
        None
    } else {
        Some(subject_id.as_str())
    };
    DemandIdentity::new(intent, subject_type, subject_id, encoded, hash).expect("demand identity")
}

fn snapshot(harness: &Harness) -> (i64, i64, i64, i64) {
    (
        harness.count("memory_entries"),
        harness.count("memory_demands"),
        harness.count("memory_entry_revisions"),
        harness.count("memory_events"),
    )
}

// ---------------------------------------------------------------------------
// Rolling windows
// ---------------------------------------------------------------------------

#[test]
fn rolling_windows_count_the_previous_window_and_compare_the_delta() {
    let mut harness = Harness::new();
    for (days, session) in [(45_i64, "s0"), (20, "s1"), (9, "s2"), (2, "s3")] {
        harness.record_days(days, Some(session));
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    assert_eq!(entry.status, MemoryStatus::Candidate);
    assert_eq!(entry.current_revision, 1);
    assert_eq!(entry.origin.as_str(), "rule");
    assert!(entry.is_derived);
    assert_eq!(entry.intent, Some(inflow_memory::MemoryIntent::Retrieve));
    assert_eq!(
        entry.algorithm_version.as_deref(),
        Some(DEMAND_ALGORITHM_VERSION)
    );

    let item = harness.refresh(&entry.entry_id, now());
    let seven = window(&item, 7);
    let thirty = window(&item, 30);
    let ninety = window(&item, 90);
    assert_eq!(seven.qualified_count, 1);
    assert_eq!(thirty.qualified_count, 3);
    assert_eq!(ninety.qualified_count, 4);
    assert_eq!(seven.previous_qualified_count, 1);
    assert_eq!(seven.delta, 0);
    assert_eq!(thirty.previous_qualified_count, 1);
    assert_eq!(thirty.delta, 2);
    assert_eq!(ninety.previous_qualified_count, 0);
    assert_eq!(ninety.delta, 4);

    assert_eq!(seven.active_days, 1);
    assert_eq!(thirty.active_days, 3);
    assert_eq!(thirty.distinct_sessions, 3);
    assert_eq!(thirty.raw_event_count, 3);
    assert_eq!(ninety.active_days, 4);
    assert_eq!(ninety.distinct_sessions, 4);

    // Left-closed right-open UTC bounds (UTC has no DST).
    assert_eq!(thirty.window_end, now());
    assert_eq!(thirty.window_start, now() - chrono::TimeDelta::days(30));
    assert_eq!(thirty.as_of, now());
    assert_eq!(thirty.time_zone, "UTC");
    assert_eq!(thirty.backfill_status, "none");
    assert_eq!(thirty.algorithm_version, DEMAND_ALGORITHM_VERSION);
    assert_eq!(thirty.event_watermark, 4);
    assert_eq!(thirty.half_life_days, 30);
    assert_eq!(thirty.settings_hash, harness.settings.settings_hash());
    assert_eq!(
        thirty.retained_window_first,
        Some(now() - chrono::TimeDelta::days(20))
    );
    assert_eq!(
        thirty.retained_window_last,
        Some(now() - chrono::TimeDelta::days(2))
    );
    assert_eq!(item.status, "candidate");

    let stored = harness.stored_demand_rows(&entry.entry_id);
    assert_eq!(stored.keys().copied().collect::<Vec<_>>(), vec![7, 30, 90]);
    assert_eq!(stored[&30].0, 3);
    assert_eq!(stored[&30].1, 1);
}

#[test]
fn windows_are_left_closed_and_right_open() {
    let mut harness = Harness::new();
    harness.record_at(
        &contract_filters(),
        "search",
        Some("s1"),
        now() - chrono::TimeDelta::days(7),
        now() - chrono::TimeDelta::days(7),
    );
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, now());
    let seven = window(&item, 7);
    assert_eq!(seven.window_start, now() - chrono::TimeDelta::days(7));
    assert_eq!(seven.qualified_count, 1, "the left boundary is included");
    assert_eq!(seven.previous_qualified_count, 0);

    // An event exactly at the right-open boundary is not counted.
    harness.record_at(&contract_filters(), "search", Some("s2"), now(), now());
    let item = harness.refresh(&entry.entry_id, now());
    for days in [7_u32, 30, 90] {
        assert_eq!(window(&item, days).qualified_count, 1);
    }
}

#[test]
fn windows_are_cut_on_the_local_calendar_across_dst() {
    let settings = MemorySettings {
        demand_collection_enabled: true,
        time_zone: "Europe/Berlin".to_owned(),
        ..MemorySettings::default()
    };
    let mut harness = Harness::with_settings(settings);
    let as_of = utc(2026, 4, 2, 12, 0); // 14:00 CEST
    let records = [
        utc(2026, 3, 26, 12, 59),
        utc(2026, 3, 26, 13, 0),
        utc(2026, 3, 29, 0, 30),
        utc(2026, 3, 29, 22, 30),
    ];
    for (index, occurred) in records.into_iter().enumerate() {
        harness.record_at(
            &contract_filters(),
            "search",
            Some(&format!("s{index}")),
            occurred,
            occurred,
        );
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", as_of)
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, as_of);

    let seven = window(&item, 7);
    // Berlin switched to CEST on 2026-03-29, so 14:00 local is 13:00Z before
    // the switch and 12:00Z after it; the window spans 167 real hours.
    assert_eq!(seven.window_start, utc(2026, 3, 26, 13, 0));
    assert_eq!(seven.window_end, utc(2026, 4, 2, 12, 0));
    assert_eq!(seven.time_zone, "Europe/Berlin");
    assert_eq!(seven.qualified_count, 3);
    assert_eq!(seven.previous_qualified_count, 1);
    assert_eq!(seven.window_coverage, "full");
    // 00:30Z and 22:30Z are the same UTC day but different Berlin days.
    assert_eq!(seven.active_days, 3);
    let ninety = window(&item, 90);
    assert_eq!(ninety.qualified_count, 4);
    assert_eq!(ninety.active_days, 3);
    assert_eq!(ninety.window_coverage, "partial");
}

#[test]
fn window_coverage_reflects_the_observation_watermark() {
    let mut harness = Harness::new();
    let early = now() - chrono::TimeDelta::days(120);
    harness.record_at(&contract_filters(), "search", Some("s0"), early, early);
    harness.record_days(1, Some("s1"));
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, now());
    for days in [7_u32, 30, 90] {
        assert_eq!(window(&item, days).window_coverage, "full");
    }
    assert_eq!(window(&item, 90).observation_started_at, Some(early));

    // A late enablement makes every window partial even though an event exists.
    let mut late = Harness::new();
    late.record_at(
        &contract_filters(),
        "search",
        Some("s0"),
        now() - chrono::TimeDelta::days(200),
        now(),
    );
    let waited = late
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = late.refresh(&waited.entry_id, now());
    for days in [7_u32, 30, 90] {
        let window = window(&item, days);
        assert_eq!(window.window_coverage, "partial");
        assert_eq!(window.observation_started_at, Some(now()));
        assert_eq!(window.qualified_count, 0);
    }
}

// ---------------------------------------------------------------------------
// Decay only orders; it never replaces the thresholds
// ---------------------------------------------------------------------------

#[test]
fn decayed_score_weights_recent_events_more_and_uses_the_half_life() {
    let mut harness = Harness::new();
    harness.record_at(
        &invoice_filters(),
        "search",
        Some("s-far"),
        now() - chrono::TimeDelta::days(10),
        now() - chrono::TimeDelta::days(10),
    );
    harness.record_at(
        &contract_filters(),
        "search",
        Some("s-near"),
        now() - chrono::TimeDelta::days(1),
        now() - chrono::TimeDelta::days(1),
    );
    let far_entry = harness
        .ensure(&invoice_filters(), "retrieve", now())
        .expect("far entry");
    let near_entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("near entry");
    let far = harness.refresh(&far_entry.entry_id, now());
    let near = harness.refresh(&near_entry.entry_id, now());
    assert!(
        window(&near, 30).decayed_score > window(&far, 30).decayed_score,
        "a newer event must weigh more"
    );
    assert_eq!(window(&far, 7).qualified_count, 0);
    assert_eq!(window(&far, 7).decayed_score, 0.0);

    // A future event is never counted and cannot inflate the decay score.
    let future_entry = harness
        .ensure(&pinned_filters(), "retrieve", now())
        .expect("future entry");
    harness.record_at(
        &pinned_filters(),
        "search",
        Some("s-future"),
        now() + chrono::TimeDelta::days(1),
        now() + chrono::TimeDelta::days(1),
    );
    let future = harness.refresh(&future_entry.entry_id, now());
    for days in [7_u32, 30, 90] {
        assert_eq!(window(&future, days).qualified_count, 0);
        assert_eq!(window(&future, days).decayed_score, 0.0);
    }

    // Exactly ten days old: 0.5 ** (10 / half_life_days).
    for (half_life, expected) in [
        (10_u32, 0.5_f64),
        (20, 0.5_f64.sqrt()),
        (30, 0.5_f64.powf(10.0 / 30.0)),
    ] {
        harness.settings.half_life_days = half_life;
        let entry = harness
            .ensure(&invoice_filters(), "retrieve", now())
            .expect("entry");
        let item = harness.refresh(&entry.entry_id, now());
        assert_eq!(window(&item, 30).half_life_days, half_life);
        let score = window(&item, 30).decayed_score;
        assert!(
            (score - expected).abs() < 1e-12,
            "score {score} != {expected}"
        );
    }
}

// ---------------------------------------------------------------------------
// Thresholds
// ---------------------------------------------------------------------------

#[test]
fn threshold_met_promotes_to_a_derived_active_entry() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    assert_eq!(entry.status, MemoryStatus::Candidate);
    assert_eq!(entry.origin.as_str(), "rule");
    assert!(entry.is_derived);
    assert_eq!(
        entry.algorithm_version.as_deref(),
        Some(DEMAND_ALGORITHM_VERSION)
    );

    let item = harness.refresh(&entry.entry_id, now());
    assert_eq!(item.status, "active");
    assert_eq!(item.activity_state, "active");
    assert!(!item.emerging);
    assert!(item.is_derived);
    assert_eq!(item.origin, "rule");
    assert_eq!(window(&item, 30).qualified_count, 5);
    assert_eq!(window(&item, 30).active_days, 5);
    assert_eq!(window(&item, 30).distinct_sessions, 3);
    let stored = harness.entry(&entry.entry_id);
    assert_eq!(stored.current_revision, 2);
    let revisions = harness.revisions(&entry.entry_id);
    assert_eq!(
        revisions
            .iter()
            .map(|row| row.change_reason.as_str())
            .collect::<Vec<_>>(),
        vec!["create", "promotion"]
    );
    assert!(revisions.iter().all(|row| row.actor == "rule"));
    assert!(revisions.iter().all(|row| !row.title.is_empty()));
    assert!(harness
        .audit_operations()
        .contains(&"entry_create".to_owned()));
    assert!(harness
        .audit_operations()
        .contains(&"entry_update".to_owned()));
}

#[test]
fn threshold_unmet_stays_a_candidate_and_is_emerging() {
    let mut harness = Harness::new();
    for days in [3_i64, 2, 1] {
        harness.record_days(days, Some("only-one-session"));
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, now());
    assert_eq!(item.status, "candidate");
    assert!(item.emerging);
    assert_eq!(item.activity_state, "candidate");
    assert_eq!(window(&item, 30).qualified_count, 3);
    assert_eq!(window(&item, 30).distinct_sessions, 1);
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 1);
}

#[test]
fn thresholds_met_uses_the_configured_high_frequency_settings() {
    let mut harness = Harness::with_settings(MemorySettings {
        demand_collection_enabled: true,
        time_zone: "UTC".to_owned(),
        high_frequency: HighFrequencyThresholds::new(7, 2, 2, 1).expect("thresholds"),
        ..MemorySettings::default()
    });
    for days in [3_i64, 1] {
        harness.record_days(days, Some(&format!("session-{days}")));
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, now());
    assert_eq!(window(&item, 7).qualified_count, 2);
    assert_eq!(window(&item, 30).qualified_count, 2);
    assert_eq!(item.status, "active");
    assert!(DemandProjector::thresholds_met(
        window(&item, 7),
        &harness.settings
    ));
}

#[test]
fn unconfirmed_active_demotes_when_the_threshold_drops() {
    let mut harness = Harness::new();
    for (index, days) in [60_i64, 55, 50, 45, 40].into_iter().enumerate() {
        harness.record_days(days, Some(&format!("s{}", index % 3)));
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let earlier = now() - chrono::TimeDelta::days(30);
    let item = harness.refresh(&entry.entry_id, earlier);
    assert_eq!(item.status, "active");
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 2);

    let item = harness.refresh(&entry.entry_id, now());
    assert_eq!(item.status, "candidate");
    assert!(item.emerging);
    assert_eq!(window(&item, 30).qualified_count, 0);
    assert_eq!(window(&item, 90).qualified_count, 5);
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 3);
    assert_eq!(
        harness
            .revisions(&entry.entry_id)
            .iter()
            .map(|row| row.change_reason.as_str())
            .collect::<Vec<_>>(),
        vec!["create", "promotion", "demote"]
    );
}

// ---------------------------------------------------------------------------
// Confirmation, archive and pin priority
// ---------------------------------------------------------------------------

#[test]
fn valid_confirmation_keeps_active_and_reports_a_confirmed_assertion() {
    let mut harness = Harness::new();
    for (index, days) in [60_i64, 55, 50, 45, 40].into_iter().enumerate() {
        harness.record_days(days, Some(&format!("s{}", index % 3)));
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let earlier = now() - chrono::TimeDelta::days(30);
    harness.refresh(&entry.entry_id, earlier);
    let confirmed = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Confirm, 2, earlier)
        .expect("confirm");
    assert_eq!(confirmed.status, MemoryStatus::Active);
    assert_eq!(confirmed.current_revision, 3);
    assert_eq!(confirmed.confirmed_revision, Some(3));
    assert_eq!(
        confirmed.confirmed_content_hash.as_deref(),
        Some(confirmed.content_hash.as_str())
    );
    assert_eq!(confirmed.confirmed_evidence_epoch, Some(0));
    assert!(confirmed.confirmation_is_valid());

    let item = harness.refresh(&entry.entry_id, now());
    assert_eq!(item.status, "active");
    assert!(item.confirmed_assertion);
    assert!(item.user_confirmed);
    assert_eq!(item.activity_state, "confirmed_assertion");
    assert_eq!(window(&item, 30).qualified_count, 0);
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 3);

    // A confirmed entry with no activity for 90 days stays active and is
    // reported as stale instead of being archived.
    let later = now() + chrono::TimeDelta::days(200);
    let item = harness.refresh(&entry.entry_id, later);
    assert_eq!(item.status, "active");
    assert_eq!(item.activity_state, "stale");
    assert_eq!(window(&item, 90).qualified_count, 0);
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 3);
}

#[test]
fn evidence_epoch_change_invalidates_the_confirmation() {
    let mut harness = Harness::new();
    for (index, days) in [60_i64, 55, 50, 45, 40].into_iter().enumerate() {
        harness.record_days(days, Some(&format!("s{}", index % 3)));
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let earlier = now() - chrono::TimeDelta::days(30);
    harness.refresh(&entry.entry_id, earlier);
    harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Confirm, 2, earlier)
        .expect("confirm");
    assert!(harness.entry(&entry.entry_id).confirmation_is_valid());

    // Evidence/source changes bump the epoch; the old confirmation must not
    // pretend to still bind the current semantics.
    harness.write(|tx| {
        tx.execute(
            "UPDATE memory_entries SET evidence_epoch = evidence_epoch + 1 WHERE id = ?1",
            [&entry.entry_id],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let stale = harness.entry(&entry.entry_id);
    assert!(!stale.confirmation_is_valid());
    assert!(stale.user_confirmed_at.is_some());

    let item = harness.refresh(&entry.entry_id, now());
    assert!(!item.confirmed_assertion);
    // A status transition with an invalid confirmation clears the stale
    // confirmation fields instead of silently carrying them forward.
    assert!(!item.user_confirmed);
    assert_eq!(item.status, "candidate");
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 4);
    assert_eq!(
        harness
            .revisions(&entry.entry_id)
            .iter()
            .map(|row| row.change_reason.as_str())
            .collect::<Vec<_>>(),
        vec!["create", "promotion", "confirm", "demote"]
    );
}

#[test]
fn revision_change_invalidates_the_confirmation() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    harness.refresh(&entry.entry_id, now());
    harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Confirm, 2, now())
        .expect("confirm");
    harness.write(|tx| {
        tx.execute(
            "UPDATE memory_entries SET current_revision = current_revision + 1 WHERE id = ?1",
            [&entry.entry_id],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let stale = harness.entry(&entry.entry_id);
    assert!(!stale.confirmation_is_valid());
    assert_eq!(stale.confirmed_revision, Some(3));
    assert_eq!(stale.current_revision, 4);
}

#[test]
fn ninety_days_without_activity_archives_an_unpinned_demand() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    assert_eq!(harness.refresh(&entry.entry_id, now()).status, "active");

    let later = now() + chrono::TimeDelta::days(200);
    let item = harness.refresh(&entry.entry_id, later);
    assert_eq!(item.status, "archived");
    assert_eq!(item.activity_state, "archived");
    for days in [7_u32, 30, 90] {
        assert_eq!(window(&item, days).qualified_count, 0);
    }
    assert_eq!(
        harness.entry(&entry.entry_id).status,
        MemoryStatus::Archived
    );
    let revisions = harness.revisions(&entry.entry_id);
    assert_eq!(
        revisions.last().map(|row| row.change_reason.as_str()),
        Some("archive")
    );
    assert_eq!(revisions.len(), 3);
}

#[test]
fn pinned_demand_is_not_archived_but_marked_stale() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    harness.refresh(&entry.entry_id, now());
    let pinned = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Pin, 2, now())
        .expect("pin");
    assert!(pinned.pinned);
    assert_eq!(pinned.current_revision, 3);

    let later = now() + chrono::TimeDelta::days(200);
    let item = harness.refresh(&entry.entry_id, later);
    assert_eq!(item.status, "active");
    assert_eq!(item.activity_state, "stale");
    assert!(item.pinned);
    assert_eq!(window(&item, 90).qualified_count, 0);
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 3);

    // Pin never promotes a below-threshold candidate on its own.
    harness.record_at(
        &weak_filters(),
        "search",
        Some("weak"),
        now() - chrono::TimeDelta::days(2),
        now() - chrono::TimeDelta::days(2),
    );
    let weak = harness
        .ensure(&weak_filters(), "retrieve", now())
        .expect("weak entry");
    harness
        .feedback(&weak.entry_id, MemoryFeedbackAction::Pin, 1, now())
        .expect("pin weak");
    let item = harness.refresh(&weak.entry_id, now());
    assert_eq!(item.status, "candidate");
    assert!(item.pinned);
    assert!(item.emerging);
}

#[test]
fn archived_demand_with_new_event_returns_to_candidate_first() {
    let mut harness = Harness::with_settings(relaxed_settings());
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    assert_eq!(harness.refresh(&entry.entry_id, now()).status, "active");
    let later = now() + chrono::TimeDelta::days(200);
    assert_eq!(harness.refresh(&entry.entry_id, later).status, "archived");

    harness.record_at(
        &contract_filters(),
        "search",
        Some("s1"),
        later + chrono::TimeDelta::hours(1),
        later + chrono::TimeDelta::hours(1),
    );
    let item = harness.refresh(&entry.entry_id, later + chrono::TimeDelta::hours(2));
    assert_eq!(item.status, "candidate");
    assert_eq!(item.activity_state, "candidate");
    // The relaxed threshold is already met by the single new event, so the
    // candidate is not "emerging"; it still needs the next evaluation to be
    // promoted instead of jumping straight back to active.
    assert!(!item.emerging);
    let revisions = harness.revisions(&entry.entry_id);
    assert_eq!(
        revisions.last().map(|row| row.change_reason.as_str()),
        Some("revive")
    );

    let item = harness.refresh(&entry.entry_id, later + chrono::TimeDelta::hours(2));
    assert_eq!(item.status, "active");
    assert_eq!(
        harness
            .revisions(&entry.entry_id)
            .last()
            .map(|row| row.change_reason.as_str()),
        Some("promotion")
    );
}

#[test]
fn manual_archive_is_not_revived_by_older_evidence() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    harness.refresh(&entry.entry_id, now());
    harness.write(|tx| {
        tx.execute(
            "UPDATE memory_entries SET status = 'archived', \
             current_revision = current_revision + 1, updated_at = ?2 WHERE id = ?1",
            params![&entry.entry_id, ts_to_micros(now())],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let archived_revision = harness.entry(&entry.entry_id).current_revision;

    // The recent evidence predates the archive, so a rebuild keeps the user's
    // manual archive instead of reviving the demand.
    let item = harness.refresh(&entry.entry_id, now() + chrono::TimeDelta::minutes(5));
    assert_eq!(item.status, "archived");
    assert_eq!(item.activity_state, "archived");
    assert_eq!(window(&item, 90).qualified_count, 5);
    assert_eq!(
        harness.entry(&entry.entry_id).current_revision,
        archived_revision
    );
}

#[test]
fn rejected_demand_is_not_revived_by_new_events() {
    let mut harness = Harness::new();
    harness.record_at(
        &contract_filters(),
        "search",
        Some("s1"),
        now() - chrono::TimeDelta::days(5),
        now() - chrono::TimeDelta::days(5),
    );
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let rejected = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Reject, 1, now())
        .expect("reject");
    assert_eq!(rejected.status, MemoryStatus::Rejected);
    assert_eq!(rejected.current_revision, 2);
    assert!(rejected.user_confirmed_at.is_none());
    let rejected_revision = rejected.current_revision;

    harness.record_at(
        &contract_filters(),
        "search",
        Some("s1"),
        now() - chrono::TimeDelta::days(4),
        now() - chrono::TimeDelta::days(4),
    );
    harness.record_at(
        &contract_filters(),
        "search",
        Some("s2"),
        now() - chrono::TimeDelta::days(3),
        now() - chrono::TimeDelta::days(3),
    );
    let item = harness.refresh(&entry.entry_id, now());
    assert_eq!(item.status, "rejected");
    assert_eq!(item.activity_state, "rejected");
    assert_eq!(
        harness.entry(&entry.entry_id).current_revision,
        rejected_revision
    );
    assert_eq!(window(&item, 30).qualified_count, 3);
    assert!(harness
        .audit_operations()
        .contains(&"entry_reject".to_owned()));

    // A rejected identity is reused, never duplicated.
    let again = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("existing rejected entry");
    assert_eq!(again.entry_id, entry.entry_id);
    assert_eq!(again.status, MemoryStatus::Rejected);
}

// ---------------------------------------------------------------------------
// Suppression / forget priority
// ---------------------------------------------------------------------------

#[test]
fn suppression_outranks_threshold_pin_and_archive() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    harness.refresh(&entry.entry_id, now());
    harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Pin, 2, now())
        .expect("pin");
    harness.insert_suppression(&contract_filters(), "retrieve");

    let later = now() + chrono::TimeDelta::days(200);
    let item = harness.refresh(&entry.entry_id, later);
    assert_eq!(item.status, "active");
    assert_eq!(item.activity_state, "suppressed");
    assert_eq!(harness.entry(&entry.entry_id).current_revision, 3);

    let confirm_error = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Confirm, 3, later)
        .expect_err("confirm on a suppressed identity must fail closed");
    assert_eq!(confirm_error.code(), ErrorCode::MemorySuppressed);
    let pin_error = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Pin, 3, later)
        .expect_err("pin on a suppressed identity must fail closed");
    assert_eq!(pin_error.code(), ErrorCode::MemorySuppressed);
}

#[test]
fn forgotten_identity_is_never_recreated_by_rebuild() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    harness.refresh(&entry.entry_id, now());
    harness.insert_suppression(&contract_filters(), "retrieve");

    // `memory_forget` writes the suppression, then deletes the entry/revisions/
    // demands (cascades) but never the authoritative event history.
    harness.delete_entry(&entry.entry_id);
    assert_eq!(harness.count("memory_entries"), 0);
    assert_eq!(harness.count("memory_demands"), 0);
    assert!(harness
        .ensure(&contract_filters(), "retrieve", now())
        .is_none());

    let report = harness.write(|tx| harness.projector.rebuild(tx, &harness.settings, now()));
    assert_eq!(report.created, 0);
    assert_eq!(report.refreshed, 0);
    assert_eq!(harness.count("memory_entries"), 0);

    let listing = harness.list(&DemandListQuery::default(), now());
    assert_eq!(listing.count, 0);

    // A different, non-suppressed identity is unaffected.
    harness.record_at(
        &invoice_filters(),
        "search",
        Some("s1"),
        now() - chrono::TimeDelta::days(1),
        now() - chrono::TimeDelta::days(1),
    );
    assert!(harness
        .ensure(&invoice_filters(), "retrieve", now())
        .is_some());
}

// ---------------------------------------------------------------------------
// Revision separation
// ---------------------------------------------------------------------------

#[test]
fn statistics_refresh_never_creates_a_semantic_revision() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let first = harness.refresh(&entry.entry_id, now());
    let baseline = harness.entry(&entry.entry_id);
    assert_eq!(baseline.current_revision, 2);

    let second = harness.refresh(&entry.entry_id, now() + chrono::TimeDelta::minutes(5));
    let after = harness.entry(&entry.entry_id);
    assert_eq!(after.current_revision, baseline.current_revision);
    assert_eq!(after.updated_at, baseline.updated_at);
    assert_eq!(second.revision, first.revision);
    assert_eq!(harness.revisions(&entry.entry_id).len(), 2);
    assert_eq!(
        harness.demand_updated_at(&entry.entry_id, 30),
        now() + chrono::TimeDelta::minutes(5)
    );
}

#[test]
fn feedback_transitions_write_complete_revisions_and_audit() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    harness.refresh(&entry.entry_id, now());

    let confirmed = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Confirm, 2, now())
        .expect("confirm");
    assert_eq!(confirmed.current_revision, 3);
    let pinned = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Pin, 3, now())
        .expect("pin");
    assert_eq!(pinned.current_revision, 4);
    assert!(pinned.confirmation_is_valid());
    assert_eq!(pinned.confirmed_revision, Some(4));
    let unpinned = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Unpin, 4, now())
        .expect("unpin");
    assert!(!unpinned.pinned);
    assert_eq!(unpinned.current_revision, 5);
    assert!(unpinned.confirmation_is_valid());
    assert_eq!(unpinned.confirmed_revision, Some(5));
    let rejected = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Reject, 5, now())
        .expect("reject");
    assert_eq!(rejected.current_revision, 6);
    assert_eq!(rejected.status, MemoryStatus::Rejected);
    assert!(rejected.user_confirmed_at.is_none());
    assert!(rejected.confirmed_revision.is_none());

    let revisions = harness.revisions(&entry.entry_id);
    assert_eq!(revisions.len(), 6);
    assert_eq!(
        revisions
            .iter()
            .map(|row| row.change_reason.as_str())
            .collect::<Vec<_>>(),
        vec!["create", "promotion", "confirm", "pin", "unpin", "reject"]
    );
    assert_eq!(
        revisions
            .iter()
            .map(|row| row.status.as_str())
            .collect::<Vec<_>>(),
        vec![
            "candidate",
            "active",
            "active",
            "active",
            "active",
            "rejected"
        ]
    );
    assert_eq!(
        revisions.iter().map(|row| row.pinned).collect::<Vec<_>>(),
        vec![false, false, false, true, false, false]
    );
    assert_eq!(revisions[3].confirmed_revision, Some(4));
    assert_eq!(revisions[4].confirmed_revision, Some(5));
    assert_eq!(revisions[5].confirmed_revision, None);
    assert_eq!(revisions[5].user_confirmed_at, None);
    assert_eq!(
        revisions[4].confirmed_content_hash.as_deref(),
        Some(revisions[4].content_hash.as_str())
    );
    assert_eq!(revisions[4].confirmed_evidence_epoch, Some(0));
    for row in &revisions {
        assert!(!row.title.is_empty());
        assert!(!row.content.is_empty());
        assert_eq!(row.content_hash.len(), 64);
        assert!(row.subject_json.starts_with('['));
        assert_ne!(row.revision, 0);
    }

    let operations = harness.audit_operations();
    for operation in ["entry_confirm", "entry_pin", "entry_unpin", "entry_reject"] {
        assert!(
            operations.contains(&operation.to_owned()),
            "missing audit operation {operation}"
        );
    }

    let confirm_on_rejected = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Confirm, 6, now())
        .expect_err("a rejected entry cannot be confirmed");
    assert_eq!(confirm_on_rejected.code(), ErrorCode::MemoryInvalidQuery);
    let stale = harness
        .feedback(&entry.entry_id, MemoryFeedbackAction::Pin, 1, now())
        .expect_err("stale expected_revision must conflict");
    assert_eq!(stale.code(), ErrorCode::MemoryRevisionConflict);
    assert_eq!(
        harness
            .get(&entry.entry_id, &[30], now())
            .expect("get rejected entry")
            .activity_state,
        "rejected"
    );
}

// ---------------------------------------------------------------------------
// Evidence shape: folded bursts, open actions and session-less events
// ---------------------------------------------------------------------------

#[test]
fn raw_counts_include_folded_duplicates_but_not_open_actions() {
    let mut harness = Harness::new();
    harness.record_with_query(
        now() - chrono::TimeDelta::seconds(5),
        Some("s1"),
        "contract renewals",
    );
    let duplicate = harness
        .record_with_query(
            now() - chrono::TimeDelta::seconds(1),
            Some("s1"),
            "contract renewals",
        )
        .expect("duplicate event");
    assert!(!duplicate.is_counted);
    let opened = harness
        .record_at(
            &contract_filters(),
            "open",
            Some("s1"),
            now() - chrono::TimeDelta::seconds(1),
            now() - chrono::TimeDelta::seconds(1),
        )
        .expect("open event");
    assert!(!opened.promotion_eligible);

    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, now());
    let thirty = window(&item, 30);
    assert_eq!(thirty.raw_event_count, 2);
    assert_eq!(thirty.qualified_count, 1);
    assert_eq!(thirty.active_days, 1);
    assert_eq!(thirty.distinct_sessions, 1);
    assert!(!item.content.contains("contract renewals"));
    let encoded = serde_json::to_string(&item).expect("serialise DTO");
    assert!(!encoded.contains("contract renewals"));
}

#[test]
fn session_less_events_never_contribute_distinct_sessions() {
    let mut harness = Harness::new();
    for days in [10_i64, 8, 6, 4, 1] {
        let occurred = now() - chrono::TimeDelta::days(days);
        harness.record_at(&contract_filters(), "search", None, occurred, occurred);
    }
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, now());
    let thirty = window(&item, 30);
    assert_eq!(thirty.qualified_count, 5);
    assert_eq!(thirty.active_days, 5);
    assert_eq!(thirty.distinct_sessions, 0);
    assert_eq!(item.status, "candidate");
    assert!(item.emerging);
}

// ---------------------------------------------------------------------------
// Apply / rebuild / checkpoints
// ---------------------------------------------------------------------------

#[test]
fn apply_pending_events_is_idempotent_and_rolls_back_with_the_transaction() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let report = harness.write(|tx| {
        harness
            .projector
            .apply_pending_events(tx, &harness.settings, now(), 100)
    });
    assert_eq!(report.scanned, 5);
    assert_eq!(report.applied, 5);
    assert_eq!(report.refreshed, 1);
    assert_eq!(report.failed, 0);
    assert_eq!(report.checkpoint, 5);
    assert_eq!(harness.pending_event_count(), 0);
    let entry_id = report.entry_ids[0].clone();
    let item = harness
        .get(&entry_id, &[7, 30, 90], now())
        .expect("applied demand");
    assert_eq!(item.status, "active");
    assert_eq!(window(&item, 30).qualified_count, 5);
    assert_eq!(harness.revisions(&entry_id).len(), 2);

    let replay = harness.write(|tx| {
        harness
            .projector
            .apply_pending_events(tx, &harness.settings, now(), 100)
    });
    assert_eq!(replay.scanned, 0);
    assert_eq!(replay.applied, 0);
    assert_eq!(replay.checkpoint, 5);
    assert_eq!(
        harness
            .get(&entry_id, &[30], now())
            .expect("replayed demand")
            .windows[0]
            .qualified_count,
        5
    );

    // A new event inside a rolled-back transaction must be applied exactly once
    // by the next successful pass.
    let occurred = now() - chrono::TimeDelta::hours(1);
    harness.record_at(
        &contract_filters(),
        "search",
        Some("s4"),
        occurred,
        occurred,
    );
    let before = snapshot(&harness);
    let rollback = harness
        .db()
        .write(|tx| {
            harness
                .projector
                .apply_pending_events(tx, &harness.settings, now(), 100)?;
            Err::<(), _>(IwError::internal("forced rollback"))
        })
        .expect_err("the forced rollback must surface");
    assert_eq!(rollback.code(), ErrorCode::InternalError);
    assert_eq!(snapshot(&harness), before);
    assert_eq!(harness.pending_event_count(), 1);
    assert_eq!(harness.demands_checkpoint(), 5);

    let applied = harness.write(|tx| {
        harness
            .projector
            .apply_pending_events(tx, &harness.settings, now(), 100)
    });
    assert_eq!(applied.scanned, 1);
    assert_eq!(applied.applied, 1);
    assert_eq!(applied.failed, 0);
    assert_eq!(harness.pending_event_count(), 0);
    let item = harness
        .get(&entry_id, &[30], now())
        .expect("updated demand");
    assert_eq!(window(&item, 30).qualified_count, 6);
    // Already above the threshold: a counter refresh never adds a revision.
    assert_eq!(harness.revisions(&entry_id).len(), 2);
}

#[test]
fn apply_event_handles_a_single_event_idempotently() {
    let mut harness = Harness::new();
    let occurred = now() - chrono::TimeDelta::days(2);
    let event = harness
        .record_at(
            &contract_filters(),
            "search",
            Some("s1"),
            occurred,
            occurred,
        )
        .expect("event");
    let item = harness
        .write(|tx| {
            harness
                .projector
                .apply_event(tx, &event.event_id, &harness.settings, now())
        })
        .expect("eligible event");
    assert_eq!(item.status, "candidate");
    assert_eq!(window(&item, 30).qualified_count, 1);
    let again = harness
        .write(|tx| {
            harness
                .projector
                .apply_event(tx, &event.event_id, &harness.settings, now())
        })
        .expect("eligible replay");
    assert_eq!(window(&again, 30).qualified_count, 1);

    let open = harness
        .record_at(
            &contract_filters(),
            "open",
            Some("s1"),
            now() - chrono::TimeDelta::days(1),
            now() - chrono::TimeDelta::days(1),
        )
        .expect("open event");
    assert!(harness
        .write(|tx| {
            harness
                .projector
                .apply_event(tx, &open.event_id, &harness.settings, now())
        })
        .is_none());
    let missing = harness
        .db()
        .write(|tx| {
            harness.projector.apply_event(
                tx,
                "00000000-0000-4000-8000-000000000000",
                &harness.settings,
                now(),
            )
        })
        .expect_err("a missing event fails closed");
    assert_eq!(missing.code(), ErrorCode::MemoryNotFound);
}

#[test]
fn missing_events_fail_closed_in_the_outbox_pass() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let event_ids = harness.event_ids();
    let missing = event_ids.last().cloned().expect("event id");
    harness.write(|tx| {
        tx.execute("DELETE FROM memory_events WHERE id = ?1", [&missing])
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    let report = harness.write(|tx| {
        harness
            .projector
            .apply_pending_events(tx, &harness.settings, now(), 100)
    });
    assert_eq!(report.applied, 4);
    assert_eq!(report.failed, 1);
    assert_eq!(report.failures[0].code, "memory_not_found");
    assert_eq!(harness.pending_event_count(), 0);
    let entry_id = report.entry_ids[0].clone();
    let item = harness
        .get(&entry_id, &[30], now())
        .expect("applied demand");
    assert_eq!(window(&item, 30).qualified_count, 4);
    assert_eq!(item.status, "candidate");
}

#[test]
fn secret_unknown_policy_and_corrupt_events_are_excluded() {
    let mut harness = Harness::new();
    let mut event_ids = Vec::new();
    for days in [4_i64, 3, 2, 1] {
        let occurred = now() - chrono::TimeDelta::days(days);
        let event = harness
            .record_at(
                &contract_filters(),
                "search",
                Some(&format!("s{days}")),
                occurred,
                occurred,
            )
            .expect("event");
        event_ids.push(event.event_id);
    }
    // Simulate a damaged database: a CHECK-constraint bypass forces values the
    // projector must filter before aggregation.
    harness.exec_unchecked(
        "UPDATE memory_events SET security_level = ?1 WHERE id = ?2",
        &["secret", event_ids[0].as_str()],
    );
    harness.exec_unchecked(
        "UPDATE memory_events SET cloud_policy = ?1 WHERE id = ?2",
        &["mystery", event_ids[1].as_str()],
    );
    harness.exec_unchecked(
        "UPDATE memory_events SET subject_json = ?1 WHERE id = ?2",
        &["not-json", event_ids[2].as_str()],
    );

    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let item = harness.refresh(&entry.entry_id, now());
    let thirty = window(&item, 30);
    assert_eq!(thirty.raw_event_count, 1);
    assert_eq!(thirty.qualified_count, 1);
    assert_eq!(thirty.distinct_sessions, 1);
    assert_eq!(item.status, "candidate");
}

#[test]
fn refresh_all_updates_every_existing_demand_entry() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let strong = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("strong entry");
    harness.record_at(
        &invoice_filters(),
        "search",
        Some("weak"),
        now() - chrono::TimeDelta::days(2),
        now() - chrono::TimeDelta::days(2),
    );
    let weak_entry = harness
        .ensure(&invoice_filters(), "retrieve", now())
        .expect("weak entry");

    let report = harness.write(|tx| {
        harness
            .projector
            .refresh_all(tx, &harness.settings, now(), 100)
    });
    assert_eq!(report.refreshed, 2);
    assert_eq!(report.failed, 0);
    assert!(report.entry_ids.contains(&strong.entry_id));
    assert!(report.entry_ids.contains(&weak_entry.entry_id));
    assert_eq!(report.checkpoint, harness.demands_checkpoint());
    assert_eq!(harness.count("memory_demands"), 6);
    assert_eq!(harness.entry(&strong.entry_id).status, MemoryStatus::Active);
    assert_eq!(
        harness.entry(&weak_entry.entry_id).status,
        MemoryStatus::Candidate
    );
    let invalid_limit = harness
        .db()
        .write(|tx| {
            harness
                .projector
                .refresh_all(tx, &harness.settings, now(), 0)
        })
        .expect_err("limit 0 is invalid");
    assert_eq!(invalid_limit.code(), ErrorCode::ValidationError);
}

#[test]
fn rebuild_recreates_the_projection_from_retained_events() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let report = harness.write(|tx| harness.projector.rebuild(tx, &harness.settings, now()));
    assert_eq!(report.failed, 0);
    assert_eq!(report.created, 1);
    assert_eq!(report.refreshed, 1);
    let entry_id = report.entry_ids[0].clone();
    assert_eq!(report.checkpoint, harness.outbox_head());
    assert_eq!(harness.demands_checkpoint(), harness.outbox_head());
    let entry = harness.entry(&entry_id);
    assert_eq!(entry.status, MemoryStatus::Active);
    assert_eq!(entry.current_revision, 2);
    assert_eq!(harness.stored_demand_rows(&entry_id).len(), 3);

    // Losing the rolling rows must not lose the projection: a rebuild replays
    // the retained events and produces the same counters without new revisions.
    harness.write(|tx| {
        tx.execute("DELETE FROM memory_demands", [])
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });
    assert_eq!(harness.count("memory_demands"), 0);
    let rebuilt = harness.write(|tx| harness.projector.rebuild(tx, &harness.settings, now()));
    assert_eq!(rebuilt.created, 0);
    assert_eq!(rebuilt.refreshed, 1);
    assert_eq!(harness.stored_demand_rows(&entry_id).len(), 3);
    assert_eq!(harness.entry(&entry_id).current_revision, 2);
    assert_eq!(harness.revisions(&entry_id).len(), 2);
    let item = harness
        .get(&entry_id, &[7, 30, 90], now())
        .expect("rebuilt demand");
    assert_eq!(window(&item, 30).qualified_count, 5);
    assert!(window(&item, 30).computed);
}

#[test]
fn rebuild_preserves_pin_reject_confirmation_and_manual_archive() {
    let mut harness = Harness::new();

    let record_five = |harness: &mut Harness, filters: &[Map<String, Value>]| {
        for (index, days) in [20_i64, 15, 10, 5, 1].into_iter().enumerate() {
            harness.record_at(
                filters,
                "search",
                Some(&format!("session-{index}")),
                now() - chrono::TimeDelta::days(days),
                now() - chrono::TimeDelta::days(days),
            );
        }
    };

    record_five(&mut harness, &contract_filters());
    let pinned_entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("pinned entry");
    harness.refresh(&pinned_entry.entry_id, now());
    harness
        .feedback(&pinned_entry.entry_id, MemoryFeedbackAction::Pin, 2, now())
        .expect("pin");

    record_five(&mut harness, &invoice_filters());
    let confirmed_entry = harness
        .ensure(&invoice_filters(), "retrieve", now())
        .expect("confirmed entry");
    harness.refresh(&confirmed_entry.entry_id, now());
    harness
        .feedback(
            &confirmed_entry.entry_id,
            MemoryFeedbackAction::Confirm,
            2,
            now(),
        )
        .expect("confirm");

    harness.record_at(
        &weak_filters(),
        "search",
        Some("weak"),
        now() - chrono::TimeDelta::days(2),
        now() - chrono::TimeDelta::days(2),
    );
    let rejected_entry = harness
        .ensure(&weak_filters(), "retrieve", now())
        .expect("rejected entry");
    harness
        .feedback(
            &rejected_entry.entry_id,
            MemoryFeedbackAction::Reject,
            1,
            now(),
        )
        .expect("reject");

    record_five(&mut harness, &pinned_filters());
    let archived_entry = harness
        .ensure(&pinned_filters(), "retrieve", now())
        .expect("archived entry");
    harness.refresh(&archived_entry.entry_id, now());
    harness.write(|tx| {
        tx.execute(
            "UPDATE memory_entries SET status = 'archived', \
             current_revision = current_revision + 1, updated_at = ?2 WHERE id = ?1",
            params![&archived_entry.entry_id, ts_to_micros(now())],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    });

    let before = [
        harness.entry(&pinned_entry.entry_id).current_revision,
        harness.entry(&confirmed_entry.entry_id).current_revision,
        harness.entry(&rejected_entry.entry_id).current_revision,
        harness.entry(&archived_entry.entry_id).current_revision,
    ];
    let later = now() + chrono::TimeDelta::minutes(5);
    harness.write(|tx| harness.projector.rebuild(tx, &harness.settings, later));

    let pinned = harness.entry(&pinned_entry.entry_id);
    assert_eq!(pinned.status, MemoryStatus::Active);
    assert!(pinned.pinned);
    assert_eq!(pinned.current_revision, before[0]);

    let confirmed = harness.entry(&confirmed_entry.entry_id);
    assert_eq!(confirmed.status, MemoryStatus::Active);
    assert!(confirmed.confirmation_is_valid());
    assert_eq!(confirmed.current_revision, before[1]);

    let rejected = harness.entry(&rejected_entry.entry_id);
    assert_eq!(rejected.status, MemoryStatus::Rejected);
    assert_eq!(rejected.current_revision, before[2]);

    let archived = harness.entry(&archived_entry.entry_id);
    assert_eq!(archived.status, MemoryStatus::Archived);
    assert_eq!(archived.current_revision, before[3]);

    let listed = harness.list(&DemandListQuery::default(), later);
    assert_eq!(listed.count, 4);
}

// ---------------------------------------------------------------------------
// Listing, placeholders and input validation
// ---------------------------------------------------------------------------

#[test]
fn list_demands_orders_by_pin_then_qualified_then_decay() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let strong = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("strong entry");
    harness.refresh(&strong.entry_id, now());

    for days in [2_i64, 1] {
        harness.record_at(
            &invoice_filters(),
            "search",
            Some("weak"),
            now() - chrono::TimeDelta::days(days),
            now() - chrono::TimeDelta::days(days),
        );
    }
    let weak = harness
        .ensure(&invoice_filters(), "retrieve", now())
        .expect("weak entry");
    harness.refresh(&weak.entry_id, now());

    harness.record_at(
        &pinned_filters(),
        "search",
        Some("pinned"),
        now() - chrono::TimeDelta::days(1),
        now() - chrono::TimeDelta::days(1),
    );
    let pinned_entry = harness
        .ensure(&pinned_filters(), "retrieve", now())
        .expect("pinned entry");
    harness.refresh(&pinned_entry.entry_id, now());
    harness
        .feedback(&pinned_entry.entry_id, MemoryFeedbackAction::Pin, 1, now())
        .expect("pin");

    let mut tie_entries = Vec::new();
    for (name, days) in [("older", 10_i64), ("newer", 1)] {
        let filters = vec![filter("tag", name)];
        harness.record_at(
            &filters,
            "search",
            Some("tie"),
            now() - chrono::TimeDelta::days(days),
            now() - chrono::TimeDelta::days(days),
        );
        let entry = harness
            .ensure(&filters, "retrieve", now())
            .expect("tie entry");
        harness.refresh(&entry.entry_id, now());
        tie_entries.push(entry.entry_id);
    }

    let listing = harness.list(&DemandListQuery::default(), now());
    assert_eq!(listing.count, 5);
    assert_eq!(listing.windows, vec![7, 30, 90]);
    assert_eq!(listing.backfill_status, "none");
    assert_eq!(listing.algorithm_version, DEMAND_ALGORITHM_VERSION);
    assert_eq!(listing.settings_hash, harness.settings.settings_hash());
    assert_eq!(
        listing.observation_started_at,
        Some(now() - chrono::TimeDelta::days(20))
    );
    let order: Vec<&str> = listing
        .demands
        .iter()
        .map(|item| item.entry_id.as_str())
        .collect();
    assert_eq!(order[0], pinned_entry.entry_id);
    assert_eq!(order[1], strong.entry_id);
    assert_eq!(order[2], weak.entry_id);
    let newer_index = order
        .iter()
        .position(|value| *value == tie_entries[1])
        .expect("newer tie entry");
    let older_index = order
        .iter()
        .position(|value| *value == tie_entries[0])
        .expect("older tie entry");
    assert!(
        newer_index < older_index,
        "equal counts fall back to the decayed score"
    );

    let limited = harness.list(
        &DemandListQuery {
            limit: 1,
            ..DemandListQuery::default()
        },
        now(),
    );
    assert_eq!(limited.count, 1);
    assert_eq!(limited.demands[0].entry_id, pinned_entry.entry_id);
    let active_only = harness.list(
        &DemandListQuery {
            status: Some("active".to_owned()),
            ..DemandListQuery::default()
        },
        now(),
    );
    assert_eq!(active_only.count, 1);
    assert_eq!(active_only.demands[0].entry_id, strong.entry_id);
    let subset = harness.list(
        &DemandListQuery {
            windows: vec![30],
            ..DemandListQuery::default()
        },
        now(),
    );
    assert_eq!(subset.demands[0].windows.len(), 1);
    assert_eq!(subset.demands[0].windows[0].window_days, 30);

    let limit_zero = harness
        .db()
        .read(|conn| {
            harness.projector.list_demands(
                conn,
                &harness.settings,
                &DemandListQuery {
                    limit: 0,
                    ..DemandListQuery::default()
                },
                now(),
            )
        })
        .expect_err("limit 0 must fail");
    assert_eq!(limit_zero.code(), ErrorCode::ValidationError);
    let limit_large = harness
        .db()
        .read(|conn| {
            harness.projector.list_demands(
                conn,
                &harness.settings,
                &DemandListQuery {
                    limit: 201,
                    ..DemandListQuery::default()
                },
                now(),
            )
        })
        .expect_err("limit 201 must fail");
    assert_eq!(limit_large.code(), ErrorCode::ValidationError);
    let bad_window = harness
        .db()
        .read(|conn| {
            harness.projector.list_demands(
                conn,
                &harness.settings,
                &DemandListQuery {
                    windows: vec![14],
                    ..DemandListQuery::default()
                },
                now(),
            )
        })
        .expect_err("window 14 must fail");
    assert_eq!(bad_window.code(), ErrorCode::ValidationError);
    let bad_status = harness
        .db()
        .read(|conn| {
            harness.projector.list_demands(
                conn,
                &harness.settings,
                &DemandListQuery {
                    status: Some("unknown".to_owned()),
                    ..DemandListQuery::default()
                },
                now(),
            )
        })
        .expect_err("unknown status must fail");
    assert_eq!(bad_status.code(), ErrorCode::ValidationError);

    let one_window = harness
        .get(&strong.entry_id, &[30], now())
        .expect("one window");
    assert_eq!(one_window.windows.len(), 1);
    assert_eq!(one_window.windows[0].window_days, 30);
    let missing = harness
        .get(&Uuid::now_v7().to_string(), &[7, 30, 90], now())
        .expect_err("missing entry must fail");
    assert_eq!(missing.code(), ErrorCode::MemoryNotFound);
}

#[test]
fn list_demands_reports_a_never_projected_window_as_partial() {
    let harness = Harness::new();
    let entry = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("demand entry");
    let listing = harness.list(&DemandListQuery::default(), now());
    assert_eq!(listing.count, 1);
    let item = &listing.demands[0];
    assert_eq!(item.entry_id, entry.entry_id);
    assert_eq!(item.status, "candidate");
    assert!(item.emerging);
    for days in [7_u32, 30, 90] {
        let window = window(item, days);
        assert_eq!(window.qualified_count, 0);
        assert_eq!(window.window_coverage, "partial");
        assert!(!window.computed);
    }
    assert_eq!(harness.count("memory_demands"), 0);
    let single = harness
        .get(&entry.entry_id, &[30], now())
        .expect("placeholder get");
    assert_eq!(single.windows.len(), 1);
    assert!(!single.windows[0].computed);
}

#[test]
fn demand_identity_is_unique_and_validated() {
    let harness = Harness::new();
    let first = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("first entry");
    let second = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("repeated entry");
    assert_eq!(first.entry_id, second.entry_id);
    assert_eq!(harness.count("memory_entries"), 1);

    let other_intent = harness
        .ensure(&contract_filters(), "summarize", now())
        .expect("other intent");
    assert_ne!(other_intent.entry_id, first.entry_id);
    let other_subject = harness
        .ensure(&invoice_filters(), "retrieve", now())
        .expect("other subject");
    assert_ne!(other_subject.entry_id, first.entry_id);

    // Non-canonical JSON is accepted only when the hash commits to the
    // canonical filter list, and the stored identity is normalised.
    let encoded = subject_json(&contract_filters()).expect("canonical subject");
    let hash = subject_hash(&contract_filters()).expect("subject hash");
    let identity = DemandIdentity::new(
        "retrieve",
        "category",
        Some("contract"),
        "[ { \"value\" : \"contract\", \"type\" : \"category\" } ]",
        &hash,
    )
    .expect("non-canonical formatting with the canonical hash");
    assert_eq!(identity.subject_json, encoded);
    let inserted = harness
        .write(|tx| harness.projector.ensure_entry(tx, &identity, now()))
        .expect("existing identity");
    assert_eq!(inserted.entry_id, first.entry_id);

    let bad_hash = DemandIdentity::new(
        "retrieve",
        "category",
        Some("contract"),
        &encoded,
        sha256_hex("something else"),
    )
    .expect_err("hash mismatch must fail");
    assert_eq!(bad_hash.code(), ErrorCode::ValidationError);
    assert!(DemandIdentity::new("bogus", "category", None, "[]", sha256_hex("[]")).is_err());
    assert!(DemandIdentity::new("retrieve", "not-a-type", None, "[]", sha256_hex("[]")).is_err());
    assert!(DemandIdentity::new(
        "retrieve",
        "category",
        None,
        "not-json",
        sha256_hex("not-json")
    )
    .is_err());
}

// ---------------------------------------------------------------------------
// Privacy defaults and durability
// ---------------------------------------------------------------------------

#[test]
fn disabled_collection_produces_no_events_or_demands() {
    // Collection is on by default, so this test opts out explicitly.
    let mut harness = Harness::with_settings(MemorySettings {
        demand_collection_enabled: false,
        time_zone: "UTC".to_owned(),
        ..MemorySettings::default()
    });
    assert!(harness.record_days(1, Some("s1")).is_none());
    assert_eq!(harness.count("memory_events"), 0);
    let report = harness.write(|tx| harness.projector.rebuild(tx, &harness.settings, now()));
    assert_eq!(report.created, 0);
    assert_eq!(report.refreshed, 0);
    assert_eq!(harness.count("memory_entries"), 0);
    assert_eq!(harness.list(&DemandListQuery::default(), now()).count, 0);
}

#[test]
fn projection_survives_a_database_reopen() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let report = harness.write(|tx| harness.projector.rebuild(tx, &harness.settings, now()));
    let entry_id = report.entry_ids[0].clone();
    let checkpoint = harness.demands_checkpoint();
    assert_eq!(harness.revisions(&entry_id).len(), 2);

    harness.close_database();
    harness.reopen_database();
    assert_eq!(harness.demands_checkpoint(), checkpoint);
    let item = harness
        .get(&entry_id, &[7, 30, 90], now())
        .expect("persisted demand");
    assert_eq!(item.status, "active");
    assert_eq!(window(&item, 30).qualified_count, 5);
    let refreshed = harness.refresh(&entry_id, now() + chrono::TimeDelta::minutes(5));
    assert_eq!(refreshed.revision, 2);
    assert_eq!(harness.revisions(&entry_id).len(), 2);
    assert_eq!(harness.list(&DemandListQuery::default(), now()).count, 1);
}

#[test]
fn corrupt_stored_entries_fail_closed_without_blocking_other_entries() {
    let mut harness = Harness::new();
    strong_events(&mut harness);
    let strong = harness
        .ensure(&contract_filters(), "retrieve", now())
        .expect("strong entry");
    harness.refresh(&strong.entry_id, now());
    harness.record_at(
        &invoice_filters(),
        "search",
        Some("weak"),
        now() - chrono::TimeDelta::days(2),
        now() - chrono::TimeDelta::days(2),
    );
    let weak = harness
        .ensure(&invoice_filters(), "retrieve", now())
        .expect("weak entry");
    harness.refresh(&weak.entry_id, now());
    harness.exec_unchecked(
        "UPDATE memory_entries SET status = ?1 WHERE id = ?2",
        &["mystery", weak.entry_id.as_str()],
    );

    let report = harness.write(|tx| {
        harness
            .projector
            .refresh_all(tx, &harness.settings, now(), 100)
    });
    assert_eq!(report.failed, 1);
    assert_eq!(report.refreshed, 1);
    assert_eq!(
        report.failures[0].entry_id.as_deref(),
        Some(weak.entry_id.as_str())
    );
    assert_eq!(report.failures[0].code, "validation_error");
    assert_eq!(harness.entry(&strong.entry_id).status, MemoryStatus::Active);
    assert_eq!(harness.revisions(&strong.entry_id).len(), 2);

    let checkpoint = harness.demands_checkpoint();
    let rebuilt = harness.write(|tx| harness.projector.rebuild(tx, &harness.settings, now()));
    assert_eq!(rebuilt.failed, 1);
    assert_eq!(
        rebuilt.failures[0].entry_id.as_deref(),
        Some(weak.entry_id.as_str())
    );
    assert_eq!(rebuilt.checkpoint, checkpoint);
    assert_eq!(harness.entry(&strong.entry_id).status, MemoryStatus::Active);
}
