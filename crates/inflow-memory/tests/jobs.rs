//! M6 T5 maintenance-job tests: the four real `JobHandler` implementations,
//! idempotency, retry/recovery, cancellation, stable error classification,
//! retention and coexistence with item handlers in one worker.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the real data directory.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use rusqlite::params;
use serde_json::Value;

use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::ids::ItemId;
use inflow_domain::{IwError, Result as IwResult};
use inflow_jobs::queue::JobQueue;
use inflow_jobs::worker::{HandlerRegistry, JobHandler, JobResult, Worker};
use inflow_memory::{
    cleanup_memory, load_memory_settings, overview_scope_hash, resolve_time_zone,
    save_memory_settings, verify_items, CompletenessQuery, CompletenessService, EventRequest,
    MemoryAudience, MemoryBootstrapHandler, MemoryCleanupHandler, MemoryEventService,
    MemoryJobClock, MemoryRebuildHandler, MemorySettings, MemoryVerifyHandler, SnapshotKey,
    SnapshotService, MEMORY_PROJECTIONS, SNAPSHOT_ALGORITHM_VERSION,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_storage::objects::ObjectStore;
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

fn at(seconds: i64) -> DateTime<Utc> {
    now() + TimeDelta::seconds(seconds)
}

struct Harness {
    dir: TempDataDir,
    db: Arc<Db>,
    queue: JobQueue,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.join("infoworld.db")).expect("open a fresh database"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self { dir, db, queue }
    }

    fn clock(&self) -> MemoryJobClock {
        Arc::new(now)
    }

    fn registry(&self, objects: Option<ObjectStore>) -> HandlerRegistry {
        let mut registry = HandlerRegistry::new();
        let clock = self.clock();
        registry
            .register(
                MemoryBootstrapHandler::new(Arc::clone(&self.db), self.dir.path())
                    .with_clock(Arc::clone(&clock)),
            )
            .expect("register bootstrap");
        registry
            .register(
                MemoryRebuildHandler::new(Arc::clone(&self.db), self.dir.path())
                    .with_clock(Arc::clone(&clock)),
            )
            .expect("register rebuild");
        registry
            .register(
                MemoryVerifyHandler::new(Arc::clone(&self.db), objects)
                    .with_clock(Arc::clone(&clock)),
            )
            .expect("register verify");
        registry
            .register(MemoryCleanupHandler::new(Arc::clone(&self.db)).with_clock(clock))
            .expect("register cleanup");
        registry
    }

    fn enqueue(&self, job_type: JobType, algorithm: &str) -> IwResult<inflow_jobs::models::Job> {
        self.queue
            .enqueue_memory(job_type, "global", algorithm, 0, 3, None, now())
            .map(|result| result.job)
    }

    fn run(
        &self,
        job_type: JobType,
        algorithm: &str,
        objects: Option<ObjectStore>,
    ) -> inflow_jobs::models::Job {
        self.enqueue(job_type, algorithm).expect("enqueue job");
        let worker = Worker::new(self.queue.clone(), self.registry(objects));
        worker
            .process_next(now(), 300)
            .expect("process job")
            .expect("a job was claimed")
    }

    fn count(&self, table: &str) -> i64 {
        self.db
            .read(|conn| {
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .map_err(|error| IwError::storage(error.to_string()))
            })
            .expect("count rows")
    }
}

fn insert_item(harness: &Harness, item_id: &str, title: &str) {
    harness
        .db
        .write(|tx| {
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

fn insert_asset(
    harness: &Harness,
    item_id: &str,
    asset_id: &str,
    storage_mode: &str,
    object_key: Option<&str>,
) {
    harness
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO assets(id, item_id, storage_mode, object_key, original_name, \
                 mime_type, size_bytes, sha256, created_at) \
                 VALUES (?1, ?2, ?3, ?4, 'name.txt', 'text/plain', 11, ?5, ?6)",
                params![
                    asset_id,
                    item_id,
                    storage_mode,
                    object_key,
                    "a".repeat(64),
                    ts_to_micros(now())
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("insert asset");
}

fn insert_file_source(harness: &Harness, item_id: &str, source_id: &str, path: &Path) {
    harness
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO sources(id, item_id, kind, uri_or_path, captured_at) \
                 VALUES (?1, ?2, 'file', ?3, ?4)",
                params![
                    source_id,
                    item_id,
                    path.to_string_lossy().into_owned(),
                    ts_to_micros(now())
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("insert source");
}

fn insert_agent_history(harness: &Harness) {
    harness
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO agent_sessions(session_id, title, created_at, updated_at) \
                 VALUES ('session-1', 'History', ?1, ?1)",
                [ts_to_micros(now())],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            tx.execute(
                "INSERT INTO agent_messages(id, session_id, sequence, role, content, created_at) \
                 VALUES ('6f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e5f', 'session-1', 1, 'user', \
                 'agent history must survive', ?1)",
                [ts_to_micros(now())],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("insert agent history");
}

fn ready_snapshot(harness: &Harness) -> inflow_memory::SnapshotDto {
    let settings = harness
        .db
        .read(load_memory_settings)
        .expect("load settings");
    let scope_hash = overview_scope_hash();
    let settings_hash = settings.settings_hash();
    harness
        .db
        .read(|conn| {
            SnapshotService.find_ready(
                conn,
                &SnapshotKey {
                    kind: inflow_memory::MemorySnapshotKind::Overview,
                    granularity: inflow_memory::MemoryGranularity::Day,
                    scope_hash: &scope_hash,
                    audience: MemoryAudience::Local,
                    settings_hash: &settings_hash,
                    algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
                    permission_epoch: 0,
                    period_start: None,
                    as_of: None,
                },
            )
        })
        .expect("find snapshot")
        .expect("a ready snapshot")
}

fn job_status(harness: &Harness, job_id: inflow_domain::ids::JobId) -> inflow_jobs::models::Job {
    harness
        .queue
        .find(job_id)
        .expect("find job")
        .expect("job row")
}

// ---------------------------------------------------------------------------
// Bootstrap / rebuild
// ---------------------------------------------------------------------------

#[test]
fn bootstrap_job_builds_a_ready_snapshot_and_is_idempotent() {
    let harness = Harness::new();
    let job = harness.run(JobType::MemoryBootstrap, "test-v1", None);
    assert_eq!(job.status(), JobStatus::Succeeded);
    assert_eq!(job.error_code(), None);
    let snapshot = ready_snapshot(&harness);
    assert_eq!(snapshot.read_mode, "snapshot");
    assert_eq!(snapshot.algorithm_version, SNAPSHOT_ALGORITHM_VERSION);

    let second = harness.run(JobType::MemoryBootstrap, "test-v2", None);
    assert_eq!(second.status(), JobStatus::Succeeded);
    assert_eq!(harness.count("memory_snapshots"), 2);
    let ready: i64 = harness
        .db
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM memory_snapshots WHERE state = 'ready'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("ready count");
    assert_eq!(ready, 1, "the same key keeps at most one readable row");
    let second_ready = ready_snapshot(&harness);
    assert_ne!(second_ready.snapshot_id, snapshot.snapshot_id);
    assert_eq!(harness.count("memory_outbox"), 2);
    let audits: i64 = harness
        .db
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM memory_audit WHERE operation = 'bootstrap'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("audits");
    assert_eq!(audits, 2);
}

#[test]
fn rebuild_job_refreshes_the_snapshot_from_authoritative_rows() {
    let harness = Harness::new();
    insert_item(&harness, "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01", "Note");
    let job = harness.run(JobType::MemoryRebuild, "test-v1", None);
    assert_eq!(job.status(), JobStatus::Succeeded);
    let snapshot = ready_snapshot(&harness);
    assert_eq!(
        snapshot.payload["composition"]["totals"]["item_count"],
        Value::from(1)
    );
    assert_eq!(snapshot.payload["counts"]["entries"], Value::from(0));
    let demands = serde_json::to_value(&snapshot.payload["demands"]).expect("demands json");
    assert!(demands.is_object());
}

// ---------------------------------------------------------------------------
// Verify
// ---------------------------------------------------------------------------

#[test]
fn verify_job_records_existence_only_and_skips_fresh_checks() {
    let harness = Harness::new();
    let objects = ObjectStore::new(harness.dir.path().join("objects"));
    let stored = objects.put_bytes(b"hello world").expect("store object");
    let existing_ref = harness.dir.path().join("reference.txt");
    std::fs::write(&existing_ref, b"reference").expect("write reference file");
    let missing_ref = harness.dir.path().join("missing-reference.txt");
    let managed_ok = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01";
    let managed_missing = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02";
    let reference_ok = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e03";
    let reference_missing = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e04";
    for (item_id, title) in [
        (managed_ok, "Managed ok"),
        (managed_missing, "Managed missing"),
        (reference_ok, "Reference ok"),
        (reference_missing, "Reference missing"),
    ] {
        insert_item(&harness, item_id, title);
    }
    insert_asset(
        &harness,
        managed_ok,
        "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01",
        "managed",
        Some(stored.key()),
    );
    insert_asset(
        &harness,
        managed_missing,
        "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02",
        "managed",
        Some(&ObjectStore::key_for_sha256(&"b".repeat(64)).expect("key")),
    );
    insert_asset(
        &harness,
        reference_ok,
        "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e03",
        "reference",
        None,
    );
    insert_file_source(
        &harness,
        reference_ok,
        "6f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01",
        &existing_ref,
    );
    insert_asset(
        &harness,
        reference_missing,
        "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e04",
        "reference",
        None,
    );
    insert_file_source(
        &harness,
        reference_missing,
        "6f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02",
        &missing_ref,
    );

    let job = harness.run(JobType::MemoryVerify, "test-v1", Some(objects.clone()));
    assert_eq!(job.status(), JobStatus::Succeeded);
    assert_eq!(harness.count("memory_integrity_checks"), 4);
    let results: Vec<(String, String)> = harness
        .db
        .read(|conn| {
            let mut statement = conn
                .prepare("SELECT item_id, result FROM memory_integrity_checks ORDER BY item_id")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
        .expect("integrity rows");
    let result_for = |item: &str| {
        results
            .iter()
            .find(|(id, _)| id == item)
            .map(|(_, result)| result.as_str())
            .expect("integrity result")
    };
    assert_eq!(result_for(managed_ok), "ok");
    assert_eq!(result_for(managed_missing), "missing");
    assert_eq!(result_for(reference_ok), "ok");
    assert_eq!(result_for(reference_missing), "missing");

    let settings = harness.db.read(load_memory_settings).expect("settings");
    let zone = resolve_time_zone(&settings.time_zone).expect("zone");
    let mut completeness_query = CompletenessQuery::new(now(), zone);
    completeness_query.include_items = false;
    let completeness = harness
        .db
        .read(|conn| CompletenessService.completeness(conn, &completeness_query))
        .expect("completeness");
    assert!(completeness.units.failed >= 2);

    let report =
        verify_items(&harness.db, Some(&objects), now(), 100, None).expect("second verify pass");
    assert_eq!(report.checked_items, 0, "fresh checks are never re-probed");
    assert!(!report.hash_verified, "verify must not claim byte hashes");
    assert_eq!(report.skipped_secret, 0);
    assert!(!report.cancelled);
    assert_eq!(harness.count("memory_integrity_checks"), 4);

    let encoded = serde_json::to_string(&results).expect("results json");
    let path_text = existing_ref.to_string_lossy().into_owned();
    assert!(
        !encoded.contains(&path_text),
        "paths never reach check rows"
    );
}

#[test]
fn verify_job_without_object_store_fails_closed() {
    let harness = Harness::new();
    let job = harness.run(JobType::MemoryVerify, "test-v1", None);
    assert_eq!(job.status(), JobStatus::Failed);
    assert_eq!(job.error_code(), Some("memory_disabled"));
    assert_eq!(job.attempts(), 1);
    let current = job_status(&harness, job.id());
    assert_eq!(current.status(), JobStatus::Failed);
}

// ---------------------------------------------------------------------------
// Cleanup
// ---------------------------------------------------------------------------

#[test]
fn cleanup_job_applies_retention_idempotently_and_never_touches_authoritative_data() {
    let harness = Harness::new();
    let settings = MemorySettings {
        demand_collection_enabled: true,
        event_retention_days: 1,
        ..MemorySettings::default()
    };
    settings.validate().expect("settings");
    harness
        .db
        .write(|tx| save_memory_settings(tx, &settings))
        .expect("save settings");
    let events = MemoryEventService::new(harness.dir.path());
    let mut old = EventRequest::new("old", "search");
    old.occurred_at = Some(now() - TimeDelta::days(5));
    harness
        .db
        .write(|tx| events.record(tx, &old, &settings, now()))
        .expect("old event");
    let fresh = EventRequest::new("fresh", "search");
    harness
        .db
        .write(|tx| events.record(tx, &fresh, &settings, now()))
        .expect("fresh event");

    insert_item(&harness, "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01", "Note");
    insert_agent_history(&harness);
    harness
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO memory_confirmations(id, token_hash, operation, target_kind, \
                 audience, expires_at, created_at) VALUES \
                 ('7f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01', ?1, 'memory_forget', \
                 'memory_entry', 'local', ?2, ?3)",
                params![
                    "c".repeat(64),
                    ts_to_micros(now() - TimeDelta::days(1)),
                    ts_to_micros(now() - TimeDelta::days(2))
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            tx.execute(
                "INSERT INTO memory_confirmations(id, token_hash, operation, target_kind, \
                 audience, expires_at, created_at) VALUES \
                 ('7f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02', ?1, 'memory_forget', \
                 'memory_entry', 'local', ?2, ?3)",
                params![
                    "d".repeat(64),
                    ts_to_micros(now() + TimeDelta::days(1)),
                    ts_to_micros(now())
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            tx.execute(
                "INSERT INTO memory_cursors(id, query_hash, audience, settings_hash, \
                 permission_epoch, created_at, expires_at) VALUES \
                 ('8f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01', ?1, 'local', 'sha256:test', 0, ?2, ?3)",
                params![
                    "e".repeat(64),
                    ts_to_micros(now() - TimeDelta::days(2)),
                    ts_to_micros(now() - TimeDelta::days(1))
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            tx.execute(
                "INSERT INTO memory_cursors(id, query_hash, audience, settings_hash, \
                 permission_epoch, created_at, expires_at) VALUES \
                 ('8f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02', ?1, 'local', 'sha256:test', 0, ?2, ?3)",
                params![
                    "f".repeat(64),
                    ts_to_micros(now()),
                    ts_to_micros(now() + TimeDelta::days(1))
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("seed expiring rows");

    let zone = resolve_time_zone(&settings.time_zone).expect("zone");
    let payload = serde_json::Map::new();
    let watermark = serde_json::Map::new();
    let scope = serde_json::Map::new();
    let expired_snapshot = harness
        .db
        .write(|tx| {
            SnapshotService.begin(
                tx,
                &inflow_memory::SnapshotBegin {
                    kind: inflow_memory::MemorySnapshotKind::Overview,
                    granularity: inflow_memory::MemoryGranularity::Day,
                    period_start: Utc
                        .with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
                        .single()
                        .expect("start"),
                    period_end: Utc
                        .with_ymd_and_hms(2026, 5, 2, 0, 0, 0)
                        .single()
                        .expect("end"),
                    as_of: now(),
                    time_zone: &zone,
                    scope: &scope,
                    settings: &settings,
                    audience: MemoryAudience::Local,
                    permission_epoch: 0,
                    source_watermark: &watermark,
                    algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
                    payload: &payload,
                    coverage: None,
                    now: now(),
                },
            )
        })
        .expect("begin expired snapshot");
    harness
        .db
        .write(|tx| SnapshotService.mark_ready(tx, &expired_snapshot, None, None, now()))
        .expect("publish expired snapshot");
    let recent_snapshot = harness
        .db
        .write(|tx| {
            SnapshotService.begin(
                tx,
                &inflow_memory::SnapshotBegin {
                    kind: inflow_memory::MemorySnapshotKind::Overview,
                    granularity: inflow_memory::MemoryGranularity::Day,
                    period_start: now(),
                    period_end: now() + TimeDelta::days(1),
                    as_of: now(),
                    time_zone: &zone,
                    scope: &scope,
                    settings: &settings,
                    audience: MemoryAudience::Local,
                    permission_epoch: 0,
                    source_watermark: &watermark,
                    algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
                    payload: &payload,
                    coverage: None,
                    now: now(),
                },
            )
        })
        .expect("begin recent snapshot");
    harness
        .db
        .write(|tx| SnapshotService.mark_ready(tx, &recent_snapshot, None, None, now()))
        .expect("publish recent snapshot");

    harness
        .db
        .write(|tx| {
            let done = inflow_memory::MemoryOutbox
                .append(
                    tx,
                    inflow_memory::OutboxAppend {
                        aggregate_type: "item",
                        aggregate_id: "done-item",
                        operation: "capture",
                        payload: None,
                        watermark: None,
                    },
                    now(),
                )?
                .expect("done sequence");
            inflow_memory::MemoryOutbox.mark_done(tx, &[done], &MEMORY_PROJECTIONS, now())?;
            for projection in MEMORY_PROJECTIONS {
                inflow_memory::MemoryOutbox.advance_checkpoint(tx, projection, done, now())?;
            }
            inflow_memory::MemoryOutbox.append(
                tx,
                inflow_memory::OutboxAppend {
                    aggregate_type: "item",
                    aggregate_id: "pending-item",
                    operation: "capture",
                    payload: None,
                    watermark: None,
                },
                now(),
            )?;
            Ok(())
        })
        .expect("seed outbox");

    let items_before = harness.count("items");
    let messages_before = harness.count("agent_messages");
    let job = harness.run(JobType::MemoryCleanup, "test-v1", None);
    assert_eq!(job.status(), JobStatus::Succeeded);
    assert_eq!(harness.count("memory_events"), 1);
    let action_ids: Vec<String> = harness
        .db
        .read(|conn| {
            let mut statement = conn
                .prepare("SELECT action_id FROM memory_events")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get(0))
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
        .expect("events");
    assert_eq!(action_ids, vec!["fresh".to_owned()]);
    assert_eq!(harness.count("memory_snapshots"), 1);
    assert_eq!(harness.count("memory_confirmations"), 1);
    assert_eq!(harness.count("memory_cursors"), 1);
    let outbox_ids: Vec<String> = harness
        .db
        .read(|conn| {
            let mut statement = conn
                .prepare("SELECT aggregate_id FROM memory_outbox ORDER BY sequence")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get(0))
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
        .expect("outbox rows");
    assert_eq!(outbox_ids.len(), 3);
    assert!(outbox_ids.iter().any(|id| id == "pending-item"));
    assert!(!outbox_ids.iter().any(|id| id == "done-item"));
    assert_eq!(harness.count("items"), items_before);
    assert_eq!(harness.count("agent_messages"), messages_before);
    assert_eq!(harness.count("agent_sessions"), 1);
    let cleanup_audits: i64 = harness
        .db
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM memory_audit WHERE operation = 'cleanup'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("cleanup audits");
    assert_eq!(cleanup_audits, 1);

    let second = harness.run(JobType::MemoryCleanup, "test-v2", None);
    assert_eq!(second.status(), JobStatus::Succeeded);
    assert_eq!(harness.count("memory_events"), 1);
    assert_eq!(harness.count("memory_confirmations"), 1);
    assert_eq!(harness.count("memory_cursors"), 1);
    assert_eq!(harness.count("memory_outbox"), 3);
    assert_eq!(harness.count("items"), items_before);
}

#[test]
fn cleanup_keeps_authoritative_data_when_only_expired_memory_rows_exist() {
    let harness = Harness::new();
    insert_item(&harness, "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01", "Note");
    let report = cleanup_memory(&harness.db, now(), None).expect("cleanup");
    assert_eq!(report.deleted_events, 0);
    assert_eq!(report.deleted_snapshots, 0);
    assert!(!report.cancelled);
    assert_eq!(harness.count("items"), 1);
}

// ---------------------------------------------------------------------------
// Recovery, cancellation and retry classification
// ---------------------------------------------------------------------------

#[test]
fn retry_after_a_transient_failure_recovers_the_bootstrap() {
    let harness = Harness::new();
    let job = harness
        .enqueue(JobType::MemoryBootstrap, "test-v1")
        .expect("enqueue");
    let claimed = harness
        .queue
        .claim_next(now(), 300, None)
        .expect("claim")
        .expect("claimed");
    assert_eq!(claimed.id(), job.id());
    harness
        .queue
        .fail(
            claimed.id(),
            "storage_error",
            Some("transient database failure"),
            true,
            now(),
            Some(0),
        )
        .expect("record transient failure");
    let worker = Worker::new(harness.queue.clone(), harness.registry(None));
    let recovered = worker
        .process_next(at(1), 300)
        .expect("recover")
        .expect("retried job");
    assert_eq!(recovered.status(), JobStatus::Succeeded);
    let ready = ready_snapshot(&harness);
    assert_eq!(ready.read_mode, "snapshot");
}

#[test]
fn cancelled_job_writes_no_derived_results() {
    let harness = Harness::new();
    let job = harness
        .enqueue(JobType::MemoryBootstrap, "test-v1")
        .expect("enqueue");
    let claimed = harness
        .queue
        .claim_next(now(), 300, None)
        .expect("claim")
        .expect("claimed");
    harness.queue.cancel(claimed.id(), at(1)).expect("cancel");
    let handler = MemoryBootstrapHandler::new(Arc::clone(&harness.db), harness.dir.path())
        .with_clock(harness.clock());
    handler
        .execute(&claimed, &harness.queue)
        .expect("handler sees cancellation");
    assert_eq!(harness.count("memory_snapshots"), 0);
    assert_eq!(harness.count("memory_outbox"), 0);
    assert_eq!(harness.count("memory_audit"), 0);
    assert_eq!(
        job_status(&harness, job.id()).status(),
        JobStatus::Cancelled
    );
}

#[test]
fn storage_failure_is_classified_as_retryable() {
    let harness = Harness::new();
    harness
        .db
        .write(|tx| {
            tx.execute("DROP TABLE memory_snapshots", [])
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("drop snapshots table");
    let job = harness
        .enqueue(JobType::MemoryRebuild, "test-v1")
        .expect("enqueue");
    let claimed = harness
        .queue
        .claim_next(now(), 300, None)
        .expect("claim")
        .expect("claimed");
    let worker = Worker::new(harness.queue.clone(), harness.registry(None));
    let failed = worker.process_job(&claimed, now()).expect("process");
    assert_eq!(failed.status(), JobStatus::RetryWait);
    assert_eq!(failed.error_code(), Some("storage_error"));
    assert_eq!(failed.attempts(), 1);
    let _ = job;
}

// ---------------------------------------------------------------------------
// Worker coexistence
// ---------------------------------------------------------------------------

struct NoopItemHandler {
    job_type: JobType,
}

impl JobHandler for NoopItemHandler {
    fn job_type(&self) -> JobType {
        self.job_type
    }

    fn execute(&self, _job: &inflow_jobs::models::Job, _queue: &JobQueue) -> JobResult {
        Ok(())
    }
}

#[test]
fn memory_handlers_coexist_with_item_handlers_in_one_registry() {
    let harness = Harness::new();
    let item_id = ItemId::new_v7();
    insert_item(&harness, &item_id.to_string(), "Parse me");
    harness
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO documents(id, item_id, revision, canonical_text, parser_id, \
                 parser_version, content_hash, created_at) VALUES (?1, ?2, 1, 'text', \
                 'test', '1', ?3, ?4)",
                params![
                    "9f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01",
                    item_id.to_string(),
                    "a".repeat(64),
                    ts_to_micros(now())
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("insert document");
    let mut registry = harness.registry(None);
    registry
        .register(NoopItemHandler {
            job_type: JobType::ParseDocument,
        })
        .expect("register parse");
    registry
        .register(NoopItemHandler {
            job_type: JobType::EmbedDocument,
        })
        .expect("register embed");
    assert_eq!(registry.len(), 6);
    harness
        .queue
        .enqueue(item_id, JobType::ParseDocument, 0, 3, None, now())
        .expect("enqueue parse");
    harness
        .enqueue(JobType::MemoryBootstrap, "test-v1")
        .expect("enqueue bootstrap");
    let worker = Worker::new(harness.queue.clone(), registry);
    let first = worker
        .process_next(now(), 300)
        .expect("first pass")
        .expect("first job");
    let second = worker
        .process_next(at(1), 300)
        .expect("second pass")
        .expect("second job");
    assert_eq!(first.status(), JobStatus::Succeeded);
    assert_eq!(second.status(), JobStatus::Succeeded);
    let mut types = vec![first.job_type(), second.job_type()];
    types.sort_by_key(|job_type| job_type.as_str());
    assert_eq!(
        types,
        vec![JobType::MemoryBootstrap, JobType::ParseDocument]
    );
    let ready = ready_snapshot(&harness);
    assert_eq!(ready.payload["counts"]["entries"], Value::from(0));
}
