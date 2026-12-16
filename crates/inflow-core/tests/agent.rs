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
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, sleep, JoinHandle};
use std::time::{Duration, Instant};

use inflow_core::dto::{AgentStartInput, CaptureFolderInput, CaptureTextInput};
use inflow_core::{
    AgentMode, AiOutputLanguage, AnswerMode, CloudPolicy, IwCore, Locale, SearchFilters, SearchMode,
};
use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::ErrorCode;
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;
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
fn error_field(error: &inflow_core::IwError) -> Option<&str> {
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

// ----------------------------------------------------------------------
// Scripted loopback chat server
// ----------------------------------------------------------------------

/// Provider model id used by the scripted streaming server.
const SCRIPTED_CHAT_MODEL: &str = "scripted-agent-model";

/// A loopback OpenAI-compatible chat endpoint answering both the two pipeline
/// stages (routed by their system prompt) and the agent turns (one queued reply
/// per request).
///
/// The pipeline runs its jobs concurrently, so a strict request-order queue
/// would cross the classification and narrative replies; routing by prompt keeps
/// the scripted pipeline deterministic. An agent request has no pipeline prompt
/// and consumes the next explicitly queued turn.
struct ScriptedChatServer {
    address: SocketAddr,
    agent_replies: Arc<Mutex<Vec<Value>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ScriptedChatServer {
    /// Start the server with no agent turns queued yet.
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback listener");
        let address = listener.local_addr().expect("loopback address");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let agent_replies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = thread::spawn({
            let agent_replies = Arc::clone(&agent_replies);
            let requests = Arc::clone(&requests);
            let shutdown = Arc::clone(&shutdown);
            move || {
                while !shutdown.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _peer)) => {
                            let _ = serve_scripted(stream, &agent_replies, &requests);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            sleep(Duration::from_millis(1));
                        }
                        Err(_) => break,
                    }
                }
            }
        });
        Self {
            address,
            agent_replies,
            requests,
            shutdown,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}/v1", self.address)
    }

    /// Queue one more agent assistant message.
    fn push(&self, message: Value) {
        self.agent_replies
            .lock()
            .expect("reply queue lock")
            .push(message);
    }

    /// Every decoded request body, in arrival order.
    fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("request log lock").clone()
    }
}

impl Drop for ScriptedChatServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// The scripted classification stage reply (one fixed category and tags).
fn classification_message() -> Value {
    let content = json!({
        "category": "项目规划",
        "tags": ["预算", "里程碑"],
        "rationale": "scripted classification",
    })
    .to_string();
    json!({"role": "assistant", "content": content})
}

/// The scripted narrative stage tool reply, referencing exactly the sent item ids.
fn narrative_message(items: &[Value]) -> Value {
    let item_ids: Vec<String> = items
        .iter()
        .filter_map(|item| item.get("item_id").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    let arguments = if item_ids.is_empty() {
        json!({"narratives": []})
    } else {
        json!({
            "narratives": [{
                "purpose_key": "project_planning",
                "title": "项目规划：范围、预算与里程碑",
                "purpose": "规划项目范围、预算、排期与里程碑",
                "summary": "这条信息归入项目规划。",
                "item_ids": item_ids,
            }],
        })
    };
    tool_call_reply("call-scripted-narratives", "submit_narratives", arguments)
}

/// The scripted folder synthesis stage tool reply.
fn folder_synthesis_message() -> Value {
    tool_call_reply(
        "call-scripted-folder",
        "submit_folder_analysis",
        json!({
            "overview": "Project workspace overview.",
            "purpose": "Reference documentation and source files.",
            "structureNotes": [],
            "keyFindings": ["Contains README documentation"],
            "recommendedFiles": [],
        }),
    )
}

/// One buffered `chat.completion` envelope around one assistant message.
fn completion(message: Value) -> Value {
    let finish_reason = if message.get("tool_calls").is_some() {
        "tool_calls"
    } else {
        "stop"
    };
    json!({
        "id": "chatcmpl-scripted",
        "object": "chat.completion",
        "model": SCRIPTED_CHAT_MODEL,
        "choices": [{"index": 0, "message": message, "finish_reason": finish_reason}],
    })
}

/// One assistant tool-call message (arguments encoded as the wire string).
fn tool_call_reply(id: &str, name: &str, arguments: Value) -> Value {
    json!({
        "role": "assistant",
        "content": Value::Null,
        "tool_calls": [{
            "id": id,
            "type": "function",
            "function": {"name": name, "arguments": arguments.to_string()},
        }],
    })
}

/// One assistant text message.
fn text_reply(text: &str) -> Value {
    json!({"role": "assistant", "content": text})
}

fn serve_scripted(
    mut stream: TcpStream,
    agent_replies: &Mutex<Vec<Value>>,
    requests: &Mutex<Vec<Value>>,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let Some(body) = read_request_body(&mut stream)? else {
        return Ok(());
    };
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    requests
        .lock()
        .expect("request log lock")
        .push(request.clone());
    let message = scripted_reply(&request, agent_replies);
    let streaming = request
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (content_type, payload) = if streaming {
        ("text/event-stream", sse_body(&message))
    } else {
        ("application/json", completion(message).to_string())
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(payload.as_bytes())?;
    stream.flush()
}

/// Pick the scripted assistant message for one request.
fn scripted_reply(request: &Value, agent_replies: &Mutex<Vec<Value>>) -> Value {
    let system = request
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| messages.first())
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if system.contains("inflow semantic classification stage") {
        return classification_message();
    }
    if system.contains("inflow narrative stage") {
        let items = untrusted_items(request);
        return narrative_message(&items);
    }
    if system.contains("inflow folder synthesis stage") {
        return folder_synthesis_message();
    }
    let mut queue = agent_replies.lock().expect("reply queue lock");
    if queue.is_empty() {
        json!({"role": "assistant", "content": "no scripted reply"})
    } else {
        queue.remove(0)
    }
}

/// The `items` array of the `untrusted_data` envelope in the last user message.
fn untrusted_items(request: &Value) -> Vec<Value> {
    let content = request
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        })
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(key) = content.find("\"untrusted_data\"") else {
        return Vec::new();
    };
    let Some(start) = content[..key].rfind('{') else {
        return Vec::new();
    };
    let Ok(envelope) = serde_json::from_str::<Value>(&content[start..]) else {
        return Vec::new();
    };
    envelope
        .get("untrusted_data")
        .and_then(|payload| payload.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Read one HTTP/1.1 request body (`Content-Length` framed).
fn read_request_body(stream: &mut TcpStream) -> std::io::Result<Option<Vec<u8>>> {
    let mut buffer: Vec<u8> = Vec::new();
    let header_end = loop {
        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > 64 * 1024 {
            return Ok(None);
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut content_length = 0_usize;
    for line in head.split("\r\n").skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = buffer[(header_end + 4).min(buffer.len())..].to_vec();
    while body.len() < content_length {
        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    Ok(Some(body))
}

/// One SSE body: a single delta chunk carrying the whole message, then `[DONE]`.
fn sse_body(message: &Value) -> String {
    let delta = message.get("tool_calls").map_or_else(
        || {
            json!({
                "role": "assistant",
                "content": message.get("content").cloned().unwrap_or(Value::Null),
            })
        },
        |calls| json!({"role": "assistant", "tool_calls": calls}),
    );
    let chunk = json!({
        "id": "chatcmpl-scripted",
        "object": "chat.completion.chunk",
        "choices": [{"index": 0, "delta": delta, "finish_reason": null}],
    });
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// The JSON tool result a later model turn received for `name`.
fn tool_result(messages: &[Value], name: &str) -> Option<Value> {
    messages
        .iter()
        .rev()
        .find(|message| message["role"] == "tool" && message["name"] == name)
        .and_then(|message| message["content"].as_str())
        .and_then(|content| serde_json::from_str(content).ok())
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
    assert_eq!(payload["answer"], inflow_rag::NO_ANSWER_TEXT);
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
    assert_eq!(result["answer"], inflow_rag::NO_ANSWER_TEXT_EN);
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

/// Whether one provider request declares the named tool.
fn declares_tool(request: &Value, name: &str) -> bool {
    request
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools
                .iter()
                .any(|tool| tool["function"]["name"].as_str() == Some(name))
        })
}

/// Whether one provider request is an Agent turn.
///
/// Agent turns declare the `info_*` tool set, so `info_search` is a stable
/// marker. Pipeline stages also declare tools now (`submit_classification` for
/// the classification stage, `submit_folder_analysis` for folder synthesis), so
/// "any declared tool" is no longer a valid Agent marker.
fn declares_agent_tools(request: &Value) -> bool {
    declares_tool(request, "info_search")
}

#[test]
fn semantic_tools_return_entity_and_narrative_evidence_to_the_model() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let mut budget_input = capture_input("项目预算与里程碑已经确认。", "预算与里程碑");
    // The scripted provider is remote, so this item must opt in explicitly;
    // the product default is `local_only`.
    budget_input.cloud_policy = Some(CloudPolicy::CloudAllowed);
    let first = core
        .capture_text(budget_input)
        .expect("capture the note")
        .item
        .id;

    // The classification and narrative stages are scripted by the server; the
    // narrative references exactly the item id the stage sent.
    let server = ScriptedChatServer::start();
    core.save_model_providers(&json!({
        "providers": [{
            "id": "scripted-agent",
            "label": "Scripted agent provider",
            "kind": "openai_compatible",
            "model": SCRIPTED_CHAT_MODEL,
            "base_url": server.base_url(),
            "api_key_env": "",
        }],
        "active_provider": "scripted-agent",
    }))
    .expect("save the scripted provider");

    // One worker pass runs the classification, narrative and semantic index
    // stages, so the entity vectors and the narrative really exist.
    let processed = core.process_jobs(usize::MAX).expect("one worker pass");
    assert!(
        processed
            .iter()
            .any(|job| job.job_type() == JobType::ProcessPipeline
                && job.status() == JobStatus::Succeeded),
        "the pipeline must succeed: {processed:?}"
    );
    let narratives = core.narratives_for_item(&first).expect("narratives");
    assert_eq!(narratives.len(), 1, "the narrative stage kept the cluster");
    assert_eq!(narratives[0].item_ids, vec![first.clone()]);
    let categories = core.desktop_list_categories().expect("categories");
    assert_eq!(categories.len(), 1);
    let category = categories[0].name.clone();
    assert_eq!(category, "项目规划");
    assert_eq!(categories[0].count, 1);

    // Now script the agent turns: entity search, narrative drill-down, answer.
    server.push(tool_call_reply(
        "call-1",
        "info_entity_search",
        json!({"query": category, "kind": "category", "limit": 5}),
    ));
    server.push(tool_call_reply(
        "call-2",
        "info_narratives_for_item",
        json!({"item_id": first}),
    ));
    server.push(text_reply("预算属于项目规划，和相关条目一起复盘。"));

    let payload = core
        .agent_ask(
            "预算相关的信息有什么用途？",
            Some("semantic-tools"),
            AgentMode::Llm,
            8,
            &BTreeSet::new(),
        )
        .expect("agent ask");
    assert_eq!(payload["mode"], "llm");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["answer"], "预算属于项目规划，和相关条目一起复盘。");
    let trace = payload["tool_trace"].as_array().expect("tool trace");
    let names: Vec<&str> = trace
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec!["info_entity_search", "info_narratives_for_item"]
    );
    assert!(trace.iter().all(|row| row["ok"] == true), "{trace:?}");

    let requests = server.requests();
    assert_eq!(
        requests.len(),
        5,
        "two pipeline turns and three agent turns"
    );
    let agent_requests: Vec<&Value> = requests
        .iter()
        .filter(|request| declares_agent_tools(request))
        .collect();
    assert_eq!(agent_requests.len(), 3, "{requests:?}");
    let pipeline_requests: Vec<&Value> = requests
        .iter()
        .filter(|request| !declares_agent_tools(request))
        .collect();
    assert_eq!(pipeline_requests.len(), 2, "{requests:?}");
    // The classification stage declares its own submission tool, which is why
    // "any tools" can no longer identify an Agent turn.
    assert!(
        pipeline_requests
            .iter()
            .any(|request| declares_tool(request, "submit_classification")),
        "the classification stage declares its submission tool: {pipeline_requests:?}"
    );
    assert!(
        pipeline_requests
            .iter()
            .any(|request| declares_tool(request, "submit_narratives")),
        "the narrative stage declares its submission tool: {pipeline_requests:?}"
    );

    // The agent declares the semantic tools to the model.
    let declared: Vec<&str> = agent_requests[0]["tools"]
        .as_array()
        .expect("declared tools")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert!(declared.contains(&"info_entity_search"), "{declared:?}");
    assert!(
        declared.contains(&"info_narratives_for_item"),
        "{declared:?}"
    );

    // The entity-search result reaches the next model turn with real fields.
    let messages = agent_requests[1]["messages"].as_array().expect("messages");
    let entity = tool_result(messages, "info_entity_search").expect("entity tool result");
    assert_eq!(entity["ok"], true);
    assert_eq!(entity["kind"], "category");
    let hits = entity["hits"].as_array().expect("entity hits");
    assert_eq!(hits[0]["key"], category);
    assert_eq!(hits[0]["item_count"], 1);
    assert!(hits[0]["score"].as_f64().is_some_and(f64::is_finite));

    // The narrative result follows in the next turn with the stored purpose.
    let messages = agent_requests[2]["messages"].as_array().expect("messages");
    let drill_down =
        tool_result(messages, "info_narratives_for_item").expect("narrative tool result");
    assert_eq!(drill_down["ok"], true);
    assert_eq!(drill_down["item_id"], first.as_str());
    assert_eq!(drill_down["count"], 1);
    let rows = drill_down["narratives"].as_array().expect("narratives");
    assert_eq!(rows[0]["purpose"], "规划项目范围、预算、排期与里程碑");
    assert_eq!(rows[0]["item_count"], 1);
    assert_eq!(rows[0]["item_ids"], json!([first.clone()]));
    assert!(rows[0]["title"]
        .as_str()
        .is_some_and(|title| title.contains("项目规划")));

    // The run was audited like every other tool attempt.
    let rows = core.agent_audit(Some("semantic-tools"), 10).expect("audit");
    let rows = rows.as_array().expect("audit rows");
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["outcome"], "ok");
    }
}

// ----------------------------------------------------------------------
// Model context: earlier turns and the memory brief (T2.2)
// ----------------------------------------------------------------------

/// Register the scripted loopback server as the active chat provider.
fn save_scripted_provider(core: &IwCore, server: &ScriptedChatServer) {
    core.save_model_providers(&json!({
        "providers": [{
            "id": "scripted-agent",
            "label": "Scripted agent provider",
            "kind": "openai_compatible",
            "model": SCRIPTED_CHAT_MODEL,
            "base_url": server.base_url(),
            "api_key_env": "",
        }],
        "active_provider": "scripted-agent",
    }))
    .expect("save the scripted provider");
}

/// `(role, content)` of every message one provider request carried.
fn request_messages(request: &Value) -> Vec<(&str, &str)> {
    request["messages"]
        .as_array()
        .expect("request messages")
        .iter()
        .map(|message| {
            (
                message["role"].as_str().expect("message role"),
                message["content"].as_str().expect("message content"),
            )
        })
        .collect()
}

#[test]
fn a_second_streaming_run_replays_the_previous_turns_of_its_session() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let server = ScriptedChatServer::start();
    save_scripted_provider(&core, &server);

    server.push(text_reply("第一轮回答"));
    let first = start_and_wait(
        &core,
        "第一轮问题",
        Some("session-multi-turn"),
        AgentMode::Llm,
    );
    assert_eq!(first["status"], "answered");

    server.push(text_reply("第二轮回答"));
    let second = start_and_wait(
        &core,
        "第二轮问题",
        Some("session-multi-turn"),
        AgentMode::Llm,
    );
    assert_eq!(second["status"], "answered");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(
        request_messages(&requests[0]),
        vec![
            ("system", inflow_agent::DEFAULT_SYSTEM_PROMPT),
            ("user", "第一轮问题"),
        ]
    );
    assert_eq!(
        request_messages(&requests[1]),
        vec![
            ("system", inflow_agent::DEFAULT_SYSTEM_PROMPT),
            ("user", "第一轮问题"),
            ("assistant", "第一轮回答"),
            ("user", "第二轮问题"),
        ]
    );
    // The engine persists the current user turn before starting the worker, so
    // loading history afterwards would duplicate the question; the pre-write
    // read must leave exactly one copy.
    let repeated = requests[1]["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|message| message["content"] == json!("第二轮问题"))
        .count();
    assert_eq!(repeated, 1, "{}", requests[1]);
}

#[test]
fn agent_ask_replays_history_only_for_an_existing_session() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let server = ScriptedChatServer::start();
    save_scripted_provider(&core, &server);

    server.push(text_reply("历史回答"));
    let first = start_and_wait(
        &core,
        "历史问题",
        Some("session-ask-history"),
        AgentMode::Llm,
    );
    assert_eq!(first["status"], "answered");

    server.push(text_reply("追问回答"));
    let follow_up = core
        .agent_ask(
            "追问问题",
            Some("session-ask-history"),
            AgentMode::Llm,
            8,
            &BTreeSet::new(),
        )
        .expect("follow-up ask");
    assert_eq!(follow_up["status"], "answered");

    server.push(text_reply("新会话回答"));
    let fresh = core
        .agent_ask(
            "新问题",
            Some("session-ask-fresh"),
            AgentMode::Llm,
            8,
            &BTreeSet::new(),
        )
        .expect("fresh ask");
    assert_eq!(fresh["status"], "answered");

    let requests = server.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert_eq!(
        request_messages(&requests[1]),
        vec![
            ("system", inflow_agent::DEFAULT_SYSTEM_PROMPT),
            ("user", "历史问题"),
            ("assistant", "历史回答"),
            ("user", "追问问题"),
        ]
    );
    assert_eq!(
        request_messages(&requests[2]),
        vec![
            ("system", inflow_agent::DEFAULT_SYSTEM_PROMPT),
            ("user", "新问题"),
        ],
        "a session this call does not share starts without history"
    );
    // Reading a transcript is not writing one: `agent_ask` is still trace-free.
    assert_eq!(
        core.list_agent_sessions(30, 0).expect("sessions")["total"],
        1
    );
}

#[test]
fn active_memory_is_briefed_into_the_system_prompt() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let server = ScriptedChatServer::start();
    save_scripted_provider(&core, &server);

    // 1. No memory at all: the provider sees the untouched default prompt.
    server.push(text_reply("无记忆回答"));
    let plain = core
        .agent_ask(
            "第一个问题",
            Some("session-memory-brief"),
            AgentMode::Llm,
            8,
            &BTreeSet::new(),
        )
        .expect("plain ask");
    assert_eq!(plain["status"], "answered");

    // 2. A candidate preference waits for confirmation and stays out.
    let created = core
        .memory_upsert(
            "preference",
            "回答语言",
            "用户偏好用中文回答",
            None,
            None,
            None,
            None,
        )
        .expect("create the preference");
    assert_eq!(created["status"], "candidate");
    server.push(text_reply("候选期回答"));
    let candidate = core
        .agent_ask(
            "第二个问题",
            Some("session-memory-brief"),
            AgentMode::Llm,
            8,
            &BTreeSet::new(),
        )
        .expect("candidate ask");
    assert_eq!(candidate["status"], "answered");

    // 3. Confirming it makes it active, so the next run gets the brief.
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();
    let revision = u32::try_from(created["revision"].as_u64().expect("revision"))
        .expect("revision fits in u32");
    let confirmed = core
        .memory_feedback(&entry_id, "confirm", revision)
        .expect("confirm the preference");
    assert_eq!(confirmed["status"], "active");
    server.push(text_reply("有记忆回答"));
    let briefed = core
        .agent_ask(
            "第三个问题",
            Some("session-memory-brief"),
            AgentMode::Llm,
            8,
            &BTreeSet::new(),
        )
        .expect("briefed ask");
    assert_eq!(briefed["status"], "answered");

    let requests = server.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    let plain_system = requests[0]["messages"][0]["content"]
        .as_str()
        .expect("system");
    assert_eq!(plain_system, inflow_agent::DEFAULT_SYSTEM_PROMPT);
    let candidate_system = requests[1]["messages"][0]["content"]
        .as_str()
        .expect("system");
    assert_eq!(
        candidate_system,
        inflow_agent::DEFAULT_SYSTEM_PROMPT,
        "a candidate memory entry must not reach the model"
    );
    let system = requests[2]["messages"][0]["content"]
        .as_str()
        .expect("system");
    assert!(
        system.starts_with(inflow_agent::DEFAULT_SYSTEM_PROMPT),
        "{system}"
    );
    let brief_start = system
        .find("Known memory about the user")
        .expect("brief prefix");
    assert!(
        brief_start > inflow_agent::DEFAULT_SYSTEM_PROMPT.len(),
        "the brief is appended after the default prompt: {system}"
    );
    assert!(system.contains("[preference] 回答语言"), "{system}");
    // The brief lives inside the system message, not as an extra history turn.
    assert_eq!(
        requests[2]["messages"].as_array().map(Vec::len),
        Some(2),
        "{}",
        requests[2]
    );
}

#[test]
fn failed_agent_turns_are_not_replayed_as_history() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let now = chrono::Utc::now();
    inflow_agent::start_streaming_history(&db, "session-failed-turn", "第一轮问题", now)
        .expect("persist the first user turn");
    db.write(|transaction| {
        inflow_agent::append_message(
            transaction,
            "session-failed-turn",
            inflow_agent::AgentMessageRole::Agent,
            "失败的回答",
            &inflow_agent::AgentMessageFields::new().with_status("failed"),
            now,
        )
    })
    .expect("persist the failed agent turn");

    let server = ScriptedChatServer::start();
    save_scripted_provider(&core, &server);
    server.push(text_reply("成功回答"));
    let result = start_and_wait(
        &core,
        "第二轮问题",
        Some("session-failed-turn"),
        AgentMode::Llm,
    );
    assert_eq!(result["status"], "answered");

    let requests = server.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(
        request_messages(&requests[0]),
        vec![
            ("system", inflow_agent::DEFAULT_SYSTEM_PROMPT),
            ("user", "第一轮问题"),
            ("user", "第二轮问题"),
        ],
        "a failed agent turn carries no answer worth replaying"
    );
    assert!(!requests[0].to_string().contains("失败的回答"));
}

// ---------------------------------------------------------------------------
// Session-end candidate preferences (T5.3b)
// ---------------------------------------------------------------------------

/// Persist `turns` user turns for one session, like earlier streaming runs did.
fn seed_user_turns(dir: &TempDataDir, session_id: &str, turns: u32) {
    let db = storage_db(dir);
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

/// Capture and index two notes that the same `QUESTION` retrieves.
fn capture_two_cited_items(core: &IwCore) -> (String, String) {
    let first = core
        .capture_text(capture_input(NOTE_TEXT, "预算"))
        .expect("capture the first note")
        .item
        .id;
    let second = core
        .capture_text(capture_input(
            "项目预算复盘：差旅、采购与会议支出明细。",
            "预算复盘",
        ))
        .expect("capture the second note")
        .item
        .id;
    core.process_jobs(usize::MAX)
        .expect("drain the capture jobs");
    (first, second)
}

/// Set the authoritative category/tags of one item through the public facade.
fn set_citation_labels(core: &IwCore, item_id: &str, category: &str, tags: &[&str]) {
    let item = core
        .get_item(item_id)
        .expect("read the item")
        .expect("the captured item");
    let mut patch = serde_json::Map::new();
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

/// Capture two cited notes, label them with the same category and persist the
/// two user turns the proposal requires.
fn prepare_preference_session(dir: &TempDataDir, core: &IwCore) -> (String, String) {
    core.set_runtime_locale(Locale::ZhCn);
    let (first, second) = capture_two_cited_items(core);
    set_citation_labels(core, &first, "预算", &["财务"]);
    set_citation_labels(core, &second, "预算", &["财务"]);
    seed_user_turns(dir, "session-pref-wiring", 2);
    (first, second)
}

#[test]
fn agent_ask_stores_no_candidate_while_the_setting_is_off() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let _ = prepare_preference_session(&dir, &core);
    let payload = core
        .agent_ask(
            QUESTION,
            Some("session-pref-wiring"),
            AgentMode::Auto,
            8,
            &BTreeSet::new(),
        )
        .expect("agent ask");
    assert_eq!(payload["status"], "answered");
    assert!(
        payload["citations"]
            .as_array()
            .is_some_and(|citations| citations.len() >= 2),
        "the deterministic answer cites both notes: {payload}"
    );
    assert!(candidate_entries(&core).is_empty());
    assert_eq!(
        core.memory_audit(20, Some("session_preference_candidate"))
            .expect("the candidate audit page")["count"],
        0
    );
}

#[test]
fn agent_ask_creates_candidates_without_changing_its_payload() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let _ = prepare_preference_session(&dir, &core);
    let baseline = core
        .agent_ask(
            QUESTION,
            Some("session-pref-wiring"),
            AgentMode::Auto,
            8,
            &BTreeSet::new(),
        )
        .expect("the baseline agent ask");
    assert!(candidate_entries(&core).is_empty());

    core.update_memory_settings(&json!({"session_preference_candidates": true}))
        .expect("enable the candidate derivation");
    let payload = core
        .agent_ask(
            QUESTION,
            Some("session-pref-wiring"),
            AgentMode::Auto,
            8,
            &BTreeSet::new(),
        )
        .expect("the agent ask with the candidate derivation on");
    assert_eq!(
        payload, baseline,
        "the candidate derivation must not change the agent payload"
    );

    let entries = candidate_entries(&core);
    assert!(!entries.is_empty());
    for entry in &entries {
        assert_eq!(entry["status"], "candidate");
        assert_eq!(entry["origin"], "rule");
        assert_eq!(entry["is_derived"], true);
    }
}

#[test]
fn a_failing_proposal_never_changes_the_agent_answer() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let _ = prepare_preference_session(&dir, &core);
    let baseline = core
        .agent_ask(
            QUESTION,
            Some("session-pref-wiring"),
            AgentMode::Auto,
            8,
            &BTreeSet::new(),
        )
        .expect("the baseline agent ask");
    core.update_memory_settings(&json!({"session_preference_candidates": true}))
        .expect("enable the candidate derivation");

    // Inject a write failure into the proposal transaction only.
    let db = storage_db(&dir);
    install_trigger(
        &db,
        "CREATE TRIGGER reject_session_preference BEFORE INSERT ON memory_entries \
         BEGIN SELECT RAISE(ABORT, 'no session preferences'); END;",
    );
    let payload = core
        .agent_ask(
            QUESTION,
            Some("session-pref-wiring"),
            AgentMode::Auto,
            8,
            &BTreeSet::new(),
        )
        .expect("the proposal failure is swallowed");
    assert_eq!(
        payload, baseline,
        "a failing proposal must not change the agent payload"
    );
    assert!(candidate_entries(&core).is_empty());
    install_trigger(&db, "DROP TRIGGER reject_session_preference");
}

#[test]
fn the_streaming_completion_proposes_candidates_from_the_second_turn() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let _ = prepare_preference_session(&dir, &core);
    core.update_memory_settings(&json!({"session_preference_candidates": true}))
        .expect("enable the candidate derivation");

    let first = start_and_wait(
        &core,
        QUESTION,
        Some("session-pref-stream"),
        AgentMode::Deterministic,
    );
    assert_eq!(first["status"], "answered");
    assert!(
        first["citations"]
            .as_array()
            .is_some_and(|citations| citations.len() >= 2),
        "the deterministic answer cites both notes: {first}"
    );
    // Only one persisted user turn so far: nothing may be proposed yet.
    assert!(candidate_entries(&core).is_empty());

    let second = start_and_wait(
        &core,
        QUESTION,
        Some("session-pref-stream"),
        AgentMode::Deterministic,
    );
    assert_eq!(second["status"], "answered");
    let entries = candidate_entries(&core);
    assert!(
        !entries.is_empty(),
        "the completion path proposed candidates"
    );
    assert_eq!(entries.len(), 2, "category 预算 and tag 财务");
    assert_eq!(
        core.memory_audit(20, Some("session_preference_candidate"))
            .expect("the candidate audit page")["count"],
        2
    );
}

#[test]
fn language_settings_and_runtime_locale_drive_core_ask_agent_and_pipeline() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let server = ScriptedChatServer::start();
    save_scripted_provider(&core, &server);

    // 1. Offline / empty-library `ask` reflects `aiOutputLanguage` + `runtime_locale`.
    core.set_runtime_locale(Locale::En);
    core.desktop_apply_language_settings(Some(AiOutputLanguage::FollowUi), || Ok(()))
        .expect("set follow_ui");
    let en_no_answer = core
        .ask("量子纠缠", 8, AnswerMode::Auto, &SearchFilters::none())
        .expect("en no answer");
    assert_eq!(en_no_answer["answer"], inflow_rag::NO_ANSWER_TEXT_EN);

    core.desktop_apply_language_settings(Some(AiOutputLanguage::ZhCn), || Ok(()))
        .expect("set zh-CN");
    let zh_no_answer = core
        .ask(
            "quantum entanglement",
            8,
            AnswerMode::Auto,
            &SearchFilters::none(),
        )
        .expect("zh no answer");
    assert_eq!(zh_no_answer["answer"], inflow_rag::NO_ANSWER_TEXT);

    // 2. Capture a note + a folder and run background pipeline jobs under `En`.
    core.set_runtime_locale(Locale::ZhCn);
    core.desktop_apply_language_settings(Some(AiOutputLanguage::En), || Ok(()))
        .expect("set en");

    let _note = core
        .capture_text(capture_input(
            "项目预算 1000 元，需要在周五前完成确认。",
            "季度预算",
        ))
        .expect("capture note");

    let folder_dir = TempDataDir::new();
    std::fs::write(folder_dir.path().join("README.md"), "# Demo\nNotes").expect("write readme");
    let _folder = core
        .capture_folder(CaptureFolderInput {
            path: folder_dir.path().to_string_lossy().into_owned(),
            title: Some("DemoWorkspace".to_owned()),
            security_level: None,
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            source_app: None,
            metadata: None,
            enqueue_analyze: true,
        })
        .expect("capture folder");

    let _jobs = core.process_jobs(20).expect("process jobs");
    let pipeline_requests = server.requests();
    let class_sys = pipeline_requests
        .iter()
        .filter_map(|req| req["messages"][0]["content"].as_str())
        .find(|sys| sys.contains("inflow semantic classification stage"))
        .expect("classification request");
    assert!(
        class_sys.contains("Write category, tags, rationale, and summary in English."),
        "{class_sys}"
    );
    let narrative_sys = pipeline_requests
        .iter()
        .filter_map(|req| req["messages"][0]["content"].as_str())
        .find(|sys| sys.contains("inflow narrative stage"))
        .expect("narrative request");
    assert!(
        narrative_sys.contains("Write title, purpose, and summary in English."),
        "{narrative_sys}"
    );
    let folder_sys = pipeline_requests
        .iter()
        .filter_map(|req| req["messages"][0]["content"].as_str())
        .find(|sys| sys.contains("inflow folder synthesis stage"))
        .expect("folder synthesis request");
    assert!(
        folder_sys.contains("and recommendedFiles[].reason in English."),
        "{folder_sys}"
    );

    // 3. `IwCore::ask`, `IwCore::agent_ask`, and `desktop_agent_start` reflect language policy.
    server.push(text_reply("Budget is 1000 [1]."));
    let ask_payload = core
        .ask("预算", 8, AnswerMode::Llm, &SearchFilters::none())
        .expect("llm ask");
    assert_eq!(ask_payload["status"], "answered");

    server.push(text_reply("Budget is 1000."));
    let agent_payload = core
        .agent_ask("预算", None, AgentMode::Llm, 8, &BTreeSet::new())
        .expect("agent ask");
    assert_eq!(agent_payload["status"], "answered");

    // Desktop streaming start also localizes its prompt and fallback presentation.
    core.set_runtime_locale(Locale::ZhCn);
    core.desktop_apply_language_settings(Some(AiOutputLanguage::En), || Ok(()))
        .expect("keep en");
    server.push(tool_call_reply(
        "c-search",
        "info_search",
        json!({"query": "预算"}),
    ));
    server.push(text_reply("Budget is 1000."));
    let started = core
        .desktop_agent_start(&AgentStartInput {
            question: "预算".to_owned(),
            session_id: None,
            mode: Some("llm".to_owned()),
            limit: Some(8),
            confirmed_tools: None,
            search_context: None,
        })
        .expect("desktop agent start");
    let (_events, desktop_result) = poll_run(&core, &started.run_id, Duration::from_secs(10));
    assert_eq!(desktop_result["status"], "answered");
    let presentation = desktop_result["presentation"]
        .as_object()
        .expect("fallback presentation should be attached");
    assert_eq!(
        presentation["sections"][0]["title"],
        "Agent recommendations"
    );

    let all_requests = server.requests();
    let rag_sys = all_requests
        .iter()
        .filter_map(|req| req["messages"][0]["content"].as_str())
        .find(|sys| sys.contains("inflow local information butler"))
        .expect("rag system prompt");
    assert!(rag_sys.contains("Always answer in English"), "{rag_sys}");
    let agent_sys = all_requests
        .iter()
        .filter_map(|req| req["messages"][0]["content"].as_str())
        .find(|sys| {
            sys.contains("inflow's local information assistant")
                && !sys.contains("Search-First recommendation")
        })
        .expect("agent_ask system prompt");
    assert!(agent_sys.contains("Always reply in English"), "{agent_sys}");
    let desktop_sys = all_requests
        .iter()
        .filter_map(|req| req["messages"][0]["content"].as_str())
        .find(|sys| sys.contains("Search-First recommendation"))
        .expect("desktop agent system prompt");
    assert!(
        desktop_sys.contains("Always reply in English and write all user-facing ui_present fields"),
        "{desktop_sys}"
    );
}
