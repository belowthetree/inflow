//! M6 T1 foundation tests: settings persistence/validation, time zones and
//! windows, and the transactional memory outbox/checkpoints.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the real data directory.

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::params;
use serde_json::{json, Map, Value};

use inflow_domain::{ErrorCode, IwError};
use inflow_memory::{
    active_day_count, apply_memory_settings_update, format_utc_micros, load_memory_settings,
    local_day, local_to_utc, memory_settings_payload, merge_memory_settings, parse_utc_micros,
    previous_window_bounds, resolve_time_zone, save_memory_settings, utc_subtract_days,
    window_bounds, HighFrequencyThresholds, MemoryOutbox, MemoryOutboxStatus, MemorySettings,
    OutboxAppend, MEMORY_PROJECTIONS, MEMORY_SETTINGS_KEY, PROJECTION_DEMANDS,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::{EnvVarGuard, TempDataDir};

const NOW_MICROS: i64 = 1_795_780_800_000_000;
const SNAPSHOT_ID: &str = "123e4567-e89b-42d3-a456-426614174000";
const CURSOR_ID: &str = "123e4567-e89b-42d3-a456-426614174001";

fn ts(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    chrono::NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, minute, 0))
        .map(|naive| Utc.from_utc_datetime(&naive))
        .expect("valid test timestamp")
}

fn now() -> DateTime<Utc> {
    let micros = NOW_MICROS;
    Utc.timestamp_micros(micros)
        .single()
        .expect("valid timestamp")
}

fn open(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a fresh database")
}

fn map(entries: &[(&str, Value)]) -> Map<String, Value> {
    let mut output = Map::new();
    for (key, value) in entries {
        output.insert((*key).to_owned(), value.clone());
    }
    output
}

fn count(db: &Db, table: &str) -> i64 {
    db.read(|conn| {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(|error| IwError::storage(error.to_string()))
    })
    .expect("count rows")
}

fn item_append<'a>(
    payload: &'a Map<String, Value>,
    watermark: &'a Map<String, Value>,
) -> OutboxAppend<'a> {
    OutboxAppend {
        aggregate_type: "item",
        aggregate_id: "item-1",
        operation: "upsert",
        payload: Some(payload),
        watermark: Some(watermark),
    }
}

fn seed_ready_snapshot_and_cursor(db: &Db) {
    let scope_hash = "a".repeat(64);
    let settings_hash = format!("sha256:{}", "a".repeat(64));
    let stamp = now();
    db.write(|tx| {
        tx.execute(
            "INSERT INTO memory_snapshots(\
             id, snapshot_kind, granularity, scope_json, scope_hash, period_start, period_end, \
             as_of, time_zone, state, payload_json, algorithm_version, source_watermark, \
             settings_hash, permission_epoch, audience, coverage_json, created_at\
             ) VALUES (?1, 'overview', 'day', '{}', ?2, ?3, ?3, ?3, 'UTC', 'ready', '{}', \
             'memory-snapshot-v1', '{}', ?4, 0, 'local', '{}', ?3)",
            params![SNAPSHOT_ID, scope_hash, ts_to_micros(stamp), settings_hash],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        tx.execute(
            "INSERT INTO memory_cursors(\
             id, query_hash, scope_json, up_to_sequence, snapshot_id, audience, settings_hash, \
             permission_epoch, created_at, expires_at\
             ) VALUES (?1, ?2, '{}', 0, NULL, 'local', ?3, 0, ?4, ?4)",
            params![
                CURSOR_ID,
                "b".repeat(64),
                format!("sha256:{}", "a".repeat(64)),
                ts_to_micros(stamp),
            ],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed snapshot and cursor");
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[test]
fn default_settings_are_safe_and_round_trip() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let defaults = MemorySettings::default();
    // Product decision 3: a fresh library collects behaviour, but never stores
    // query text.
    assert!(defaults.demand_collection_enabled);
    assert!(!defaults.store_query_text);
    assert_eq!(defaults.event_retention_days, 180);
    assert_eq!(defaults.daily_snapshot_retention_days, 90);
    assert_eq!(defaults.monthly_snapshot_retention_months, 12);
    assert_eq!(defaults.half_life_days, 30);
    assert_eq!(defaults.high_frequency, HighFrequencyThresholds::default());
    assert_eq!(defaults.high_frequency.window_days, 30);
    assert_eq!(defaults.high_frequency.min_count, 5);
    assert_eq!(defaults.high_frequency.min_active_days, 3);
    assert_eq!(defaults.high_frequency.min_distinct_sessions, 3);
    assert_eq!(defaults.max_context_entries, 6);
    assert_eq!(defaults.max_context_chars, 2_000);
    assert_eq!(defaults.integrity_check_max_age_days, 7);
    assert_eq!(defaults.time_zone, "system");
    assert!(defaults.settings_hash().starts_with("sha256:"));

    let loaded = db.read(load_memory_settings).expect("load defaults");
    assert_eq!(loaded, defaults);

    let payload = memory_settings_payload(&defaults);
    assert_eq!(payload["version"], json!(1));
    assert_eq!(payload["demand_collection_enabled"], json!(true));
    assert_eq!(payload["store_query_text"], json!(false));
    assert_eq!(payload["high_frequency"]["window_days"], json!(30));
    assert_eq!(
        payload["settings_hash"].as_str(),
        Some(defaults.settings_hash().as_str())
    );

    db.write(|tx| {
        save_memory_settings(tx, &defaults)?;
        let loaded = load_memory_settings(tx)?;
        assert_eq!(loaded, defaults);
        let updated = merge_memory_settings(&loaded, &json!({"demand_collection_enabled": false}))?;
        assert!(!updated.demand_collection_enabled);
        assert_eq!(updated.settings_revision, 2);
        assert_ne!(updated.settings_hash(), loaded.settings_hash());
        save_memory_settings(tx, &updated)?;
        assert_eq!(load_memory_settings(tx)?, updated);
        Ok(())
    })
    .expect("settings round trip");
}

#[test]
fn settings_validation_rejects_unknown_and_invalid_values() {
    let settings = MemorySettings::default();
    let error = settings
        .with_patch(&json!({"nope": 1}))
        .expect_err("unknown patch key");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert!(settings.with_patch(&json!({})).is_err());
    assert!(settings.with_patch(&json!({"burst_seconds": 0})).is_err());
    assert!(settings
        .with_patch(&json!({"high_frequency": {"window_days": 14}}))
        .is_err());
    assert!(settings
        .with_patch(&json!({"high_frequency": {"min_count": 2, "x": 1}}))
        .is_err());
    assert!(settings
        .with_patch(&json!({"demand_collection_enabled": "yes"}))
        .is_err());
    let zone_error = settings
        .with_patch(&json!({"time_zone": "Mars/Olympus"}))
        .expect_err("unknown zone");
    assert_eq!(zone_error.code(), ErrorCode::MemoryInvalidQuery);
    let empty = settings
        .with_patch(&json!({"time_zone": "   "}))
        .expect_err("empty zone");
    assert_eq!(empty.code(), ErrorCode::ValidationError);

    // A valid patch keeps every other field and bumps the revision.
    let updated = settings
        .with_patch(&json!({"high_frequency": {"min_count": 9}, "half_life_days": 14}))
        .expect("valid patch");
    assert_eq!(updated.high_frequency.min_count, 9);
    assert_eq!(updated.high_frequency.min_active_days, 3);
    assert_eq!(updated.half_life_days, 14);
    assert_eq!(updated.settings_revision, 2);
}

#[test]
fn settings_hash_is_stable_and_semantic() {
    let first = MemorySettings::default();
    let second = MemorySettings::default();
    assert_eq!(first.settings_hash(), second.settings_hash());
    let changed =
        merge_memory_settings(&first, &json!({"half_life_days": 14})).expect("merge half life");
    assert_ne!(changed.settings_hash(), first.settings_hash());
    assert!(changed.settings_hash().starts_with("sha256:"));
}

#[test]
fn corrupt_settings_payloads_fall_back_to_safe_defaults() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    for raw in [
        "not-json",
        "[]",
        r#"{"version":2}"#,
        r#"{"burst_seconds":0}"#,
        r#"{"unknown_key":true}"#,
        r#"{"time_zone":"Mars/Olympus"}"#,
    ] {
        db.write(|tx| {
            tx.execute(
                "INSERT INTO app_metadata(key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![MEMORY_SETTINGS_KEY, raw],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("write corrupt payload");
        let loaded = db.read(load_memory_settings).expect("load corrupt payload");
        assert_eq!(loaded, MemorySettings::default(), "payload {raw}");
    }

    // A non-text metadata value is corruption too, not a database error.
    db.write(|tx| {
        tx.execute(
            "INSERT INTO app_metadata(key, value) VALUES (?1, 42) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![MEMORY_SETTINGS_KEY],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("write numeric payload");
    assert_eq!(
        db.read(load_memory_settings).expect("load numeric payload"),
        MemorySettings::default()
    );
}

#[test]
fn partial_settings_default_collection_on_and_keep_an_explicit_off() {
    // Product decision 3: a payload that predates the key (or omits it) is
    // treated as collecting, while query text stays off.
    let legacy = json!({"version": 1, "half_life_days": 14});
    let loaded = MemorySettings::from_value(&legacy).expect("legacy payload");
    assert!(loaded.demand_collection_enabled);
    assert!(!loaded.store_query_text);
    assert_eq!(loaded.half_life_days, 14);

    // An explicit `false` is never overridden by the new default.
    let explicit = json!({"version": 1, "demand_collection_enabled": false});
    let opted_out = MemorySettings::from_value(&explicit).expect("explicit opt-out payload");
    assert!(!opted_out.demand_collection_enabled);

    // The same holds after a round trip through the database.
    let dir = TempDataDir::new();
    let db = open(&dir);
    db.write(|tx| {
        save_memory_settings(
            tx,
            &MemorySettings {
                demand_collection_enabled: false,
                ..MemorySettings::default()
            },
        )
    })
    .expect("persist the opt-out");
    let reloaded = db.read(load_memory_settings).expect("reload the opt-out");
    assert!(!reloaded.demand_collection_enabled);
    assert!(!reloaded.store_query_text);
}

#[test]
fn settings_load_reports_database_errors() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    db.write(|tx| {
        tx.execute("DROP TABLE app_metadata", [])
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("drop metadata table");
    let error = db
        .read(load_memory_settings)
        .expect_err("database error must not be hidden");
    assert_eq!(error.code(), ErrorCode::StorageError);
}

#[test]
fn settings_update_invalidates_derivations_in_one_transaction() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_ready_snapshot_and_cursor(&db);
    // Collection is on by default; persist an explicit opt-out first so this
    // test still exercises the off -> on transition, its audit row and the
    // revision bump.
    db.write(|tx| {
        save_memory_settings(
            tx,
            &MemorySettings {
                demand_collection_enabled: false,
                ..MemorySettings::default()
            },
        )
    })
    .expect("seed a collection-off library");
    let now = now();
    let update = db
        .write(|tx| {
            let current = load_memory_settings(tx)?;
            apply_memory_settings_update(
                tx,
                &current,
                &json!({"demand_collection_enabled": true, "store_query_text": true}),
                "user",
                now,
            )
        })
        .expect("apply settings update");
    assert!(update.settings.demand_collection_enabled);
    assert!(update.settings.store_query_text);
    assert_eq!(update.settings.settings_revision, 2);
    assert_eq!(update.snapshots_marked_stale, 1);
    assert_eq!(update.cursors_removed, 1);
    assert_eq!(update.outbox_sequence, Some(1));

    let snapshot_state = db
        .read(|conn| {
            conn.query_row(
                "SELECT state, stale_at FROM memory_snapshots WHERE id = ?1",
                [SNAPSHOT_ID],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("read snapshot");
    assert_eq!(snapshot_state.0, "stale");
    assert_eq!(snapshot_state.1, Some(ts_to_micros(now)));
    assert_eq!(count(&db, "memory_cursors"), 0);

    let operations = db
        .read(|conn| {
            let mut statement = conn
                .prepare("SELECT operation, details_json FROM memory_audit ORDER BY operation")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| IwError::storage(error.to_string()))?;
            let mut collected = Vec::new();
            for row in rows {
                collected.push(row.map_err(|error| IwError::storage(error.to_string()))?);
            }
            Ok(collected)
        })
        .expect("read audit rows");
    let names: Vec<&str> = operations.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "collection_enabled",
            "query_text_enabled",
            "settings_update"
        ]
    );
    for (operation, details) in &operations {
        assert!(!details.contains("contract renewals"), "{operation} leaked");
        assert!(!details.contains('/'), "{operation} leaked a path");
        assert!(!details.contains("iwmem1."), "{operation} leaked a ref");
    }
    assert!(operations
        .iter()
        .any(|(operation, details)| operation == "settings_update"
            && details.contains("settings_revision")));

    let (aggregate_type, operation, payload_json, watermark_json, status) = db
        .read(|conn| {
            conn.query_row(
                "SELECT aggregate_type, operation, payload_json, watermark_json, status \
                 FROM memory_outbox",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                },
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("read settings outbox row");
    assert_eq!(aggregate_type, "memory_settings");
    assert_eq!(operation, "update");
    assert_eq!(status, "pending");
    let payload: Value = serde_json::from_str(&payload_json).expect("payload json");
    assert_eq!(payload["settings_revision"], json!(2));
    let watermark: Value = serde_json::from_str(&watermark_json).expect("watermark json");
    assert_eq!(watermark["settings_revision"], json!(2));
    assert_eq!(
        watermark["settings_hash"].as_str(),
        Some(update.settings.settings_hash().as_str())
    );
    assert_eq!(
        db.read(load_memory_settings).expect("reload settings"),
        update.settings
    );
}

#[test]
fn settings_update_rolls_back_entirely() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    seed_ready_snapshot_and_cursor(&db);
    let now = now();
    let outcome = db.write(|tx| {
        let current = load_memory_settings(tx)?;
        apply_memory_settings_update(
            tx,
            &current,
            &json!({"demand_collection_enabled": true}),
            "user",
            now,
        )?;
        Err::<(), _>(IwError::new(ErrorCode::InternalError, "simulated failure"))
    });
    assert!(outcome.is_err());

    assert_eq!(
        db.read(load_memory_settings)
            .expect("settings after rollback"),
        MemorySettings::default()
    );
    assert_eq!(count(&db, "memory_outbox"), 0);
    assert_eq!(count(&db, "memory_audit"), 0);
    assert_eq!(count(&db, "memory_cursors"), 1);
    let state: String = db
        .read(|conn| {
            conn.query_row(
                "SELECT state FROM memory_snapshots WHERE id = ?1",
                [SNAPSHOT_ID],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("snapshot state");
    assert_eq!(state, "ready");
}

// ---------------------------------------------------------------------------
// Outbox and checkpoints
// ---------------------------------------------------------------------------

#[test]
fn outbox_append_is_idempotent_and_ordered() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let outbox = MemoryOutbox;
    let now = now();
    let payload_one = map(&[("revision", json!(1))]);
    let watermark_one = map(&[("item_revision", json!(1))]);
    let payload_two = map(&[("revision", json!(2))]);
    let watermark_two = map(&[("item_revision", json!(2))]);
    let append = item_append;
    let (first, duplicate, second) = db
        .write(|tx| {
            let first = outbox.append(tx, append(&payload_one, &watermark_one), now)?;
            let duplicate = outbox.append(tx, append(&payload_one, &watermark_one), now)?;
            let second = outbox.append(tx, append(&payload_two, &watermark_two), now)?;
            Ok((first, duplicate, second))
        })
        .expect("append outbox rows");
    assert_eq!(first, Some(1));
    assert_eq!(duplicate, None);
    assert_eq!(second, Some(2));

    let pending = db
        .read(|conn| outbox.pending(conn, 100, now))
        .expect("pending rows");
    assert_eq!(
        pending.iter().map(|row| row.sequence).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(pending
        .iter()
        .all(|row| row.status == MemoryOutboxStatus::Pending));
    let stats = db.read(|conn| outbox.stats(conn)).expect("outbox stats");
    assert_eq!(stats.head_sequence, 2);
    assert_eq!(stats.counts.get("pending"), Some(&2));

    db.write(|tx| outbox.mark_done(tx, &[1], &[PROJECTION_DEMANDS], now))
        .expect("mark done");
    let (checkpoint, lag, pending) = db
        .read(|conn| {
            Ok((
                outbox.checkpoint(conn, PROJECTION_DEMANDS)?,
                outbox.lag(conn, PROJECTION_DEMANDS)?,
                outbox.pending(conn, 100, now)?,
            ))
        })
        .expect("read checkpoint state");
    assert_eq!(checkpoint, 1);
    assert_eq!(lag, 1);
    assert_eq!(
        pending.iter().map(|row| row.sequence).collect::<Vec<_>>(),
        vec![2]
    );
}

#[test]
fn outbox_failure_paths_and_checkpoint_edges() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let outbox = MemoryOutbox;
    let now = now();
    let first = db
        .write(|tx| {
            outbox.ensure_checkpoints(tx, now)?;
            let checkpoint = outbox.checkpoint(tx, PROJECTION_DEMANDS)?;
            assert_eq!(checkpoint, 0);
            for projection in MEMORY_PROJECTIONS {
                assert_eq!(outbox.checkpoint(tx, projection)?, 0);
            }
            outbox.append(
                tx,
                OutboxAppend {
                    aggregate_type: "memory_settings",
                    aggregate_id: "memory_settings",
                    operation: "update",
                    payload: Some(&map(&[("settings_revision", json!(2))])),
                    watermark: None,
                },
                now,
            )
        })
        .expect("append settings row")
        .expect("new sequence");
    assert_eq!(first, 1);

    db.write(|tx| outbox.mark_failed(tx, first, "projection_failed", Some(30), now))
        .expect("requeue with delay");
    let row = db
        .read(|conn| outbox.get(conn, first))
        .expect("read row")
        .expect("row");
    assert_eq!(row.status, MemoryOutboxStatus::Pending);
    assert_eq!(row.last_error_code.as_deref(), Some("projection_failed"));
    assert_eq!(
        row.available_at,
        now.checked_add_signed(chrono::TimeDelta::seconds(30))
            .expect("retry time")
    );
    assert!(db
        .read(|conn| outbox.pending(conn, 100, now))
        .expect("pending now")
        .is_empty());

    db.write(|tx| outbox.mark_failed(tx, first, "projection_failed", None, now))
        .expect("terminal failure");
    let row = db
        .read(|conn| outbox.get(conn, first))
        .expect("read row")
        .expect("row");
    assert_eq!(row.status, MemoryOutboxStatus::Failed);
    assert!(row.processed_at.is_some());

    let second = db
        .write(|tx| {
            outbox.append(
                tx,
                OutboxAppend {
                    aggregate_type: "memory_event",
                    aggregate_id: "event-1",
                    operation: "recorded",
                    payload: None,
                    watermark: None,
                },
                now,
            )
        })
        .expect("append event row")
        .expect("new sequence");
    assert_eq!(second, 2);
    db.write(|tx| outbox.mark_done(tx, &[second], &[PROJECTION_DEMANDS], now))
        .expect("mark done");
    let (checkpoint, lag, stats) = db
        .read(|conn| {
            Ok((
                outbox.checkpoint(conn, PROJECTION_DEMANDS)?,
                outbox.lag(conn, PROJECTION_DEMANDS)?,
                outbox.stats(conn)?,
            ))
        })
        .expect("checkpoint state");
    assert_eq!(checkpoint, 2);
    assert_eq!(lag, 0);
    assert_eq!(stats.counts.get("failed"), Some(&1));
    assert_eq!(stats.counts.get("done"), Some(&1));
    assert_eq!(stats.checkpoints.get(PROJECTION_DEMANDS), Some(&2));

    // Checkpoints only move forward.
    db.write(|tx| {
        assert_eq!(
            outbox.advance_checkpoint(tx, PROJECTION_DEMANDS, 5, now)?,
            5
        );
        assert_eq!(
            outbox.advance_checkpoint(tx, PROJECTION_DEMANDS, 3, now)?,
            5
        );
        Ok(())
    })
    .expect("monotonic checkpoint");

    let pruned = db
        .write(|tx| outbox.prune_done(tx, 2))
        .expect("prune done rows");
    assert_eq!(pruned, 1);
    assert!(db
        .read(|conn| outbox.get(conn, 2))
        .expect("get pruned")
        .is_none());
    assert!(db
        .read(|conn| outbox.get(conn, 1))
        .expect("get failed")
        .is_some());
}

#[test]
fn outbox_rejects_invalid_arguments() {
    let dir = TempDataDir::new();
    let db = open(&dir);
    let outbox = MemoryOutbox;
    let now = now();
    db.write(|tx| {
        let empty = outbox.append(
            tx,
            OutboxAppend {
                aggregate_type: " ",
                aggregate_id: "memory_settings",
                operation: "update",
                payload: None,
                watermark: None,
            },
            now,
        );
        assert!(empty.is_err());
        let long_id = outbox.append(
            tx,
            OutboxAppend {
                aggregate_type: "item",
                aggregate_id: &"x".repeat(81),
                operation: "upsert",
                payload: None,
                watermark: None,
            },
            now,
        );
        assert!(long_id.is_err());
        Ok(())
    })
    .expect("invalid append calls");

    assert!(db.read(|conn| outbox.pending(conn, 0, now)).is_err());
    let sequence = db
        .write(|tx| {
            outbox.append(
                tx,
                OutboxAppend {
                    aggregate_type: "item",
                    aggregate_id: "item-1",
                    operation: "upsert",
                    payload: None,
                    watermark: None,
                },
                now,
            )
        })
        .expect("append row")
        .expect("sequence");
    assert!(db
        .write(|tx| outbox.mark_failed(tx, sequence, "boom", Some(0), now))
        .is_err());
    assert!(db
        .write(|tx| outbox.advance_checkpoint(tx, PROJECTION_DEMANDS, -1, now))
        .is_err());
}

// ---------------------------------------------------------------------------
// Time zones and windows
// ---------------------------------------------------------------------------

#[test]
fn window_uses_local_calendar_days() {
    let zone = resolve_time_zone("Asia/Shanghai").expect("shanghai");
    let as_of = now();
    let (start, end) = window_bounds(as_of, 30, &zone).expect("window");
    assert_eq!(end, as_of);
    assert_eq!(start, ts(2026, 10, 28, 12, 0));
    assert_eq!(end - start, chrono::TimeDelta::days(30));
    let (previous_start, previous_end) =
        previous_window_bounds(as_of, 30, &zone).expect("previous window");
    assert_eq!(previous_end, start);
    assert_eq!(previous_start, ts(2026, 9, 28, 12, 0));
    assert_eq!(
        utc_subtract_days(end, 30, &zone).expect("subtract days"),
        start
    );
    assert!(window_bounds(as_of, 0, &zone).is_err());
}

#[test]
fn window_across_dst_end_is_twenty_five_hours() {
    let zone = resolve_time_zone("America/New_York").expect("new york");
    let as_of = ts(2026, 11, 1, 12, 0);
    let (start, end) = window_bounds(as_of, 1, &zone).expect("dst window");
    assert_eq!(end, as_of);
    assert_eq!(start, ts(2026, 10, 31, 11, 0));
    assert_eq!(end - start, chrono::TimeDelta::hours(25));
}

#[test]
fn nonexistent_and_ambiguous_local_times_are_stable() {
    let zone = resolve_time_zone("Europe/Berlin").expect("berlin");
    let gap = chrono::NaiveDate::from_ymd_opt(2026, 3, 29)
        .and_then(|date| date.and_hms_opt(2, 30, 0))
        .expect("gap wall time");
    assert_eq!(
        local_to_utc(gap, &zone).expect("gap resolution"),
        ts(2026, 3, 29, 1, 0)
    );
    let overlap = chrono::NaiveDate::from_ymd_opt(2026, 10, 25)
        .and_then(|date| date.and_hms_opt(2, 30, 0))
        .expect("overlap wall time");
    assert_eq!(
        local_to_utc(overlap, &zone).expect("overlap resolution"),
        ts(2026, 10, 25, 0, 30)
    );
}

#[test]
fn builtin_rules_cover_the_python_cities() {
    for name in [
        "Europe/London",
        "Europe/Berlin",
        "Europe/Paris",
        "America/New_York",
        "America/Chicago",
        "Asia/Shanghai",
        "Asia/Tokyo",
        "Australia/Sydney",
    ] {
        let zone = resolve_time_zone(name).expect("built-in zone");
        assert_eq!(zone.name(), name);
    }
    for alias in ["UTC", "GMT", "Etc/UTC", "Z"] {
        let zone = resolve_time_zone(alias).expect("utc alias");
        assert_eq!(zone.name(), "UTC", "alias {alias}");
    }

    let shanghai = resolve_time_zone("Asia/Shanghai").expect("shanghai");
    assert_eq!(
        local_day(ts(2026, 11, 27, 20, 0), &shanghai),
        ts(2026, 11, 28, 0, 0).date_naive()
    );
    let tokyo = resolve_time_zone("Asia/Tokyo").expect("tokyo");
    assert_eq!(
        local_day(ts(2026, 11, 27, 16, 0), &tokyo),
        ts(2026, 11, 28, 0, 0).date_naive()
    );

    // Sydney's southern-hemisphere DST keeps the local day stable.
    let sydney = resolve_time_zone("Australia/Sydney").expect("sydney");
    let (start, end) = window_bounds(ts(2026, 4, 5, 12, 0), 1, &sydney).expect("au window");
    assert_eq!(end - start, chrono::TimeDelta::hours(25));
    assert_eq!(start, ts(2026, 4, 4, 11, 0));
    assert_eq!(
        active_day_count(
            vec![ts(2026, 11, 27, 1, 0), ts(2026, 11, 27, 20, 0)],
            &sydney
        ),
        2
    );
}

#[test]
fn unknown_time_zone_is_a_stable_memory_error() {
    let error = resolve_time_zone("Nowhere/Special").expect_err("unknown zone");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("time_zone")
    );
    assert!(error.details().get("time_zone").is_none());

    let error = resolve_time_zone(r"C:\Users\Private\zone").expect_err("path-shaped zone");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    let rendered = format!("{error:?}");
    assert!(!rendered.contains("Private"), "{rendered}");
}

#[test]
fn system_time_zone_honours_the_environment_then_the_local_offset() {
    {
        let _guard = EnvVarGuard::set("INFOWORLD_TIME_ZONE", "Asia/Shanghai");
        let zone = resolve_time_zone("system").expect("environment zone");
        assert_eq!(zone.name(), "Asia/Shanghai");
    }
    {
        let _guard = EnvVarGuard::remove("INFOWORLD_TIME_ZONE");
        let zone = resolve_time_zone("system").expect("local fallback");
        assert!(
            zone.name().starts_with("UTC"),
            "local fallback name: {}",
            zone.name()
        );
    }
    {
        let _guard = EnvVarGuard::set("TZ", "Europe/Berlin");
        let zone = resolve_time_zone("system").expect("TZ zone");
        assert_eq!(zone.name(), "Europe/Berlin");
    }
    {
        let _guard = EnvVarGuard::remove("TZ");
        let zone = resolve_time_zone("system").expect("local fallback");
        assert!(zone.name().starts_with("UTC"));
    }
}

#[test]
fn utc_micros_round_trip_through_rfc3339() {
    let instant = Utc
        .timestamp_micros(NOW_MICROS + 500_000)
        .single()
        .expect("micro timestamp");
    let text = format_utc_micros(instant);
    assert_eq!(text, "2026-11-27T12:00:00.500000+00:00");
    assert_eq!(parse_utc_micros(&text).expect("parse"), instant);
    assert_eq!(
        parse_utc_micros("2026-11-27T20:00:00+08:00").expect("offset parse"),
        now()
    );
    // Sub-microsecond precision is truncated, matching storage.
    let rounded = parse_utc_micros("2026-11-27T12:00:00.123456789Z").expect("nanosecond parse");
    assert_eq!(rounded.timestamp_subsec_nanos(), 123_456_000);
    assert!(parse_utc_micros("not a timestamp").is_err());
    assert!(parse_utc_micros("2026-11-27T12:00:00").is_err());
}
