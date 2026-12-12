//! `MemoryService` facade tests over a real temporary database.
//!
//! The facade is the only memory entry point the core and the Agent port use, so
//! these tests exercise the Python-shaped cross-module contract end to end:
//! defaults/gating, one-time events, entry create/correct/confirm/pin,
//! find/read + cursors, context, composition/completeness/demands, snapshot
//! bootstrap/rebuild, one-time forget tokens and authoritative-table safety.
//!
//! Every test opens real SQLite inside an [`inflow_testkit::TempDataDir`]; no test
//! touches the real data directory or a remote service.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::params;
use serde_json::{json, Value};

use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::queue::JobQueue;
use inflow_memory::{
    subject_filter, EventRequest, MemoryFindQuery, MemoryRebuildRequest, MemoryService,
    MemoryUpsertRequest, SUPPRESSION_KEY_FILENAME,
};
use inflow_storage::db::{ts_to_micros, Db};
use inflow_testkit::TempDataDir;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
        .single()
        .expect("valid timestamp")
}

struct Harness {
    dir: TempDataDir,
    db: Arc<Db>,
    service: MemoryService,
}

impl Harness {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.join("infoworld.db")).expect("open a fresh database"));
        let service = MemoryService::new(Arc::clone(&db), dir.path())
            .expect("build the memory service")
            .with_clock(Arc::new(now));
        Self { dir, db, service }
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

    fn insert_item(&self, item_id: &str) {
        self.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO items(id, title, primary_type, security_level, cloud_policy, \
                     current_revision, created_at, updated_at) \
                     VALUES (?1, 'Authoritative item', 'note', 'normal', 'local_only', 1, ?2, ?2)",
                    params![item_id, ts_to_micros(now())],
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
                Ok(())
            })
            .expect("insert item");
    }

    fn note(&self, title: &str, content: &str) -> Value {
        self.service
            .upsert(&MemoryUpsertRequest {
                kind: "note".to_owned(),
                title: title.to_owned(),
                content: content.to_owned(),
                ..MemoryUpsertRequest::default()
            })
            .expect("create a note")
    }

    fn token_for_forget(&self, entry_id: &str, revision: u32) -> String {
        let issued = self
            .service
            .request_confirmation("memory_forget", Some(entry_id), Some(revision), "local")
            .expect("issue a forget token");
        issued["confirmation_token"]
            .as_str()
            .expect("token")
            .to_owned()
    }

    fn read_events(&self) -> Vec<Value> {
        self.db
            .read(|conn| {
                let mut statement = conn
                    .prepare(
                        "SELECT action_id, event_type, intent, subject_type, subject_id, \
                     session_id, security_level, cloud_policy, query_text, promotion_eligible \
                     FROM memory_events ORDER BY occurred_at, created_at, id",
                    )
                    .map_err(|error| IwError::storage(error.to_string()))?;
                let rows = statement
                    .query_map([], |row| {
                        Ok(Value::Object(
                            [
                                ("action_id".to_owned(), json!(row.get::<_, String>(0)?)),
                                ("event_type".to_owned(), json!(row.get::<_, String>(1)?)),
                                ("intent".to_owned(), json!(row.get::<_, String>(2)?)),
                                ("subject_type".to_owned(), json!(row.get::<_, String>(3)?)),
                                (
                                    "subject_id".to_owned(),
                                    json!(row.get::<_, Option<String>>(4)?),
                                ),
                                (
                                    "session_id".to_owned(),
                                    json!(row.get::<_, Option<String>>(5)?),
                                ),
                                ("security_level".to_owned(), json!(row.get::<_, String>(6)?)),
                                ("cloud_policy".to_owned(), json!(row.get::<_, String>(7)?)),
                                (
                                    "query_text".to_owned(),
                                    json!(row.get::<_, Option<String>>(8)?),
                                ),
                                (
                                    "promotion_eligible".to_owned(),
                                    json!(row.get::<_, i64>(9)?),
                                ),
                            ]
                            .into_iter()
                            .collect(),
                        ))
                    })
                    .map_err(|error| IwError::storage(error.to_string()))?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|error| IwError::storage(error.to_string()))?;
                Ok(rows)
            })
            .expect("read events")
    }
}

fn find_harness(
    harness: &Harness,
    kind: Option<&str>,
    query: Option<&str>,
    limit: u32,
    cursor: Option<&str>,
) -> Value {
    harness
        .service
        .find(&MemoryFindQuery {
            kind: kind.map(str::to_owned),
            query: query.map(str::to_owned),
            limit,
            cursor: cursor.map(str::to_owned),
            ..MemoryFindQuery::default()
        })
        .expect("find")
}

fn error_code<T: std::fmt::Debug>(result: inflow_domain::Result<T>) -> ErrorCode {
    result.expect_err("the call must fail").code()
}

// ---------------------------------------------------------------------------
// Settings and behaviour capture
// ---------------------------------------------------------------------------

#[test]
fn settings_default_to_collection_on_and_updates_are_atomic() {
    let harness = Harness::new();
    let payload = harness.service.settings().expect("settings");
    assert_eq!(payload["demand_collection_enabled"], true);
    assert_eq!(payload["store_query_text"], false);
    assert_eq!(payload["settings_revision"], 1);
    assert_eq!(payload["defaults"], true);
    assert_eq!(payload["permission_epoch"], 0);
    assert!(payload["settings_hash"]
        .as_str()
        .is_some_and(|hash| hash.starts_with("sha256:")));

    let updated = harness
        .service
        .update_settings(&json!({"demand_collection_enabled": false}), "user")
        .expect("disable collection");
    assert_eq!(updated["demand_collection_enabled"], false);
    assert_eq!(updated["settings_revision"], 2);
    assert_eq!(updated["defaults"], false);

    let outbox = harness.count("memory_outbox");
    assert_eq!(outbox, 1);
    let audits = harness
        .db
        .read(|conn| {
            let mut statement = conn
                .prepare("SELECT operation FROM memory_audit ORDER BY created_at, rowid")
                .map_err(|error| IwError::storage(error.to_string()))?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|error| IwError::storage(error.to_string()))?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(rows)
        })
        .expect("audit rows");
    assert!(audits
        .iter()
        .any(|operation| operation == "collection_disabled"));
    assert!(audits
        .iter()
        .any(|operation| operation == "settings_update"));

    // An unknown or empty patch is rejected without bumping the revision.
    let before = harness.service.settings().expect("settings")["settings_revision"].clone();
    assert_eq!(
        error_code(
            harness
                .service
                .update_settings(&json!({"unknown_setting": 1}), "user")
        ),
        ErrorCode::ValidationError
    );
    assert_eq!(
        error_code(harness.service.update_settings(&json!({}), "user")),
        ErrorCode::ValidationError
    );
    assert_eq!(
        harness.service.settings().expect("settings")["settings_revision"],
        before
    );
}

#[test]
fn behaviour_events_are_gated_idempotent_and_query_private() {
    let harness = Harness::new();
    // Collection is on by default; opt out explicitly to cover the gated path.
    harness
        .service
        .update_settings(&json!({"demand_collection_enabled": false}), "user")
        .expect("disable collection");
    let mut request = EventRequest::new("action-1", "search");
    request.filters = vec![subject_filter("tag", "work")];
    request.query_text = Some("secret query".to_owned());
    assert!(harness
        .service
        .record_event(&request)
        .expect("disabled capture")
        .is_none());
    assert_eq!(harness.count("memory_events"), 0);
    assert!(!harness.dir.join(SUPPRESSION_KEY_FILENAME).exists());

    harness
        .service
        .update_settings(&json!({"demand_collection_enabled": true}), "user")
        .expect("enable collection");
    let event = harness
        .service
        .record_event(&request)
        .expect("record")
        .expect("enabled capture");
    assert_eq!(event.action_id, "action-1");
    assert_eq!(event.event_type, "search");
    assert_eq!(event.intent, "retrieve");
    assert_eq!(event.subject_type, "tag");
    assert_eq!(event.subject_id.as_deref(), Some("work"));
    assert!(event.dto_has_no_query_text());

    let events = harness.read_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["query_text"], Value::Null);
    assert_eq!(events[0]["promotion_eligible"], 1);

    let replay = harness
        .service
        .record_event(&request)
        .expect("replay")
        .expect("replay is idempotent");
    assert_eq!(replay.event_id, event.event_id);
    assert_eq!(harness.count("memory_events"), 1);

    let mut conflicting = EventRequest::new("action-1", "capture");
    conflicting.session_id = Some("ses_0123456789abcdef0123456789abcdef".to_owned());
    assert_eq!(
        error_code(harness.service.record_event(&conflicting)),
        ErrorCode::MemoryActionConflict
    );

    // Storing query text needs its own opt-in and forces the strict policy.
    harness
        .service
        .update_settings(&json!({"store_query_text": true}), "user")
        .expect("store query text");
    let mut stored = EventRequest::new("action-2", "ask");
    stored.query_text = Some("durable query".to_owned());
    harness
        .service
        .record_event(&stored)
        .expect("record stored");
    let events = harness.read_events();
    let stored_row = events
        .iter()
        .find(|row| row["action_id"] == "action-2")
        .expect("stored row");
    assert_eq!(stored_row["query_text"], "durable query");
    assert_eq!(stored_row["security_level"], "private");
    assert_eq!(stored_row["cloud_policy"], "local_only");
    assert!(stored_row.get("query_text").is_some());
    // The DTO never returns the query even when it is persisted.
    let dto = harness
        .service
        .record_event(&stored)
        .expect("replay stored")
        .expect("event");
    assert!(dto.dto_has_no_query_text());

    // Secret and unknown policies fail closed before anything is written.
    let mut secret = EventRequest::new("action-3", "open");
    secret.security_level = "secret".to_owned();
    assert_eq!(
        error_code(harness.service.record_event(&secret)),
        ErrorCode::MemoryInvalidQuery
    );
    let mut unknown = EventRequest::new("action-4", "open");
    unknown.cloud_policy = "somewhere".to_owned();
    assert_eq!(
        error_code(harness.service.record_event(&unknown)),
        ErrorCode::ValidationError
    );
    assert_eq!(harness.count("memory_events"), 2);
}

/// The public event DTO has no field that could carry query text.
trait EventPrivacy {
    fn dto_has_no_query_text(&self) -> bool;
}

impl EventPrivacy for inflow_memory::EventDto {
    fn dto_has_no_query_text(&self) -> bool {
        let encoded = serde_json::to_string(self).expect("serialise the event DTO");
        !encoded.contains("query_text") && !encoded.contains("burst_fingerprint")
    }
}

// ---------------------------------------------------------------------------
// Entries: create, correct, confirm, pin, find/read/cursor
// ---------------------------------------------------------------------------

#[test]
fn upsert_feedback_find_and_read_round_trip() {
    let harness = Harness::new();
    let created = harness
        .service
        .upsert(&MemoryUpsertRequest {
            kind: "note".to_owned(),
            title: "Project alpha".to_owned(),
            content: "Ship the migration next week".to_owned(),
            subject: Some(vec![subject_filter("tag", "work")]),
            ..MemoryUpsertRequest::default()
        })
        .expect("create");
    assert_eq!(created["status"], "active");
    assert_eq!(created["revision"], 1);
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

    let found = find_harness(&harness, None, Some("Project alpha"), 20, None);
    assert_eq!(found["count"], 1);
    let entry = &found["entries"][0];
    assert_eq!(entry["entry_id"], entry_id.as_str());
    assert_eq!(entry["intent"], Value::Null);
    let reference = entry["ref"].as_str().expect("ref").to_owned();
    assert!(reference.starts_with("iwmem1."));

    let read = harness
        .service
        .read(&reference, 0, 2000, "local")
        .expect("read");
    assert_eq!(read["current"], true);
    assert_eq!(read["content"], "Ship the migration next week");
    assert_eq!(read["entry"]["content_length"], 28);
    assert!(read["entry"].get("content").is_none());
    assert_eq!(read["audience"], "local");

    // A correction bumps the revision and retains the old ref.
    let updated = harness
        .service
        .upsert(&MemoryUpsertRequest {
            kind: "note".to_owned(),
            title: "Project alpha".to_owned(),
            content: "Ship the migration today".to_owned(),
            entry_id: Some(entry_id.clone()),
            expected_revision: Some(1),
            ..MemoryUpsertRequest::default()
        })
        .expect("correct");
    assert_eq!(updated["revision"], 2);
    let old = harness
        .service
        .read(&reference, 0, 2000, "local")
        .expect("old revision");
    assert_eq!(old["current"], false);
    assert_eq!(old["content"], "Ship the migration next week");

    // Missing and stale revisions fail before writing.
    let missing = harness.service.upsert(&MemoryUpsertRequest {
        kind: "note".to_owned(),
        title: "Project alpha".to_owned(),
        content: "no revision".to_owned(),
        entry_id: Some(entry_id.clone()),
        ..MemoryUpsertRequest::default()
    });
    let error = missing.expect_err("expected_revision is required");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "expected_revision");
    let stale = harness.service.upsert(&MemoryUpsertRequest {
        kind: "note".to_owned(),
        title: "Project alpha".to_owned(),
        content: "stale".to_owned(),
        entry_id: Some(entry_id.clone()),
        expected_revision: Some(1),
        ..MemoryUpsertRequest::default()
    });
    assert_eq!(
        stale.expect_err("stale").code(),
        ErrorCode::MemoryRevisionConflict
    );

    // Pin creates a revision; confirm then binds the current revision.
    let pinned = harness
        .service
        .feedback(&entry_id, "pin", 2, "user")
        .expect("pin");
    assert_eq!(pinned["pinned"], true);
    assert_eq!(pinned["revision"], 3);
    let confirmed = harness
        .service
        .feedback(&entry_id, "confirm", 3, "user")
        .expect("confirm");
    assert_eq!(confirmed["status"], "active");
    assert!(confirmed["user_confirmed_at"].as_str().is_some());
    // A confirmation binds the revision produced by the confirming write.
    assert_eq!(confirmed["confirmed_revision"], 4);

    // Read is Unicode-code-point bounded with an explicit next offset.
    let full = harness
        .service
        .read(&reference, 0, 6, "local")
        .expect("page one (old revision is still readable)");
    assert_eq!(full["content"], "Ship t");
    assert_eq!(full["next_offset"], 6);
}

#[test]
fn agent_upsert_only_creates_candidate_entries() {
    let harness = Harness::new();
    let created = harness
        .service
        .upsert_agent(&MemoryUpsertRequest {
            kind: "preference".to_owned(),
            title: "  回答语言  ".to_owned(),
            content: "  用户偏好用中文回答  ".to_owned(),
            intent: Some("organize".to_owned()),
            subject: Some(vec![subject_filter("tag", "work")]),
            // A revision is meaningless without an entry: it is ignored.
            expected_revision: Some(99),
            actor: "agent".to_owned(),
            ..MemoryUpsertRequest::default()
        })
        .expect("agent create");
    assert_eq!(created["status"], "candidate");
    assert_eq!(created["origin"], "agent");
    assert_eq!(created["is_derived"], json!(false));
    assert_eq!(created["security_level"], "normal");
    assert_eq!(created["cloud_policy"], "local_only");
    assert_eq!(created["title"], "回答语言");
    assert_eq!(created["content"], "用户偏好用中文回答");
    assert_eq!(created["intent"], "organize");
    assert_eq!(created["revision"], 1);
    assert_eq!(created["user_confirmed_at"], Value::Null);
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

    // The create path is the same one the user facade uses: one outbox row, one
    // audit row and one bounded rebuild request.
    let outbox = harness.count("memory_outbox");
    assert!(outbox >= 1, "the entry outbox row is written");
    let audit = harness
        .service
        .audit(10, Some("entry_create"))
        .expect("audit rows");
    assert_eq!(audit["count"], 1);
    assert_eq!(audit["entries"][0]["actor"], "agent");
    let status = harness.service.status().expect("status");
    assert_eq!(status["jobs"]["memory_rebuild"]["queued"], 1);

    // An agent can never correct an existing entry: `entry_id` is rejected
    // before any write and the stored entry stays untouched.
    let error = harness
        .service
        .upsert_agent(&MemoryUpsertRequest {
            kind: "preference".to_owned(),
            title: "回答语言".to_owned(),
            content: "被 agent 改写".to_owned(),
            entry_id: Some(entry_id.clone()),
            expected_revision: Some(1),
            actor: "agent".to_owned(),
            ..MemoryUpsertRequest::default()
        })
        .expect_err("agents cannot correct an entry");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "entry_id");
    let read = harness
        .service
        .find(&MemoryFindQuery {
            query: Some("回答语言".to_owned()),
            ..MemoryFindQuery::default()
        })
        .expect("find");
    assert_eq!(read["count"], 1);
    assert_eq!(read["entries"][0]["revision"], 1);

    // A demand (or any other kind) is not an agent memory.
    let error = harness
        .service
        .upsert_agent(&MemoryUpsertRequest {
            kind: "demand".to_owned(),
            title: "需求".to_owned(),
            content: "内容".to_owned(),
            actor: "agent".to_owned(),
            ..MemoryUpsertRequest::default()
        })
        .expect_err("agents cannot create demands");
    assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery);
    assert_eq!(error.details()["field"], "kind");

    // Suppression still applies to the agent path.
    let token = harness.token_for_forget(&entry_id, 1);
    harness
        .service
        .forget(&entry_id, 1, &token, "user", "local")
        .expect("forget");
    let error = harness
        .service
        .upsert_agent(&MemoryUpsertRequest {
            kind: "preference".to_owned(),
            title: "回答语言".to_owned(),
            content: "用户偏好用中文回答".to_owned(),
            intent: Some("organize".to_owned()),
            subject: Some(vec![subject_filter("tag", "work")]),
            actor: "agent".to_owned(),
            ..MemoryUpsertRequest::default()
        })
        .expect_err("a forgotten identity cannot be recreated");
    assert_eq!(error.code(), ErrorCode::MemorySuppressed);
}

#[test]
fn find_pages_with_cursors_and_rejects_changed_scopes() {
    let harness = Harness::new();
    for title in ["Alpha one", "Alpha two", "Alpha three"] {
        harness.note(title, "body");
    }
    let first = find_harness(&harness, Some("note"), Some("Alpha"), 2, None);
    assert_eq!(first["count"], 2);
    let cursor = first["cursor"].as_str().expect("next cursor").to_owned();
    let second = find_harness(&harness, Some("note"), Some("Alpha"), 2, Some(&cursor));
    assert_eq!(second["count"], 1);
    assert_eq!(second["cursor"], Value::Null);
    let first_ids: Vec<&str> = first["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter_map(|entry| entry["entry_id"].as_str())
        .collect();
    let second_ids: Vec<&str> = second["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter_map(|entry| entry["entry_id"].as_str())
        .collect();
    assert!(first_ids.iter().all(|id| !second_ids.contains(id)));

    // Replaying a consumed cursor is an expired cursor.
    assert_eq!(
        error_code(harness.service.find(&MemoryFindQuery {
            query: Some("Alpha".to_owned()),
            limit: 2,
            cursor: Some(cursor.clone()),
            ..MemoryFindQuery::default()
        })),
        ErrorCode::MemoryCursorExpired
    );

    // Reusing a cursor with different filters is a scope change.
    let page = find_harness(&harness, None, Some("Alpha"), 1, None);
    let cursor = page["cursor"].as_str().expect("cursor").to_owned();
    let changed = harness.service.find(&MemoryFindQuery {
        query: Some("Alpha".to_owned()),
        kind: Some("preference".to_owned()),
        limit: 2,
        cursor: Some(cursor),
        ..MemoryFindQuery::default()
    });
    assert_eq!(
        changed.expect_err("scope change").code(),
        ErrorCode::MemoryScopeChanged
    );
}

#[test]
fn preferences_need_confirmation_before_context_injection() {
    let harness = Harness::new();
    let created = harness
        .service
        .upsert(&MemoryUpsertRequest {
            kind: "preference".to_owned(),
            title: "Short answers".to_owned(),
            content: "Prefer bullet points".to_owned(),
            ..MemoryUpsertRequest::default()
        })
        .expect("create a preference");
    assert_eq!(created["status"], "candidate");
    let empty = harness
        .service
        .context(None, None, &[], "local", None, None)
        .expect("empty context");
    assert_eq!(empty["entries"].as_array().expect("entries").len(), 0);

    let entry_id = created["entry_id"].as_str().expect("entry id");
    harness
        .service
        .feedback(entry_id, "confirm", 1, "user")
        .expect("confirm");
    let context = harness
        .service
        .context(None, Some("retrieve"), &[], "local", None, None)
        .expect("context");
    let entries = context["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["entry_id"], entry_id);
    assert_eq!(context["audience"], "local");
    assert!(context["coverage"]["state"].as_str().is_some());
}

#[test]
fn cloud_audience_is_denied_on_every_read() {
    let harness = Harness::new();
    harness.note("Cloud", "body");
    let found = find_harness(&harness, None, Some("Cloud"), 20, None);
    let reference = found["entries"][0]["ref"].as_str().expect("ref").to_owned();

    let cases: Vec<ErrorCode> = vec![
        error_code(harness.service.overview("snapshot", "cloud", None)),
        error_code(
            harness
                .service
                .composition("primary_type", None, None, false, "cloud", None),
        ),
        error_code(harness.service.completeness(None, false, 10, "cloud", None)),
        error_code(harness.service.demands(&[7], 10, "cloud", None)),
        error_code(harness.service.find(&MemoryFindQuery {
            audience: "cloud".to_owned(),
            ..MemoryFindQuery::default()
        })),
        error_code(harness.service.read(&reference, 0, 2000, "cloud")),
        error_code(
            harness
                .service
                .context(None, None, &[], "cloud", None, None),
        ),
        error_code(harness.service.request_confirmation(
            "memory_forget",
            Some("id"),
            Some(1),
            "cloud",
        )),
    ];
    assert!(cases
        .iter()
        .all(|code| *code == ErrorCode::MemoryCloudDenied));

    // Unknown audiences are a validation error, not a silent local fallback.
    assert_eq!(
        error_code(harness.service.overview("snapshot", "extranet", None)),
        ErrorCode::ValidationError
    );
}

// ---------------------------------------------------------------------------
// Overview, composition, completeness, demands
// ---------------------------------------------------------------------------

#[test]
fn snapshot_overview_never_silently_switches_to_live() {
    let harness = Harness::new();
    let bootstrap = harness
        .service
        .overview("snapshot", "local", None)
        .expect("bootstrap overview");
    assert_eq!(bootstrap["read_mode"], "snapshot");
    assert_eq!(bootstrap["state"], "bootstrap");
    assert_eq!(bootstrap["snapshot_id"], Value::Null);
    assert_eq!(bootstrap["coverage"]["state"], "partial");
    let reasons = bootstrap["coverage"]["reasons"]
        .as_array()
        .expect("reasons");
    assert!(reasons
        .iter()
        .any(|reason| reason["code"] == "no_ready_snapshot"));

    let live = harness
        .service
        .overview("live", "local", None)
        .expect("live overview");
    assert_eq!(live["read_mode"], "live");
    assert!(live["composition"].is_object());
    assert!(live["completeness"].is_object());

    let rebuilt = harness
        .service
        .rebuild(&MemoryRebuildRequest {
            mode: "bootstrap".to_owned(),
            ..MemoryRebuildRequest::default()
        })
        .expect("bootstrap rebuild");
    let snapshot_id = rebuilt["snapshot"]["snapshot_id"]
        .as_str()
        .expect("snapshot id")
        .to_owned();
    assert_eq!(rebuilt["recomputed"]["refreshed"], 0);
    let ready = harness
        .service
        .overview("snapshot", "local", None)
        .expect("ready overview");
    assert_eq!(ready["state"], "ready");
    assert_eq!(ready["snapshot_id"], snapshot_id.as_str());
    assert_eq!(ready["read_mode"], "snapshot");

    // A settings change invalidates the readable snapshot; snapshot mode goes
    // back to bootstrap instead of computing live values.
    harness
        .service
        .update_settings(&json!({"half_life_days": 14}), "user")
        .expect("settings update");
    let stale = harness
        .service
        .overview("snapshot", "local", None)
        .expect("stale overview");
    assert_eq!(stale["state"], "bootstrap");
    assert_eq!(stale["snapshot_id"], Value::Null);

    assert_eq!(
        error_code(harness.service.overview("auto", "local", None)),
        ErrorCode::ValidationError
    );
    assert_eq!(
        error_code(harness.service.rebuild(&MemoryRebuildRequest {
            mode: "everything".to_owned(),
            ..MemoryRebuildRequest::default()
        })),
        ErrorCode::MemoryInvalidQuery
    );
}

#[test]
fn composition_completeness_and_demands_return_python_shaped_payloads() {
    let harness = Harness::new();
    harness.note("Budget", "quarterly");
    let composition = harness
        .service
        .composition("primary_type", None, None, false, "local", None)
        .expect("composition");
    assert_eq!(composition["dimension"], "primary_type");
    assert!(composition["totals"].is_object());
    assert!(composition["range"].is_object());
    assert_eq!(composition["audience"], "local");
    assert!(composition["permission_epoch"].as_i64().is_some());

    let completeness = harness
        .service
        .completeness(Some("semantic"), true, 200, "local", None)
        .expect("completeness");
    for key in [
        "units",
        "applicable_count",
        "known_success_rate",
        "complete",
        "complete_item_count",
        "eligible_item_count",
        "coverage",
    ] {
        assert!(completeness.get(key).is_some(), "missing {key}");
    }
    assert_eq!(completeness["items"].as_array().expect("items").len(), 0);

    let demands = harness
        .service
        .demands(&[], 50, "local", None)
        .expect("demands");
    assert_eq!(demands["windows"], json!([7, 30, 90]));
    assert_eq!(demands["count"], 0);
    assert!(demands["algorithm_version"].as_str().is_some());
    assert_eq!(
        error_code(harness.service.demands(&[1], 50, "local", None)),
        ErrorCode::ValidationError
    );
}

#[test]
fn status_and_audit_are_redacted_diagnostics() {
    let harness = Harness::new();
    let created = harness.note("Sensitive title", "Sensitive body marker");
    harness
        .service
        .update_settings(&json!({"half_life_days": 14}), "user")
        .expect("settings update");
    let status = harness.service.status().expect("status");
    for key in [
        "schema_version",
        "settings",
        "collection",
        "outbox",
        "projections",
        "snapshots",
        "counts",
        "coverage",
        "algorithm_versions",
        "permission_epoch",
    ] {
        assert!(status.get(key).is_some(), "missing {key}");
    }
    let encoded_status = serde_json::to_string(&status).expect("serialise status");
    assert!(!encoded_status.contains("Sensitive title"));
    assert!(!encoded_status.contains("Sensitive body marker"));

    let audit = harness.service.audit(10, None).expect("audit");
    assert!(audit["count"].as_u64().is_some_and(|count| count >= 2));
    let encoded_audit = serde_json::to_string(&audit).expect("serialise audit");
    assert!(!encoded_audit.contains("Sensitive title"));
    assert!(!encoded_audit.contains("Sensitive body marker"));
    for entry in audit["entries"].as_array().expect("entries") {
        assert!(entry["details"].is_object());
        assert!(entry.get("details_json").is_none());
    }
    assert_eq!(
        error_code(harness.service.audit(0, None)),
        ErrorCode::ValidationError
    );
    assert_eq!(
        error_code(harness.service.audit(501, None)),
        ErrorCode::ValidationError
    );

    // No DTO field on the create payload leaks the authoritative body.
    assert_eq!(created["content"], "Sensitive body marker");
    assert_eq!(created["title"], "Sensitive title");
}

// ---------------------------------------------------------------------------
// Forget, suppression release, maintenance jobs and reopen
// ---------------------------------------------------------------------------

#[test]
fn forget_uses_a_one_time_token_and_never_touches_authoritative_rows() {
    let harness = Harness::new();
    let created = harness.note("Trip plan", "Fly to Berlin in May");
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();
    let second = harness.note("Second memory", "Do not forget me");
    let second_id = second["entry_id"].as_str().expect("entry id").to_owned();
    let item_id = "0190a3b0-0000-7000-8000-000000000002";
    harness.insert_item(item_id);
    let items_before = harness.count("items");

    let bad = harness
        .service
        .forget(&entry_id, 1, "not-a-real-token-value", "user", "local");
    let error = bad.expect_err("bad token");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    let rendered = serde_json::to_string(&error).expect("serialise error");
    assert!(!rendered.contains("not-a-real-token-value"));

    let token = harness.token_for_forget(&entry_id, 1);
    let forbidden = harness
        .service
        .forget(&entry_id, 1, &token, "user", "local")
        .expect("forget");
    let suppression_id = forbidden["suppression_id"]
        .as_str()
        .expect("suppression id")
        .to_owned();
    assert!(forbidden["forgotten_at"].as_str().is_some());
    assert_eq!(harness.count("items"), items_before);
    assert_eq!(harness.count("memory_entries"), 1);
    assert_eq!(harness.count("memory_suppressions"), 1);
    assert_eq!(
        find_harness(&harness, None, Some("Trip plan"), 20, None)["count"],
        0
    );

    // The consumed token fails on a different live entry instead of forgetting it.
    let replay = harness
        .service
        .forget(&second_id, 1, &token, "user", "local");
    assert_eq!(
        replay.expect_err("replay").code(),
        ErrorCode::MemoryConfirmationRequired
    );
    assert_eq!(
        find_harness(&harness, None, Some("Second memory"), 20, None)["count"],
        1
    );

    // The semantic identity cannot be recreated while the suppression exists.
    let resurrect = harness.service.upsert(&MemoryUpsertRequest {
        kind: "note".to_owned(),
        title: "Trip plan".to_owned(),
        content: "Fly to Berlin in May".to_owned(),
        ..MemoryUpsertRequest::default()
    });
    assert_eq!(
        resurrect.expect_err("suppressed").code(),
        ErrorCode::MemorySuppressed
    );

    // A released suppression never restores the old content: a fresh entry id is
    // created and the old revisions stay gone.
    let release_token = harness
        .service
        .request_confirmation(
            "memory_release_suppression",
            Some(&suppression_id),
            None,
            "local",
        )
        .expect("release token")["confirmation_token"]
        .as_str()
        .expect("token")
        .to_owned();
    let rebuilt = harness
        .service
        .rebuild(&MemoryRebuildRequest {
            mode: "current".to_owned(),
            include_forgotten: true,
            suppression_id: Some(suppression_id.clone()),
            confirmation_token: Some(release_token.clone()),
            ..MemoryRebuildRequest::default()
        })
        .expect("release suppression");
    assert_eq!(rebuilt["released_suppression"]["released"], true);
    assert_eq!(
        rebuilt["released_suppression"]["suppression_id"],
        suppression_id
    );
    assert!(rebuilt["snapshot"]["snapshot_id"].as_str().is_some());
    let recreated = harness.service.upsert(&MemoryUpsertRequest {
        kind: "note".to_owned(),
        title: "Trip plan".to_owned(),
        content: "Fly to Berlin in May".to_owned(),
        ..MemoryUpsertRequest::default()
    });
    let recreated = recreated.expect("recreate after release");
    assert_ne!(recreated["entry_id"], entry_id.as_str());
    assert_eq!(recreated["revision"], 1);

    // The release token is one-time too: the suppression is gone or the token is
    // consumed, and neither path may resurrect deleted content.
    let replay = harness.service.rebuild(&MemoryRebuildRequest {
        mode: "current".to_owned(),
        include_forgotten: true,
        suppression_id: Some(suppression_id),
        confirmation_token: Some(release_token),
        ..MemoryRebuildRequest::default()
    });
    let replay_code = replay.expect_err("replayed release").code();
    assert!(matches!(
        replay_code,
        ErrorCode::MemoryNotFound | ErrorCode::MemoryConfirmationRequired
    ));
}

#[test]
fn run_job_dispatches_cleanup_and_fails_verify_closed() {
    let harness = Harness::new();
    let queue = JobQueue::new(Arc::clone(&harness.db));
    queue
        .enqueue_memory(
            inflow_domain::enums::JobType::MemoryCleanup,
            "global",
            inflow_memory::SNAPSHOT_ALGORITHM_VERSION,
            0,
            3,
            None,
            now(),
        )
        .expect("enqueue cleanup");
    let cleanup = queue
        .claim_next(
            now(),
            300,
            Some(inflow_domain::enums::JobType::MemoryCleanup),
        )
        .expect("claim cleanup")
        .expect("cleanup job");
    let report = harness.service.run_job(&cleanup).expect("run cleanup");
    assert_eq!(report["cancelled"], false);
    assert!(report["deleted_events"].as_u64().is_some());

    // No object store is bound: verify fails closed with a stable code rather
    // than pretending bytes were checked.
    let _ = queue
        .enqueue_memory(
            inflow_domain::enums::JobType::MemoryVerify,
            "global",
            inflow_memory::SNAPSHOT_ALGORITHM_VERSION,
            0,
            3,
            None,
            now(),
        )
        .expect("enqueue verify");
    let verify = queue
        .claim_next(
            now(),
            300,
            Some(inflow_domain::enums::JobType::MemoryVerify),
        )
        .expect("claim verify")
        .expect("verify job");
    assert_eq!(
        harness
            .service
            .run_job(&verify)
            .expect_err("verify needs an object store")
            .code(),
        ErrorCode::MemoryDisabled
    );
}

#[test]
fn maintenance_job_runs_through_the_facade_and_state_survives_reopen() {
    let dir = TempDataDir::new();
    let db_path = dir.join("infoworld.db");
    let db = Arc::new(Db::open(&db_path).expect("open database"));
    let service = MemoryService::new(Arc::clone(&db), dir.path())
        .expect("service")
        .with_clock(Arc::new(now));
    let queue = JobQueue::new(Arc::clone(&db));
    service
        .upsert(&MemoryUpsertRequest {
            kind: "note".to_owned(),
            title: "Survives reopen".to_owned(),
            content: "Memory content".to_owned(),
            ..MemoryUpsertRequest::default()
        })
        .expect("create");
    // The semantic write requested one bounded rebuild in the same transaction.
    let job = queue
        .claim_next(now(), 300, None)
        .expect("claim")
        .expect("the rebuild job exists");
    assert_eq!(job.job_type().as_str(), "memory_rebuild");
    assert_eq!(job.subject_type().as_str(), "memory_global");
    let report = service.run_job(&job).expect("run the memory job");
    assert_eq!(report["mode"], "rebuild");
    assert!(!report["cancelled"].as_bool().expect("cancelled flag"));
    assert!(report["snapshot_id"].as_str().is_some());

    let status = service.status().expect("status");
    assert_eq!(status["jobs"]["memory_rebuild"]["running"], 1);
    assert!(status["snapshots"]["ready_count"]
        .as_i64()
        .is_some_and(|n| n >= 1));

    // Reopen the same file: memory rows and the durable job state survive.
    drop(service);
    drop(queue);
    drop(db);
    let reopened = Arc::new(Db::open(&db_path).expect("reopen database"));
    let service = MemoryService::new(Arc::clone(&reopened), dir.path()).expect("reopened service");
    let found = service
        .find(&MemoryFindQuery {
            query: Some("Survives reopen".to_owned()),
            ..MemoryFindQuery::default()
        })
        .expect("find after reopen");
    assert_eq!(found["count"], 1);
    let status = service.status().expect("status after reopen");
    assert_eq!(status["jobs"]["memory_rebuild"]["running"], 1);
    assert!(status["counts"]["entries"]
        .as_i64()
        .is_some_and(|count| count == 1));
}
