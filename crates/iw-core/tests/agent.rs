//! Real-library acceptance tests for the M5 agent composition.
//!
//! These tests open the real `IwCore` on a temporary data directory, capture
//! and index a note through the public use cases, and then drive the agent
//! facade exactly like the future IPC layer will: offline `agent_ask` (no model
//! configured), streaming `agent_start`/`agent_events`/`agent_cancel`, audit,
//! session history and persisted-history survival across a core restart.
//!
//! Fault injection for the two history-ordering invariants (start rollback and
//! best-effort completion) uses a second SQLite handle on the same temporary
//! database to install a rejecting trigger; no production API is widened for
//! it and the application write path stays the only writer.

use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::{Duration, Instant};

use iw_core::dto::CaptureTextInput;
use iw_core::{AgentMode, AnswerMode, IwCore, SearchFilters, SearchMode};
use iw_domain::enums::{JobStatus, JobType};
use iw_domain::ErrorCode;
use iw_storage::db::Db;
use iw_testkit::TempDataDir;
use serde_json::{json, Value};

const NOTE_TEXT: &str = "项目预算为 1000 元，由财务在周五前确认。\n\n负责人：张明。";
const QUESTION: &str = "项目预算";

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn capture_input(text: &str, title: &str) -> CaptureTextInput {
    CaptureTextInput {
        text: text.to_owned(),
        title: Some(title.to_owned()),
        security_level: None,
        item_type: None,
        source_app: None,
        metadata: None,
        cloud_policy: None,
    }
}

/// Capture one note and run the explicit worker pass (real parse/embed).
fn capture_and_process(core: &IwCore) -> String {
    let captured = core
        .capture_text(capture_input(NOTE_TEXT, "预算"))
        .expect("capture text");
    let jobs = core.process_jobs(8).expect("process jobs");
    assert!(
        jobs.iter()
            .any(|job| job.job_type() == JobType::EmbedDocument
                && job.status() == JobStatus::Succeeded),
        "the derived embed job must succeed"
    );
    captured.item.id
}

/// Poll one run to completion, collecting every event exactly once through the
/// returned cursor (this is also the incremental-cursor assertion).
fn poll_run(core: &IwCore, run_id: &str, timeout: Duration) -> (Vec<Value>, Value) {
    let deadline = Instant::now() + timeout;
    let mut cursor = 0_u64;
    let mut events: Vec<Value> = Vec::new();
    loop {
        let page = core.agent_events(run_id, cursor).expect("events page");
        assert_eq!(page["run_id"], run_id);
        cursor = page["cursor"].as_u64().expect("cursor");
        if let Some(items) = page["events"].as_array() {
            events.extend(items.iter().cloned());
        }
        if page["done"].as_bool() == Some(true) {
            return (events, page["result"].clone());
        }
        assert!(
            Instant::now() < deadline,
            "agent run did not finish in time"
        );
        sleep(Duration::from_millis(5));
    }
}

fn start_and_wait(core: &IwCore, question: &str, session: Option<&str>, mode: AgentMode) -> Value {
    let started = core
        .agent_start(question, session, mode, 8)
        .expect("start the run");
    let run_id = started["run_id"].as_str().expect("run id");
    let (_events, result) = poll_run(core, run_id, Duration::from_secs(10));
    result
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a second storage handle")
}

/// The validation `field` detail of an agent error.
fn error_field(error: &iw_core::IwError) -> Option<&str> {
    error.details().get("field").and_then(Value::as_str)
}

fn install_trigger(db: &Db, sql: &str) {
    db.write(|transaction| {
        transaction
            .execute_batch(sql)
            .map_err(|error| db.map_error("install test trigger", &error))?;
        Ok(())
    })
    .expect("install the test trigger");
}

#[test]
fn offline_capture_process_and_agent_ask_answer_with_citations() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let item_id = capture_and_process(&core);

    // Neither the parse/embed pass nor the RAG facade regressed.
    let hybrid = core
        .search_hybrid(QUESTION, 10, SearchMode::Hybrid, &SearchFilters::none())
        .expect("hybrid search");
    assert!(!hybrid["hits"].as_array().expect("hits").is_empty());
    let answer = core
        .ask(QUESTION, 8, AnswerMode::Extractive, &SearchFilters::none())
        .expect("extractive answer");
    assert_eq!(answer["status"], "answered");

    // Offline `auto` must resolve to the deterministic plan (no provider).
    let payload = core
        .agent_ask(
            QUESTION,
            Some("session-ask"),
            AgentMode::Auto,
            8,
            &BTreeSet::new(),
        )
        .expect("agent ask");
    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "answered");
    assert!(
        !payload["answer"].as_str().unwrap_or_default().is_empty(),
        "the deterministic plan must answer from the captured evidence"
    );
    let citations = payload["citations"].as_array().expect("citations");
    assert!(!citations.is_empty());
    assert_eq!(citations[0]["item_id"], item_id);
    assert!(
        payload.get("messages").is_none(),
        "the deterministic payload keeps the Python shape (no messages field)"
    );

    // `agent_ask` is not a streaming run: it must not write history.
    assert_eq!(
        core.list_agent_sessions(30, 0).expect("sessions")["total"],
        0
    );

    let audit = core
        .agent_audit(Some("session-ask"), 50)
        .expect("audit page");
    let rows = audit.as_array().expect("audit rows");
    assert_eq!(rows.len(), 2);
    let tools: Vec<&str> = rows.iter().filter_map(|row| row["tool"].as_str()).collect();
    assert!(tools.contains(&"info_search"));
    assert!(tools.contains(&"info_ask"));
    for row in rows {
        assert_eq!(row["outcome"], "ok");
        assert_eq!(row["session_id"], "session-ask");
        assert_eq!(row["confirmed"], false);
        assert!(
            row["created_at"]
                .as_str()
                .is_some_and(|stamp| stamp.ends_with("+00:00")),
            "audit timestamps are UTC RFC 3339: {row}"
        );
    }
}

#[test]
fn offline_agent_ask_reports_no_answer_when_the_library_is_empty() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let payload = core
        .agent_ask(QUESTION, None, AgentMode::Auto, 8, &BTreeSet::new())
        .expect("agent ask");
    assert_eq!(payload["status"], "no_answer");
    assert_eq!(payload["answer"], iw_rag::NO_ANSWER_TEXT);
    assert_eq!(payload["steps"], 2);
    assert!(payload["citations"]
        .as_array()
        .is_some_and(|citations| citations.is_empty()));
}

#[test]
fn streaming_run_orders_events_and_persists_user_and_agent_turns() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let item_id = capture_and_process(&core);

    let started = core
        .agent_start(QUESTION, None, AgentMode::Auto, 8)
        .expect("start");
    let run_id = started["run_id"].as_str().expect("run id").to_owned();
    let session_id = started["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    assert!(run_id.starts_with("run-"));
    assert!(session_id.starts_with("agent-"));

    let (events, result) = poll_run(&core, &run_id, Duration::from_secs(10));
    assert_eq!(events.len(), 5);
    assert_eq!(
        events[0],
        json!({"type": "tool", "phase": "start", "name": "info_search"})
    );
    assert_eq!(
        events[1],
        json!({"type": "tool", "phase": "end", "name": "info_search", "ok": true})
    );
    assert_eq!(
        events[2],
        json!({"type": "tool", "phase": "start", "name": "info_ask"})
    );
    assert_eq!(
        events[3],
        json!({"type": "tool", "phase": "end", "name": "info_ask", "ok": true})
    );
    assert_eq!(events[4]["type"], "text");
    assert_eq!(events[4]["text"], result["answer"]);
    assert_eq!(result["mode"], "deterministic");
    assert_eq!(result["status"], "answered");
    assert_eq!(result["session_id"], session_id);
    let result_citations = result["citations"]
        .as_array()
        .expect("result citations")
        .clone();
    assert_eq!(result_citations[0]["item_id"], item_id);

    // Reading past the end never duplicates events and keeps `done`.
    let tail = core
        .agent_events(&run_id, events.len() as u64)
        .expect("tail page");
    assert!(tail["events"].as_array().is_some_and(Vec::is_empty));
    assert_eq!(tail["done"], true);
    assert_eq!(
        core.agent_cancel(&run_id).expect("cancel")["cancelled"],
        false
    );

    let listed = core.list_agent_sessions(30, 0).expect("sessions");
    assert_eq!(listed["total"], 1);
    let summary = &listed["sessions"][0];
    assert_eq!(summary["session_id"], session_id);
    assert_eq!(summary["title"], QUESTION);
    assert_eq!(summary["message_count"], 2);

    let detail = core.get_agent_session(&session_id).expect("detail");
    let messages = detail["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["content"], QUESTION);
    assert_eq!(messages[0]["status"], Value::Null);
    assert!(messages[0]["citations"]
        .as_array()
        .is_some_and(Vec::is_empty));
    assert_eq!(messages[1]["role"], "agent");
    assert_eq!(messages[1]["content"], result["answer"]);
    assert_eq!(messages[1]["status"], "answered");
    assert_eq!(messages[1]["mode"], "deterministic");
    assert_eq!(messages[1]["steps"], 2);
    assert_eq!(messages[1]["citations"], Value::Array(result_citations));
    assert_eq!(detail["updated_at"], messages[1]["created_at"]);
    for stamp in [
        detail["created_at"].as_str(),
        detail["updated_at"].as_str(),
        messages[1]["created_at"].as_str(),
    ] {
        assert!(stamp.is_some_and(|value| value.ends_with("+00:00")));
    }

    // Every streaming tool attempt was audited too.
    let stream_audit = core
        .agent_audit(Some(&session_id), 50)
        .expect("streaming audit");
    let stream_rows = stream_audit.as_array().expect("streaming audit rows");
    assert_eq!(stream_rows.len(), 2);
    for row in stream_rows {
        assert_eq!(row["session_id"], session_id);
        assert_eq!(row["outcome"], "ok");
    }

    // Reads never change `updated_at`.
    let before = detail["updated_at"].clone();
    let again = core.get_agent_session(&session_id).expect("detail again");
    assert_eq!(again["updated_at"], before);
    assert_eq!(
        core.list_agent_sessions(30, 0).expect("list again")["sessions"][0]["updated_at"],
        before
    );

    // The transcript is never part of ordinary item retrieval: the keyword
    // search sees no item, and even a vector-similarity hybrid hit can only
    // reference the captured note, never the history session.
    let marker = "独特历史问题标记甲乙丙";
    core.agent_start(marker, Some("session-marker"), AgentMode::Deterministic, 8)
        .expect("start marker run");
    let marker_page = core
        .list_agent_sessions(30, 0)
        .expect("marker session list");
    assert_eq!(marker_page["total"], 2);
    let marker_detail = core
        .get_agent_session("session-marker")
        .expect("marker detail");
    assert_eq!(marker_detail["messages"][0]["content"], marker);
    assert!(
        core.search(marker, 10).expect("item search").is_empty(),
        "history text must not be searchable as an item"
    );
    let marker_hits = core
        .search_hybrid(marker, 10, SearchMode::Hybrid, &SearchFilters::none())
        .expect("marker hybrid search");
    for hit in marker_hits["hits"].as_array().expect("marker hits") {
        assert_ne!(hit["item_id"], "session-marker");
        assert!(!hit["snippet"]
            .as_str()
            .unwrap_or_default()
            .contains("独特历史问题标记"));
    }
}

#[test]
fn history_sessions_order_paginate_and_survive_a_core_restart() {
    let dir = TempDataDir::new();
    {
        let core = open_core(&dir);
        let _ = capture_and_process(&core);
        let _ = start_and_wait(
            &core,
            "第一个问题",
            Some("session-older"),
            AgentMode::Deterministic,
        );
        sleep(Duration::from_millis(5));
        let _ = start_and_wait(
            &core,
            "第二个问题",
            Some("session-newer"),
            AgentMode::Deterministic,
        );

        let listed = core.list_agent_sessions(30, 0).expect("list");
        assert_eq!(listed["total"], 2);
        assert_eq!(listed["sessions"][0]["session_id"], "session-newer");
        assert_eq!(listed["sessions"][1]["session_id"], "session-older");

        let page = core.list_agent_sessions(1, 1).expect("page");
        assert_eq!(page["total"], 2);
        assert_eq!(page["sessions"].as_array().expect("page rows").len(), 1);
        assert_eq!(page["sessions"][0]["session_id"], "session-older");

        let empty = core.list_agent_sessions(5, 10).expect("empty page");
        assert!(empty["sessions"].as_array().is_some_and(Vec::is_empty));
        assert_eq!(empty["total"], 2);
        for limit in [0_u32, 101] {
            let error = core
                .list_agent_sessions(limit, 0)
                .expect_err("invalid list limit");
            assert_eq!(error.code(), ErrorCode::ValidationError);
            assert_eq!(error_field(&error), Some("limit"));
        }
        core.shutdown();
    }

    let reopened = open_core(&dir);
    let detail = reopened
        .get_agent_session("session-newer")
        .expect("detail after restart");
    let messages = detail["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "agent");
    assert_eq!(messages[1]["status"], "no_answer");
    assert_eq!(
        reopened.list_agent_sessions(30, 0).expect("list")["total"],
        2
    );
}

#[test]
fn unknown_and_invalid_agent_inputs_are_stable_errors() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let run_error = core
        .agent_events("run-missing", 0)
        .expect_err("unknown run");
    assert_eq!(run_error.code(), ErrorCode::AgentRunNotFound);
    assert_eq!(
        run_error.details().get("run_id").and_then(Value::as_str),
        Some("run-missing")
    );
    let cancel_error = core.agent_cancel("run-missing").expect_err("unknown run");
    assert_eq!(cancel_error.code(), ErrorCode::AgentRunNotFound);

    let session_error = core
        .get_agent_session("agent-missing")
        .expect_err("unknown session");
    assert_eq!(session_error.code(), ErrorCode::AgentSessionNotFound);
    assert_eq!(
        session_error
            .details()
            .get("session_id")
            .and_then(Value::as_str),
        Some("agent-missing")
    );
    let invalid_session = core
        .get_agent_session("bad id")
        .expect_err("invalid session id");
    assert_eq!(invalid_session.code(), ErrorCode::ValidationError);
    assert_eq!(error_field(&invalid_session), Some("session_id"));

    let empty_question = core
        .agent_start("   ", None, AgentMode::Deterministic, 8)
        .expect_err("empty question");
    assert_eq!(error_field(&empty_question), Some("question"));
    let persisted_shape = core
        .agent_start("q", Some("bad id"), AgentMode::Deterministic, 8)
        .expect_err("bad persisted session id");
    assert_eq!(error_field(&persisted_shape), Some("session_id"));
    for limit in [0_u32, 21] {
        let error = core
            .agent_start("q", None, AgentMode::Deterministic, limit)
            .expect_err("bad start limit");
        assert_eq!(error_field(&error), Some("limit"));
        let error = core
            .agent_ask("q", None, AgentMode::Deterministic, limit, &BTreeSet::new())
            .expect_err("bad ask limit");
        assert_eq!(error_field(&error), Some("limit"));
    }
    let blank_confirmation = core
        .agent_ask(
            "q",
            None,
            AgentMode::Deterministic,
            8,
            &BTreeSet::from(["  ".to_owned()]),
        )
        .expect_err("blank confirmation");
    assert_eq!(error_field(&blank_confirmation), Some("confirmed_tools"));
    for limit in [0_u32, 201] {
        let error = core.agent_audit(None, limit).expect_err("bad audit limit");
        assert_eq!(error_field(&error), Some("limit"));
    }
    // None of the rejected calls wrote a session or a run.
    assert_eq!(
        core.list_agent_sessions(30, 0).expect("sessions")["total"],
        0
    );
}

#[test]
fn offline_llm_mode_reports_llm_unavailable_and_persists_an_empty_turn() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let ask_error = core
        .agent_ask(QUESTION, None, AgentMode::Llm, 8, &BTreeSet::new())
        .expect_err("no provider configured");
    assert_eq!(ask_error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(
        ask_error.details().get("provider").and_then(Value::as_str),
        Some("none")
    );

    let result = start_and_wait(&core, QUESTION, Some("session-llm"), AgentMode::Llm);
    assert_eq!(result["status"], "llm_unavailable");
    assert_eq!(result["mode"], "llm");
    assert_eq!(result["answer"], Value::Null);
    assert_eq!(result["steps"], 0);
    assert!(result["citations"].as_array().is_some_and(Vec::is_empty));
    assert_eq!(result["tool_trace"].as_array().map(Vec::len), Some(0));
    // No provider detail, path or exception text leaks into the result.
    let rendered = result.to_string();
    assert!(!rendered.contains("provider"));
    assert!(!rendered.contains("C:\\"));

    let detail = core.get_agent_session("session-llm").expect("detail");
    let messages = detail["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["role"], "agent");
    assert_eq!(messages[1]["status"], "llm_unavailable");
    assert_eq!(messages[1]["content"], "");
    assert_eq!(messages[1]["steps"], 0);
    assert!(messages[1]["citations"]
        .as_array()
        .is_some_and(Vec::is_empty));
}

#[test]
fn start_failure_rolls_back_and_completion_history_is_best_effort() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);

    // 1. A rejected user-turn insert must roll the session insert back too and
    //    must not start a run.
    install_trigger(
        &db,
        "CREATE TRIGGER reject_agent_start BEFORE INSERT ON agent_messages \
         BEGIN SELECT RAISE(ABORT, 'injected start failure'); END;",
    );
    let error = core
        .agent_start(
            "Question",
            Some("session-rollback"),
            AgentMode::Deterministic,
            8,
        )
        .expect_err("start must fail");
    assert_eq!(error.code(), ErrorCode::StorageError);
    assert_eq!(
        core.list_agent_sessions(30, 0).expect("sessions")["total"],
        0,
        "the failed transaction must not leave a session behind"
    );
    install_trigger(&db, "DROP TRIGGER reject_agent_start");

    // 2. A completion-only failure must not lose the run result: the trigger
    //    allows the user turn and rejects the terminal agent turn.
    install_trigger(
        &db,
        "CREATE TRIGGER reject_agent_completion BEFORE INSERT ON agent_messages \
         WHEN (SELECT COUNT(*) FROM agent_messages) >= 1 \
         BEGIN SELECT RAISE(ABORT, 'injected completion failure'); END;",
    );
    let result = start_and_wait(
        &core,
        "Question",
        Some("session-best-effort"),
        AgentMode::Deterministic,
    );
    assert_eq!(result["status"], "no_answer");
    assert_eq!(result["answer"], iw_rag::NO_ANSWER_TEXT);
    let listed = core.list_agent_sessions(30, 0).expect("sessions");
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["sessions"][0]["message_count"], 1);
    let detail = core
        .get_agent_session("session-best-effort")
        .expect("detail");
    let roles: Vec<&str> = detail["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter_map(|message| message["role"].as_str())
        .collect();
    assert_eq!(roles, vec!["user"]);
    install_trigger(&db, "DROP TRIGGER reject_agent_completion");
}
