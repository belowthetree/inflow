//! Behavioural tests for `AgentService` (auto/llm/deterministic paths).
//!
//! Every test uses a fake [`InfoPort`]/[`MemoryReadPort`] and a scripted
//! [`ChatProvider`] plus a real tool registry and `agent_audit` database under
//! [`inflow_testkit::TempDataDir`]. Nothing opens a socket or a real application
//! data directory.
//!
//! Covered contract points (review-round-14 §2.3 / T3): mode selection
//! (`auto` offline fallback, explicit `llm_unavailable`), the deterministic
//! search→answer plan and its honest `no_answer` path, cancellation before and
//! between steps, tool events and the final text event, request validation,
//! confirmed writes through the registry, memory scope/audit whitelists, audit
//! reads, and provider errors that never leak payloads.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use inflow_agent::{
    AgentAuditStore, AgentEvent, AgentMode, AgentPolicy, AgentService, AgentServiceOptions,
    AuditOutcome, InfoPort, MemoryReadPort, MemoryWritePort, ToolContext, ToolPhase,
};
use inflow_domain::models::JsonMap;
use inflow_domain::{AiOutputLanguage, ErrorCode, IwError, Locale, Result};
use inflow_rag::{
    AnswerMode, ChatProvider, ChatReply, SearchMode, ToolCall, NO_ANSWER_TEXT, NO_ANSWER_TEXT_EN,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};

const ITEM_ID: &str = "123e4567-e89b-42d3-a456-426614174010";
const ITEM_TITLE: &str = "Budget Plan";
const QUESTION: &str = "What is the project budget?";
const ANSWER: &str = "The project budget is 1000 dollars.";

// ----------------------------------------------------------------------
// fakes
// ----------------------------------------------------------------------

struct FakeInfo {
    search_result: Mutex<Result<Value>>,
    ask_result: Mutex<Result<Value>>,
    update_result: Mutex<Result<Value>>,
    search_calls: Mutex<Vec<(String, u32, SearchMode)>>,
    ask_calls: Mutex<Vec<(String, u32, AnswerMode)>>,
    update_calls: Mutex<Vec<(String, u32, JsonMap)>>,
    on_search: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl FakeInfo {
    fn new() -> Self {
        Self {
            search_result: Mutex::new(Ok(search_result(vec![search_hit()]))),
            ask_result: Mutex::new(Ok(ask_result())),
            update_result: Mutex::new(Ok(updated_item())),
            search_calls: Mutex::new(Vec::new()),
            ask_calls: Mutex::new(Vec::new()),
            update_calls: Mutex::new(Vec::new()),
            on_search: Mutex::new(None),
        }
    }

    fn set_search(&self, payload: Value) {
        *self.search_result.lock().expect("search lock") = Ok(payload);
    }

    fn set_search_error(&self, error: IwError) {
        *self.search_result.lock().expect("search lock") = Err(error);
    }

    fn set_on_search(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.on_search.lock().expect("hook lock") = Some(hook);
    }

    fn search_calls(&self) -> Vec<(String, u32, SearchMode)> {
        self.search_calls.lock().expect("search calls").clone()
    }

    fn ask_calls(&self) -> Vec<(String, u32, AnswerMode)> {
        self.ask_calls.lock().expect("ask calls").clone()
    }

    fn update_calls(&self) -> Vec<(String, u32, JsonMap)> {
        self.update_calls.lock().expect("update calls").clone()
    }
}

impl InfoPort for FakeInfo {
    fn search_hybrid(
        &self,
        query: &str,
        limit: u32,
        mode: SearchMode,
        _filters: &inflow_domain::retrieval::SearchFilters,
    ) -> Result<Value> {
        self.search_calls
            .lock()
            .expect("search calls")
            .push((query.to_owned(), limit, mode));
        let hook = self.on_search.lock().expect("hook lock").clone();
        if let Some(hook) = hook {
            hook();
        }
        self.search_result.lock().expect("search lock").clone()
    }

    fn ask(
        &self,
        question: &str,
        limit: u32,
        mode: AnswerMode,
        _filters: &inflow_domain::retrieval::SearchFilters,
    ) -> Result<Value> {
        self.ask_calls
            .lock()
            .expect("ask calls")
            .push((question.to_owned(), limit, mode));
        self.ask_result.lock().expect("ask lock").clone()
    }

    fn get_item(&self, _item_id: &str) -> Result<Value> {
        Ok(item_detail())
    }

    fn job_status(&self, _job_id: &str) -> Result<Value> {
        Ok(json!({"id": "job-1", "status": "succeeded"}))
    }

    fn capture_text(&self, _text: &str, _title: Option<&str>) -> Result<Value> {
        Ok(item_detail())
    }

    fn update_item(&self, item_id: &str, expected_revision: u32, patch: &JsonMap) -> Result<Value> {
        self.update_calls.lock().expect("update calls").push((
            item_id.to_owned(),
            expected_revision,
            patch.clone(),
        ));
        self.update_result.lock().expect("update lock").clone()
    }

    fn list_categories(&self) -> Result<Value> {
        Ok(json!({"categories": []}))
    }

    fn narratives_for_item(&self, item_id: &str) -> Result<Value> {
        Ok(json!({"item_id": item_id, "narratives": []}))
    }

    fn relations_for_item(&self, item_id: &str) -> Result<Value> {
        Ok(json!({"item_id": item_id, "relations": []}))
    }

    fn semantic_entity_search(&self, query: &str, kind: &str, _limit: u32) -> Result<Value> {
        Ok(json!({
            "query": query,
            "kind": kind,
            "provider_id": "local_hashing",
            "model": "hashing-v2",
            "dimensions": 512,
            "total": 0,
            "hits": [],
            "degraded": false,
            "degraded_reason": null,
        }))
    }
}

struct FakeMemory {
    find_result: Mutex<Result<Value>>,
    find_calls: Mutex<Vec<(String, u32, u32)>>,
    read_calls: Mutex<Vec<String>>,
    demands_calls: Mutex<Vec<(Vec<u32>, u32)>>,
}

impl FakeMemory {
    fn new() -> Self {
        Self {
            find_result: Mutex::new(Ok(json!({"count": 1, "entries": [memory_entry()]}))),
            find_calls: Mutex::new(Vec::new()),
            read_calls: Mutex::new(Vec::new()),
            demands_calls: Mutex::new(Vec::new()),
        }
    }

    fn find_calls(&self) -> Vec<(String, u32, u32)> {
        self.find_calls.lock().expect("find calls").clone()
    }

    fn demands_calls(&self) -> Vec<(Vec<u32>, u32)> {
        self.demands_calls.lock().expect("demands calls").clone()
    }
}

impl MemoryReadPort for FakeMemory {
    fn find(&self, query: &str, limit: u32, offset: u32) -> Result<Value> {
        self.find_calls
            .lock()
            .expect("find calls")
            .push((query.to_owned(), limit, offset));
        self.find_result.lock().expect("find result").clone()
    }

    fn read(&self, reference: &str) -> Result<Value> {
        self.read_calls
            .lock()
            .expect("read calls")
            .push(reference.to_owned());
        Ok(json!({"ref": reference, "current": true, "content": "memory"}))
    }

    fn demands(&self, windows: &[u32], limit: u32) -> Result<Value> {
        self.demands_calls
            .lock()
            .expect("demands calls")
            .push((windows.to_vec(), limit));
        Ok(json!({"demands": [], "count": 0, "windows": [7, 30, 90]}))
    }
}

/// Minimal write seam: records the calls and answers with a candidate entry.
struct FakeMemoryWrite {
    upsert_calls: Mutex<Vec<MemoryUpsertCall>>,
    feedback_calls: Mutex<Vec<(String, String, u32)>>,
}

#[derive(Debug, Clone)]
struct MemoryUpsertCall {
    kind: String,
    title: String,
    content: String,
    intent: Option<String>,
}

impl FakeMemoryWrite {
    fn new() -> Self {
        Self {
            upsert_calls: Mutex::new(Vec::new()),
            feedback_calls: Mutex::new(Vec::new()),
        }
    }
}

impl MemoryWritePort for FakeMemoryWrite {
    fn upsert(
        &self,
        kind: &str,
        title: &str,
        content: &str,
        intent: Option<&str>,
    ) -> Result<Value> {
        self.upsert_calls
            .lock()
            .expect("upsert calls")
            .push(MemoryUpsertCall {
                kind: kind.to_owned(),
                title: title.to_owned(),
                content: content.to_owned(),
                intent: intent.map(ToOwned::to_owned),
            });
        Ok(json!({
            "entry_id": "entry-agent",
            "kind": kind,
            "status": "candidate",
            "origin": "agent",
            "revision": 1,
        }))
    }

    fn feedback(&self, entry_id: &str, action: &str, expected_revision: u32) -> Result<Value> {
        self.feedback_calls.lock().expect("feedback calls").push((
            entry_id.to_owned(),
            action.to_owned(),
            expected_revision,
        ));
        Ok(json!({
            "entry_id": entry_id,
            "status": "active",
            "revision": expected_revision + 1,
        }))
    }
}

#[derive(Debug, Clone)]
struct ChatCall {
    messages: Vec<JsonMap>,
    tools: Vec<String>,
}

struct FakeChat {
    provider_id: String,
    replies: Mutex<VecDeque<Result<ChatReply>>>,
    calls: Mutex<Vec<ChatCall>>,
    available: bool,
}

impl FakeChat {
    fn new(replies: Vec<Result<ChatReply>>) -> Self {
        Self {
            provider_id: "fake".to_owned(),
            replies: Mutex::new(replies.into()),
            calls: Mutex::new(Vec::new()),
            available: true,
        }
    }

    fn unavailable() -> Self {
        Self {
            provider_id: "fake-down".to_owned(),
            replies: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
            available: false,
        }
    }

    fn calls(&self) -> Vec<ChatCall> {
        self.calls.lock().expect("chat calls").clone()
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("chat calls").len()
    }
}

impl ChatProvider for FakeChat {
    fn provider_id(&self) -> &str {
        &self.provider_id
    }

    fn model(&self) -> &str {
        "fake-model"
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        self.available
    }

    fn chat(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> Result<ChatReply> {
        let tool_names = tools
            .map(|items| {
                items
                    .iter()
                    .filter_map(|tool| {
                        tool.get("function")
                            .and_then(Value::as_object)
                            .and_then(|function| function.get("name"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.calls.lock().expect("chat calls").push(ChatCall {
            messages: messages.to_vec(),
            tools: tool_names,
        });
        self.replies
            .lock()
            .expect("replies lock")
            .pop_front()
            .unwrap_or_else(|| panic!("the fake chat provider ran out of replies"))
    }
}

struct PortsFixture {
    _dir: TempDataDir,
    store: AgentAuditStore,
    info: Arc<FakeInfo>,
    memory: Arc<FakeMemory>,
}

fn ports_fixture() -> PortsFixture {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
    PortsFixture {
        _dir: dir,
        store: AgentAuditStore::new(db),
        info: Arc::new(FakeInfo::new()),
        memory: Arc::new(FakeMemory::new()),
    }
}

fn service_with(
    ports: &PortsFixture,
    provider: Option<Arc<dyn ChatProvider>>,
    allow_writes: bool,
    with_memory: bool,
) -> AgentService {
    AgentService::new(
        Arc::clone(&ports.info) as Arc<dyn InfoPort>,
        if with_memory {
            Some(Arc::clone(&ports.memory) as Arc<dyn MemoryReadPort>)
        } else {
            None
        },
        None,
        provider,
        ports.store.clone(),
        allow_writes,
    )
    .expect("build service")
}

// ----------------------------------------------------------------------
// payload fixtures
// ----------------------------------------------------------------------

fn search_hit() -> Value {
    json!({
        "item_id": ITEM_ID,
        "document_id": "doc-1",
        "chunk_id": "chunk-1",
        "title": ITEM_TITLE,
        "primary_type": "note",
        "category": "finance",
        "tags": ["budget"],
        "snippet": "Project budget is 1000 dollars.",
        "content": "SECRET CHUNK CONTENT",
        "score": 0.9,
        "source_locator": null,
        "fts_rank": 1,
        "vector_rank": null,
        "vector_similarity": null,
    })
}

fn search_result(hits: Vec<Value>) -> Value {
    json!({
        "query": QUESTION,
        "hits": hits,
        "degraded": false,
        "degraded_reason": null,
    })
}

fn citation() -> Value {
    json!({
        "index": 1,
        "item_id": ITEM_ID,
        "document_id": "doc-1",
        "chunk_id": "chunk-1",
        "title": ITEM_TITLE,
        "source_locator": null,
        "snippet": "Project budget is 1000 dollars.",
    })
}

fn ask_result() -> Value {
    json!({
        "status": "answered",
        "answer": ANSWER,
        "citations": [citation()],
        "grounded": true,
        "mode": "extractive",
        "degraded": false,
        "degraded_reason": null,
    })
}

fn item_detail() -> Value {
    json!({
        "id": ITEM_ID,
        "title": ITEM_TITLE,
        "primary_type": "note",
        "category": "finance",
        "format": "text",
        "tags": ["budget"],
        "summary": null,
        "current_revision": 1,
        "security_level": "normal",
        "cloud_policy": "local_only",
        "created_at": "2026-01-01T00:00:00+00:00",
        "updated_at": "2026-01-01T00:00:00+00:00",
        "deleted_at": null,
        "sources": [],
        "documents": [],
    })
}

fn updated_item() -> Value {
    json!({
        "id": ITEM_ID,
        "title": "Agent Renamed",
        "primary_type": "note",
        "category": "finance",
        "format": "text",
        "tags": ["budget"],
        "summary": null,
        "current_revision": 2,
        "security_level": "normal",
        "cloud_policy": "local_only",
        "created_at": "2026-01-01T00:00:00+00:00",
        "updated_at": "2026-01-01T00:00:00+00:00",
        "deleted_at": null,
    })
}

fn memory_entry() -> Value {
    json!({
        "entry_id": "entry-1",
        "kind": "note",
        "status": "active",
        "title": "Budget memory",
        "ref": "memory:ref:one",
    })
}

fn object(value: Value) -> JsonMap {
    match value {
        Value::Object(mapping) => mapping,
        _other => panic!("expected a JSON object"),
    }
}

fn text_reply(text: &str) -> Result<ChatReply> {
    Ok(ChatReply {
        text: Some(text.to_owned()),
        tool_calls: Vec::new(),
    })
}

fn tool_reply(calls: Vec<ToolCall>) -> Result<ChatReply> {
    Ok(ChatReply {
        text: None,
        tool_calls: calls,
    })
}

fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: object(arguments),
    }
}

fn trace_names(trace: &Value) -> Vec<String> {
    trace
        .as_array()
        .expect("trace array")
        .iter()
        .map(|record| {
            record
                .get("name")
                .and_then(Value::as_str)
                .expect("trace name")
                .to_owned()
        })
        .collect()
}

// ----------------------------------------------------------------------
// memory read seam
// ----------------------------------------------------------------------

#[test]
fn memory_read_port_demands_are_additive_to_find_and_read() {
    // T5.3a adds the demand projection to the read seam; the two frozen
    // methods keep their recorded behaviour.
    let memory = FakeMemory::new();
    let demands = memory.demands(&[], 5).expect("fake demands");
    assert_eq!(demands["count"], 0);
    assert_eq!(demands["demands"], json!([]));
    assert_eq!(memory.demands_calls(), vec![(Vec::new(), 5)]);

    let found = memory.find("", 5, 0).expect("fake find");
    assert_eq!(found["count"], 1);
    assert_eq!(memory.find_calls(), vec![(String::new(), 5, 0)]);

    let read = memory.read("memory:ref:one").expect("fake read");
    assert_eq!(read["content"], "memory");
    assert_eq!(
        memory.demands_calls().len(),
        1,
        "find/read never read demands"
    );
}

// ----------------------------------------------------------------------
// deterministic plan
// ----------------------------------------------------------------------

#[test]
fn deterministic_plan_answers_with_citations_events_and_audit() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, false, true);
    let mut events = Vec::new();
    let mut collect = |event: &AgentEvent| events.push(event.clone());

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-deterministic",
            AgentServiceOptions {
                on_event: Some(&mut collect),
                ..AgentServiceOptions::default()
            },
        )
        .expect("deterministic run");

    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["answer"], ANSWER);
    assert_eq!(payload["steps"], 2);
    assert_eq!(payload["session_id"], "sess-deterministic");
    let citations = payload["citations"].as_array().expect("citations");
    assert_eq!(citations.len(), 1);
    assert_eq!(citations[0]["index"], 1);
    assert_eq!(citations[0]["item_id"], ITEM_ID);
    assert_eq!(citations[0]["title"], ITEM_TITLE);
    assert!(citations[0]["snippet"]
        .as_str()
        .is_some_and(|snippet| !snippet.is_empty()));
    assert_eq!(
        trace_names(&payload["tool_trace"]),
        vec!["info_search", "info_ask"]
    );
    assert_eq!(
        payload["tool_trace"][0]["arguments"],
        json!({"query": QUESTION, "limit": 8, "mode": "hybrid"})
    );
    assert_eq!(
        payload["tool_trace"][1]["arguments"],
        json!({"question": QUESTION, "limit": 8, "mode": "extractive"})
    );
    for record in payload["tool_trace"].as_array().expect("trace") {
        assert_eq!(record["ok"], true);
        assert_eq!(record["risk"], "read");
    }
    serde_json::to_string(&payload).expect("payload is JSON-safe");

    assert_eq!(
        events,
        vec![
            AgentEvent::tool(ToolPhase::Start, "info_search", None),
            AgentEvent::tool(ToolPhase::End, "info_search", Some(true)),
            AgentEvent::tool(ToolPhase::Start, "info_ask", None),
            AgentEvent::tool(ToolPhase::End, "info_ask", Some(true)),
            AgentEvent::text(ANSWER),
        ]
    );

    assert_eq!(
        ports.info.search_calls(),
        vec![(QUESTION.to_owned(), 8, SearchMode::Hybrid)]
    );
    assert_eq!(
        ports.info.ask_calls(),
        vec![(QUESTION.to_owned(), 8, AnswerMode::Extractive)]
    );

    let rows = ports
        .store
        .list(Some("sess-deterministic"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].tool, "info_ask");
    assert_eq!(rows[1].tool, "info_search");
    assert!(rows
        .iter()
        .all(|row| row.outcome == AuditOutcome::Ok && !row.confirmed));
}

#[test]
fn deterministic_plan_is_offline_when_no_provider_is_configured() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, false, true);

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-auto-offline",
            AgentServiceOptions {
                mode: AgentMode::Auto,
                ..AgentServiceOptions::default()
            },
        )
        .expect("auto offline run");

    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["answer"], ANSWER);
}

#[test]
fn auto_falls_back_to_deterministic_when_the_provider_is_unavailable() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::unavailable());
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    let payload = service
        .run(QUESTION, "sess-auto-down")
        .expect("auto fallback run");

    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["answer"], ANSWER);
    assert_eq!(provider.call_count(), 0);
    assert_eq!(ports.info.search_calls().len(), 1);
}

#[test]
fn deterministic_plan_never_calls_an_available_provider() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![text_reply("should not be used")]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-forced-deterministic",
            AgentServiceOptions {
                mode: AgentMode::Deterministic,
                ..AgentServiceOptions::default()
            },
        )
        .expect("forced deterministic run");

    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "answered");
    assert_eq!(provider.call_count(), 0);
}

#[test]
fn deterministic_plan_returns_no_answer_on_an_empty_library() {
    let ports = ports_fixture();
    ports.info.set_search(search_result(Vec::new()));
    let service = service_with(&ports, None, false, true);
    let mut events = Vec::new();
    let mut collect = |event: &AgentEvent| events.push(event.clone());

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-empty",
            AgentServiceOptions {
                on_event: Some(&mut collect),
                ..AgentServiceOptions::default()
            },
        )
        .expect("no-answer run");

    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "no_answer");
    assert_eq!(payload["answer"], NO_ANSWER_TEXT_EN);
    assert_eq!(payload["citations"], json!([]));
    assert_eq!(payload["steps"], 2);
    assert_eq!(trace_names(&payload["tool_trace"]), vec!["info_search"]);
    assert!(ports.info.ask_calls().is_empty());
    assert_eq!(
        events,
        vec![
            AgentEvent::tool(ToolPhase::Start, "info_search", None),
            AgentEvent::tool(ToolPhase::End, "info_search", Some(true)),
            AgentEvent::text(NO_ANSWER_TEXT_EN),
        ]
    );

    let rows = ports
        .store
        .list(Some("sess-empty"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tool, "info_search");
    assert_eq!(rows[0].outcome, AuditOutcome::Ok);
}

#[test]
fn deterministic_plan_honours_the_limit() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, false, true);

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-limit",
            AgentServiceOptions {
                limit: 1,
                ..AgentServiceOptions::default()
            },
        )
        .expect("limited run");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["tool_trace"][0]["arguments"]["limit"], 1);
    assert_eq!(payload["tool_trace"][1]["arguments"]["limit"], 1);
    assert_eq!(
        ports.info.search_calls(),
        vec![(QUESTION.to_owned(), 1, SearchMode::Hybrid)]
    );
    assert_eq!(
        ports.info.ask_calls(),
        vec![(QUESTION.to_owned(), 1, AnswerMode::Extractive)]
    );
}

#[test]
fn deterministic_plan_cancels_between_steps() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, false, true);
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    ports
        .info
        .set_on_search(Arc::new(move || flag.store(true, Ordering::SeqCst)));
    let cancel_flag = Arc::clone(&cancelled);
    let cancel = move || cancel_flag.load(Ordering::SeqCst);
    let mut events = Vec::new();
    let mut collect = |event: &AgentEvent| events.push(event.clone());

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-cancel-after-search",
            AgentServiceOptions {
                cancel: Some(&cancel),
                on_event: Some(&mut collect),
                ..AgentServiceOptions::default()
            },
        )
        .expect("cancelled run");

    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "cancelled");
    assert_eq!(payload["answer"], Value::Null);
    assert_eq!(payload["citations"], json!([]));
    assert_eq!(payload["steps"], 1);
    assert_eq!(trace_names(&payload["tool_trace"]), vec!["info_search"]);
    assert!(
        ports.info.ask_calls().is_empty(),
        "the cancelled plan must not ask the library"
    );
    assert_eq!(
        events,
        vec![
            AgentEvent::tool(ToolPhase::Start, "info_search", None),
            AgentEvent::tool(ToolPhase::End, "info_search", Some(true)),
        ]
    );
}

#[test]
fn deterministic_plan_cancels_before_any_tool_runs() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, false, true);
    let cancel = || true;

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-cancelled-start",
            AgentServiceOptions {
                cancel: Some(&cancel),
                ..AgentServiceOptions::default()
            },
        )
        .expect("pre-cancelled run");

    assert_eq!(payload["status"], "cancelled");
    assert_eq!(payload["answer"], Value::Null);
    assert_eq!(payload["steps"], 0);
    assert_eq!(payload["tool_trace"], json!([]));
    assert!(ports.info.search_calls().is_empty());
    assert!(ports.store.list(None, 10).expect("audit rows").is_empty());
}

#[test]
fn deterministic_tool_errors_are_propagated_not_swallowed() {
    let ports = ports_fixture();
    ports.info.set_search_error(IwError::new(
        ErrorCode::StorageError,
        "failed to read the library",
    ));
    let service = service_with(&ports, None, false, true);

    let error = service
        .run(QUESTION, "sess-error")
        .expect_err("a failed search is an error");
    assert_eq!(error.code(), ErrorCode::StorageError);
    assert!(ports.info.ask_calls().is_empty());
    let rows = ports.store.list(Some("sess-error"), 10).expect("audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, AuditOutcome::Error);
    assert_eq!(rows[0].error_code.as_deref(), Some("storage_error"));
}

// ----------------------------------------------------------------------
// provider selection and LLM path
// ----------------------------------------------------------------------

#[test]
fn explicit_llm_without_a_provider_is_llm_unavailable() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, false, true);

    let error = service
        .run_with_options(
            QUESTION,
            "sess-llm-missing",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                ..AgentServiceOptions::default()
            },
        )
        .expect_err("llm without a provider");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(
        error.details().get("provider").and_then(Value::as_str),
        Some("none")
    );
    assert!(ports.info.search_calls().is_empty());
    assert!(ports.store.list(None, 10).expect("audit rows").is_empty());
}

#[test]
fn explicit_llm_with_an_unavailable_provider_is_llm_unavailable() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::unavailable());
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    let error = service
        .run_with_options(
            QUESTION,
            "sess-llm-down",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                ..AgentServiceOptions::default()
            },
        )
        .expect_err("llm with an unavailable provider");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(
        error.details().get("provider").and_then(Value::as_str),
        Some("fake-down")
    );
    assert_eq!(provider.call_count(), 0);
}

#[test]
fn auto_uses_the_llm_when_the_provider_is_available() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![text_reply("Direct answer")]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    let payload = service.run(QUESTION, "sess-auto-up").expect("auto llm run");

    assert_eq!(payload["mode"], "llm");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["answer"], "Direct answer");
    assert_eq!(payload["steps"], 1);
    assert_eq!(payload["tool_trace"], json!([]));
    assert_eq!(
        payload["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|message| message["role"].as_str().expect("role").to_owned())
            .collect::<Vec<_>>(),
        vec!["system", "user", "assistant"]
    );
    assert!(ports.info.search_calls().is_empty());

    let calls = provider.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].messages[1]["content"], QUESTION,
        "the question reaches the model trimmed"
    );
    assert!(calls[0].tools.contains(&"info_search".to_owned()));
    assert!(calls[0].tools.contains(&"memory_find".to_owned()));
}

#[test]
fn llm_mode_reports_provider_failure_without_leaking_the_payload() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![Err(IwError::new(
        ErrorCode::LlmProviderError,
        "provider exploded at C:\\Users\\secret\\provider.rs",
    ))]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-llm-fail",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                ..AgentServiceOptions::default()
            },
        )
        .expect("a provider error is a status");

    assert_eq!(payload["mode"], "llm");
    assert_eq!(payload["status"], "llm_unavailable");
    assert_eq!(payload["answer"], Value::Null);
    let rendered = serde_json::to_string(&payload).expect("json");
    assert!(!rendered.contains("exploded"));
    assert!(!rendered.contains("secret"));
    assert!(!rendered.contains("provider.rs"));
}

#[test]
fn llm_tool_loop_routes_through_the_registry_and_audits() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![
        tool_reply(vec![call(
            "call-1",
            "info_search",
            json!({"query": "project budget"}),
        )]),
        text_reply(&format!("The budget is 1000 dollars in {ITEM_ID}.")),
    ]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-llm",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                limit: 5,
                ..AgentServiceOptions::default()
            },
        )
        .expect("llm tool run");

    assert_eq!(payload["mode"], "llm");
    assert_eq!(payload["status"], "answered");
    assert_eq!(
        payload["answer"],
        format!("The budget is 1000 dollars in {ITEM_ID}.")
    );
    assert_eq!(payload["steps"], 2);
    let trace = payload["tool_trace"].as_array().expect("trace");
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0]["name"], "info_search");
    assert_eq!(trace[0]["ok"], true);
    assert_eq!(trace[0]["error_code"], Value::Null);
    assert_eq!(trace[0]["arguments"], json!({"query": "project budget"}));
    assert_eq!(trace[0]["risk"], "read");
    assert_eq!(
        ports.info.search_calls(),
        vec![("project budget".to_owned(), 10, SearchMode::Hybrid)],
        "the model chooses its own tool arguments"
    );

    let rows = ports.store.list(Some("sess-llm"), 10).expect("audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tool, "info_search");
    assert_eq!(rows[0].outcome, AuditOutcome::Ok);

    let first_call = &provider.calls()[0];
    assert_eq!(first_call.messages[0]["role"], "system");
    assert!(first_call.tools.contains(&"info_search".to_owned()));
}

#[test]
fn llm_write_tool_denied_without_confirmation_is_not_executed() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![
        tool_reply(vec![call(
            "call-1",
            "info_update",
            json!({
                "item_id": ITEM_ID,
                "expected_revision": 1,
                "patch": {"title": "Denied Rename"},
            }),
        )]),
        text_reply("I cannot rename that without confirmation."),
    ]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        true,
        true,
    );

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-llm-unconfirmed",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                ..AgentServiceOptions::default()
            },
        )
        .expect("denied write run");

    assert_eq!(payload["status"], "answered");
    let record = &payload["tool_trace"][0];
    assert_eq!(record["name"], "info_update");
    assert_eq!(record["ok"], false);
    assert_eq!(record["error_code"], "confirmation_required");
    assert_eq!(record["confirmed"], false);
    assert_eq!(record["risk"], "high_write");
    assert!(ports.info.update_calls().is_empty());
    let rows = ports
        .store
        .list(Some("sess-llm-unconfirmed"), 10)
        .expect("audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, AuditOutcome::NeedsConfirmation);
    assert_eq!(rows[0].error_code.as_deref(), Some("confirmation_required"));
    assert!(!rows[0].confirmed);
}

#[test]
fn llm_confirmed_write_tool_runs_and_audits_the_confirmation() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![
        tool_reply(vec![call(
            "call-1",
            "info_update",
            json!({
                "item_id": ITEM_ID,
                "expected_revision": 1,
                "patch": {"title": "Agent Renamed"},
            }),
        )]),
        text_reply("Renamed."),
    ]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        true,
        true,
    );
    let confirmed = BTreeSet::from(["info_update".to_owned()]);

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-llm-write",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                confirmed_tools: confirmed,
                ..AgentServiceOptions::default()
            },
        )
        .expect("confirmed write run");

    assert_eq!(payload["status"], "answered");
    let record = &payload["tool_trace"][0];
    assert_eq!(record["ok"], true);
    assert_eq!(record["confirmed"], true);
    assert_eq!(record["risk"], "high_write");
    let calls = ports.info.update_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, ITEM_ID);
    assert_eq!(calls[0].1, 1);
    assert_eq!(
        Value::Object(calls[0].2.clone()),
        json!({"title": "Agent Renamed"})
    );
    let rows = ports.store.list(Some("sess-llm-write"), 10).expect("audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, AuditOutcome::Ok);
    assert!(rows[0].confirmed);
}

#[test]
fn llm_memory_tools_use_the_memory_scope_and_audit_whitelist() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![
        tool_reply(vec![call(
            "call-1",
            "memory_find",
            json!({"query": "private keyword", "limit": 5, "offset": 0}),
        )]),
        text_reply("I found one memory."),
    ]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-llm-memory",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                ..AgentServiceOptions::default()
            },
        )
        .expect("memory tool run");

    assert_eq!(payload["status"], "answered");
    let record = &payload["tool_trace"][0];
    assert_eq!(record["name"], "memory_find");
    assert_eq!(record["ok"], true);
    assert_eq!(record["risk"], "read");
    assert_eq!(
        ports.memory.find_calls(),
        vec![("private keyword".to_owned(), 5, 0)]
    );
    let rows = ports
        .store
        .list(Some("sess-llm-memory"), 10)
        .expect("audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tool, "memory_find");
    assert_eq!(rows[0].arguments, object(json!({"limit": 5, "offset": 0})));
    let rendered = serde_json::to_string(&rows[0].to_json()).expect("audit json");
    assert!(!rendered.contains("private keyword"));
}

// ----------------------------------------------------------------------
// conversation history
// ----------------------------------------------------------------------

fn history_message(role: &str, content: &str) -> JsonMap {
    let mut message = JsonMap::new();
    message.insert("role".to_owned(), Value::String(role.to_owned()));
    message.insert("content".to_owned(), Value::String(content.to_owned()));
    message
}

#[test]
fn history_is_forwarded_to_the_llm_path() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![text_reply("Follow-up answer")]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );
    let history = vec![
        history_message("user", "What did I note about the budget?"),
        history_message("assistant", "You noted a 1000 dollar budget."),
    ];

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-history",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                history,
                ..AgentServiceOptions::default()
            },
        )
        .expect("llm run with history");

    assert_eq!(payload["mode"], "llm");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["answer"], "Follow-up answer");
    let messages = payload["messages"].as_array().expect("messages");
    assert_eq!(
        messages
            .iter()
            .map(|message| message["role"].as_str().expect("role").to_owned())
            .collect::<Vec<_>>(),
        vec!["system", "user", "assistant", "user", "assistant"]
    );
    assert_eq!(messages[1]["content"], "What did I note about the budget?");
    assert_eq!(messages[2]["content"], "You noted a 1000 dollar budget.");
    assert_eq!(messages[3]["content"], QUESTION);
    assert_eq!(payload["tool_trace"], json!([]));
    assert!(
        ports.info.search_calls().is_empty(),
        "history never enters retrieval"
    );
    assert!(
        ports
            .store
            .list(Some("sess-history"), 10)
            .expect("audit rows")
            .is_empty(),
        "history is never written to the audit trail"
    );

    let calls = provider.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]
            .messages
            .iter()
            .map(|message| message["role"].as_str().expect("role").to_owned())
            .collect::<Vec<_>>(),
        vec!["system", "user", "assistant", "user"]
    );
    assert_eq!(
        calls[0].messages[1]["content"],
        "What did I note about the budget?"
    );
    assert_eq!(
        calls[0].messages[2]["content"],
        "You noted a 1000 dollar budget."
    );
    assert_eq!(calls[0].messages[3]["content"], QUESTION);
}

#[test]
fn an_empty_history_leaves_the_llm_message_sequence_unchanged() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![text_reply("Direct answer")]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    service.run(QUESTION, "sess-no-history").expect("llm run");

    let calls = provider.calls();
    assert_eq!(calls[0].messages.len(), 2);
    assert_eq!(calls[0].messages[0]["role"], "system");
    assert_eq!(calls[0].messages[1]["content"], QUESTION);
}

#[test]
fn the_deterministic_path_ignores_history() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![text_reply("never used")]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );
    let history = vec![
        history_message("user", "earlier question"),
        history_message("assistant", "earlier answer"),
    ];

    let payload = service
        .run_with_options(
            QUESTION,
            "sess-deterministic-history",
            AgentServiceOptions {
                mode: AgentMode::Deterministic,
                history,
                ..AgentServiceOptions::default()
            },
        )
        .expect("deterministic run");

    assert_eq!(payload["mode"], "deterministic");
    assert_eq!(payload["status"], "answered");
    assert_eq!(payload["steps"], 2);
    assert!(payload.get("messages").is_none());
    let rendered = serde_json::to_string(&payload).expect("json");
    assert!(!rendered.contains("earlier question"));
    assert_eq!(provider.call_count(), 0);
    assert_eq!(
        ports.info.search_calls(),
        vec![(QUESTION.to_owned(), 8, SearchMode::Hybrid)],
        "the offline plan only receives the current question"
    );
}

#[test]
fn requests_are_validated_before_any_provider_or_port_call() {
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![text_reply("never used")]));
    let service = service_with(
        &ports,
        Some(Arc::clone(&provider) as Arc<dyn ChatProvider>),
        false,
        true,
    );

    for (question, session, limit, field) in [
        ("   ", "sess", 8, "question"),
        (QUESTION, "  ", 8, "session_id"),
        (QUESTION, "sess", 0, "limit"),
        (QUESTION, "sess", 21, "limit"),
    ] {
        let error = service
            .run_with_options(
                question,
                session,
                AgentServiceOptions {
                    limit,
                    ..AgentServiceOptions::default()
                },
            )
            .expect_err("invalid request");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(
            error.details().get("field").and_then(Value::as_str),
            Some(field)
        );
    }

    let error = service
        .run_with_options(
            QUESTION,
            "sess",
            AgentServiceOptions {
                confirmed_tools: BTreeSet::from(["   ".to_owned()]),
                ..AgentServiceOptions::default()
            },
        )
        .expect_err("invalid confirmed tools");
    assert_eq!(
        error.details().get("field").and_then(Value::as_str),
        Some("confirmed_tools")
    );

    assert_eq!(provider.call_count(), 0);
    assert!(ports.info.search_calls().is_empty());
    assert!(ports.store.list(None, 10).expect("audit rows").is_empty());
}

// ----------------------------------------------------------------------
// audit reads and construction
// ----------------------------------------------------------------------

#[test]
fn audit_reads_follow_python_defaults_and_limits() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, false, true);
    service
        .run(QUESTION, "sess-audit")
        .expect("deterministic run");

    let rows = service.audit(Some("sess-audit")).expect("audit");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].tool, "info_ask");
    assert_eq!(rows[1].tool, "info_search");
    let limited = service
        .audit_with_limit(Some("sess-audit"), 1)
        .expect("limited audit");
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].tool, "info_ask");
    assert_eq!(service.audit(None).expect("all audit").len(), 2);
    assert!(service
        .audit(Some("unknown-session"))
        .expect("unknown session")
        .is_empty());
    let error = service
        .audit_with_limit(Some("sess-audit"), 0)
        .expect_err("zero limit");
    assert_eq!(error.code(), ErrorCode::ValidationError);
}

#[test]
fn construction_has_no_side_effects_and_exposes_the_registry() {
    let ports = ports_fixture();
    let service = service_with(&ports, None, true, true);

    assert!(ports.store.list(None, 10).expect("audit rows").is_empty());
    assert_eq!(
        service.registry().names(),
        vec![
            "info_search",
            "info_get",
            "info_ask",
            "info_job_status",
            "info_categories",
            "info_narratives_for_item",
            "info_relations_for_item",
            "info_entity_search",
            "info_folder_entries",
            "info_view_image",
            "memory_find",
            "memory_read",
            "info_capture",
            "info_update",
        ]
    );
    let policy = service.policy();
    assert!(policy.allow_writes);
    assert!(policy.allowed_scopes.contains("info:read"));
    assert!(policy.allowed_scopes.contains("info:write"));
    assert!(policy.allowed_scopes.contains("memory:read"));

    let read_only = service_with(&ports, None, false, false);
    assert_eq!(
        read_only.registry().names(),
        vec![
            "info_search",
            "info_get",
            "info_ask",
            "info_job_status",
            "info_categories",
            "info_narratives_for_item",
            "info_relations_for_item",
            "info_entity_search",
            "info_folder_entries",
            "info_view_image",
        ]
    );
    assert!(!read_only.policy().allow_writes);
    assert!(!read_only.policy().allowed_scopes.contains("memory:read"));
    assert!(read_only.registry().get("memory_find").is_none());
}

#[test]
fn a_memory_write_port_registers_the_confirmed_write_tools_and_scope() {
    let ports = ports_fixture();
    let write = Arc::new(FakeMemoryWrite::new());
    let service = AgentService::new(
        Arc::clone(&ports.info) as Arc<dyn InfoPort>,
        Some(Arc::clone(&ports.memory) as Arc<dyn MemoryReadPort>),
        Some(Arc::clone(&write) as Arc<dyn MemoryWritePort>),
        None,
        ports.store.clone(),
        true,
    )
    .expect("build service with the memory write port");

    assert_eq!(
        service.registry().names(),
        vec![
            "info_search",
            "info_get",
            "info_ask",
            "info_job_status",
            "info_categories",
            "info_narratives_for_item",
            "info_relations_for_item",
            "info_entity_search",
            "info_folder_entries",
            "info_view_image",
            "memory_find",
            "memory_read",
            "info_capture",
            "info_update",
            "memory_upsert",
            "memory_feedback",
        ]
    );
    let policy = service.policy();
    assert!(policy.allowed_scopes.contains("memory:read"));
    assert!(policy.allowed_scopes.contains("memory:write"));
    // Registration is not permission: both tools still demand confirmation.
    for name in ["memory_upsert", "memory_feedback"] {
        let spec = service.registry().get(name).expect("write spec");
        assert!(spec.require_confirmation, "{name}");
        assert_eq!(
            spec.scopes,
            BTreeSet::from(["memory:write".to_owned()]),
            "{name}"
        );
    }

    // A confirmed call through this service reaches the port with the exact
    // arguments and never rewrites them.
    let policy = AgentPolicy {
        allowed_scopes: ["info:read", "memory:read", "memory:write"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect(),
        allow_writes: true,
        ..AgentPolicy::default()
    };
    let confirmed = ToolContext {
        session_id: "memory-write-agent".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::from(["memory_upsert".to_owned()]),
        provider_is_remote: true,
        vision_enabled: true,
    };
    let outcome = service.registry().invoke(
        "memory_upsert",
        &object(json!({"kind": "note", "title": "标题", "content": "正文"})),
        &confirmed,
        &policy,
        None,
    );
    assert!(outcome.ok, "{:?}", outcome.error);
    let calls = write.upsert_calls.lock().expect("upsert calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].kind, "note");
    assert_eq!(calls[0].title, "标题");
    assert_eq!(calls[0].content, "正文");
    assert_eq!(calls[0].intent, None);

    // Without the port the tools are not visible to the model at all.
    let read_only = service_with(&ports, None, false, false);
    assert!(read_only.registry().get("memory_upsert").is_none());
    assert!(!read_only.policy().allowed_scopes.contains("memory:write"));
}

#[test]
fn ai_output_language_controls_deterministic_no_answer_and_llm_prompt_and_nudge() {
    // 1. Deterministic no-answer follows explicit/ui/content language rules.
    let ports = ports_fixture();
    ports.info.set_search(search_result(Vec::new()));
    let service = service_with(&ports, None, false, true);

    let zh_forced = service
        .run_with_options(
            "What is the budget?",
            "sess-lang-zh",
            AgentServiceOptions {
                mode: AgentMode::Deterministic,
                ai_output_language: AiOutputLanguage::ZhCn,
                ui_locale: Locale::En,
                ..AgentServiceOptions::default()
            },
        )
        .expect("zh forced run");
    assert_eq!(zh_forced["answer"], NO_ANSWER_TEXT);

    let en_forced = service
        .run_with_options(
            "项目预算是多少？",
            "sess-lang-en",
            AgentServiceOptions {
                mode: AgentMode::Deterministic,
                ai_output_language: AiOutputLanguage::En,
                ui_locale: Locale::ZhCn,
                ..AgentServiceOptions::default()
            },
        )
        .expect("en forced run");
    assert_eq!(en_forced["answer"], NO_ANSWER_TEXT_EN);

    let follow_ui_zh = service
        .run_with_options(
            "What is the budget?",
            "sess-lang-ui-zh",
            AgentServiceOptions {
                mode: AgentMode::Deterministic,
                ai_output_language: AiOutputLanguage::FollowUi,
                ui_locale: Locale::ZhCn,
                ..AgentServiceOptions::default()
            },
        )
        .expect("follow_ui zh run");
    assert_eq!(follow_ui_zh["answer"], NO_ANSWER_TEXT);

    let follow_content_zh = service
        .run_with_options(
            "项目预算是多少？",
            "sess-lang-content-zh",
            AgentServiceOptions {
                mode: AgentMode::Deterministic,
                ai_output_language: AiOutputLanguage::FollowContent,
                ui_locale: Locale::En,
                ..AgentServiceOptions::default()
            },
        )
        .expect("follow_content zh run");
    assert_eq!(follow_content_zh["answer"], NO_ANSWER_TEXT);

    // 2. LLM prompt follows the configured language.
    let ports = ports_fixture();
    let provider = Arc::new(FakeChat::new(vec![
        Ok(ChatReply {
            text: None,
            tool_calls: vec![ToolCall {
                id: "c1".to_owned(),
                name: "info_search".to_owned(),
                arguments: serde_json::Map::from_iter([("query".to_owned(), json!("budget"))]),
            }],
        }),
        Ok(ChatReply {
            text: Some("Final answer".to_owned()),
            tool_calls: Vec::new(),
        }),
    ]));
    let llm_service = service_with(&ports, Some(provider.clone()), false, true);
    let payload = llm_service
        .run_with_options(
            "项目预算是多少？",
            "sess-llm-en",
            AgentServiceOptions {
                mode: AgentMode::Llm,
                ai_output_language: AiOutputLanguage::En,
                ui_locale: Locale::ZhCn,
                ..AgentServiceOptions::default()
            },
        )
        .expect("llm en run");
    assert_eq!(payload["status"], "answered");
    let calls = provider.calls();
    assert_eq!(calls.len(), 2);
    let system_prompt = calls[0].messages[0]["content"].as_str().expect("system");
    assert!(
        system_prompt.contains("Always reply in English"),
        "{system_prompt}"
    );
}
