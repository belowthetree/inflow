//! M6 T1 behaviour-event tests: opt-in, idempotency, bursts, privacy,
//! transactionality and retention.
//!
//! Every test runs against a real SQLite database and data directory inside an
//! [`inflow_testkit::TempDataDir`].

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::params;
use serde_json::{Map, Value};

use inflow_domain::{ErrorCode, IwError, Result as IwResult};
use inflow_memory::{
    format_utc_micros, observation_started_at, subject_hash, subject_json, EventDto,
    EventListQuery, EventRequest, MemoryEventService, MemorySettings, SUPPRESSION_KEY_FILENAME,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

const NOW_MICROS: i64 = 1_795_780_800_000_000;
const SUPPRESSION_ID: &str = "123e4567-e89b-42d3-a456-426614174002";
const QUERY: &str = "contract renewals for next quarter";

fn now() -> DateTime<Utc> {
    Utc.timestamp_micros(NOW_MICROS)
        .single()
        .expect("valid timestamp")
}

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_micros(NOW_MICROS + seconds * 1_000_000)
        .single()
        .expect("valid timestamp")
}

fn enabled() -> MemorySettings {
    MemorySettings {
        demand_collection_enabled: true,
        time_zone: "UTC".to_owned(),
        ..MemorySettings::default()
    }
}

fn disabled() -> MemorySettings {
    // Collection is on by default, so every "disabled" fixture opts out
    // explicitly instead of relying on the default.
    MemorySettings {
        demand_collection_enabled: false,
        time_zone: "UTC".to_owned(),
        ..MemorySettings::default()
    }
}

fn query_text_enabled() -> MemorySettings {
    MemorySettings {
        demand_collection_enabled: true,
        store_query_text: true,
        time_zone: "UTC".to_owned(),
        ..MemorySettings::default()
    }
}

fn filter(kind: &str, value: &str) -> Map<String, Value> {
    let mut output = Map::new();
    output.insert("type".to_owned(), Value::String(kind.to_owned()));
    output.insert("value".to_owned(), Value::String(value.to_owned()));
    output
}

fn subject(kind: &str, value: &str) -> Vec<Map<String, Value>> {
    vec![filter(kind, value)]
}

fn event(action_id: &str, event_type: &str) -> EventRequest {
    EventRequest::new(action_id, event_type)
}

fn fixture() -> (TempDataDir, Db, MemoryEventService) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open database");
    let service = MemoryEventService::new(dir.path());
    (dir, db, service)
}

fn record(
    db: &Db,
    service: &MemoryEventService,
    request: &EventRequest,
    settings: &MemorySettings,
    occurred_now: DateTime<Utc>,
) -> IwResult<Option<EventDto>> {
    db.write(|tx| service.record(tx, request, settings, occurred_now))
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

fn observation(db: &Db) -> Option<DateTime<Utc>> {
    db.read(observation_started_at)
        .expect("read observation watermark")
}

fn event_times(db: &Db) -> (i64, i64) {
    db.read(|conn| {
        conn.query_row(
            "SELECT captured_at, occurred_at FROM memory_events \
             ORDER BY occurred_at LIMIT 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(|error| IwError::storage(error.to_string()))
    })
    .expect("read event times")
}

fn event_privacy_columns(db: &Db) -> (Option<String>, String, String) {
    db.read(|conn| {
        conn.query_row(
            "SELECT query_text, security_level, cloud_policy FROM memory_events \
             ORDER BY occurred_at LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .map_err(|error| IwError::storage(error.to_string()))
    })
    .expect("read event privacy columns")
}

fn burst_fingerprints(db: &Db) -> Vec<Option<String>> {
    db.read(|conn| {
        let mut statement = conn
            .prepare("SELECT burst_fingerprint FROM memory_events ORDER BY occurred_at, created_at")
            .map_err(|error| IwError::storage(error.to_string()))?;
        let rows = statement
            .query_map([], |row| row.get::<_, Option<String>>(0))
            .map_err(|error| IwError::storage(error.to_string()))?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row.map_err(|error| IwError::storage(error.to_string()))?);
        }
        Ok(collected)
    })
    .expect("read burst fingerprints")
}

fn event_actions(db: &Db) -> Vec<String> {
    db.read(|conn| {
        let mut statement = conn
            .prepare("SELECT action_id FROM memory_events ORDER BY occurred_at, created_at")
            .map_err(|error| IwError::storage(error.to_string()))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| IwError::storage(error.to_string()))?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row.map_err(|error| IwError::storage(error.to_string()))?);
        }
        Ok(collected)
    })
    .expect("read action ids")
}

// ---------------------------------------------------------------------------
// Opt-in
// ---------------------------------------------------------------------------

#[test]
fn disabled_collection_writes_nothing_and_creates_no_key() {
    let (dir, db, service) = fixture();
    let request = event("action-1", "search");
    assert!(record(&db, &service, &request, &disabled(), now())
        .expect("disabled record")
        .is_none());
    // Disabled learning is checked before payload validation at all.
    let secret = EventRequest {
        security_level: "secret".to_owned(),
        ..event("action-secret", "search")
    };
    assert!(record(&db, &service, &secret, &disabled(), now())
        .expect("disabled secret record")
        .is_none());

    assert_eq!(count(&db, "memory_events"), 0);
    assert_eq!(count(&db, "memory_outbox"), 0);
    assert_eq!(observation(&db), None);
    assert!(!dir.join(SUPPRESSION_KEY_FILENAME).exists());
    assert!(db
        .read(|conn| service.find_by_action(conn, "action-1"))
        .expect("find action")
        .is_none());
}

#[test]
fn enabling_collection_only_records_events_after_enable() {
    let (_dir, db, service) = fixture();
    let before = EventRequest {
        occurred_at: Some(at(-3 * 86_400)),
        ..event("before-1", "search")
    };
    assert!(record(&db, &service, &before, &disabled(), at(-3 * 86_400))
        .expect("disabled before")
        .is_none());
    let after = event("after-1", "search");
    let recorded = record(&db, &service, &after, &enabled(), now())
        .expect("enabled record")
        .expect("recorded dto");
    assert_eq!(recorded.action_id, "after-1");
    assert_eq!(event_actions(&db), vec!["after-1".to_owned()]);
    assert_eq!(observation(&db), Some(now()));
    assert_eq!(count(&db, "memory_outbox"), 1);
}

// ---------------------------------------------------------------------------
// action_id idempotency
// ---------------------------------------------------------------------------

#[test]
fn action_replay_returns_original_and_never_refreshes_times() {
    let (_dir, db, service) = fixture();
    let request = EventRequest {
        session_id: Some("session-1".to_owned()),
        filters: subject("category", "contract"),
        query_text: Some(QUERY.to_owned()),
        ..event("action-1", "search")
    };
    let first = record(&db, &service, &request, &enabled(), now())
        .expect("first record")
        .expect("first dto");
    let before = event_times(&db);

    let retry = record(&db, &service, &request, &enabled(), at(600))
        .expect("replay")
        .expect("replay dto");
    assert_eq!(retry, first);
    assert_eq!(event_times(&db), before);
    assert_eq!(count(&db, "memory_events"), 1);
    assert_eq!(count(&db, "memory_outbox"), 1);
}

#[test]
fn action_replay_with_different_payload_conflicts() {
    let (_dir, db, service) = fixture();
    let request = EventRequest {
        session_id: Some("session-1".to_owned()),
        filters: subject("category", "contract"),
        ..event("action-1", "search")
    };
    record(&db, &service, &request, &enabled(), now())
        .expect("first record")
        .expect("first dto");
    let conflicts = [
        EventRequest {
            filters: subject("tag", "invoice"),
            ..request.clone()
        },
        EventRequest {
            occurred_at: Some(at(-300)),
            ..request.clone()
        },
        EventRequest {
            event_type: "ask".to_owned(),
            ..request.clone()
        },
    ];
    for conflict in conflicts {
        let error =
            record(&db, &service, &conflict, &enabled(), now()).expect_err("payload conflict");
        assert_eq!(error.code(), ErrorCode::MemoryActionConflict);
        assert_eq!(
            error.details().get("action_id").and_then(Value::as_str),
            Some("action-1")
        );
    }
    assert_eq!(count(&db, "memory_events"), 1);
}

// ---------------------------------------------------------------------------
// Burst folding
// ---------------------------------------------------------------------------

#[test]
fn burst_inside_one_session_is_folded_and_linked() {
    let (_dir, db, service) = fixture();
    let request = |action_id: &str, session_id: &str| EventRequest {
        session_id: Some(session_id.to_owned()),
        filters: subject("category", "contract"),
        query_text: Some(QUERY.to_owned()),
        ..event(action_id, "search")
    };
    let first = record(
        &db,
        &service,
        &request("action-1", "session-1"),
        &enabled(),
        now(),
    )
    .expect("first")
    .expect("first dto");
    let duplicate = record(
        &db,
        &service,
        &request("action-2", "session-1"),
        &enabled(),
        at(30),
    )
    .expect("duplicate")
    .expect("duplicate dto");
    assert!(!duplicate.is_counted);
    assert_eq!(
        duplicate.duplicate_of_event_id.as_deref(),
        Some(first.event_id.as_str())
    );
    // A repeat inside 60s of the previous repetition keeps folding: the whole
    // burst chain collapses while the cadence stays below the window.
    let chained = record(
        &db,
        &service,
        &request("action-3", "session-1"),
        &enabled(),
        at(59),
    )
    .expect("chained")
    .expect("chained dto");
    assert!(!chained.is_counted);
    assert_eq!(
        chained.duplicate_of_event_id.as_deref(),
        Some(duplicate.event_id.as_str())
    );
    // Once the cadence slows past the window it is new behaviour.
    let later = record(
        &db,
        &service,
        &request("action-4", "session-1"),
        &enabled(),
        at(120),
    )
    .expect("later")
    .expect("later dto");
    assert!(later.is_counted);
    assert!(later.duplicate_of_event_id.is_none());
    // The same question in a different session is genuinely new behaviour.
    let other_session = record(
        &db,
        &service,
        &request("action-5", "session-2"),
        &enabled(),
        at(130),
    )
    .expect("other session")
    .expect("other session dto");
    assert!(other_session.is_counted);
    assert_eq!(count(&db, "memory_outbox"), 5);
}

#[test]
fn burst_fingerprint_separates_real_queries() {
    let (_dir, db, service) = fixture();
    let make = |action_id: &str, query: &str, occurred_at: DateTime<Utc>| EventRequest {
        session_id: Some("session-1".to_owned()),
        filters: subject("category", "contract"),
        query_text: Some(query.to_owned()),
        occurred_at: Some(occurred_at),
        ..event(action_id, "search")
    };
    let first = record(
        &db,
        &service,
        &make("action-1", QUERY, now()),
        &enabled(),
        now(),
    )
    .expect("first")
    .expect("first dto");
    let different = record(
        &db,
        &service,
        &make("action-2", "latest invoices awaiting approval", at(20)),
        &enabled(),
        at(20),
    )
    .expect("different query")
    .expect("different dto");
    assert!(first.is_counted);
    assert!(different.is_counted);
    assert!(different.duplicate_of_event_id.is_none());

    let subject = subject_json(&subject("category", "contract")).expect("subject json");
    let fingerprint_a = service
        .burst_fingerprint("search", "retrieve", &subject, Some(QUERY))
        .expect("fingerprint a");
    let fingerprint_b = service
        .burst_fingerprint(
            "search",
            "retrieve",
            &subject,
            Some("  contract   renewals for next quarter "),
        )
        .expect("fingerprint b");
    let fingerprint_c = service
        .burst_fingerprint(
            "search",
            "retrieve",
            &subject,
            Some("latest invoices awaiting approval"),
        )
        .expect("fingerprint c");
    assert_eq!(fingerprint_a, fingerprint_b);
    assert_ne!(fingerprint_a, fingerprint_c);
    assert_eq!(fingerprint_a.len(), 64);
    assert!(service
        .burst_fingerprint("search", "not-an-intent", &subject, None)
        .is_err());
}

#[test]
fn null_session_never_folds() {
    let (dir, db, service) = fixture();
    let request = |action_id: &str, occurred_at: DateTime<Utc>| EventRequest {
        filters: subject("category", "contract"),
        query_text: Some(QUERY.to_owned()),
        occurred_at: Some(occurred_at),
        ..event(action_id, "search")
    };
    let first = record(
        &db,
        &service,
        &request("action-1", now()),
        &enabled(),
        now(),
    )
    .expect("first")
    .expect("first dto");
    let second = record(
        &db,
        &service,
        &request("action-2", at(10)),
        &enabled(),
        at(10),
    )
    .expect("second")
    .expect("second dto");
    assert!(first.session_id.is_none());
    assert!(second.is_counted);
    assert!(second.duplicate_of_event_id.is_none());
    assert_eq!(burst_fingerprints(&db), vec![None, None]);
    // A session-less event has no per-session signal and needs no key.
    assert!(!dir.join(SUPPRESSION_KEY_FILENAME).exists());
}

// ---------------------------------------------------------------------------
// Promotion eligibility and query privacy
// ---------------------------------------------------------------------------

#[test]
fn open_is_never_promotion_eligible() {
    let (_dir, db, service) = fixture();
    let opened = EventRequest {
        promotion_eligible: Some(true),
        ..event("action-1", "open")
    };
    let opened = record(&db, &service, &opened, &enabled(), now())
        .expect("open event")
        .expect("open dto");
    assert!(!opened.promotion_eligible);
    let searched = record(
        &db,
        &service,
        &event("action-2", "search"),
        &enabled(),
        at(1),
    )
    .expect("search event")
    .expect("search dto");
    assert!(searched.promotion_eligible);
    let opted_out = EventRequest {
        promotion_eligible: Some(false),
        ..event("action-3", "update")
    };
    let opted_out = record(&db, &service, &opted_out, &enabled(), at(2))
        .expect("opted out event")
        .expect("opted out dto");
    assert!(!opted_out.promotion_eligible);
}

#[test]
fn query_text_is_dropped_by_default_and_never_returned() {
    let (_dir, db, service) = fixture();
    let request = EventRequest {
        session_id: Some("session-1".to_owned()),
        query_text: Some(QUERY.to_owned()),
        ..event("action-1", "search")
    };
    let dto = record(&db, &service, &request, &enabled(), now())
        .expect("record")
        .expect("dto");
    let serialized = serde_json::to_string(&dto).expect("serialize dto");
    assert!(!serialized.contains(QUERY));
    assert!(dto.session_id.is_some());
    let (query_text, security_level, cloud_policy) = event_privacy_columns(&db);
    assert_eq!(query_text, None);
    assert_eq!(security_level, "normal");
    assert_eq!(cloud_policy, "local_only");
}

#[test]
fn stored_query_text_is_private_and_never_returned() {
    let (_dir, db, service) = fixture();
    let request = EventRequest {
        session_id: Some("session-1".to_owned()),
        filters: subject("category", "contract"),
        query_text: Some("  contract   renewals for next quarter ".to_owned()),
        security_level: "normal".to_owned(),
        cloud_policy: "cloud_allowed".to_owned(),
        ..event("action-1", "search")
    };
    let dto = record(&db, &service, &request, &query_text_enabled(), now())
        .expect("record")
        .expect("dto");
    let (query_text, security_level, cloud_policy) = event_privacy_columns(&db);
    assert_eq!(query_text.as_deref(), Some(QUERY));
    assert_eq!(security_level, "private");
    assert_eq!(cloud_policy, "local_only");

    let stored = db
        .read(|conn| service.find_by_action(conn, "action-1"))
        .expect("find")
        .expect("stored dto");
    let listing = db
        .read(|conn| service.list_events(conn, &EventListQuery::default()))
        .expect("list");
    for payload in [&dto, &stored, &listing[0]] {
        let serialized = serde_json::to_string(payload).expect("serialize");
        assert!(!serialized.contains(QUERY));
        assert!(!serialized.contains("query_text"));
    }
}

#[test]
fn secret_events_are_refused() {
    let (_dir, db, service) = fixture();
    let request = EventRequest {
        filters: subject("category", "contract"),
        security_level: "secret".to_owned(),
        ..event("action-1", "search")
    };
    let error = record(&db, &service, &request, &enabled(), now()).expect_err("secret refused");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("security_level")
    );
    assert_eq!(count(&db, "memory_events"), 0);
    assert_eq!(count(&db, "memory_outbox"), 0);
    assert_eq!(observation(&db), None);
}

// ---------------------------------------------------------------------------
// Transactionality
// ---------------------------------------------------------------------------

#[test]
fn event_and_outbox_are_written_in_one_transaction() {
    let (_dir, db, service) = fixture();
    let outcome = db.write(|tx| {
        service.record(tx, &event("action-1", "search"), &enabled(), now())?;
        Err::<(), _>(IwError::new(ErrorCode::InternalError, "simulated failure"))
    });
    assert!(outcome.is_err());
    assert_eq!(count(&db, "memory_events"), 0);
    assert_eq!(count(&db, "memory_outbox"), 0);
    assert_eq!(observation(&db), None);

    let recorded = record(
        &db,
        &service,
        &event("action-2", "search"),
        &enabled(),
        now(),
    )
    .expect("record")
    .expect("dto");
    let (aggregate_type, operation, watermark_json, status) = db
        .read(|conn| {
            conn.query_row(
                "SELECT aggregate_type, operation, watermark_json, status FROM memory_outbox",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("outbox row");
    assert_eq!(aggregate_type, "memory_event");
    assert_eq!(operation, "recorded");
    assert_eq!(status, "pending");
    let watermark: Value = serde_json::from_str(&watermark_json).expect("watermark json");
    assert_eq!(
        watermark["event_id"].as_str(),
        Some(recorded.event_id.as_str())
    );
    assert_eq!(
        watermark["occurred_at"].as_str(),
        Some(format_utc_micros(recorded.occurred_at).as_str())
    );
    assert_eq!(observation(&db), Some(now()));
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

#[test]
fn list_events_filters_and_windows() {
    let (_dir, db, service) = fixture();
    let first = EventRequest {
        session_id: Some("session-1".to_owned()),
        filters: subject("category", "contract"),
        occurred_at: Some(at(-2 * 86_400)),
        ..event("action-1", "search")
    };
    let second = EventRequest {
        session_id: Some("session-2".to_owned()),
        filters: subject("tag", "invoice"),
        occurred_at: Some(at(-86_400)),
        ..event("action-2", "search")
    };
    record(&db, &service, &first, &enabled(), at(-2 * 86_400)).expect("first");
    record(&db, &service, &second, &enabled(), at(-86_400)).expect("second");

    let contract_hash = subject_hash(&subject("category", "contract")).expect("subject hash");
    let (everything, filtered, by_subject, by_session, inside, outside, limited) = db
        .read(|conn| {
            Ok((
                service.list_events(conn, &EventListQuery::default())?,
                service.list_events(
                    conn,
                    &EventListQuery {
                        intent: Some("retrieve".to_owned()),
                        ..EventListQuery::default()
                    },
                )?,
                service.list_events(
                    conn,
                    &EventListQuery {
                        subject_hash: Some(contract_hash),
                        ..EventListQuery::default()
                    },
                )?,
                service.list_events(
                    conn,
                    &EventListQuery {
                        session_id: Some("session-2".to_owned()),
                        ..EventListQuery::default()
                    },
                )?,
                service.list_events(
                    conn,
                    &EventListQuery {
                        from_time: Some(at(-86_400)),
                        to_time: Some(now()),
                        ..EventListQuery::default()
                    },
                )?,
                service.list_events(
                    conn,
                    &EventListQuery {
                        from_time: Some(now()),
                        to_time: Some(at(86_400)),
                        ..EventListQuery::default()
                    },
                )?,
                service.list_events(
                    conn,
                    &EventListQuery {
                        limit: 1,
                        ..EventListQuery::default()
                    },
                )?,
            ))
        })
        .expect("list events");
    assert_eq!(
        everything
            .iter()
            .map(|event| event.action_id.as_str())
            .collect::<Vec<_>>(),
        vec!["action-2", "action-1"]
    );
    assert_eq!(filtered.len(), 2);
    assert_eq!(by_subject.len(), 1);
    assert_eq!(by_subject[0].action_id, "action-1");
    assert_eq!(by_session[0].action_id, "action-2");
    assert_eq!(inside[0].action_id, "action-2");
    assert!(outside.is_empty());
    assert_eq!(limited.len(), 1);
    let serialized = serde_json::to_string(&everything[0]).expect("serialize");
    assert!(!serialized.contains("query_text"));

    assert!(db
        .read(|conn| service.list_events(
            conn,
            &EventListQuery {
                limit: 0,
                ..EventListQuery::default()
            }
        ))
        .is_err());
}

// ---------------------------------------------------------------------------
// Retention
// ---------------------------------------------------------------------------

#[test]
fn cleanup_only_removes_expired_events() {
    let (_dir, db, service) = fixture();
    let old = |action_id: &str, occurred_at: DateTime<Utc>| EventRequest {
        session_id: Some("old-session".to_owned()),
        filters: subject("category", "contract"),
        query_text: Some(QUERY.to_owned()),
        occurred_at: Some(occurred_at),
        ..event(action_id, "search")
    };
    let old_first = record(
        &db,
        &service,
        &old("old-1", at(-200 * 86_400)),
        &enabled(),
        at(-200 * 86_400),
    )
    .expect("old event");
    let old_duplicate = record(
        &db,
        &service,
        &old("old-2", at(-200 * 86_400 + 30)),
        &enabled(),
        at(-200 * 86_400 + 30),
    )
    .expect("folded old event");
    assert!(old_first.is_some());
    assert!(old_duplicate.is_some());
    record(
        &db,
        &service,
        &EventRequest {
            filters: subject("category", "contract"),
            ..event("fresh-1", "search")
        },
        &enabled(),
        at(-10 * 86_400),
    )
    .expect("fresh event");
    db.write(|tx| {
        tx.execute(
            "INSERT INTO memory_suppressions(\
             id, signature, key_id, algorithm_version, reason_code, forgotten_at, created_at\
             ) VALUES (?1, ?2, ?3, 'suppression-v1', 'forget', ?4, ?4)",
            params![
                SUPPRESSION_ID,
                "a".repeat(64),
                "b".repeat(16),
                ts_to_micros(now()),
            ],
        )
        .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed suppression");

    let removed = db
        .write(|tx| {
            service.cleanup(
                tx,
                &MemorySettings {
                    demand_collection_enabled: true,
                    event_retention_days: 180,
                    time_zone: "UTC".to_owned(),
                    ..MemorySettings::default()
                },
                now(),
            )
        })
        .expect("cleanup");
    // The expired original and its folded duplicate are removed together.
    assert_eq!(removed, 2);
    assert_eq!(event_actions(&db), vec!["fresh-1".to_owned()]);
    assert_eq!(count(&db, "memory_suppressions"), 1);
    assert_eq!(count(&db, "memory_outbox"), 3);
}

#[test]
fn event_algorithm_version_and_subject_are_recorded() {
    let (_dir, db, service) = fixture();
    let searched = record(
        &db,
        &service,
        &event("action-1", "search"),
        &enabled(),
        now(),
    )
    .expect("search")
    .expect("search dto");
    assert_eq!(searched.algorithm_version, "event-v1");
    assert_eq!(searched.subject_type, "unknown");
    assert!(searched.subject.is_empty());
    let captured = record(
        &db,
        &service,
        &event("action-2", "capture"),
        &enabled(),
        at(1),
    )
    .expect("capture")
    .expect("capture dto");
    assert_eq!(captured.subject_type, "global");
    assert_eq!(captured.subject_id.as_deref(), Some("global"));
}
