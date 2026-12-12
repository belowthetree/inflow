//! M6 T5 snapshot tests: building → ready switch, exact-key reads, failure
//! recovery, retention and the snapshot/live separation.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the real data directory.

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

use inflow_domain::{ErrorCode, IwError, Result as IwResult};
use inflow_memory::{
    canonical_json, format_utc_micros, overview_scope, overview_scope_hash, resolve_time_zone,
    sha256_hex, CompletenessQuery, CompletenessService, CompositionOverviewQuery,
    CompositionService, CoverageDto, CoverageReasonDto, DemandListQuery, DemandProjector,
    MemoryAudience, MemoryGranularity, MemoryOutbox, MemorySettings, MemorySnapshotKind,
    OutboxAppend, OverviewAggregates, OverviewBuild, SnapshotBegin, SnapshotDto, SnapshotKey,
    SnapshotService, DEFAULT_LATEST_LIMIT, MAX_SNAPSHOT_LIMIT, MAX_SNAPSHOT_PAYLOAD_BYTES,
    SNAPSHOT_ALGORITHM_VERSION, SUPERSEDED_REASON,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

fn ts(year: i32, month: u32, day: u32, hour: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, 0, 0)
        .single()
        .expect("valid timestamp")
}

fn settings() -> MemorySettings {
    MemorySettings {
        time_zone: "Asia/Shanghai".to_owned(),
        ..MemorySettings::default()
    }
}

fn map(pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut output = Map::new();
    for (key, value) in pairs {
        output.insert((*key).to_owned(), value.clone());
    }
    output
}

fn scope(tag: &str) -> Map<String, Value> {
    map(&[("kind", json!(tag))])
}

fn open(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a fresh database")
}

fn count(db: &Db, table: &str) -> i64 {
    db.read(|conn| {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .map_err(|error| IwError::storage(error.to_string()))
    })
    .expect("count rows")
}

fn scope_hash_of(scope: &Map<String, Value>) -> String {
    sha256_hex(&canonical_json(&Value::Object(scope.clone())).expect("canonical scope"))
}

fn partial_coverage() -> CoverageDto {
    CoverageDto {
        state: "partial".to_owned(),
        unknown_count: 1,
        stale: false,
        reasons: vec![CoverageReasonDto {
            code: "unknown_source".to_owned(),
            count: 1,
        }],
    }
}

struct RowSpec {
    kind: MemorySnapshotKind,
    granularity: MemoryGranularity,
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
    as_of: DateTime<Utc>,
    scope: Map<String, Value>,
    payload: Map<String, Value>,
}

impl RowSpec {
    fn new() -> Self {
        Self {
            kind: MemorySnapshotKind::Overview,
            granularity: MemoryGranularity::Day,
            period_start: ts(2026, 11, 27, 0),
            period_end: ts(2026, 11, 28, 0),
            as_of: now(),
            scope: scope("overview"),
            payload: map(&[("total", json!(1))]),
        }
    }
}

fn begin_row(db: &Db, settings: &MemorySettings, spec: &RowSpec) -> String {
    let zone = resolve_time_zone(&settings.time_zone).expect("zone");
    let watermark = Map::new();
    db.write(|tx| {
        SnapshotService.begin(
            tx,
            &SnapshotBegin {
                kind: spec.kind,
                granularity: spec.granularity,
                period_start: spec.period_start,
                period_end: spec.period_end,
                as_of: spec.as_of,
                time_zone: &zone,
                scope: &spec.scope,
                settings,
                audience: MemoryAudience::Local,
                permission_epoch: 0,
                source_watermark: &watermark,
                algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
                payload: &spec.payload,
                coverage: None,
                now: spec.as_of,
            },
        )
    })
    .expect("begin a snapshot")
}

fn publish(db: &Db, settings: &MemorySettings, spec: &RowSpec) -> SnapshotDto {
    let id = begin_row(db, settings, spec);
    db.write(|tx| SnapshotService.mark_ready(tx, &id, None, None, spec.as_of))
        .expect("publish a snapshot")
}

fn ready_key<'a>(settings_hash: &'a str, scope_hash: &'a str) -> SnapshotKey<'a> {
    SnapshotKey {
        kind: MemorySnapshotKind::Overview,
        granularity: MemoryGranularity::Day,
        scope_hash,
        audience: MemoryAudience::Local,
        settings_hash,
        algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
        permission_epoch: 0,
        period_start: None,
        as_of: None,
    }
}

fn ready_count(db: &Db) -> i64 {
    db.read(|conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM memory_snapshots WHERE state = 'ready'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    })
    .expect("count ready snapshots")
}

fn snapshot_state(conn: &Connection, snapshot_id: &str) -> IwResult<(String, String, Option<i64>)> {
    conn.query_row(
        "SELECT state, payload_json, stale_at FROM memory_snapshots WHERE id = ?1",
        [snapshot_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .map_err(|error| IwError::storage(error.to_string()))
}

// ---------------------------------------------------------------------------
// begin / mark_ready
// ---------------------------------------------------------------------------

#[test]
fn begin_writes_one_building_row_with_the_whole_key() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let spec = RowSpec {
        scope: scope("tag"),
        payload: map(&[("total", json!(3))]),
        ..RowSpec::new()
    };
    let snapshot_id = begin_row(&db, &settings, &spec);
    assert_eq!(snapshot_id.len(), 36);

    db.read(|conn| {
        let row = conn
            .query_row(
                "SELECT snapshot_kind, granularity, scope_json, scope_hash, state, \
                 payload_json, coverage_json, source_watermark, settings_hash, \
                 algorithm_version, permission_epoch, audience, time_zone, \
                 period_start, period_end, as_of, created_at, completed_at, stale_at \
                 FROM memory_snapshots WHERE id = ?1",
                [snapshot_id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, i64>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, i64>(13)?,
                        row.get::<_, i64>(14)?,
                        row.get::<_, i64>(15)?,
                        row.get::<_, i64>(16)?,
                        row.get::<_, Option<i64>>(17)?,
                        row.get::<_, Option<i64>>(18)?,
                    ))
                },
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        assert_eq!(row.0, "overview");
        assert_eq!(row.1, "day");
        assert_eq!(row.2, "{\"kind\":\"tag\"}");
        assert_eq!(row.3, scope_hash_of(&spec.scope));
        assert_eq!(row.4, "building");
        assert_eq!(row.5, "{\"total\":3}");
        assert_eq!(
            row.6,
            "{\"reasons\":[],\"stale\":false,\"state\":\"full\",\"unknown_count\":0}"
        );
        assert_eq!(row.7, "{}");
        assert_eq!(row.8, settings.settings_hash());
        assert_eq!(row.9, SNAPSHOT_ALGORITHM_VERSION);
        assert_eq!(row.10, 0);
        assert_eq!(row.11, "local");
        assert_eq!(row.12, "Asia/Shanghai");
        assert_eq!(row.13, ts_to_micros(spec.period_start));
        assert_eq!(row.14, ts_to_micros(spec.period_end));
        assert_eq!(row.15, ts_to_micros(spec.as_of));
        assert_eq!(row.16, ts_to_micros(spec.as_of));
        assert_eq!(row.17, None);
        assert_eq!(row.18, None);
        Ok(())
    })
    .expect("inspect the building row");
}

#[test]
fn begin_rejects_invalid_arguments_without_writing() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let zone = resolve_time_zone(&settings.time_zone).expect("zone");
    let watermark = Map::new();
    let oversized = map(&[("blob", json!("x".repeat(MAX_SNAPSHOT_PAYLOAD_BYTES + 1)))]);
    let invalid_coverage = CoverageDto {
        state: "bogus".to_owned(),
        unknown_count: 0,
        stale: false,
        reasons: Vec::new(),
    };
    let cases = vec![
        (
            ts(2026, 11, 28, 0),
            ts(2026, 11, 27, 0),
            Map::new(),
            SNAPSHOT_ALGORITHM_VERSION,
            None,
        ),
        (
            ts(2026, 11, 27, 0),
            ts(2026, 11, 28, 0),
            Map::new(),
            "",
            None,
        ),
        (
            ts(2026, 11, 27, 0),
            ts(2026, 11, 28, 0),
            Map::new(),
            "has space",
            None,
        ),
        (
            ts(2026, 11, 27, 0),
            ts(2026, 11, 28, 0),
            oversized,
            SNAPSHOT_ALGORITHM_VERSION,
            None,
        ),
        (
            ts(2026, 11, 27, 0),
            ts(2026, 11, 28, 0),
            Map::new(),
            SNAPSHOT_ALGORITHM_VERSION,
            Some(invalid_coverage),
        ),
    ];
    for (period_start, period_end, payload, algorithm, coverage) in cases {
        let result = db.write(|tx| {
            SnapshotService.begin(
                tx,
                &SnapshotBegin {
                    kind: MemorySnapshotKind::Overview,
                    granularity: MemoryGranularity::Day,
                    period_start,
                    period_end,
                    as_of: now(),
                    time_zone: &zone,
                    scope: &Map::new(),
                    settings: &settings,
                    audience: MemoryAudience::Local,
                    permission_epoch: 0,
                    source_watermark: &watermark,
                    algorithm_version: algorithm,
                    payload: &payload,
                    coverage: coverage.as_ref(),
                    now: now(),
                },
            )
        });
        assert!(result.is_err(), "expected rejection for {algorithm:?}");
    }
    let negative_epoch = db.write(|tx| {
        SnapshotService.begin(
            tx,
            &SnapshotBegin {
                kind: MemorySnapshotKind::Overview,
                granularity: MemoryGranularity::Day,
                period_start: ts(2026, 11, 27, 0),
                period_end: ts(2026, 11, 28, 0),
                as_of: now(),
                time_zone: &zone,
                scope: &Map::new(),
                settings: &settings,
                audience: MemoryAudience::Local,
                permission_epoch: -1,
                source_watermark: &watermark,
                algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
                payload: &Map::new(),
                coverage: None,
                now: now(),
            },
        )
    });
    assert_eq!(
        negative_epoch.expect_err("negative epoch").code(),
        ErrorCode::ValidationError
    );
    assert_eq!(count(&db, "memory_snapshots"), 0);
}

#[test]
fn mark_ready_publishes_the_row_and_is_idempotent() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let spec = RowSpec::new();
    let snapshot_id = begin_row(&db, &settings, &spec);
    let coverage = partial_coverage();
    let first = db
        .write(|tx| {
            SnapshotService.mark_ready(
                tx,
                &snapshot_id,
                Some(&map(&[("total", json!(7))])),
                Some(&coverage),
                now(),
            )
        })
        .expect("publish");
    let second = db
        .write(|tx| SnapshotService.mark_ready(tx, &snapshot_id, None, None, now()))
        .expect("publish again");
    assert_eq!(first.snapshot_id, snapshot_id);
    assert_eq!(first.state, "ready");
    assert_eq!(first.read_mode, "snapshot");
    assert_eq!(first.payload["total"], json!(7));
    assert_eq!(first.coverage["state"], json!("partial"));
    assert_eq!(first.coverage["unknown_count"], json!(1));
    assert_eq!(
        first.coverage["reasons"][0]["code"],
        json!("unknown_source")
    );
    assert!(first.completed_at.is_some());
    assert!(first.stale_at.is_none());
    assert_eq!(second, first);
    assert_eq!(ready_count(&db), 1);
}

#[test]
fn find_ready_requires_the_whole_key_and_never_returns_stale() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let spec = RowSpec {
        scope: scope("tag"),
        ..RowSpec::new()
    };
    let published = publish(&db, &settings, &spec);
    let scope_hash = scope_hash_of(&spec.scope);
    let settings_hash = settings.settings_hash();
    db.read(|conn| {
        let base = ready_key(&settings_hash, &scope_hash);
        let found = SnapshotService
            .find_ready(conn, &base)
            .expect("find ready")
            .expect("ready row");
        assert_eq!(found.snapshot_id, published.snapshot_id);
        assert_eq!(found.payload, json!({"total": 1}));
        assert_eq!(found.scope, json!({"kind":"tag"}));

        let mut mismatches = Vec::new();
        let mut key = ready_key(&settings_hash, &scope_hash);
        key.permission_epoch = 1;
        mismatches.push(key);
        let other_scope_hash = "b".repeat(64);
        mismatches.push(ready_key(&settings_hash, &other_scope_hash));
        let mut key = ready_key(&settings_hash, &scope_hash);
        key.audience = MemoryAudience::Cloud;
        mismatches.push(key);
        let mut key = ready_key(&settings_hash, &scope_hash);
        key.algorithm_version = "memory-snapshot-v2";
        mismatches.push(key);
        let mut key = ready_key(&settings_hash, &scope_hash);
        key.granularity = MemoryGranularity::Month;
        mismatches.push(key);
        let mut key = ready_key(&settings_hash, &scope_hash);
        key.kind = MemorySnapshotKind::Composition;
        mismatches.push(key);
        let mut key = ready_key(&settings_hash, &scope_hash);
        key.period_start = Some(ts(2026, 11, 26, 0));
        mismatches.push(key);
        let mut key = ready_key(&settings_hash, &scope_hash);
        key.as_of = Some(ts(2026, 11, 27, 11));
        mismatches.push(key);
        for key in &mismatches {
            assert!(
                SnapshotService
                    .find_ready(conn, key)
                    .expect("lookup")
                    .is_none(),
                "a mismatching key must not match"
            );
        }
        Ok(())
    })
    .expect("read paths");

    db.write(|tx| SnapshotService.mark_stale(tx, Some(&scope_hash), None, "invalidated", now()))
        .expect("mark stale");
    db.read(|conn| {
        assert!(SnapshotService
            .find_ready(conn, &ready_key(&settings_hash, &scope_hash))
            .expect("lookup")
            .is_none());
        let latest = SnapshotService
            .find_latest(
                conn,
                MemorySnapshotKind::Overview,
                MemoryGranularity::Day,
                &scope_hash,
                MemoryAudience::Local,
                2,
            )
            .expect("latest");
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].state, "stale");
        assert_eq!(latest[0].coverage["state"], json!("partial"));
        assert_eq!(latest[0].coverage["stale"], json!(true));
        assert_eq!(
            latest[0].coverage["reasons"][0]["code"],
            json!("invalidated")
        );
        assert_eq!(latest[0].payload, json!({"total": 1}));
        Ok(())
    })
    .expect("stale row");
}

#[test]
fn second_ready_for_the_same_key_supersedes_the_first() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let first_spec = RowSpec {
        payload: map(&[("total", json!(1))]),
        ..RowSpec::new()
    };
    let second_spec = RowSpec {
        payload: map(&[("total", json!(2))]),
        ..RowSpec::new()
    };
    let first = publish(&db, &settings, &first_spec);
    let second = publish(&db, &settings, &second_spec);
    let scope_hash = scope_hash_of(&first_spec.scope);
    let settings_hash = settings.settings_hash();
    assert_eq!(ready_count(&db), 1);
    db.read(|conn| {
        let (state, payload, stale_at) = snapshot_state(conn, &first.snapshot_id)?;
        assert_eq!(state, "stale");
        assert_eq!(payload, "{\"total\":1}");
        assert!(stale_at.is_some());
        let coverage: String = conn
            .query_row(
                "SELECT coverage_json FROM memory_snapshots WHERE id = ?1",
                [first.snapshot_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        let coverage: Value =
            serde_json::from_str(&coverage).map_err(|error| IwError::storage(error.to_string()))?;
        assert_eq!(coverage["state"], json!("partial"));
        assert_eq!(coverage["stale"], json!(true));
        assert_eq!(coverage["reasons"][0]["code"], json!(SUPERSEDED_REASON));
        let ready: String = conn
            .query_row(
                "SELECT id FROM memory_snapshots WHERE state = 'ready'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        assert_eq!(ready, second.snapshot_id);
        let index_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'index' \
                 AND name = 'uq_memory_snapshots_ready'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        assert!(index_sql.contains("WHERE state = 'ready'"));
        let found = SnapshotService
            .find_ready(conn, &ready_key(&settings_hash, &scope_hash))?
            .expect("ready row");
        assert_eq!(found.snapshot_id, second.snapshot_id);
        Ok(())
    })
    .expect("supersede");
}

#[test]
fn mark_failed_keeps_the_previous_payload_readable_as_stale() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let previous_spec = RowSpec {
        payload: map(&[("total", json!(1))]),
        ..RowSpec::new()
    };
    let previous = publish(&db, &settings, &previous_spec);
    let failed_spec = RowSpec {
        payload: map(&[("total", json!(2))]),
        ..RowSpec::new()
    };
    let failed_id = begin_row(&db, &settings, &failed_spec);
    let failed = db
        .write(|tx| SnapshotService.mark_failed(tx, &failed_id, "snapshot_build_failed", now()))
        .expect("mark failed");
    assert_eq!(failed.state, "failed");
    assert_eq!(failed.payload["total"], json!(2));
    assert_eq!(failed.coverage["state"], json!("partial"));
    assert_eq!(
        failed.coverage["reasons"][0]["code"],
        json!("snapshot_build_failed")
    );
    assert!(failed.completed_at.is_none());

    let scope_hash = scope_hash_of(&previous_spec.scope);
    let settings_hash = settings.settings_hash();
    db.read(|conn| {
        let (state, payload, stale_at) = snapshot_state(conn, &previous.snapshot_id)?;
        assert_eq!(state, "stale");
        assert_eq!(payload, "{\"total\":1}");
        assert!(stale_at.is_some());
        assert!(SnapshotService
            .find_ready(conn, &ready_key(&settings_hash, &scope_hash))?
            .is_none());
        let latest = SnapshotService.find_latest(
            conn,
            MemorySnapshotKind::Overview,
            MemoryGranularity::Day,
            &scope_hash,
            MemoryAudience::Local,
            2,
        )?;
        assert_eq!(latest[0].snapshot_id, failed_id);
        assert_eq!(latest[0].state, "failed");
        assert_eq!(latest[1].snapshot_id, previous.snapshot_id);
        assert_eq!(latest[1].state, "stale");
        Ok(())
    })
    .expect("previous payload");

    let ready_spec = RowSpec {
        payload: map(&[("total", json!(3))]),
        ..RowSpec::new()
    };
    let ready_again = publish(&db, &settings, &ready_spec);
    let error = db
        .write(|tx| SnapshotService.mark_failed(tx, &ready_again.snapshot_id, "boom", now()))
        .expect_err("ready cannot fail");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    let missing = db
        .write(|tx| {
            SnapshotService.mark_failed(tx, "8f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e5f", "boom", now())
        })
        .expect_err("missing row");
    assert_eq!(missing.code(), ErrorCode::MemorySnapshotNotFound);
}

#[test]
fn mark_stale_filters_and_is_idempotent() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let first_spec = RowSpec {
        scope: scope("tag"),
        ..RowSpec::new()
    };
    let second_spec = RowSpec {
        kind: MemorySnapshotKind::Composition,
        granularity: MemoryGranularity::Month,
        scope: scope("tag"),
        ..RowSpec::new()
    };
    let third_spec = RowSpec {
        scope: scope("category"),
        ..RowSpec::new()
    };
    let first = publish(&db, &settings, &first_spec);
    let second = publish(&db, &settings, &second_spec);
    let third = publish(&db, &settings, &third_spec);
    let first_hash = scope_hash_of(&first_spec.scope);
    let second_hash = scope_hash_of(&second_spec.scope);
    db.write(|tx| {
        SnapshotService.mark_stale(
            tx,
            Some(&first_hash),
            Some(MemorySnapshotKind::Overview),
            "invalidated",
            now(),
        )
    })
    .expect("mark stale");
    db.write(|tx| {
        SnapshotService.mark_stale(
            tx,
            Some(&second_hash),
            Some(MemorySnapshotKind::Composition),
            "security_changed",
            now(),
        )
    })
    .expect("mark stale");
    let again = db
        .write(|tx| SnapshotService.mark_stale(tx, Some(&first_hash), None, "invalidated", now()))
        .expect("already stale");
    assert_eq!(again, 0);
    db.read(|conn| {
        for (snapshot_id, expected) in [
            (first.snapshot_id.as_str(), "stale"),
            (second.snapshot_id.as_str(), "stale"),
            (third.snapshot_id.as_str(), "ready"),
        ] {
            let state: String = conn
                .query_row(
                    "SELECT state FROM memory_snapshots WHERE id = ?1",
                    [snapshot_id],
                    |row| row.get(0),
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
            assert_eq!(state, expected);
        }
        let coverage: String = conn
            .query_row(
                "SELECT coverage_json FROM memory_snapshots WHERE id = ?1",
                [second.snapshot_id.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        assert!(coverage.contains("security_changed"));
        Ok(())
    })
    .expect("states");
    let invalid = db
        .write(|tx| SnapshotService.mark_stale(tx, None, None, "bad code", now()))
        .expect_err("invalid reason");
    assert_eq!(invalid.code(), ErrorCode::ValidationError);
}

#[test]
fn snapshot_writes_roll_back_with_the_caller_transaction() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let spec = RowSpec::new();
    let zone = resolve_time_zone(&settings.time_zone).expect("zone");
    let watermark = Map::new();
    let outcome: IwResult<()> = db.write(|tx| {
        SnapshotService.begin(
            tx,
            &SnapshotBegin {
                kind: MemorySnapshotKind::Overview,
                granularity: MemoryGranularity::Day,
                period_start: spec.period_start,
                period_end: spec.period_end,
                as_of: spec.as_of,
                time_zone: &zone,
                scope: &spec.scope,
                settings: &settings,
                audience: MemoryAudience::Local,
                permission_epoch: 0,
                source_watermark: &watermark,
                algorithm_version: SNAPSHOT_ALGORITHM_VERSION,
                payload: &spec.payload,
                coverage: None,
                now: spec.as_of,
            },
        )?;
        Err(IwError::validation("abort", "test abort"))
    });
    assert!(outcome.is_err());
    assert_eq!(count(&db, "memory_snapshots"), 0);
}

// ---------------------------------------------------------------------------
// Overview build
// ---------------------------------------------------------------------------

fn build_overview(
    db: &Db,
    data_dir: &std::path::Path,
    settings: &MemorySettings,
    granularity: MemoryGranularity,
    as_of: DateTime<Utc>,
) -> SnapshotDto {
    let zone = resolve_time_zone(&settings.time_zone).expect("zone");
    db.write(|tx| {
        let composition =
            CompositionService.overview(tx, &CompositionOverviewQuery::new(as_of, zone.clone()))?;
        let mut completeness_query = CompletenessQuery::new(as_of, zone.clone());
        completeness_query.include_items = false;
        let completeness = CompletenessService.completeness(tx, &completeness_query)?;
        let demands = DemandProjector::new(data_dir).list_demands(
            tx,
            settings,
            &DemandListQuery::default(),
            as_of,
        )?;
        let scope = overview_scope();
        let aggregates = OverviewAggregates {
            composition: &composition,
            completeness: &completeness,
            demands: &demands,
        };
        SnapshotService.build_overview(
            tx,
            &OverviewBuild {
                settings,
                audience: MemoryAudience::Local,
                granularity,
                time_zone: &zone,
                scope: &scope,
                aggregates,
                now: as_of,
            },
        )
    })
    .expect("build overview")
}

#[test]
fn build_overview_uses_local_day_and_month_windows() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let as_of = ts(2026, 11, 27, 20);
    db.write(|tx| {
        for id in ["item-1", "item-2"] {
            MemoryOutbox.append(
                tx,
                OutboxAppend {
                    aggregate_type: "item",
                    aggregate_id: id,
                    operation: "capture",
                    payload: None,
                    watermark: None,
                },
                as_of,
            )?;
        }
        Ok(())
    })
    .expect("seed outbox");
    let day = build_overview(&db, dir.path(), &settings, MemoryGranularity::Day, as_of);
    assert_eq!(day.state, "ready");
    assert_eq!(day.snapshot_kind, "overview");
    assert_eq!(day.granularity, "day");
    assert_eq!(day.read_mode, "snapshot");
    assert_eq!(day.time_zone, "Asia/Shanghai");
    assert_eq!(day.as_of, format_utc_micros(as_of));
    assert_eq!(day.period_start, format_utc_micros(ts(2026, 11, 27, 16)));
    assert_eq!(day.period_end, format_utc_micros(ts(2026, 11, 28, 16)));
    assert_eq!(day.source_watermark["outbox_sequence"], json!(2));
    assert_eq!(day.source_watermark["index_generation"], Value::Null);
    assert_eq!(day.source_watermark["embedding_generation"], Value::Null);
    assert_eq!(day.scope, json!({}));
    assert_eq!(day.settings_hash, settings.settings_hash());
    assert_eq!(day.algorithm_version, SNAPSHOT_ALGORITHM_VERSION);
    assert_eq!(day.audience, "local");
    assert_eq!(day.permission_epoch, 0);
    let payload = day.payload.as_object().expect("payload object");
    assert_eq!(payload.len(), 4);
    for key in ["composition", "completeness", "demands", "counts"] {
        assert!(payload.contains_key(key), "{key}");
    }
    assert_eq!(payload["counts"]["entries"], json!(0));
    assert!(day.coverage["state"].is_string());

    let scope_hash = overview_scope_hash();
    let settings_hash = settings.settings_hash();
    let found = db
        .read(|conn| SnapshotService.find_ready(conn, &ready_key(&settings_hash, &scope_hash)))
        .expect("find")
        .expect("ready row");
    assert_eq!(found.snapshot_id, day.snapshot_id);

    let month = build_overview(&db, dir.path(), &settings, MemoryGranularity::Month, as_of);
    assert_eq!(month.granularity, "month");
    assert_eq!(month.period_start, format_utc_micros(ts(2026, 10, 31, 16)));
    assert_eq!(month.period_end, format_utc_micros(ts(2026, 11, 30, 16)));
    assert_eq!(month.source_watermark["outbox_sequence"], json!(2));
}

#[test]
fn read_overview_returns_snapshot_or_explicit_bootstrap_never_live() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let bootstrap = db
        .read(|conn| SnapshotService.read_overview(conn, &settings, MemoryAudience::Local, now()))
        .expect("bootstrap read");
    assert_eq!(bootstrap["read_mode"], json!("snapshot"));
    assert_eq!(bootstrap["state"], json!("bootstrap"));
    assert_eq!(bootstrap["snapshot_id"], Value::Null);
    assert_eq!(bootstrap["composition"], Value::Null);
    assert_eq!(bootstrap["coverage"]["state"], json!("partial"));
    assert_eq!(
        bootstrap["coverage"]["reasons"][0]["code"],
        json!("no_ready_snapshot")
    );

    let published = build_overview(&db, dir.path(), &settings, MemoryGranularity::Day, now());
    let ready = db
        .read(|conn| SnapshotService.read_overview(conn, &settings, MemoryAudience::Local, now()))
        .expect("ready read");
    assert_eq!(ready["state"], json!("ready"));
    assert_eq!(ready["snapshot_id"], json!(published.snapshot_id));
    assert!(ready["composition"].is_object());
    assert_eq!(ready["read_mode"], json!("snapshot"));
    let scope_hash = overview_scope_hash();
    db.write(|tx| {
        SnapshotService.mark_stale(
            tx,
            Some(&scope_hash),
            Some(MemorySnapshotKind::Overview),
            "invalidated",
            now(),
        )
    })
    .expect("stale");
    let after = db
        .read(|conn| SnapshotService.read_overview(conn, &settings, MemoryAudience::Local, now()))
        .expect("after stale");
    assert_eq!(after["state"], json!("bootstrap"));
    assert_eq!(after["composition"], Value::Null);
}

#[test]
fn snapshot_survives_reopen_and_find_ready_never_falls_back() {
    let dir = TempDataDir::new();
    let settings = settings();
    let spec = RowSpec::new();
    let snapshot_id;
    {
        let db = open(&dir);
        let published = publish(&db, &settings, &spec);
        snapshot_id = published.snapshot_id;
    }
    let db = Db::open(dir.join("infoworld.db")).expect("reopen database");
    let scope_hash = scope_hash_of(&spec.scope);
    let settings_hash = settings.settings_hash();
    db.read(|conn| {
        let found = SnapshotService
            .find_ready(conn, &ready_key(&settings_hash, &scope_hash))
            .expect("find")
            .expect("ready row after reopen");
        assert_eq!(found.snapshot_id, snapshot_id);
        assert_eq!(found.read_mode, "snapshot");
        Ok(())
    })
    .expect("reopened read");
    assert_eq!(count(&db, "memory_snapshots"), 1);
}

#[test]
fn committed_building_row_after_a_crash_never_hides_the_previous_ready() {
    let dir = TempDataDir::new();
    let settings = settings();
    let spec = RowSpec {
        payload: map(&[("total", json!(1))]),
        ..RowSpec::new()
    };
    let previous;
    let crashed_build;
    {
        let db = open(&dir);
        previous = publish(&db, &settings, &spec);
        crashed_build = begin_row(&db, &settings, &spec);
        assert_eq!(count(&db, "memory_snapshots"), 2);
    }
    // A process that died after committing the building row but before the
    // ready switch must not make the previous payload unreadable.
    let db = Db::open(dir.join("infoworld.db")).expect("reopen database");
    let scope_hash = scope_hash_of(&spec.scope);
    let settings_hash = settings.settings_hash();
    db.read(|conn| {
        let found = SnapshotService
            .find_ready(conn, &ready_key(&settings_hash, &scope_hash))
            .expect("find")
            .expect("previous ready row survives");
        assert_eq!(found.snapshot_id, previous.snapshot_id);
        let latest = SnapshotService
            .find_latest(
                conn,
                MemorySnapshotKind::Overview,
                MemoryGranularity::Day,
                &scope_hash,
                MemoryAudience::Local,
                2,
            )
            .expect("latest");
        assert_eq!(latest[0].snapshot_id, crashed_build);
        assert_eq!(latest[0].state, "building");
        assert_eq!(latest[1].snapshot_id, previous.snapshot_id);
        Ok(())
    })
    .expect("crash state");
    // A retried build publishes a fresh ready row and supersedes the survivor.
    let recovered = db
        .write(|tx| SnapshotService.mark_ready(tx, &crashed_build, None, None, now()))
        .expect("recover crashed build");
    assert_eq!(recovered.state, "ready");
    assert_eq!(ready_count(&db), 1);
}

// ---------------------------------------------------------------------------
// Retention
// ---------------------------------------------------------------------------

fn begin_window(
    db: &Db,
    settings: &MemorySettings,
    granularity: MemoryGranularity,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> String {
    let mut spec = RowSpec::new();
    spec.granularity = granularity;
    spec.period_start = start;
    spec.period_end = end;
    begin_row(db, settings, &spec)
}

fn mark_ready(db: &Db, snapshot_id: &str) {
    db.write(|tx| SnapshotService.mark_ready(tx, snapshot_id, None, None, now()))
        .expect("mark ready");
}

fn mark_failed(db: &Db, snapshot_id: &str) {
    db.write(|tx| SnapshotService.mark_failed(tx, snapshot_id, "snapshot_build_failed", now()))
        .expect("mark failed");
}

#[test]
fn cleanup_expires_old_rows_but_keeps_the_newest_ready_and_building() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = MemorySettings {
        daily_snapshot_retention_days: 30,
        monthly_snapshot_retention_months: 3,
        time_zone: "Asia/Shanghai".to_owned(),
        ..MemorySettings::default()
    };
    let expired_ready = begin_window(
        &db,
        &settings,
        MemoryGranularity::Day,
        ts(2026, 9, 1, 0),
        ts(2026, 9, 2, 0),
    );
    mark_ready(&db, &expired_ready);
    let expired_stale = begin_window(
        &db,
        &settings,
        MemoryGranularity::Day,
        ts(2026, 9, 3, 0),
        ts(2026, 9, 4, 0),
    );
    mark_ready(&db, &expired_stale);
    let scope_hash = overview_scope_hash();
    db.write(|tx| SnapshotService.mark_stale(tx, Some(&scope_hash), None, "invalidated", now()))
        .expect("stale");
    let expired_failed = begin_window(
        &db,
        &settings,
        MemoryGranularity::Day,
        ts(2026, 9, 5, 0),
        ts(2026, 9, 6, 0),
    );
    mark_failed(&db, &expired_failed);
    let expired_building = begin_window(
        &db,
        &settings,
        MemoryGranularity::Day,
        ts(2026, 9, 7, 0),
        ts(2026, 9, 8, 0),
    );
    let expired_month = begin_window(
        &db,
        &settings,
        MemoryGranularity::Month,
        ts(2026, 5, 1, 0),
        ts(2026, 6, 1, 0),
    );
    mark_ready(&db, &expired_month);
    let kept_day = begin_window(
        &db,
        &settings,
        MemoryGranularity::Day,
        ts(2026, 11, 1, 0),
        ts(2026, 11, 2, 0),
    );
    mark_ready(&db, &kept_day);
    let kept_today = begin_window(
        &db,
        &settings,
        MemoryGranularity::Day,
        ts(2026, 11, 27, 16),
        ts(2026, 11, 28, 16),
    );
    mark_ready(&db, &kept_today);
    let kept_month = begin_window(
        &db,
        &settings,
        MemoryGranularity::Month,
        ts(2026, 7, 31, 16),
        ts(2026, 8, 31, 16),
    );
    mark_ready(&db, &kept_month);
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
    .expect("seed suppression");
    let removed = db
        .write(|tx| SnapshotService.cleanup(tx, &settings, now()))
        .expect("cleanup");
    assert_eq!(removed, 4);
    let remaining: Vec<(String, String)> = db
        .read(|conn| {
            let mut statement = conn
                .prepare("SELECT state, granularity FROM memory_snapshots ORDER BY rowid")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
        .expect("remaining snapshots");
    assert_eq!(
        remaining,
        vec![
            ("building".to_owned(), "day".to_owned()),
            ("ready".to_owned(), "day".to_owned()),
            ("ready".to_owned(), "day".to_owned()),
            ("ready".to_owned(), "month".to_owned()),
        ]
    );
    for id in [
        &expired_ready,
        &expired_stale,
        &expired_failed,
        &expired_month,
    ] {
        let present: i64 = db
            .read(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM memory_snapshots WHERE id = ?1",
                    [id.as_str()],
                    |row| row.get(0),
                )
                .map_err(|error| IwError::storage(error.to_string()))
            })
            .expect("count id");
        assert_eq!(present, 0, "{id} should be expired");
    }
    let present: i64 = db
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM memory_snapshots WHERE id = ?1",
                [expired_building.as_str()],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("building count");
    assert_eq!(present, 1, "a live build is never deleted");
    assert_eq!(count(&db, "memory_suppressions"), 1);
    let second = db
        .write(|tx| SnapshotService.cleanup(tx, &settings, now()))
        .expect("idempotent cleanup");
    assert_eq!(second, 0);
}

#[test]
fn latest_and_find_latest_validate_limits_and_order_rows() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let settings = settings();
    let older = publish(
        &db,
        &settings,
        &RowSpec {
            as_of: ts(2026, 11, 25, 12),
            ..RowSpec::new()
        },
    );
    let newer = publish(&db, &settings, &RowSpec::new());
    let composition = publish(
        &db,
        &settings,
        &RowSpec {
            kind: MemorySnapshotKind::Composition,
            granularity: MemoryGranularity::Month,
            ..RowSpec::new()
        },
    );
    db.read(|conn| {
        let all = SnapshotService
            .latest(conn, None, DEFAULT_LATEST_LIMIT)
            .expect("latest");
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].snapshot_id, composition.snapshot_id);
        assert_eq!(all[1].snapshot_id, newer.snapshot_id);
        assert_eq!(all[2].snapshot_id, older.snapshot_id);
        let overview = SnapshotService
            .latest(
                conn,
                Some(MemorySnapshotKind::Overview),
                DEFAULT_LATEST_LIMIT,
            )
            .expect("latest overview");
        assert_eq!(overview.len(), 2);
        assert_eq!(
            SnapshotService
                .latest(conn, None, MAX_SNAPSHOT_LIMIT + 1)
                .expect_err("limit too large")
                .code(),
            ErrorCode::ValidationError
        );
        Ok(())
    })
    .expect("latest");
}
