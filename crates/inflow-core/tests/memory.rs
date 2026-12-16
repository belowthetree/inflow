//! M6 T6 core-level integration: the real `MemoryService` facade behind
//! `IwCore`, explicit entry-point behaviour capture, the shared maintenance
//! worker pass, reopen durability and the privacy boundaries.
//!
//! Every test opens a real SQLite database inside an [`inflow_testkit::TempDataDir`]
//! and uses only the public core facade; the one direct database read is a
//! second connection used to assert what did *not* get persisted (query text).

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use inflow_core::dto::{CaptureFileInput, CaptureTextInput};
use inflow_core::{AgentMode, AnswerMode, ErrorCode, IwCore, Locale, SearchFilters};
use inflow_domain::models::JsonMap;
use inflow_testkit::TempDataDir;

fn open(dir: &TempDataDir) -> IwCore {
    let core = IwCore::open(Some(dir.path())).expect("open the core");
    core.set_runtime_locale(Locale::ZhCn);
    core
}

fn capture(core: &IwCore, text: &str, title: &str) -> String {
    core.capture_text(CaptureTextInput {
        text: text.to_owned(),
        title: Some(title.to_owned()),
        security_level: None,
        item_type: None,
        source_app: None,
        metadata: None,
        cloud_policy: None,
    })
    .expect("capture text")
    .item
    .id
}

fn patch(value: Value) -> JsonMap {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn event_rows(dir: &TempDataDir) -> Vec<Value> {
    let db =
        inflow_storage::db::Db::open(dir.join("infoworld.db")).expect("open a second connection");
    db.read(|conn| {
        let mut statement = conn
            .prepare(
                "SELECT event_type, intent, subject_type, subject_id, promotion_eligible, \
                 security_level, cloud_policy, query_text FROM memory_events \
                 ORDER BY occurred_at, created_at, id",
            )
            .map_err(|error| inflow_core::IwError::storage(error.to_string()))?;
        let rows = statement
            .query_map([], |row| {
                Ok(json!({
                    "event_type": row.get::<_, String>(0)?,
                    "intent": row.get::<_, String>(1)?,
                    "subject_type": row.get::<_, String>(2)?,
                    "subject_id": row.get::<_, Option<String>>(3)?,
                    "promotion_eligible": row.get::<_, i64>(4)?,
                    "security_level": row.get::<_, String>(5)?,
                    "cloud_policy": row.get::<_, String>(6)?,
                    "query_text": row.get::<_, Option<String>>(7)?,
                }))
            })
            .map_err(|error| inflow_core::IwError::storage(error.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| inflow_core::IwError::storage(error.to_string()))?;
        Ok(rows)
    })
    .expect("read events")
}

// ---------------------------------------------------------------------------
// Facades
// ---------------------------------------------------------------------------

#[test]
fn memory_facade_round_trip_over_a_real_data_dir() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    let settings = core.memory_settings().expect("settings");
    assert_eq!(settings["demand_collection_enabled"], true);
    assert_eq!(settings["store_query_text"], false);
    assert_eq!(settings["defaults"], true);

    let mut filter = Map::new();
    filter.insert("type".to_owned(), json!("tag"));
    filter.insert("value".to_owned(), json!("work"));
    let subject = vec![filter];
    let created = core
        .memory_upsert(
            "note",
            "Project alpha",
            "Ship the migration next week",
            Some("capture"),
            Some(&subject),
            None,
            None,
        )
        .expect("upsert");
    assert_eq!(created["status"], "active");
    assert_eq!(created["revision"], 1);
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

    let found = core
        .memory_find(&json!({"query": "Project alpha"}))
        .expect("find");
    assert_eq!(found["count"], 1);
    let reference = found["entries"][0]["ref"].as_str().expect("ref").to_owned();
    assert!(reference.starts_with("iwmem1."));
    let read = core
        .memory_read(&reference, 0, 2000, "local")
        .expect("read");
    assert_eq!(read["current"], true);
    assert_eq!(read["content"], "Ship the migration next week");

    let pinned = core.memory_feedback(&entry_id, "pin", 1).expect("pin");
    assert_eq!(pinned["pinned"], true);
    let confirmed = core
        .memory_feedback(&entry_id, "confirm", 2)
        .expect("confirm");
    assert_eq!(confirmed["status"], "active");

    let context = core
        .memory_context(None, None, "local", None, None)
        .expect("context");
    assert_eq!(context["entries"].as_array().expect("entries").len(), 1);
    let composition = core
        .memory_composition("primary_type", None, None, false, "local")
        .expect("composition");
    assert_eq!(composition["dimension"], "primary_type");
    let completeness = core
        .memory_completeness(Some("semantic"), false, 200, "local")
        .expect("completeness");
    assert!(completeness["units"].is_object());
    let demands = core.memory_demands(&[], 50, "local").expect("demands");
    assert_eq!(demands["windows"], json!([7, 30, 90]));

    let bootstrap = core
        .memory_overview("snapshot", "local", None)
        .expect("bootstrap overview");
    assert_eq!(bootstrap["state"], "bootstrap");
    let rebuilt = core
        .memory_rebuild("current", false, None, None)
        .expect("rebuild");
    assert!(rebuilt["snapshot"]["snapshot_id"].as_str().is_some());
    let ready = core
        .memory_overview("snapshot", "local", None)
        .expect("ready overview");
    assert_eq!(ready["state"], "ready");
    let live = core
        .memory_overview("live", "local", Some("2026-11-27T12:00:00Z"))
        .expect("live overview");
    assert_eq!(live["read_mode"], "live");

    let status = core.memory_status().expect("status");
    assert!(status["counts"]["entries"].as_i64().is_some_and(|n| n == 1));
    let audit = core.memory_audit(20, None).expect("audit");
    assert!(audit["count"].as_u64().is_some_and(|count| count >= 3));
}

// ---------------------------------------------------------------------------
// Explicit entry-point capture
// ---------------------------------------------------------------------------

#[test]
fn entry_points_record_one_event_each_only_after_opt_in() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    // Collection is on by default, so the "off" phase opts out explicitly.
    core.update_memory_settings(&json!({"demand_collection_enabled": false}))
        .expect("disable collection");
    let pre_opt_in_item = capture(&core, "alpha body before the opt-in", "Alpha before");

    // Learning is disabled: every explicit action writes nothing.
    assert_eq!(
        core.memory_status().expect("status")["counts"]["events"],
        json!(0)
    );
    core.search("alpha", 10).expect("search");
    let _ = core.get_item(&pre_opt_in_item).expect("get item");
    assert_eq!(
        core.memory_status().expect("status")["counts"]["events"],
        json!(0)
    );

    core.update_memory_settings(&json!({"demand_collection_enabled": true}))
        .expect("enable collection");
    let item_id = capture(&core, "alpha body for the event test", "Alpha");
    let file_path = dir.join("event-capture.txt");
    std::fs::write(&file_path, "file body for the event test").expect("write the capture file");
    let file_capture = core
        .capture_file(CaptureFileInput::new(
            file_path.to_string_lossy().into_owned(),
        ))
        .expect("capture file");
    let file_item_id = file_capture.item.id;
    assert_eq!(
        core.memory_record_event("explicit-action", "search", &[], Some("alpha query"), None)
            .expect("record an explicit event")["action_id"],
        "explicit-action"
    );

    // One explicit event per top-level action; `agent_ask` adds its one `ask`
    // and never the internal tool calls.
    core.search("alpha", 10).expect("search");
    core.ask("alpha", 8, AnswerMode::Extractive, &SearchFilters::none())
        .expect("ask");
    let _ = core.get_item(&item_id).expect("get item");
    core.update_item(&item_id, 1, &patch(json!({"title": "Alpha updated"})))
        .expect("update item");
    core.agent_ask(
        "alpha",
        Some("session-memory-events"),
        AgentMode::Deterministic,
        8,
        &BTreeSet::new(),
    )
    .expect("agent ask");

    let rows = event_rows(&dir);
    let mut counts = std::collections::BTreeMap::<String, usize>::new();
    for row in &rows {
        let event_type = row["event_type"].as_str().expect("event type").to_owned();
        *counts.entry(event_type).or_default() += 1;
        // Free-text queries are never persisted while `store_query_text` is off.
        assert_eq!(row["query_text"], Value::Null);
    }
    assert_eq!(counts.get("capture").copied(), Some(2));
    assert_eq!(counts.get("search").copied(), Some(2));
    assert_eq!(counts.get("ask").copied(), Some(2));
    assert_eq!(counts.get("open").copied(), Some(1));
    assert_eq!(counts.get("update").copied(), Some(1));

    for row in &rows {
        match row["event_type"].as_str().expect("event type") {
            "capture" => {
                assert_eq!(row["subject_type"], "item");
                let subject = row["subject_id"].as_str().expect("subject id");
                assert!(subject == item_id || subject == file_item_id);
            }
            "update" | "open" => {
                assert_eq!(row["subject_type"], "item");
                assert_eq!(row["subject_id"], item_id.as_str());
            }
            "search" | "ask" => {
                assert_eq!(row["subject_type"], "unknown");
                assert_eq!(row["subject_id"], Value::Null);
            }
            other => panic!("unexpected event type {other}"),
        }
        let promotion = row["promotion_eligible"].as_i64().expect("flag");
        if row["event_type"] == "open" {
            assert_eq!(promotion, 0);
        } else {
            assert_eq!(promotion, 1);
        }
        assert_eq!(
            row["intent"],
            match row["event_type"].as_str().unwrap_or_default() {
                "capture" => "capture",
                "update" => "organize",
                _ => "retrieve",
            }
        );
    }

    // A disabled query store never writes the durable query and the event DTO
    // never returns it.
    assert_eq!(
        core.memory_status().expect("status")["counts"]["events"],
        json!(8)
    );
    assert_eq!(
        core.memory_record_event("explicit-action", "search", &[], None, None)
            .expect("idempotent replay")["action_id"],
        "explicit-action"
    );
    assert_eq!(
        core.memory_record_event("explicit-action", "capture", &[], None, None)
            .expect_err("conflicting replay")
            .code(),
        ErrorCode::MemoryActionConflict
    );
    assert_eq!(
        core.memory_record_event("bad", "not-an-event", &[], None, None)
            .expect_err("unknown event")
            .code(),
        ErrorCode::ValidationError
    );
}

// ---------------------------------------------------------------------------
// Shared worker pass
// ---------------------------------------------------------------------------

#[test]
fn memory_maintenance_runs_in_the_shared_worker_pass() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    // A real capture still enqueues its embedding job; the same pass also hosts
    // the memory handlers.
    let captured = core
        .capture_text(CaptureTextInput {
            text: "worker pass body".to_owned(),
            title: Some("Worker pass".to_owned()),
            security_level: None,
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("capture");
    assert!(captured.job_id.is_some());
    core.memory_upsert(
        "note",
        "Worker memory",
        "The rebuild job is queued in the same transaction",
        None,
        None,
        None,
        None,
    )
    .expect("upsert");

    let processed = core.process_jobs(4).expect("process the shared pass");
    assert!(!processed.is_empty());
    let status = core.memory_status().expect("status");
    assert_eq!(status["jobs"]["memory_rebuild"]["succeeded"], json!(1));
    assert!(status["snapshots"]["ready_count"]
        .as_i64()
        .is_some_and(|ready| ready >= 1));
    let overview = core
        .memory_overview("snapshot", "local", None)
        .expect("overview");
    assert_eq!(overview["state"], "ready");
    // Capture and its derived embedding still complete in the same pass.
    assert_eq!(
        status["counts"]["entries"],
        json!(1),
        "memory entries stay separate from item rows"
    );
}

// ---------------------------------------------------------------------------
// Reopen durability and privacy boundaries
// ---------------------------------------------------------------------------

#[test]
fn memory_state_survives_a_core_reopen() {
    let dir = TempDataDir::new();
    let reference;
    let entry_id;
    {
        let core = open(&dir);
        core.update_memory_settings(&json!({"half_life_days": 14}))
            .expect("settings");
        let created = core
            .memory_upsert(
                "preference",
                "Short answers",
                "Prefer bullet points",
                Some("summarize"),
                None,
                None,
                None,
            )
            .expect("upsert");
        entry_id = created["entry_id"].as_str().expect("entry id").to_owned();
        core.memory_feedback(&entry_id, "confirm", 1)
            .expect("confirm");
        core.memory_rebuild("bootstrap", false, None, None)
            .expect("rebuild");
        reference = core
            .memory_find(&json!({"query": "Short answers"}))
            .expect("find")["entries"][0]["ref"]
            .as_str()
            .expect("ref")
            .to_owned();
    }

    let core = open(&dir);
    let settings = core.memory_settings().expect("settings after reopen");
    assert_eq!(settings["half_life_days"], 14);
    assert_eq!(settings["settings_revision"], 2);
    let read = core
        .memory_read(&reference, 0, 2000, "local")
        .expect("read after reopen");
    assert_eq!(read["content"], "Prefer bullet points");
    assert_eq!(read["entry"]["entry_id"], entry_id.as_str());
    let context = core
        .memory_context(Some("summarize"), None, "local", None, None)
        .expect("context after reopen");
    assert_eq!(context["entries"].as_array().expect("entries").len(), 1);
    let overview = core
        .memory_overview("snapshot", "local", None)
        .expect("snapshot after reopen");
    assert_eq!(overview["state"], "ready");
}

#[test]
fn privacy_boundaries_hold_across_core_facades() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    let marker = "PRIVATE-BODY-MARKER";
    let created = core
        .memory_upsert("note", "Private title", marker, None, None, None, None)
        .expect("upsert");
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

    // Cloud reads need a grant the public core never has.
    assert_eq!(
        core.memory_find(&json!({"audience": "cloud"}))
            .expect_err("cloud find")
            .code(),
        ErrorCode::MemoryCloudDenied
    );
    assert_eq!(
        core.memory_read("iwmem1.not-a-ref", 0, 10, "local")
            .expect_err("bad ref")
            .code(),
        ErrorCode::MemoryInvalidRef
    );
    assert_eq!(
        core.memory_find(&json!({"bogus": 1}))
            .expect_err("unknown parameter")
            .code(),
        ErrorCode::ValidationError
    );
    assert_eq!(
        core.memory_audit(0, None)
            .expect_err("bad audit limit")
            .code(),
        ErrorCode::ValidationError
    );

    // The create DTO carries the semantic title/content by design; the
    // diagnostic / audit / error surfaces must not echo it.
    let status =
        serde_json::to_string(&core.memory_status().expect("status")).expect("status json");
    assert!(!status.contains(marker));
    assert!(!status.contains("Private title"));
    let audit = serde_json::to_string(&core.memory_audit(50, None).expect("audit")).expect("audit");
    assert!(!audit.contains(marker));
    let token = "TOKEN-MARKER-DO-NOT-ECHO";
    let error = core
        .memory_forget(&entry_id, 1, token)
        .expect_err("bad token");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    let rendered = serde_json::to_string(&error).expect("error json");
    assert!(!rendered.contains(token));

    // Memory content never enters authoritative item retrieval.
    assert!(core.search("PRIVATE", 10).expect("search").is_empty());
    assert!(core
        .search_hybrid(
            "PRIVATE",
            10,
            inflow_core::SearchMode::Hybrid,
            &SearchFilters::none()
        )
        .expect("hybrid")["hits"]
        .as_array()
        .is_some_and(Vec::is_empty));
}

// ---------------------------------------------------------------------------
// Agent memory writes (T5.2)
// ---------------------------------------------------------------------------

#[test]
fn agent_memory_writes_wait_for_the_user_confirmation() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    let title = "回答语言";
    let content = "用户偏好用中文回答";
    let created = core
        .memory_agent_upsert("preference", title, content, Some("organize"))
        .expect("agent upsert");
    assert_eq!(created["status"], "candidate");
    assert_eq!(created["origin"], "agent");
    assert_eq!(created["is_derived"], json!(false));
    assert_eq!(created["security_level"], "normal");
    assert_eq!(created["cloud_policy"], "local_only");
    assert_eq!(created["revision"], 1);
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

    // A candidate agent entry never reaches the automatic context. The origin
    // matters, not the kind: an agent `note` would be a trusted user assertion
    // had the user written it, so it must wait for the confirmation as well.
    let agent_note = core
        .memory_agent_upsert("note", "工作时段", "上午九点到下午六点", None)
        .expect("agent note");
    assert_eq!(agent_note["status"], "candidate");
    assert_eq!(agent_note["origin"], "agent");
    let note_id = agent_note["entry_id"]
        .as_str()
        .expect("note entry id")
        .to_owned();
    let context = core
        .memory_context(None, None, "local", None, None)
        .expect("context before confirm");
    assert_eq!(context["entries"], json!([]));

    // An agent may only confirm or pin: reject, unpin and anything else fail
    // with the same stable error, before any write.
    for action in ["reject", "unpin", "promote"] {
        let error = core
            .memory_agent_feedback(&entry_id, action, 1)
            .expect_err("the agent may not perform that action");
        assert_eq!(error.code(), ErrorCode::MemoryInvalidQuery, "{action}");
        assert_eq!(error.details()["field"], "action", "{action}");
    }
    let still_candidate = core
        .memory_find(&json!({"query": title}))
        .expect("find after the rejected actions");
    assert_eq!(still_candidate["entries"][0]["status"], "candidate");
    assert_eq!(still_candidate["entries"][0]["revision"], 1);

    // Confirming activates it, so it becomes part of the context.
    let confirmed = core
        .memory_agent_feedback(&entry_id, "confirm", 1)
        .expect("confirm the agent entry");
    assert_eq!(confirmed["status"], "active");
    assert_eq!(confirmed["origin"], "agent");
    let context = core
        .memory_context(None, None, "local", None, None)
        .expect("context after confirm");
    let entries = context["entries"].as_array().expect("context entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["entry_id"], entry_id.as_str());
    assert_eq!(entries[0]["user_confirmed"], true);

    // The user facade is unchanged: a user note is still created active and the
    // user keeps the final say (they may reject an agent entry).
    let user_note = core
        .memory_upsert(
            "note",
            "用户笔记",
            "用户自己写的正文",
            None,
            None,
            None,
            None,
        )
        .expect("user upsert");
    assert_eq!(user_note["status"], "active");
    let rejected = core
        .memory_feedback(&entry_id, "reject", 2)
        .expect("the user rejects the agent entry");
    assert_eq!(rejected["status"], "rejected");
    let context = core
        .memory_context(None, None, "local", None, None)
        .expect("context after the rejection");
    let entries = context["entries"].as_array().expect("context entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["title"], "用户笔记");

    // The still-unconfirmed agent note stays out, and an agent may confirm it.
    assert_eq!(
        core.memory_agent_feedback(&note_id, "confirm", 1)
            .expect("confirm the agent note")["status"],
        "active"
    );
    let context = core
        .memory_context(None, None, "local", None, None)
        .expect("context with the confirmed note");
    let entries = context["entries"].as_array().expect("context entries");
    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .any(|entry| entry["entry_id"] == note_id.as_str()));

    // A demand is not an agent memory, and the audit rows keep the whitelist.
    assert_eq!(
        core.memory_agent_upsert("demand", "需求", "内容", None)
            .expect_err("agents cannot create demands")
            .code(),
        ErrorCode::MemoryInvalidQuery
    );
    let audit =
        serde_json::to_string(&core.memory_audit(50, None).expect("audit")).expect("audit json");
    assert!(!audit.contains(title), "{audit}");
    assert!(!audit.contains(content), "{audit}");
    let status = serde_json::to_string(&core.memory_status().expect("status")).expect("status");
    assert!(!status.contains(title), "{status}");
    assert!(!status.contains(content), "{status}");
}

// ---------------------------------------------------------------------------
// Clear behaviour history (T5.1)
// ---------------------------------------------------------------------------

#[test]
fn memory_clear_behavior_history_round_trips_through_the_facade() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    core.update_memory_settings(&json!({"demand_collection_enabled": true}))
        .expect("enable collection");
    let created = core
        .memory_upsert(
            "note",
            "Handwritten note",
            "Keep this entry after the clear",
            None,
            None,
            None,
            None,
        )
        .expect("create a user note");
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();
    core.memory_record_event("core-clear-action", "search", &[], None, None)
        .expect("record an explicit event");
    assert_eq!(
        core.memory_status().expect("status")["counts"]["events"],
        json!(1)
    );

    let issued = core
        .memory_request_confirmation("memory_clear_behavior_history", None, None, "local")
        .expect("issue the one-time token");
    assert_eq!(issued["operation"], "memory_clear_behavior_history");
    assert_eq!(issued["target_kind"], "memory_scope");
    let token = issued["confirmation_token"]
        .as_str()
        .expect("token")
        .to_owned();

    // An invalid token fails closed and leaves the event history alone.
    let bad = "f".repeat(64);
    let error = core
        .memory_clear_behavior_history(&bad)
        .expect_err("unknown token");
    assert_eq!(error.code(), ErrorCode::MemoryConfirmationRequired);
    assert_eq!(
        core.memory_status().expect("status")["counts"]["events"],
        json!(1)
    );

    let cleared = core
        .memory_clear_behavior_history(&token)
        .expect("clear the behaviour history");
    assert_eq!(
        cleared["cleared"],
        json!({"events": 1, "derived_demands": 0})
    );
    assert_eq!(cleared["kept_entries"], 1);
    assert!(cleared["occurred_at"].as_str().is_some());
    let status = core.memory_status().expect("status after clear");
    assert_eq!(status["counts"]["events"], json!(0));
    assert_eq!(status["counts"]["entries"], json!(1));

    // The user entry survived and is still readable through the facade.
    let found = core
        .memory_find(&json!({"query": "Handwritten note"}))
        .expect("find after clear");
    assert_eq!(found["count"], 1);
    assert_eq!(found["entries"][0]["entry_id"], entry_id.as_str());

    // The one-time token cannot be replayed and an empty token is invalid.
    assert_eq!(
        core.memory_clear_behavior_history(&token)
            .expect_err("consumed token")
            .code(),
        ErrorCode::MemoryConfirmationRequired
    );
    assert_eq!(
        core.memory_clear_behavior_history("")
            .expect_err("empty token")
            .code(),
        ErrorCode::ValidationError
    );
}

// ---------------------------------------------------------------------------
// Session-end candidate preferences (T5.3b)
// ---------------------------------------------------------------------------

/// Persist `turns` user turns for one session, like earlier streaming runs did.
///
/// The `message` evidence link points at the session's newest persisted turn, so
/// a real proposal needs real conversation history.
fn seed_user_turns(dir: &TempDataDir, session_id: &str, turns: u32) {
    let db =
        inflow_storage::db::Db::open(dir.join("infoworld.db")).expect("open a second connection");
    for index in 0..turns {
        inflow_agent::start_streaming_history(
            &db,
            session_id,
            &format!("历史问题 {index}"),
            chrono::Utc::now(),
        )
        .expect("persist a historical user turn");
    }
}

/// Set the authoritative category/tags of one item through the public facade.
fn set_labels(core: &IwCore, item_id: &str, category: &str, tags: &[&str]) {
    let item = core
        .get_item(item_id)
        .expect("read the item")
        .expect("the captured item");
    let mut patch = Map::new();
    patch.insert("category".to_owned(), json!(category));
    patch.insert("tags".to_owned(), json!(tags));
    core.update_item(item_id, item.revision, &patch)
        .expect("set the item labels");
}

fn candidate_entries(core: &IwCore) -> Vec<Value> {
    let page = core
        .memory_find(&json!({"kind": "preference", "query": "会话偏好候选", "limit": 20}))
        .expect("find candidate entries");
    page["entries"].as_array().cloned().unwrap_or_default()
}

#[test]
fn memory_status_and_settings_expose_the_session_preference_gate() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    assert_eq!(
        core.memory_settings().expect("settings")["session_preference_candidates"],
        json!(false)
    );
    assert_eq!(
        core.memory_status().expect("status")["settings"]["session_preference_candidates"],
        json!(false)
    );
    core.update_memory_settings(&json!({"session_preference_candidates": true}))
        .expect("enable the candidate derivation");
    assert_eq!(
        core.memory_status().expect("status")["settings"]["session_preference_candidates"],
        json!(true)
    );
}

#[test]
fn session_preferences_aggregate_citations_and_wait_for_confirmation() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    core.update_memory_settings(&json!({"session_preference_candidates": true}))
        .expect("enable the candidate derivation");
    let first = capture(&core, "预算甲正文，只包含预算。", "预算甲");
    let second = capture(&core, "预算乙正文，同样只包含预算。", "预算乙");
    set_labels(&core, &first, "预算", &["财务", "工作"]);
    set_labels(&core, &second, "预算", &["财务"]);
    seed_user_turns(&dir, "session-labels", 2);

    // Duplicate citations are collapsed; `tag=工作` has a single cited entry and
    // is dropped, leaving `category=预算` and `tag=财务`.
    let outcome = core
        .memory_propose_session_preferences(
            "session-labels",
            &[first.clone(), first.clone(), second.clone()],
            2,
        )
        .expect("propose session preferences");
    assert_eq!(outcome["created"].as_array().map(Vec::len), Some(2));
    assert_eq!(outcome["refreshed"], json!([]));
    assert_eq!(outcome["skipped_reason"], Value::Null);

    let entries = candidate_entries(&core);
    assert_eq!(entries.len(), 2);
    let subjects: Vec<Value> = entries
        .iter()
        .map(|entry| entry["subject"].clone())
        .collect();
    assert!(subjects.contains(&json!([{"type": "category", "value": "预算"}])));
    assert!(subjects.contains(&json!([{"type": "tag", "value": "财务"}])));
    for entry in &entries {
        assert_eq!(entry["kind"], "preference");
        assert_eq!(entry["status"], "candidate");
        assert_eq!(entry["origin"], "rule");
        assert_eq!(entry["is_derived"], true);
        let title = entry["title"].as_str().expect("title");
        assert!(title.starts_with("会话偏好候选："), "{title}");
        let content = entry["content"].as_str().expect("content");
        // Only the deterministic template: never the cited item body/title.
        assert!(!content.contains("预算甲正文"), "{content}");
        assert!(!content.contains("同样只包含预算"), "{content}");
    }

    // Candidates are invisible to the automatic context until confirmed.
    let before = core
        .memory_context(None, None, "local", None, None)
        .expect("context before the confirmation");
    assert!(before["entries"].as_array().is_some_and(Vec::is_empty));
    let entry = &entries[0];
    let entry_id = entry["entry_id"].as_str().expect("entry id").to_owned();
    let revision = entry["revision"].as_u64().expect("revision") as u32;
    assert_eq!(
        core.memory_feedback(&entry_id, "confirm", revision)
            .expect("confirm the candidate")["status"],
        "active"
    );
    let after = core
        .memory_context(None, None, "local", None, None)
        .expect("context after the confirmation");
    assert!(after["entries"].as_array().is_some_and(|entries| entries
        .iter()
        .any(|entry| entry["entry_id"] == entry_id.as_str())));
}

#[test]
fn session_preferences_skip_deleted_and_secret_citations() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    core.update_memory_settings(&json!({"session_preference_candidates": true}))
        .expect("enable the candidate derivation");
    let first = capture(&core, "预算甲正文。", "预算甲");
    let second = capture(&core, "预算乙正文。", "预算乙");
    let deleted = capture(&core, "预算丙正文。", "预算丙");
    let secret = capture(&core, "预算丁正文。", "预算丁");
    for item_id in [&first, &second, &deleted, &secret] {
        set_labels(&core, item_id, "预算", &[]);
    }
    seed_user_turns(&dir, "session-skip", 2);
    core.desktop_delete_item(&deleted)
        .expect("soft-delete one cited item");
    let db =
        inflow_storage::db::Db::open(dir.join("infoworld.db")).expect("open a second connection");
    db.write(|transaction| {
        transaction
            .execute(
                "UPDATE items SET security_level = 'secret' WHERE id = ?1",
                [&secret],
            )
            .map_err(|error| inflow_core::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("escalate one cited item to secret");

    let outcome = core
        .memory_propose_session_preferences("session-skip", &[first, second, deleted, secret], 2)
        .expect("propose session preferences");
    assert_eq!(outcome["created"].as_array().map(Vec::len), Some(1));
    let entries = candidate_entries(&core);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0]["subject"],
        json!([{"type": "category", "value": "预算"}])
    );
    // The audit count proves the deleted/secret ids never contributed.
    let audit = core
        .memory_audit(20, Some("session_preference_candidate"))
        .expect("the candidate audit page");
    assert_eq!(audit["count"], 1);
    assert_eq!(audit["entries"][0]["details"]["item_count"], 2);
    assert_eq!(audit["entries"][0]["details"]["subject_value"], "预算");
}

#[test]
fn session_preferences_are_gated_by_the_setting_and_the_turn_count() {
    let dir = TempDataDir::new();
    let core = open(&dir);
    let first = capture(&core, "预算甲正文。", "预算甲");
    let second = capture(&core, "预算乙正文。", "预算乙");
    set_labels(&core, &first, "预算", &[]);
    set_labels(&core, &second, "预算", &[]);

    let disabled = core
        .memory_propose_session_preferences("session-gate", &[first.clone(), second.clone()], 2)
        .expect("the disabled gate is not an error");
    assert_eq!(disabled["skipped_reason"], "disabled");
    assert!(candidate_entries(&core).is_empty());

    core.update_memory_settings(&json!({"session_preference_candidates": true}))
        .expect("enable the candidate derivation");
    seed_user_turns(&dir, "session-gate", 2);
    let short = core
        .memory_propose_session_preferences("session-gate", &[first, second], 1)
        .expect("a one-turn session is skipped");
    assert_eq!(short["skipped_reason"], "insufficient_turns");
    assert!(candidate_entries(&core).is_empty());
}
