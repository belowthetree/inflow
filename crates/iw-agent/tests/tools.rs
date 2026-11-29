//! Behavioural tests for the real information tools bound to `InfoPort`.
//!
//! Every test uses real [`ToolRegistry`]/`AgentAuditStore` values and a fake
//! [`InfoPort`]/[`MemoryReadPort`] that records the port calls it receives. No
//! database of the application is opened: only a throw-away `agent_audit`
//! database under [`iw_testkit::TempDataDir`] where auditing is asserted.
//!
//! Covered contract points (review-round-14 §2.2 / T3): registration order and
//! scopes, Python-compatible JSON schemas, search/ask/get/job compaction,
//! write registration and policy gating, confirmation and optimistic
//! `expected_revision`, memory opt-in/scope/audit whitelists, and domain errors
//! preserved without leaking secrets.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use iw_agent::{
    build_info_tools, AgentAuditStore, AgentPolicy, AuditOutcome, InfoPort, MemoryReadPort, Risk,
    ToolContext, ToolRegistry,
};
use iw_domain::enums::ItemType;
use iw_domain::models::JsonMap;
use iw_domain::retrieval::SearchFilters;
use iw_domain::{ErrorCode, IwError, Result};
use iw_rag::{AnswerMode, SearchMode};
use iw_storage::db::Db;
use iw_testkit::TempDataDir;
use serde_json::{json, Value};

const ITEM_ID: &str = "123e4567-e89b-42d3-a456-426614174001";
const NEW_ITEM_ID: &str = "123e4567-e89b-42d3-a456-426614174002";
const ITEM_TITLE: &str = "Budget Plan";

const HIT_KEYS: [&str; 13] = [
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "primary_type",
    "category",
    "tags",
    "snippet",
    "score",
    "source_locator",
    "fts_rank",
    "vector_rank",
    "vector_similarity",
];
const CITATION_KEYS: [&str; 7] = [
    "index",
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "source_locator",
    "snippet",
];
const ITEM_KEYS: [&str; 13] = [
    "id",
    "title",
    "primary_type",
    "category",
    "format",
    "tags",
    "summary",
    "current_revision",
    "security_level",
    "cloud_policy",
    "created_at",
    "updated_at",
    "deleted_at",
];
const MEMORY_ENTRY_KEYS: [&str; 15] = [
    "entry_id",
    "kind",
    "status",
    "origin",
    "is_derived",
    "title",
    "intent",
    "pinned",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "revision",
    "last_activity_at",
    "updated_at",
    "ref",
];

// ----------------------------------------------------------------------
// fakes and fixtures
// ----------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SearchCall {
    query: String,
    limit: u32,
    mode: SearchMode,
    filters: SearchFilters,
}

#[derive(Debug, Clone)]
struct AskCall {
    question: String,
    limit: u32,
    mode: AnswerMode,
    filters: SearchFilters,
}

struct FakeInfo {
    search_result: Mutex<Result<Value>>,
    ask_result: Mutex<Result<Value>>,
    get_result: Mutex<Result<Value>>,
    job_result: Mutex<Result<Value>>,
    capture_result: Mutex<Result<Value>>,
    update_result: Mutex<Result<Value>>,
    search_calls: Mutex<Vec<SearchCall>>,
    ask_calls: Mutex<Vec<AskCall>>,
    get_calls: Mutex<Vec<String>>,
    job_calls: Mutex<Vec<String>>,
    capture_calls: Mutex<Vec<(String, Option<String>)>>,
    update_calls: Mutex<Vec<(String, u32, JsonMap)>>,
}

impl FakeInfo {
    fn new() -> Self {
        Self {
            search_result: Mutex::new(Ok(json!({
                "query": "",
                "hits": [],
                "degraded": false,
                "degraded_reason": null,
            }))),
            ask_result: Mutex::new(Ok(json!({
                "status": "no_answer",
                "answer": "信息库中没有找到足够证据回答这个问题。",
                "citations": [],
                "grounded": false,
                "mode": "extractive",
                "degraded": false,
                "degraded_reason": null,
            }))),
            get_result: Mutex::new(Ok(item_detail())),
            job_result: Mutex::new(Ok(json!({
                "id": "job-1",
                "type": "parse_document",
                "status": "succeeded",
                "progress": 100,
                "attempts": 1,
                "error_code": null,
                "error_message": null,
                "item_id": ITEM_ID,
                "updated_at": "2026-01-01T00:00:00+00:00",
            }))),
            capture_result: Mutex::new(Ok(json!({
                "id": NEW_ITEM_ID,
                "title": "Groceries",
                "primary_type": "note",
                "category": null,
                "format": "text",
                "tags": [],
                "summary": null,
                "current_revision": 1,
                "security_level": "normal",
                "cloud_policy": "local_only",
                "created_at": "2026-01-01T00:00:00+00:00",
                "updated_at": "2026-01-01T00:00:00+00:00",
                "deleted_at": null,
            }))),
            update_result: Mutex::new(Ok(json!({
                "id": ITEM_ID,
                "title": "Updated Budget",
                "primary_type": "note",
                "category": "finance",
                "format": "text",
                "tags": ["finance"],
                "summary": null,
                "current_revision": 2,
                "security_level": "normal",
                "cloud_policy": "local_only",
                "created_at": "2026-01-01T00:00:00+00:00",
                "updated_at": "2026-01-01T00:00:00+00:00",
                "deleted_at": null,
            }))),
            search_calls: Mutex::new(Vec::new()),
            ask_calls: Mutex::new(Vec::new()),
            get_calls: Mutex::new(Vec::new()),
            job_calls: Mutex::new(Vec::new()),
            capture_calls: Mutex::new(Vec::new()),
            update_calls: Mutex::new(Vec::new()),
        }
    }

    fn set_search(&self, payload: Value) {
        *self.search_result.lock().expect("search result lock") = Ok(payload);
    }

    fn set_search_error(&self, error: IwError) {
        *self.search_result.lock().expect("search result lock") = Err(error);
    }

    fn set_ask(&self, payload: Value) {
        *self.ask_result.lock().expect("ask result lock") = Ok(payload);
    }

    fn set_get_error(&self, error: IwError) {
        *self.get_result.lock().expect("get result lock") = Err(error);
    }

    fn set_job_error(&self, error: IwError) {
        *self.job_result.lock().expect("job result lock") = Err(error);
    }

    fn set_update_error(&self, error: IwError) {
        *self.update_result.lock().expect("update result lock") = Err(error);
    }

    fn search_calls(&self) -> Vec<SearchCall> {
        self.search_calls.lock().expect("search calls lock").clone()
    }

    fn ask_calls(&self) -> Vec<AskCall> {
        self.ask_calls.lock().expect("ask calls lock").clone()
    }

    fn get_calls(&self) -> Vec<String> {
        self.get_calls.lock().expect("get calls lock").clone()
    }

    fn job_calls(&self) -> Vec<String> {
        self.job_calls.lock().expect("job calls lock").clone()
    }

    fn capture_calls(&self) -> Vec<(String, Option<String>)> {
        self.capture_calls
            .lock()
            .expect("capture calls lock")
            .clone()
    }

    fn update_calls(&self) -> Vec<(String, u32, JsonMap)> {
        self.update_calls.lock().expect("update calls lock").clone()
    }
}

impl InfoPort for FakeInfo {
    fn search_hybrid(
        &self,
        query: &str,
        limit: u32,
        mode: SearchMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        self.search_calls
            .lock()
            .expect("search calls lock")
            .push(SearchCall {
                query: query.to_owned(),
                limit,
                mode,
                filters: filters.clone(),
            });
        self.search_result
            .lock()
            .expect("search result lock")
            .clone()
    }

    fn ask(
        &self,
        question: &str,
        limit: u32,
        mode: AnswerMode,
        filters: &SearchFilters,
    ) -> Result<Value> {
        self.ask_calls
            .lock()
            .expect("ask calls lock")
            .push(AskCall {
                question: question.to_owned(),
                limit,
                mode,
                filters: filters.clone(),
            });
        self.ask_result.lock().expect("ask result lock").clone()
    }

    fn get_item(&self, item_id: &str) -> Result<Value> {
        self.get_calls
            .lock()
            .expect("get calls lock")
            .push(item_id.to_owned());
        self.get_result.lock().expect("get result lock").clone()
    }

    fn job_status(&self, job_id: &str) -> Result<Value> {
        self.job_calls
            .lock()
            .expect("job calls lock")
            .push(job_id.to_owned());
        self.job_result.lock().expect("job result lock").clone()
    }

    fn capture_text(&self, text: &str, title: Option<&str>) -> Result<Value> {
        self.capture_calls
            .lock()
            .expect("capture calls lock")
            .push((text.to_owned(), title.map(ToOwned::to_owned)));
        self.capture_result
            .lock()
            .expect("capture result lock")
            .clone()
    }

    fn update_item(&self, item_id: &str, expected_revision: u32, patch: &JsonMap) -> Result<Value> {
        self.update_calls.lock().expect("update calls lock").push((
            item_id.to_owned(),
            expected_revision,
            patch.clone(),
        ));
        self.update_result
            .lock()
            .expect("update result lock")
            .clone()
    }
}

struct FakeMemory {
    find_result: Mutex<Result<Value>>,
    read_result: Mutex<Result<Value>>,
    find_calls: Mutex<Vec<(String, u32, u32)>>,
    read_calls: Mutex<Vec<String>>,
}

impl FakeMemory {
    fn new() -> Self {
        Self {
            find_result: Mutex::new(Ok(json!({
                "count": 0,
                "entries": [],
            }))),
            read_result: Mutex::new(Ok(json!({
                "ref": "memory:ref:one",
                "current": true,
                "content": "Remember the budget is 1000 dollars.",
                "entry": {
                    "entry_id": "entry-1",
                    "kind": "note",
                    "status": "active",
                    "title": "Budget memory",
                    "revision": 1,
                    "security_level": "normal",
                    "cloud_policy": "local_only",
                    "evidence_state": "grounded",
                    "pinned": false,
                    "content_length": 36,
                },
            }))),
            find_calls: Mutex::new(Vec::new()),
            read_calls: Mutex::new(Vec::new()),
        }
    }

    fn set_find(&self, payload: Value) {
        *self.find_result.lock().expect("find result lock") = Ok(payload);
    }

    fn set_read_error(&self, error: IwError) {
        *self.read_result.lock().expect("read result lock") = Err(error);
    }

    fn find_calls(&self) -> Vec<(String, u32, u32)> {
        self.find_calls.lock().expect("find calls lock").clone()
    }

    fn read_calls(&self) -> Vec<String> {
        self.read_calls.lock().expect("read calls lock").clone()
    }
}

impl MemoryReadPort for FakeMemory {
    fn find(&self, query: &str, limit: u32, offset: u32) -> Result<Value> {
        self.find_calls
            .lock()
            .expect("find calls lock")
            .push((query.to_owned(), limit, offset));
        self.find_result.lock().expect("find result lock").clone()
    }

    fn read(&self, reference: &str) -> Result<Value> {
        self.read_calls
            .lock()
            .expect("read calls lock")
            .push(reference.to_owned());
        self.read_result.lock().expect("read result lock").clone()
    }
}

struct AuditFixture {
    _dir: TempDataDir,
    store: AgentAuditStore,
}

fn audit_fixture() -> AuditFixture {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
    AuditFixture {
        _dir: dir,
        store: AgentAuditStore::new(db),
    }
}

fn object(value: Value) -> JsonMap {
    match value {
        Value::Object(mapping) => mapping,
        _other => panic!("expected a JSON object"),
    }
}

fn context(session_id: &str) -> ToolContext {
    ToolContext::new(session_id).expect("valid context")
}

fn read_policy() -> AgentPolicy {
    AgentPolicy::default()
}

fn write_policy() -> AgentPolicy {
    AgentPolicy {
        allowed_scopes: ["info:read", "info:write"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect(),
        allow_writes: true,
        ..AgentPolicy::default()
    }
}

fn memory_policy() -> AgentPolicy {
    AgentPolicy {
        allowed_scopes: ["info:read", "memory:read"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect(),
        ..AgentPolicy::default()
    }
}

fn read_registry(info: &Arc<FakeInfo>) -> ToolRegistry {
    build_info_tools(Arc::clone(info) as Arc<dyn InfoPort>, None, false, false).expect("build read")
}

fn write_registry(info: &Arc<FakeInfo>) -> ToolRegistry {
    build_info_tools(Arc::clone(info) as Arc<dyn InfoPort>, None, true, false).expect("build write")
}

fn memory_registry(info: &Arc<FakeInfo>, memory: &Arc<FakeMemory>) -> ToolRegistry {
    build_info_tools(
        Arc::clone(info) as Arc<dyn InfoPort>,
        Some(Arc::clone(memory) as Arc<dyn MemoryReadPort>),
        false,
        true,
    )
    .expect("build memory")
}

// ----------------------------------------------------------------------
// payload fixtures
// ----------------------------------------------------------------------

fn hit(snippet: &str) -> Value {
    json!({
        "item_id": ITEM_ID,
        "document_id": "doc-1",
        "chunk_id": "chunk-1",
        "title": ITEM_TITLE,
        "primary_type": "note",
        "category": "finance",
        "tags": ["budget"],
        "snippet": snippet,
        "content": "SECRET CHUNK CONTENT",
        "score": 0.87,
        "source_locator": null,
        "fts_rank": 1,
        "vector_rank": 2,
        "vector_similarity": 0.77,
    })
}

fn citation(index: u32) -> Value {
    json!({
        "index": index,
        "item_id": ITEM_ID,
        "document_id": "doc-2",
        "chunk_id": format!("chunk-{index}"),
        "title": ITEM_TITLE,
        "source_locator": "p:1",
        "snippet": "budget is 1000 dollars",
        "evidence": "SECRET EVIDENCE",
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
        "summary": "Budget note",
        "current_revision": 2,
        "security_level": "normal",
        "cloud_policy": "local_only",
        "created_at": "2026-01-01T00:00:00+00:00",
        "updated_at": "2026-01-02T00:00:00+00:00",
        "deleted_at": null,
        "sources": [{
            "id": "source-1",
            "kind": "text",
            "uri": format!("inline:{ITEM_ID}"),
            "captured_at": "2026-01-01T00:00:00+00:00",
            "source_app": null,
            "raw_bytes": "SECRET RAW BYTES",
        }],
        "documents": [
            {"id": "doc-1", "revision": 1, "canonical_text": "old text", "source_locator": null},
            {"id": "doc-2", "revision": 2, "canonical_text": "x".repeat(5_000), "source_locator": "p:1"},
        ],
        "latest_document_id": "doc-2",
    })
}

fn search_result(hits: Vec<Value>) -> Value {
    json!({
        "query": "project budget",
        "hits": hits,
        "degraded": false,
        "degraded_reason": null,
    })
}

// ----------------------------------------------------------------------
// registration, scopes and schemas
// ----------------------------------------------------------------------

#[test]
fn read_registry_exposes_only_the_read_tools_in_stable_order() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    assert_eq!(
        registry.names(),
        vec!["info_search", "info_get", "info_ask", "info_job_status"]
    );
    for name in registry.names() {
        let spec = registry.get(name).expect("registered spec");
        assert_eq!(spec.risk, Risk::Read, "{name}");
        assert_eq!(
            spec.scopes,
            BTreeSet::from(["info:read".to_owned()]),
            "{name}"
        );
        assert!(!spec.description.is_empty(), "{name}");
        assert_eq!(
            spec.parameters.get("type"),
            Some(&json!("object")),
            "{name}"
        );
        assert!(spec.audit_arguments.is_none(), "{name}");
        assert!(spec.audit_error_details.is_none(), "{name}");
    }
}

#[test]
fn read_registry_rejects_unregistered_write_and_memory_tools() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);
    let context = context("read-only");
    let policy = read_policy();

    for name in ["info_capture", "info_update", "memory_find", "memory_read"] {
        let outcome = registry.invoke(name, &JsonMap::new(), &context, &policy, None);
        assert!(!outcome.ok, "{name} must not be registered");
        assert_eq!(
            iw_agent::outcome_error_code(&outcome),
            Some("tool_not_found"),
            "{name}"
        );
    }
}

#[test]
fn read_schemas_match_the_python_parameter_contract() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let search = registry.get("info_search").expect("search spec");
    assert_eq!(search.parameters.get("required"), Some(&json!(["query"])));
    let properties = search
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .expect("search properties");
    for key in ["query", "limit", "mode", "item_type", "category", "tags"] {
        assert!(properties.contains_key(key), "search.{key}");
    }
    assert_eq!(
        properties["mode"]["enum"],
        json!(["hybrid", "fts", "vector"])
    );
    assert_eq!(properties["limit"]["maximum"], json!(20));
    assert_eq!(properties["query"]["maxLength"], json!(2_000));

    let get = registry.get("info_get").expect("get spec");
    assert_eq!(get.parameters.get("required"), Some(&json!(["item_id"])));

    let ask = registry.get("info_ask").expect("ask spec");
    assert_eq!(ask.parameters.get("required"), Some(&json!(["question"])));
    let ask_properties = ask
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .expect("ask properties");
    for key in ["question", "limit", "mode", "item_type", "category", "tags"] {
        assert!(ask_properties.contains_key(key), "ask.{key}");
    }
    assert_eq!(
        ask_properties["mode"]["enum"],
        json!(["auto", "extractive", "llm"])
    );

    let job = registry.get("info_job_status").expect("job spec");
    assert_eq!(job.parameters.get("required"), Some(&json!(["job_id"])));
}

#[test]
fn write_registry_registers_risk_gated_tools_and_schemas() {
    let info = Arc::new(FakeInfo::new());
    let registry = write_registry(&info);

    assert_eq!(
        registry.names(),
        vec![
            "info_search",
            "info_get",
            "info_ask",
            "info_job_status",
            "info_capture",
            "info_update",
        ]
    );
    let capture = registry.get("info_capture").expect("capture");
    assert_eq!(capture.risk, Risk::LowWrite);
    assert_eq!(capture.scopes, BTreeSet::from(["info:write".to_owned()]));
    let capture_properties = capture
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .expect("capture properties");
    assert!(capture_properties.contains_key("text"));
    assert!(capture_properties.contains_key("title"));

    let update = registry.get("info_update").expect("update");
    assert_eq!(update.risk, Risk::HighWrite);
    assert_eq!(update.scopes, BTreeSet::from(["info:write".to_owned()]));
    assert_eq!(
        update.parameters.get("required"),
        Some(&json!(["item_id", "expected_revision"]))
    );
    let patch = update
        .parameters
        .get("properties")
        .and_then(|value| value.get("patch"))
        .and_then(Value::as_object)
        .expect("patch schema");
    assert_eq!(patch.get("type"), Some(&json!("object")));
    let patch_properties = patch
        .get("properties")
        .and_then(Value::as_object)
        .expect("patch properties");
    for key in ["title", "summary", "category", "tags"] {
        assert!(patch_properties.contains_key(key), "patch.{key}");
    }
}

// ----------------------------------------------------------------------
// info_search
// ----------------------------------------------------------------------

#[test]
fn info_search_compacts_hits_without_leaking_chunk_content() {
    let info = Arc::new(FakeInfo::new());
    let long_snippet = "s".repeat(500);
    info.set_search(search_result(vec![hit(&long_snippet)]));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget"})),
        &context("search-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["query"], "project budget");
    assert_eq!(outcome.output["count"], 1);
    assert_eq!(outcome.output["degraded"], false);
    assert!(outcome.output["degraded_reason"].is_null());
    let hit = &outcome.output["hits"][0];
    let mut keys: Vec<&str> = hit
        .as_object()
        .expect("hit object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = HIT_KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert_eq!(hit["item_id"], ITEM_ID);
    assert_eq!(
        hit["snippet"].as_str().expect("snippet").chars().count(),
        400
    );
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("SECRET CHUNK CONTENT"));
    assert!(!rendered.contains("\"content\""));

    let call = &info.search_calls()[0];
    assert_eq!(call.query, "project budget");
    assert_eq!(call.limit, 10);
    assert_eq!(call.mode, SearchMode::Hybrid);
    assert!(call.filters.is_empty());
}

#[test]
fn info_search_forwards_clamped_limit_mode_and_filters() {
    let info = Arc::new(FakeInfo::new());
    info.set_search(search_result(vec![hit("budget")]));
    let registry = read_registry(&info);
    let context = context("search-filters");

    let outcome = registry.invoke(
        "info_search",
        &object(json!({
            "query": "budget",
            "limit": 99,
            "mode": " FTS ",
            "item_type": "Note",
            "category": " finance ",
            "tags": ["budget", "q1"],
        })),
        &context,
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    let call = &info.search_calls()[0];
    assert_eq!(call.query, "budget");
    assert_eq!(call.limit, 20, "values above the maximum are clamped");
    assert_eq!(call.mode, SearchMode::Fts);
    assert_eq!(call.filters.item_type(), Some(ItemType::Note));
    assert_eq!(call.filters.category(), Some("finance"));
    assert_eq!(call.filters.tags(), ["budget".to_owned(), "q1".to_owned()]);

    let invalid_mode = registry.invoke(
        "info_search",
        &object(json!({"query": "budget", "mode": "semantic"})),
        &context,
        &read_policy(),
        None,
    );
    assert!(!invalid_mode.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&invalid_mode),
        Some("validation_error")
    );
    assert_eq!(invalid_mode.output["error"]["operation"], "info_search");

    let invalid_type = registry.invoke(
        "info_search",
        &object(json!({"query": "budget", "item_type": "nonsense"})),
        &context,
        &read_policy(),
        None,
    );
    assert!(!invalid_type.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&invalid_type),
        Some("validation_error")
    );
}

#[test]
fn info_search_rejects_missing_and_blank_queries_before_the_port() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);
    let context = context("search-invalid");

    let missing = registry.invoke(
        "info_search",
        &JsonMap::new(),
        &context,
        &read_policy(),
        None,
    );
    assert!(!missing.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&missing),
        Some("invalid_arguments")
    );

    let blank = registry.invoke(
        "info_search",
        &object(json!({"query": "   "})),
        &context,
        &read_policy(),
        None,
    );
    assert!(!blank.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&blank),
        Some("validation_error")
    );
    assert_eq!(blank.output["error"]["details"]["field"], "query");

    assert!(info.search_calls().is_empty());
}

// ----------------------------------------------------------------------
// info_get
// ----------------------------------------------------------------------

#[test]
fn info_get_compacts_item_sources_and_latest_document() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_get",
        &object(json!({"item_id": ITEM_ID})),
        &context("get-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["item_id"], ITEM_ID);
    let item = outcome.output["item"].as_object().expect("item object");
    let mut keys: Vec<&str> = item.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = ITEM_KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert_eq!(outcome.output["item"]["title"], ITEM_TITLE);

    let sources = outcome.output["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0]["kind"], "text");
    assert_eq!(sources[0]["uri"], format!("inline:{ITEM_ID}"));
    let rendered_sources = serde_json::to_string(sources).expect("json");
    assert!(!rendered_sources.contains("SECRET RAW BYTES"));

    let document = &outcome.output["document"];
    assert_eq!(document["document_id"], "doc-2");
    assert_eq!(document["revision"], 2);
    assert_eq!(document["text_truncated"], true);
    assert_eq!(
        document["text"].as_str().expect("text").chars().count(),
        4_000
    );
    assert_eq!(document["source_locator"], "p:1");

    let call = &info.get_calls()[0];
    assert_eq!(call, ITEM_ID);
}

#[test]
fn info_get_keeps_the_domain_error_code() {
    let info = Arc::new(FakeInfo::new());
    info.set_get_error(
        IwError::new(ErrorCode::ItemNotFound, "item missing").with_detail("item_id", ITEM_ID),
    );
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_get",
        &object(json!({"item_id": ITEM_ID})),
        &context("get-missing"),
        &read_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&outcome),
        Some("item_not_found")
    );
    assert_eq!(outcome.output["error"]["operation"], "info_get");
    assert_eq!(outcome.output["error"]["details"]["item_id"], ITEM_ID);
    assert_eq!(info.get_calls(), vec![ITEM_ID.to_owned()]);
}

// ----------------------------------------------------------------------
// info_ask
// ----------------------------------------------------------------------

#[test]
fn info_ask_compacts_the_answer_and_citations() {
    let info = Arc::new(FakeInfo::new());
    let long_answer = "a".repeat(5_000);
    let citations: Vec<Value> = (1..=15).map(citation).collect();
    info.set_ask(json!({
        "status": "answered",
        "answer": long_answer,
        "citations": citations,
        "grounded": true,
        "mode": "extractive",
        "degraded": false,
        "degraded_reason": null,
    }));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_ask",
        &object(json!({"question": "What is the project budget?"})),
        &context("ask-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["status"], "answered");
    assert_eq!(outcome.output["mode"], "extractive");
    assert_eq!(outcome.output["grounded"], true);
    assert_eq!(
        outcome.output["answer"]
            .as_str()
            .expect("answer")
            .chars()
            .count(),
        4_000
    );
    let citations = outcome.output["citations"].as_array().expect("citations");
    assert_eq!(citations.len(), 12);
    let mut keys: Vec<&str> = citations[0]
        .as_object()
        .expect("citation object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = CITATION_KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert_eq!(citations[0]["index"], 1);
    assert_eq!(citations[0]["item_id"], ITEM_ID);
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("SECRET EVIDENCE"));

    let call = &info.ask_calls()[0];
    assert_eq!(call.question, "What is the project budget?");
    assert_eq!(call.limit, 8);
    assert_eq!(call.mode, AnswerMode::Extractive);
    assert!(call.filters.is_empty());
}

#[test]
fn info_ask_forwards_mode_limit_and_filters() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_ask",
        &object(json!({
            "question": "budget?",
            "limit": 3,
            "mode": "LLM",
            "item_type": "note",
            "tags": ["finance"],
        })),
        &context("ask-filters"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    let call = &info.ask_calls()[0];
    assert_eq!(call.limit, 3);
    assert_eq!(call.mode, AnswerMode::Llm);
    assert_eq!(call.filters.item_type(), Some(ItemType::Note));
    assert_eq!(call.filters.tags(), ["finance".to_owned()]);
}

// ----------------------------------------------------------------------
// info_job_status
// ----------------------------------------------------------------------

#[test]
fn info_job_status_wraps_the_single_port_job() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_job_status",
        &object(json!({"job_id": "job-1"})),
        &context("job-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["ok"], true);
    assert_eq!(outcome.output["job"]["id"], "job-1");
    assert_eq!(outcome.output["job"]["status"], "succeeded");
    assert_eq!(info.job_calls(), vec!["job-1".to_owned()]);
}

#[test]
fn info_job_status_keeps_the_domain_error_code() {
    let info = Arc::new(FakeInfo::new());
    info.set_job_error(IwError::new(ErrorCode::JobNotFound, "job missing"));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_job_status",
        &object(json!({"job_id": "missing"})),
        &context("job-missing"),
        &read_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&outcome),
        Some("job_not_found")
    );
}

// ----------------------------------------------------------------------
// info_capture / info_update
// ----------------------------------------------------------------------

#[test]
fn write_tools_are_scope_gated_then_write_gated_before_the_port() {
    let info = Arc::new(FakeInfo::new());
    let registry = write_registry(&info);
    let context = context("write-denied");

    let denied_scope = registry.invoke(
        "info_capture",
        &object(json!({"text": "must not be written"})),
        &context,
        &read_policy(),
        None,
    );
    assert!(!denied_scope.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&denied_scope),
        Some("scope_not_allowed")
    );
    assert_eq!(
        denied_scope.output["error"]["details"]["required_scopes"],
        json!(["info:write"])
    );

    let denied_write = registry.invoke(
        "info_capture",
        &object(json!({"text": "must not be written"})),
        &context,
        &AgentPolicy {
            allowed_scopes: ["info:read", "info:write"]
                .into_iter()
                .map(ToOwned::to_owned)
                .collect(),
            ..AgentPolicy::default()
        },
        None,
    );
    assert!(!denied_write.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&denied_write),
        Some("write_not_allowed")
    );
    assert_eq!(denied_write.output["error"]["details"]["risk"], "low_write");
    assert!(info.capture_calls().is_empty());
}

#[test]
fn info_capture_passes_raw_text_and_trims_the_title() {
    let info = Arc::new(FakeInfo::new());
    let registry = write_registry(&info);

    let outcome = registry.invoke(
        "info_capture",
        &object(json!({"text": "  Buy milk tomorrow  ", "title": " Groceries "})),
        &context("capture-session"),
        &write_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["item_id"], NEW_ITEM_ID);
    assert_eq!(outcome.output["captured"], "text");
    assert_eq!(outcome.output["item"]["title"], "Groceries");
    let item = outcome.output["item"].as_object().expect("item object");
    let mut keys: Vec<&str> = item.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = ITEM_KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert_eq!(
        info.capture_calls(),
        vec![(
            "  Buy milk tomorrow  ".to_owned(),
            Some("Groceries".to_owned())
        )]
    );

    let blank = registry.invoke(
        "info_capture",
        &object(json!({"text": "   "})),
        &context("capture-session"),
        &write_policy(),
        None,
    );
    assert!(!blank.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&blank),
        Some("validation_error")
    );
    assert_eq!(blank.output["error"]["details"]["field"], "text");
    assert_eq!(info.capture_calls().len(), 1);
}

#[test]
fn info_update_requires_confirmation_and_never_reaches_the_port() {
    let info = Arc::new(FakeInfo::new());
    let registry = write_registry(&info);

    let outcome = registry.invoke(
        "info_update",
        &object(json!({
            "item_id": ITEM_ID,
            "expected_revision": 1,
            "patch": {"title": "Renamed"},
        })),
        &context("update-unconfirmed"),
        &write_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&outcome),
        Some("confirmation_required")
    );
    assert_eq!(
        outcome.output["error"]["details"],
        json!({"risk": "high_write", "tool": "info_update"})
    );
    assert!(info.update_calls().is_empty());
}

#[test]
fn info_update_passes_expected_revision_and_patch() {
    let info = Arc::new(FakeInfo::new());
    let registry = write_registry(&info);
    let confirmed = ToolContext {
        session_id: "update-confirmed".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::from(["info_update".to_owned()]),
    };

    let outcome = registry.invoke(
        "info_update",
        &object(json!({
            "item_id": ITEM_ID,
            "expected_revision": 1,
            "patch": {"title": "Updated Budget", "tags": ["finance"]},
        })),
        &confirmed,
        &write_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["item_id"], ITEM_ID);
    assert_eq!(outcome.output["revision"], 2);
    assert_eq!(outcome.output["item"]["title"], "Updated Budget");
    let calls = info.update_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, ITEM_ID);
    assert_eq!(calls[0].1, 1);
    assert_eq!(
        Value::Object(calls[0].2.clone()),
        json!({"title": "Updated Budget", "tags": ["finance"]})
    );

    let invalid_revision = registry.invoke(
        "info_update",
        &object(json!({"item_id": ITEM_ID, "expected_revision": 0})),
        &confirmed,
        &write_policy(),
        None,
    );
    assert!(!invalid_revision.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&invalid_revision),
        Some("validation_error")
    );
    assert_eq!(
        invalid_revision.output["error"]["details"]["field"],
        "expected_revision"
    );
    assert_eq!(info.update_calls().len(), 1);
}

#[test]
fn info_update_rejects_unknown_patch_fields_before_the_port() {
    let info = Arc::new(FakeInfo::new());
    let registry = write_registry(&info);
    let confirmed = ToolContext {
        session_id: "update-unknown-patch".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::from(["info_update".to_owned()]),
    };

    let outcome = registry.invoke(
        "info_update",
        &object(json!({
            "item_id": ITEM_ID,
            "expected_revision": 1,
            "patch": {"password": "hunter2"},
        })),
        &confirmed,
        &write_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&outcome),
        Some("invalid_arguments")
    );
    assert!(info.update_calls().is_empty());
}

#[test]
fn info_update_conflict_keeps_the_domain_details() {
    let info = Arc::new(FakeInfo::new());
    info.set_update_error(
        IwError::new(ErrorCode::RevisionConflict, "revision conflict")
            .with_detail("item_id", ITEM_ID)
            .with_detail("expected_revision", 1)
            .with_detail("current_revision", 2),
    );
    let registry = write_registry(&info);
    let confirmed = ToolContext {
        session_id: "update-conflict".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::from(["info_update".to_owned()]),
    };

    let outcome = registry.invoke(
        "info_update",
        &object(json!({"item_id": ITEM_ID, "expected_revision": 1, "patch": {}})),
        &confirmed,
        &write_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&outcome),
        Some("revision_conflict")
    );
    assert_eq!(
        outcome.output["error"]["details"],
        json!({"item_id": ITEM_ID, "expected_revision": 1, "current_revision": 2})
    );
}

// ----------------------------------------------------------------------
// memory tools
// ----------------------------------------------------------------------

#[test]
fn memory_tools_need_both_the_switch_and_a_port() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());

    let no_port = build_info_tools(Arc::clone(&info) as Arc<dyn InfoPort>, None, false, true)
        .expect("build without memory port");
    assert_eq!(
        no_port.names(),
        vec!["info_search", "info_get", "info_ask", "info_job_status"]
    );

    let no_switch = build_info_tools(
        Arc::clone(&info) as Arc<dyn InfoPort>,
        Some(Arc::clone(&memory) as Arc<dyn MemoryReadPort>),
        false,
        false,
    )
    .expect("build memory switch off");
    assert_eq!(
        no_switch.names(),
        vec!["info_search", "info_get", "info_ask", "info_job_status"]
    );
}

#[test]
fn memory_specs_use_the_memory_scope_and_audit_whitelists() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let registry = memory_registry(&info, &memory);

    assert_eq!(
        registry.names(),
        vec![
            "info_search",
            "info_get",
            "info_ask",
            "info_job_status",
            "memory_find",
            "memory_read",
        ]
    );
    let expected_arguments: BTreeSet<String> = ["limit", "offset"]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
    let expected_details: BTreeSet<String> = [
        "audience",
        "entry_id",
        "expected",
        "field",
        "intent",
        "kind",
        "limit",
        "max",
        "offset",
        "operation",
        "reason",
        "revision",
        "status",
    ]
    .into_iter()
    .map(ToOwned::to_owned)
    .collect();
    for name in ["memory_find", "memory_read"] {
        let spec = registry.get(name).expect("memory spec");
        assert_eq!(spec.risk, Risk::Read, "{name}");
        assert_eq!(
            spec.scopes,
            BTreeSet::from(["memory:read".to_owned()]),
            "{name}"
        );
        assert_eq!(
            spec.audit_arguments,
            Some(expected_arguments.clone()),
            "{name}"
        );
        assert_eq!(
            spec.audit_error_details,
            Some(expected_details.clone()),
            "{name}"
        );
    }
    let find_spec = registry.get("memory_find").expect("memory find spec");
    assert_eq!(
        find_spec.parameters.get("required"),
        Some(&json!(["query"]))
    );
    let read_spec = registry.get("memory_read").expect("memory read spec");
    assert_eq!(
        read_spec.parameters.get("required"),
        Some(&json!(["reference"]))
    );
}

#[test]
fn memory_scope_must_be_granted_explicitly() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let registry = memory_registry(&info, &memory);
    let context = context("memory-denied");

    for (name, arguments) in [
        ("memory_find", json!({"query": "budget"})),
        ("memory_read", json!({"reference": "memory:ref:one"})),
    ] {
        let outcome = registry.invoke(name, &object(arguments), &context, &read_policy(), None);
        assert!(!outcome.ok, "{name}");
        assert_eq!(
            iw_agent::outcome_error_code(&outcome),
            Some("scope_not_allowed"),
            "{name}"
        );
        assert_eq!(
            outcome.output["error"]["details"]["required_scopes"],
            json!(["memory:read"]),
            "{name}"
        );
    }
    assert!(memory.find_calls().is_empty());
    assert!(memory.read_calls().is_empty());
}

#[test]
fn memory_find_compacts_entries_and_audits_only_budgets() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    memory.set_find(json!({
        "count": 2,
        "entries": [
            {
                "entry_id": "entry-1",
                "kind": "note",
                "status": "active",
                "origin": "user",
                "is_derived": false,
                "title": "Budget memory",
                "intent": "remember",
                "pinned": false,
                "security_level": "normal",
                "cloud_policy": "local_only",
                "evidence_state": "grounded",
                "revision": 1,
                "last_activity_at": "2026-01-01T00:00:00+00:00",
                "updated_at": "2026-01-01T00:00:00+00:00",
                "ref": "memory:ref:secret",
                "content": "SECRET CONTENT",
            },
            {"entry_id": "entry-2", "ref": "memory:ref:two"},
        ],
    }));
    let mut registry = memory_registry(&info, &memory);
    let audit = audit_fixture();
    registry.set_audit(Some(audit.store.clone()));

    let outcome = registry.invoke(
        "memory_find",
        &object(json!({"query": "private keyword", "limit": 5, "offset": 0})),
        &context("memory-find-session"),
        &memory_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["count"], 2);
    assert_eq!(outcome.output["offset"], 0);
    let entries = outcome.output["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);
    let mut keys: Vec<&str> = entries[0]
        .as_object()
        .expect("entry object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = MEMORY_ENTRY_KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("SECRET CONTENT"));

    assert_eq!(
        memory.find_calls(),
        vec![("private keyword".to_owned(), 5, 0)]
    );
    let rows = audit
        .store
        .list(Some("memory-find-session"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].arguments, object(json!({"limit": 5, "offset": 0})));
    let rendered_audit = serde_json::to_string(&rows[0].to_json()).expect("audit json");
    assert!(!rendered_audit.contains("private keyword"));

    let oversized = registry.invoke(
        "memory_find",
        &object(json!({"query": "q", "limit": 101})),
        &context("memory-find-session"),
        &memory_policy(),
        None,
    );
    assert!(!oversized.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&oversized),
        Some("validation_error")
    );
    assert_eq!(oversized.output["error"]["details"]["max"], json!(100));
}

#[test]
fn memory_read_compacts_content_and_audits_nothing() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let mut registry = memory_registry(&info, &memory);
    let audit = audit_fixture();
    registry.set_audit(Some(audit.store.clone()));

    let outcome = registry.invoke(
        "memory_read",
        &object(json!({"reference": "memory:ref:secret"})),
        &context("memory-read-session"),
        &memory_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["reference"], "memory:ref:one");
    assert_eq!(outcome.output["current"], true);
    assert_eq!(
        outcome.output["content"],
        "Remember the budget is 1000 dollars."
    );
    assert_eq!(outcome.output["entry"]["entry_id"], "entry-1");
    assert_eq!(memory.read_calls(), vec!["memory:ref:secret".to_owned()]);
    let rows = audit
        .store
        .list(Some("memory-read-session"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].arguments.is_empty());
    let rendered = serde_json::to_string(&rows[0].to_json()).expect("json");
    assert!(!rendered.contains("memory:ref:secret"));
}

#[test]
fn memory_error_details_are_filtered_by_the_whitelist() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    memory.set_read_error(
        IwError::new(ErrorCode::MemoryInvalidRef, "invalid reference")
            .with_detail("field", "reference")
            .with_detail("reason", "bad")
            .with_detail("query", "private query")
            .with_detail("ref", "memory:ref:secret")
            .with_detail("path", "C:\\Users\\alice\\private.db"),
    );
    let mut registry = memory_registry(&info, &memory);
    let audit = audit_fixture();
    registry.set_audit(Some(audit.store.clone()));

    let outcome = registry.invoke(
        "memory_read",
        &object(json!({"reference": "memory:ref:secret"})),
        &context("memory-error-session"),
        &memory_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&outcome),
        Some("memory_invalid_ref")
    );
    assert_eq!(
        outcome.output["error"]["details"],
        json!({"field": "reference", "reason": "bad"})
    );
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("private query"));
    assert!(!rendered.contains("memory:ref:secret"));
    assert!(!rendered.contains("alice"));
}

// ----------------------------------------------------------------------
// auditing and redaction
// ----------------------------------------------------------------------

#[test]
fn registry_audits_ok_and_denied_attempts() {
    let info = Arc::new(FakeInfo::new());
    info.set_search(search_result(vec![hit("budget")]));
    let audit = audit_fixture();
    let mut registry = read_registry(&info);
    registry.set_audit(Some(audit.store.clone()));
    let context = context("tools-audit");
    let policy = read_policy();

    let ok = registry.invoke(
        "info_search",
        &object(json!({"query": "budget"})),
        &context,
        &policy,
        None,
    );
    assert!(ok.ok);
    let denied = registry.invoke(
        "info_search",
        &object(json!({"query": "budget"})),
        &context,
        &AgentPolicy {
            allowed_scopes: BTreeSet::from(["other:scope".to_owned()]),
            ..AgentPolicy::default()
        },
        None,
    );
    assert!(!denied.ok);

    let rows = audit
        .store
        .list(Some("tools-audit"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].tool, "info_search");
    assert_eq!(rows[0].outcome, AuditOutcome::Denied);
    assert_eq!(rows[0].error_code.as_deref(), Some("scope_not_allowed"));
    assert_eq!(rows[1].outcome, AuditOutcome::Ok);
    assert_eq!(rows[1].arguments, object(json!({"query": "budget"})));
}

#[test]
fn tool_error_messages_are_redacted_before_the_envelope() {
    let info = Arc::new(FakeInfo::new());
    info.set_search_error(IwError::new(
        ErrorCode::StorageError,
        "failed while reading C:\\Users\\alice\\private.db",
    ));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "budget"})),
        &context("secret-session"),
        &read_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        iw_agent::outcome_error_code(&outcome),
        Some("storage_error")
    );
    assert_eq!(outcome.output["error"]["message"], "<path>");
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("alice"));
    assert!(!rendered.contains("private.db"));
}
