//! M6 T5 `memory_status` tests: every section on an empty database, outbox and
//! projection lag, job aggregation, snapshot freshness, integrity observations
//! and the absence of content/path leaks.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the real data directory.

use std::sync::Arc;

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use rusqlite::params;
use serde_json::json;

use inflow_domain::enums::JobType;
use inflow_domain::IwError;
use inflow_jobs::queue::JobQueue;
use inflow_memory::events::mark_observation_started;
use inflow_memory::{
    merge_memory_settings, observation_started_at, record_check, resolve_time_zone,
    save_memory_settings, EventRequest, MemoryAudience, MemoryEventService, MemoryGranularity,
    MemoryOutbox, MemorySettings, MemorySnapshotKind, MemoryStatusService, OutboxAppend,
    SnapshotBegin, SnapshotService, JOB_STATUSES, MEMORY_PROJECTIONS, STATUS_SNAPSHOT_LIMIT,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

fn at(seconds: i64) -> DateTime<Utc> {
    now() + TimeDelta::seconds(seconds)
}

fn open(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a fresh database")
}

fn status_row(
    db: &Db,
    settings: &MemorySettings,
    moment: DateTime<Utc>,
) -> inflow_memory::MemoryStatusDto {
    db.read(|conn| MemoryStatusService.status(conn, settings, moment))
        .expect("memory status")
}

fn insert_item(db: &Db, item_id: &str, title: &str) {
    db.write(|tx| {
        tx.execute(
            "INSERT INTO items(id, title, primary_type, security_level, cloud_policy, \
             current_revision, created_at, updated_at) \
             VALUES (?1, ?2, 'note', 'normal', 'local_only', 1, ?3, ?3)",
            params![item_id, title, ts_to_micros(now())],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert item");
}

fn insert_suppression(db: &Db) {
    db.write(|tx| {
        tx.execute(
            "INSERT INTO memory_suppressions(id, signature, key_id, algorithm_version, \
             forgotten_at, created_at) VALUES (?1, ?2, 'key-0001', 'suppression-v1', ?3, ?3)",
            params![
                "1f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e5f",
                "a".repeat(64),
                ts_to_micros(now())
            ],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert suppression");
}

fn insert_demand(db: &Db, entry_id: &str) {
    db.write(|tx| {
        tx.execute(
            "INSERT INTO memory_demands(entry_id, window_days, raw_event_count, \
             qualified_count, active_days, distinct_sessions, previous_qualified_count, \
             delta, decayed_score, half_life_days, window_start, window_end, time_zone, \
             as_of, backfill_status, window_coverage, algorithm_version, event_watermark, \
             settings_hash, updated_at) VALUES (?1, 7, 1, 1, 1, 1, 1, 0, 1.0, 30, ?2, ?3, \
             'UTC', ?3, 'none', 'full', 'demand-v1', 0, 'sha256:test', ?3)",
            params![
                entry_id,
                ts_to_micros(now() - TimeDelta::days(7)),
                ts_to_micros(now())
            ],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert demand");
}

fn create_entry(db: &Db, data_dir: &std::path::Path, title: &str, content: &str) -> String {
    use inflow_memory::{EntryCreate, EntryService, MemoryKind, MemoryStatus};
    let service = EntryService::new(data_dir);
    let mut request = EntryCreate::new(MemoryKind::Note, title, content);
    request.status = MemoryStatus::Active;
    let value = db
        .write(|tx| service.create(tx, &request, now()))
        .expect("create entry");
    value["entry_id"].as_str().expect("entry id").to_owned()
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

#[test]
fn status_reports_every_section_on_an_empty_database() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = MemorySettings::default();
    let status = status_row(&db, &settings, now());
    assert_eq!(status.schema_version, db.schema_version());
    assert_eq!(
        status.settings["settings_hash"],
        json!(settings.settings_hash())
    );
    assert_eq!(status.settings["demand_collection_enabled"], json!(true));
    assert_eq!(status.settings["store_query_text"], json!(false));
    assert_eq!(status.settings["settings_revision"], json!(1));
    assert!(status.collection.enabled);
    assert!(!status.collection.store_query_text);
    assert_eq!(status.collection.observation_started_at, None);
    assert_eq!(status.collection.backfill_status, "none");
    assert_eq!(status.permission_epoch, 0);
    assert_eq!(status.outbox.head_sequence, 0);
    assert!(status.outbox.counts.is_empty());
    assert!(status.outbox.checkpoints.is_empty());
    assert_eq!(status.projections.len(), MEMORY_PROJECTIONS.len());
    for projection in MEMORY_PROJECTIONS {
        let entry = status.projections.get(projection).expect("projection");
        assert_eq!(entry.checkpoint, 0);
        assert_eq!(entry.lag, 0);
    }
    assert!(status.snapshots.latest.is_empty());
    assert_eq!(status.snapshots.ready_count, 0);
    assert_eq!(status.snapshots.stale_count, 0);
    assert_eq!(status.snapshots.failed_count, 0);
    assert_eq!(status.snapshots.building_count, 0);
    assert!(status.jobs.is_empty());
    assert_eq!(status.integrity.items_checked, 0);
    assert_eq!(status.integrity.items_stale, 0);
    assert_eq!(status.integrity.max_age_days, 7);
    assert_eq!(status.audit.total, 0);
    assert_eq!(status.audit.last_at, None);
    assert_eq!(status.audit.last_operation, None);
    assert_eq!(status.counts.get("entries"), Some(&0));
    assert_eq!(status.counts.get("events"), Some(&0));
    assert_eq!(status.counts.get("suppressions"), Some(&0));
    assert_eq!(status.counts.get("demands"), Some(&0));
    assert_eq!(status.algorithm_versions.len(), 8);
    assert_eq!(
        status.algorithm_versions.get("snapshot"),
        Some(&"memory-snapshot-v1".to_owned())
    );
    assert_eq!(status.coverage.state, "full");
    assert!(status.coverage.reasons.is_empty());
    assert!(!status.coverage.stale);
}

#[test]
fn status_tracks_settings_outbox_and_projection_lag() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = MemorySettings::default();
    let updated = merge_memory_settings(
        &settings,
        &json!({"demand_collection_enabled": true, "half_life_days": 14}),
    )
    .expect("merge settings");
    db.write(|tx| {
        save_memory_settings(tx, &updated)?;
        mark_observation_started(tx, now() - TimeDelta::days(1))?;
        MemoryOutbox.ensure_checkpoints(tx, now())?;
        let first = MemoryOutbox.append(
            tx,
            OutboxAppend {
                aggregate_type: "item",
                aggregate_id: "item-1",
                operation: "capture",
                payload: None,
                watermark: None,
            },
            now(),
        )?;
        assert!(first.is_some());
        let second = MemoryOutbox.append(
            tx,
            OutboxAppend {
                aggregate_type: "item",
                aggregate_id: "item-2",
                operation: "capture",
                payload: None,
                watermark: None,
            },
            now(),
        )?;
        let sequence = second.expect("second sequence");
        MemoryOutbox.advance_checkpoint(tx, inflow_memory::PROJECTION_DEMANDS, sequence, now())?;
        Ok(())
    })
    .expect("seed outbox");
    let status = status_row(&db, &updated, now());
    assert_eq!(
        status.settings["settings_hash"],
        json!(updated.settings_hash())
    );
    assert_eq!(status.settings["demand_collection_enabled"], json!(true));
    assert_eq!(status.settings["half_life_days"], json!(14));
    assert!(status.collection.enabled);
    let started = db
        .read(observation_started_at)
        .expect("observation")
        .expect("started");
    assert_eq!(
        status.collection.observation_started_at,
        Some(inflow_memory::format_utc_micros(started))
    );
    assert_eq!(status.outbox.head_sequence, 2);
    assert_eq!(status.outbox.counts.get("pending"), Some(&2));
    assert_eq!(
        status
            .outbox
            .checkpoints
            .get(inflow_memory::PROJECTION_DEMANDS),
        Some(&2)
    );
    let demands = status
        .projections
        .get(inflow_memory::PROJECTION_DEMANDS)
        .expect("demands projection");
    assert_eq!(demands.checkpoint, 2);
    assert_eq!(demands.lag, 0);
    assert_eq!(
        status
            .projections
            .get(inflow_memory::PROJECTION_COMPOSITION)
            .expect("composition")
            .lag,
        2
    );
    assert_eq!(status.coverage.state, "partial");
    assert!(status.coverage.stale);
    assert_eq!(status.coverage.reasons.len(), 1);
    assert_eq!(status.coverage.reasons[0].code, "projection_lag");
    assert_eq!(
        status.coverage.reasons[0].count,
        i64::try_from(MEMORY_PROJECTIONS.len() - 1).expect("count")
    );
}

#[test]
fn status_counts_memory_rows_and_never_leaks_content() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = MemorySettings::default();
    let entry_id = create_entry(&db, dir.path(), "SECRET-TITLE", "SECRET-CONTENT");
    let mut event_settings = settings.clone();
    event_settings.demand_collection_enabled = true;
    let event_service = MemoryEventService::new(dir.path());
    let request = EventRequest::new("action-1", "search");
    db.write(|tx| event_service.record(tx, &request, &event_settings, now()))
        .expect("record event");
    insert_suppression(&db);
    insert_demand(&db, &entry_id);
    let status = status_row(&db, &settings, now());
    assert_eq!(status.counts.get("entries"), Some(&1));
    assert_eq!(status.counts.get("events"), Some(&1));
    assert_eq!(status.counts.get("suppressions"), Some(&1));
    assert_eq!(status.counts.get("demands"), Some(&1));
    assert!(status.audit.total >= 1);
    assert_eq!(status.audit.last_operation.as_deref(), Some("entry_create"));
    assert_eq!(status.audit.last_outcome.as_deref(), Some("ok"));
    assert!(status.audit.last_at.is_some());

    let encoded = serde_json::to_string(&status).expect("status json");
    for forbidden in ["SECRET-TITLE", "SECRET-CONTENT", "action-1"] {
        assert!(!encoded.contains(forbidden), "{forbidden} must not leak");
    }
    let dir_text = dir.path().to_string_lossy().into_owned();
    assert!(!encoded.contains(&dir_text), "absolute path must not leak");
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

#[test]
fn status_aggregates_memory_jobs_by_type() {
    let dir = TempDataDir::new();
    let db = Arc::new(open(&dir));
    let queue = JobQueue::new(Arc::clone(&db));
    let first = queue
        .enqueue_memory(
            JobType::MemoryBootstrap,
            "global",
            "test-v1",
            0,
            3,
            Some("test-bootstrap-1"),
            now(),
        )
        .expect("enqueue")
        .job;
    let second = queue
        .enqueue_memory(
            JobType::MemoryBootstrap,
            "global",
            "test-v1",
            0,
            3,
            Some("test-bootstrap-2"),
            at(1),
        )
        .expect("enqueue")
        .job;
    let verify = queue
        .enqueue_memory(
            JobType::MemoryVerify,
            "global",
            "test-v1",
            0,
            3,
            None,
            at(2),
        )
        .expect("enqueue")
        .job;
    let cleanup = queue
        .enqueue_memory(
            JobType::MemoryCleanup,
            "global",
            "test-v1",
            0,
            3,
            None,
            at(3),
        )
        .expect("enqueue")
        .job;
    let claimed = queue
        .claim_next(now(), 300, None)
        .expect("claim")
        .expect("job");
    assert_eq!(claimed.id(), first.id());
    queue
        .fail(
            first.id(),
            "integrity_failed",
            Some("stable message"),
            false,
            at(4),
            None,
        )
        .expect("fail");
    let claimed = queue
        .claim_next(at(5), 300, None)
        .expect("claim")
        .expect("job");
    assert_eq!(claimed.id(), second.id());
    queue.succeed(second.id(), 100, at(6)).expect("succeed");
    let claimed = queue
        .claim_next(at(7), 300, None)
        .expect("claim")
        .expect("job");
    assert_eq!(claimed.id(), verify.id());
    queue
        .fail(
            verify.id(),
            "storage_error",
            Some("retry"),
            true,
            at(8),
            None,
        )
        .expect("retry");

    let settings = MemorySettings::default();
    let status = status_row(&db, &settings, at(9));
    let bootstrap = status
        .jobs
        .get("memory_bootstrap")
        .expect("bootstrap bucket");
    assert_eq!(bootstrap.failed, 1);
    assert_eq!(bootstrap.succeeded, 1);
    assert_eq!(bootstrap.total, 2);
    let latest = bootstrap.latest.as_ref().expect("latest bootstrap");
    assert_eq!(latest.status.as_deref(), Some("succeeded"));
    assert_eq!(
        latest.job_id.as_deref(),
        Some(second.id().to_string().as_str())
    );
    let verify_bucket = status.jobs.get("memory_verify").expect("verify bucket");
    assert_eq!(verify_bucket.retry_wait, 1);
    assert_eq!(
        verify_bucket
            .latest
            .as_ref()
            .expect("latest verify")
            .error_code
            .as_deref(),
        Some("storage_error")
    );
    let cleanup_bucket = status.jobs.get("memory_cleanup").expect("cleanup bucket");
    assert_eq!(cleanup_bucket.queued, 1);
    assert_eq!(cleanup_bucket.total, 1);
    assert_eq!(
        cleanup_bucket
            .latest
            .as_ref()
            .expect("latest cleanup")
            .status
            .as_deref(),
        Some("queued")
    );
    assert_eq!(status.coverage.state, "partial");
    assert!(status
        .coverage
        .reasons
        .iter()
        .any(|reason| reason.code == "job_failed" && reason.count == 1));
    let _ = cleanup;
    for status_name in JOB_STATUSES {
        assert!(
            serde_json::to_value(bootstrap)
                .expect("bucket json")
                .get(status_name)
                .is_some(),
            "fixed counter {status_name}"
        );
    }
}

#[test]
fn status_tolerates_a_missing_or_minimal_jobs_table() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = MemorySettings::default();
    db.write(|tx| {
        tx.execute("DROP TABLE jobs", [])
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("drop jobs");
    let status = status_row(&db, &settings, now());
    assert!(status.jobs.is_empty());
    assert_eq!(status.coverage.state, "full");

    db.write(|tx| {
        tx.execute(
            "CREATE TABLE jobs (type TEXT NOT NULL, status TEXT NOT NULL)",
            [],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        tx.execute(
            "INSERT INTO jobs(type, status) VALUES ('memory_cleanup', 'queued')",
            [],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("minimal jobs table");
    let status = status_row(&db, &settings, now());
    let cleanup = status.jobs.get("memory_cleanup").expect("cleanup bucket");
    assert_eq!(cleanup.queued, 1);
    assert_eq!(cleanup.total, 1);
    let latest = cleanup.latest.as_ref().expect("latest");
    assert_eq!(latest.status.as_deref(), Some("queued"));
    assert_eq!(latest.error_code, None);
    assert_eq!(latest.progress, None);
    assert_eq!(latest.job_id, None);
}

// ---------------------------------------------------------------------------
// Snapshots and integrity
// ---------------------------------------------------------------------------

fn begin_snapshot(
    db: &Db,
    settings: &MemorySettings,
    kind: MemorySnapshotKind,
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
) -> String {
    let zone = resolve_time_zone(&settings.time_zone).expect("zone");
    let payload = serde_json::Map::new();
    let watermark = serde_json::Map::new();
    let scope = serde_json::Map::new();
    db.write(|tx| {
        SnapshotService.begin(
            tx,
            &SnapshotBegin {
                kind,
                granularity: MemoryGranularity::Day,
                period_start,
                period_end,
                as_of: now(),
                time_zone: &zone,
                scope: &scope,
                settings,
                audience: MemoryAudience::Local,
                permission_epoch: 0,
                source_watermark: &watermark,
                algorithm_version: inflow_memory::SNAPSHOT_ALGORITHM_VERSION,
                payload: &payload,
                coverage: None,
                now: now(),
            },
        )
    })
    .expect("begin snapshot")
}

fn mark_ready(db: &Db, snapshot_id: &str) {
    db.write(|tx| SnapshotService.mark_ready(tx, snapshot_id, None, None, now()))
        .expect("mark snapshot ready");
}

#[test]
fn status_reports_snapshot_states_and_partial_coverage() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = MemorySettings::default();
    let ready = begin_snapshot(
        &db,
        &settings,
        MemorySnapshotKind::Overview,
        now(),
        at(86_400),
    );
    mark_ready(&db, &ready);
    let stale = begin_snapshot(
        &db,
        &settings,
        MemorySnapshotKind::Composition,
        now(),
        at(86_400),
    );
    mark_ready(&db, &stale);
    db.write(|tx| {
        SnapshotService.mark_stale(
            tx,
            None,
            Some(MemorySnapshotKind::Composition),
            "invalidated",
            now(),
        )
    })
    .expect("stale");
    let failed = begin_snapshot(
        &db,
        &settings,
        MemorySnapshotKind::Completeness,
        now(),
        at(86_400),
    );
    db.write(|tx| SnapshotService.mark_failed(tx, &failed, "snapshot_build_failed", now()))
        .expect("failed");
    let building = begin_snapshot(
        &db,
        &settings,
        MemorySnapshotKind::Overview,
        at(86_400),
        at(172_800),
    );

    let status = status_row(&db, &settings, now());
    assert_eq!(status.snapshots.ready_count, 1);
    assert_eq!(status.snapshots.stale_count, 1);
    assert_eq!(status.snapshots.failed_count, 1);
    assert_eq!(status.snapshots.building_count, 1);
    assert_eq!(
        status.snapshots.latest.len(),
        usize::try_from(STATUS_SNAPSHOT_LIMIT).expect("limit")
    );
    let by_id = |id: &str| {
        status
            .snapshots
            .latest
            .iter()
            .find(|row| row.snapshot_id == id)
            .cloned()
    };
    assert_eq!(by_id(&failed).expect("failed row").state, "failed");
    assert_eq!(by_id(&stale).expect("stale row").state, "stale");
    assert_eq!(by_id(&building).expect("building row").state, "building");
    assert!(
        by_id(&ready).is_none(),
        "oldest ready row is outside the limit"
    );
    assert_eq!(status.coverage.state, "partial");
    assert!(status.coverage.stale);
    assert!(status
        .coverage
        .reasons
        .iter()
        .any(|reason| reason.code == "stale_snapshot" && reason.count == 1));
    assert!(status
        .coverage
        .reasons
        .iter()
        .any(|reason| reason.code == "failed_snapshot" && reason.count == 1));
}

#[test]
fn status_integrity_section_uses_latest_check_per_item() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let fresh = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01";
    let old = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02";
    let missing = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e03";
    for (item_id, title) in [(fresh, "Fresh"), (old, "Old"), (missing, "Missing")] {
        insert_item(&db, item_id, title);
    }
    db.write(|tx| {
        record_check(tx, fresh, None, "ok", now(), Some(now()))?;
        record_check(
            tx,
            old,
            None,
            "ok",
            now() - TimeDelta::days(30),
            Some(now()),
        )?;
        record_check(
            tx,
            missing,
            None,
            "ok",
            now() - TimeDelta::days(30),
            Some(now()),
        )?;
        record_check(tx, missing, None, "missing", now(), Some(now()))?;
        Ok(())
    })
    .expect("record checks");
    let settings = MemorySettings::default();
    let status = status_row(&db, &settings, now());
    assert_eq!(status.integrity.items_checked, 3);
    assert_eq!(status.integrity.items_stale, 2);
    assert_eq!(status.integrity.max_age_days, 7);
    let encoded = serde_json::to_string(&status).expect("status json");
    let dir_text = dir.path().to_string_lossy().into_owned();
    assert!(!encoded.contains(&dir_text));
}

#[test]
fn status_coverage_is_partial_only_when_something_is_off() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = MemorySettings::default();
    let ready = begin_snapshot(
        &db,
        &settings,
        MemorySnapshotKind::Overview,
        now(),
        at(86_400),
    );
    mark_ready(&db, &ready);
    db.write(|tx| MemoryOutbox.ensure_checkpoints(tx, now()))
        .expect("checkpoints");
    let status = status_row(&db, &settings, now());
    assert_eq!(status.snapshots.ready_count, 1);
    assert!(status
        .projections
        .values()
        .all(|projection| projection.lag == 0));
    assert_eq!(status.coverage.state, "full");
    assert!(status.coverage.reasons.is_empty());
    assert!(!status.coverage.stale);
    assert_eq!(status.coverage.unknown_count, 0);
}
