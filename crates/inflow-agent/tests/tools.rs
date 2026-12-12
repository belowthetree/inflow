//! Behavioural tests for the real information tools bound to `InfoPort`.
//!
//! Every test uses real [`ToolRegistry`]/`AgentAuditStore` values and a fake
//! [`InfoPort`]/[`MemoryReadPort`] that records the port calls it receives. No
//! database of the application is opened: only a throw-away `agent_audit`
//! database under [`inflow_testkit::TempDataDir`] where auditing is asserted.
//!
//! Covered contract points (review-round-14 §2.2 / T3): registration order and
//! scopes, Python-compatible JSON schemas, search/ask/get/job compaction,
//! write registration and policy gating, confirmation and optimistic
//! `expected_revision`, memory opt-in/scope/audit whitelists, and domain errors
//! preserved without leaking secrets.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use inflow_agent::{
    build_info_tools, register_presentation_tools, AgentAuditStore, AgentPolicy, AuditOutcome,
    ImageAttachment, InfoPort, MemoryReadPort, MemoryWritePort, PresentationPort, Risk,
    ToolContext, ToolRegistry,
};
use inflow_domain::enums::ItemType;
use inflow_domain::models::JsonMap;
use inflow_domain::retrieval::SearchFilters;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_rag::{AnswerMode, SearchMode};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};

const ITEM_ID: &str = "123e4567-e89b-42d3-a456-426614174001";
const NEW_ITEM_ID: &str = "123e4567-e89b-42d3-a456-426614174002";
const ITEM_TITLE: &str = "Budget Plan";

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
    categories_result: Mutex<Result<Value>>,
    narratives_result: Mutex<Result<Value>>,
    relations_result: Mutex<Result<Value>>,
    entity_result: Mutex<Result<Value>>,
    /// Per-call overrides consumed in order before `search_result` is reused.
    search_queue: Mutex<Vec<Result<Value>>>,
    /// Per-call entity payloads consumed in call order.
    entity_queue: Mutex<Vec<Result<Value>>>,
    search_calls: Mutex<Vec<SearchCall>>,
    ask_calls: Mutex<Vec<AskCall>>,
    get_calls: Mutex<Vec<String>>,
    job_calls: Mutex<Vec<String>>,
    capture_calls: Mutex<Vec<(String, Option<String>)>>,
    update_calls: Mutex<Vec<(String, u32, JsonMap)>>,
    categories_calls: Mutex<u32>,
    narratives_calls: Mutex<Vec<String>>,
    relations_calls: Mutex<Vec<String>>,
    entity_calls: Mutex<Vec<(String, String, u32)>>,
    enrichment_result: Mutex<Result<Value>>,
    folder_entries_result: Mutex<Result<Value>>,
    image_result: Mutex<Result<ImageAttachment>>,
    last_allow_local_only: Mutex<Option<bool>>,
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
            categories_result: Mutex::new(Ok(json!({"categories": []}))),
            narratives_result: Mutex::new(Ok(json!({"item_id": "", "narratives": []}))),
            relations_result: Mutex::new(Ok(json!({"item_id": "", "relations": []}))),
            entity_result: Mutex::new(Ok(json!({
                "query": "",
                "kind": "category",
                "provider_id": "local_hashing",
                "model": "hashing-v2",
                "dimensions": 512,
                "total": 0,
                "hits": [],
                "degraded": false,
                "degraded_reason": null,
            }))),
            search_queue: Mutex::new(Vec::new()),
            entity_queue: Mutex::new(Vec::new()),
            search_calls: Mutex::new(Vec::new()),
            ask_calls: Mutex::new(Vec::new()),
            get_calls: Mutex::new(Vec::new()),
            job_calls: Mutex::new(Vec::new()),
            capture_calls: Mutex::new(Vec::new()),
            update_calls: Mutex::new(Vec::new()),
            categories_calls: Mutex::new(0),
            narratives_calls: Mutex::new(Vec::new()),
            relations_calls: Mutex::new(Vec::new()),
            entity_calls: Mutex::new(Vec::new()),
            enrichment_result: Mutex::new(Ok(json!({ "items": {} }))),
            folder_entries_result: Mutex::new(Ok(json!({
                "item_id": ITEM_ID,
                "total": 0,
                "entries": []
            }))),
            image_result: Mutex::new(Ok(ImageAttachment {
                item_id: ITEM_ID.to_owned(),
                entry_id: None,
                detail: "low".to_owned(),
                media_type: "image/jpeg".to_owned(),
                base64_data: "FAKEBASE64JPEG==".to_owned(),
                byte_len: 12,
                width: 320,
                height: 240,
                label: "chart.jpg".to_owned(),
            })),
            last_allow_local_only: Mutex::new(None),
        }
    }

    fn set_get_result(&self, payload: Value) {
        *self.get_result.lock().expect("get result lock") = Ok(payload);
    }

    fn set_enrichment(&self, payload: Value) {
        *self
            .enrichment_result
            .lock()
            .expect("enrichment result lock") = Ok(payload);
    }

    fn set_folder_entries(&self, payload: Value) {
        *self
            .folder_entries_result
            .lock()
            .expect("folder entries lock") = Ok(payload);
    }

    fn last_allow_local_only(&self) -> Option<bool> {
        *self.last_allow_local_only.lock().expect("allow local lock")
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

    fn set_categories(&self, payload: Value) {
        *self
            .categories_result
            .lock()
            .expect("categories result lock") = Ok(payload);
    }

    fn set_narratives(&self, payload: Value) {
        *self
            .narratives_result
            .lock()
            .expect("narratives result lock") = Ok(payload);
    }

    fn set_narratives_error(&self, error: IwError) {
        *self
            .narratives_result
            .lock()
            .expect("narratives result lock") = Err(error);
    }

    fn set_relations(&self, payload: Value) {
        *self.relations_result.lock().expect("relations result lock") = Ok(payload);
    }

    fn set_relations_error(&self, error: IwError) {
        *self.relations_result.lock().expect("relations result lock") = Err(error);
    }

    fn set_entity(&self, payload: Value) {
        *self.entity_result.lock().expect("entity result lock") = Ok(payload);
    }

    fn push_search(&self, payload: Value) {
        self.search_queue
            .lock()
            .expect("search queue lock")
            .push(Ok(payload));
    }

    fn push_search_error(&self, error: IwError) {
        self.search_queue
            .lock()
            .expect("search queue lock")
            .push(Err(error));
    }

    fn push_entity(&self, payload: Value) {
        self.entity_queue
            .lock()
            .expect("entity queue lock")
            .push(Ok(payload));
    }

    fn push_entity_error(&self, error: IwError) {
        self.entity_queue
            .lock()
            .expect("entity queue lock")
            .push(Err(error));
    }

    fn categories_calls(&self) -> u32 {
        *self.categories_calls.lock().expect("categories calls lock")
    }

    fn narratives_calls(&self) -> Vec<String> {
        self.narratives_calls
            .lock()
            .expect("narratives calls lock")
            .clone()
    }

    fn relations_calls(&self) -> Vec<String> {
        self.relations_calls
            .lock()
            .expect("relations calls lock")
            .clone()
    }

    fn entity_calls(&self) -> Vec<(String, String, u32)> {
        self.entity_calls.lock().expect("entity calls lock").clone()
    }

    fn search_calls(&self) -> Vec<SearchCall> {
        self.search_calls.lock().expect("search calls lock").clone()
    }

    /// Take the next scripted payload, if one is queued.
    fn next_queued(queue: &Mutex<Vec<Result<Value>>>) -> Option<Result<Value>> {
        let mut queue = queue.lock().expect("queue lock");
        if queue.is_empty() {
            None
        } else {
            Some(queue.remove(0))
        }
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
        if let Some(result) = Self::next_queued(&self.search_queue) {
            return result;
        }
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

    fn list_categories(&self) -> Result<Value> {
        *self.categories_calls.lock().expect("categories calls lock") += 1;
        self.categories_result
            .lock()
            .expect("categories result lock")
            .clone()
    }

    fn narratives_for_item(&self, item_id: &str) -> Result<Value> {
        self.narratives_calls
            .lock()
            .expect("narratives calls lock")
            .push(item_id.to_owned());
        self.narratives_result
            .lock()
            .expect("narratives result lock")
            .clone()
    }

    fn relations_for_item(&self, item_id: &str) -> Result<Value> {
        self.relations_calls
            .lock()
            .expect("relations calls lock")
            .push(item_id.to_owned());
        self.relations_result
            .lock()
            .expect("relations result lock")
            .clone()
    }

    fn semantic_entity_search(&self, query: &str, kind: &str, limit: u32) -> Result<Value> {
        self.entity_calls.lock().expect("entity calls lock").push((
            query.to_owned(),
            kind.to_owned(),
            limit,
        ));
        if let Some(result) = Self::next_queued(&self.entity_queue) {
            return result;
        }
        self.entity_result
            .lock()
            .expect("entity result lock")
            .clone()
    }

    fn enrich_search_hits(
        &self,
        _item_ids: &[String],
        _query: &str,
        allow_local_only: bool,
    ) -> Result<Value> {
        *self.last_allow_local_only.lock().expect("allow local lock") = Some(allow_local_only);
        self.enrichment_result
            .lock()
            .expect("enrichment result lock")
            .clone()
    }

    fn list_folder_entries(
        &self,
        _item_id: &str,
        _query: Option<&str>,
        _entry_type: Option<&str>,
        _limit: u32,
        _offset: u32,
    ) -> Result<Value> {
        self.folder_entries_result
            .lock()
            .expect("folder entries lock")
            .clone()
    }

    fn view_image(
        &self,
        item_id: &str,
        entry_id: Option<&str>,
        detail: &str,
        allow_local_only: bool,
    ) -> Result<ImageAttachment> {
        *self.last_allow_local_only.lock().expect("allow local lock") = Some(allow_local_only);
        let mut att = self
            .image_result
            .lock()
            .expect("image result lock")
            .clone()?;
        att.item_id = item_id.to_owned();
        att.entry_id = entry_id.map(ToOwned::to_owned);
        att.detail = detail.to_owned();
        Ok(att)
    }
}

struct FakeMemory {
    find_result: Mutex<Result<Value>>,
    read_result: Mutex<Result<Value>>,
    demands_result: Mutex<Result<Value>>,
    find_calls: Mutex<Vec<(String, u32, u32)>>,
    read_calls: Mutex<Vec<String>>,
    demands_calls: Mutex<Vec<(Vec<u32>, u32)>>,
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
            demands_result: Mutex::new(Ok(json!({
                "demands": [],
                "count": 0,
                "windows": [7, 30, 90],
            }))),
            find_calls: Mutex::new(Vec::new()),
            read_calls: Mutex::new(Vec::new()),
            demands_calls: Mutex::new(Vec::new()),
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

    fn demands_calls(&self) -> Vec<(Vec<u32>, u32)> {
        self.demands_calls
            .lock()
            .expect("demands calls lock")
            .clone()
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

    fn demands(&self, windows: &[u32], limit: u32) -> Result<Value> {
        self.demands_calls
            .lock()
            .expect("demands calls lock")
            .push((windows.to_vec(), limit));
        self.demands_result
            .lock()
            .expect("demands result lock")
            .clone()
    }
}

#[derive(Debug, Clone)]
struct UpsertCall {
    kind: String,
    title: String,
    content: String,
    intent: Option<String>,
}

#[derive(Debug, Clone)]
struct FeedbackCall {
    entry_id: String,
    action: String,
    expected_revision: u32,
}

/// Fake write seam recording every call and scripting one result per method.
struct FakeMemoryWrite {
    upsert_result: Mutex<Result<Value>>,
    feedback_result: Mutex<Result<Value>>,
    upsert_calls: Mutex<Vec<UpsertCall>>,
    feedback_calls: Mutex<Vec<FeedbackCall>>,
}

impl FakeMemoryWrite {
    fn new() -> Self {
        Self {
            upsert_result: Mutex::new(Ok(json!({
                "entry_id": "entry-written",
                "kind": "preference",
                "status": "candidate",
                "origin": "agent",
                "is_derived": false,
                "title": "回答语言",
                "content": "SECRET WRITTEN CONTENT",
                "intent": "organize",
                "pinned": false,
                "security_level": "normal",
                "cloud_policy": "local_only",
                "evidence_state": "missing",
                "revision": 1,
                "last_activity_at": null,
                "updated_at": "2026-01-01T00:00:00+00:00",
            }))),
            feedback_result: Mutex::new(Ok(json!({
                "entry_id": "entry-written",
                "kind": "preference",
                "status": "active",
                "origin": "agent",
                "is_derived": false,
                "title": "回答语言",
                "content": "SECRET WRITTEN CONTENT",
                "intent": "organize",
                "pinned": false,
                "security_level": "normal",
                "cloud_policy": "local_only",
                "evidence_state": "missing",
                "revision": 2,
                "last_activity_at": null,
                "updated_at": "2026-01-01T00:00:00+00:00",
            }))),
            upsert_calls: Mutex::new(Vec::new()),
            feedback_calls: Mutex::new(Vec::new()),
        }
    }

    fn set_upsert_error(&self, error: IwError) {
        *self.upsert_result.lock().expect("upsert result lock") = Err(error);
    }

    fn set_feedback_error(&self, error: IwError) {
        *self.feedback_result.lock().expect("feedback result lock") = Err(error);
    }

    fn upsert_calls(&self) -> Vec<UpsertCall> {
        self.upsert_calls.lock().expect("upsert calls lock").clone()
    }

    fn feedback_calls(&self) -> Vec<FeedbackCall> {
        self.feedback_calls
            .lock()
            .expect("feedback calls lock")
            .clone()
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
            .expect("upsert calls lock")
            .push(UpsertCall {
                kind: kind.to_owned(),
                title: title.to_owned(),
                content: content.to_owned(),
                intent: intent.map(ToOwned::to_owned),
            });
        self.upsert_result
            .lock()
            .expect("upsert result lock")
            .clone()
    }

    fn feedback(&self, entry_id: &str, action: &str, expected_revision: u32) -> Result<Value> {
        self.feedback_calls
            .lock()
            .expect("feedback calls lock")
            .push(FeedbackCall {
                entry_id: entry_id.to_owned(),
                action: action.to_owned(),
                expected_revision,
            });
        self.feedback_result
            .lock()
            .expect("feedback result lock")
            .clone()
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

/// Policy that grants `memory:write` and allows writes; confirmation is still
/// required per tool.
fn memory_write_policy() -> AgentPolicy {
    AgentPolicy {
        allowed_scopes: ["info:read", "memory:read", "memory:write"]
            .into_iter()
            .map(ToOwned::to_owned)
            .collect(),
        allow_writes: true,
        ..AgentPolicy::default()
    }
}

fn confirmed_context(session_id: &str, tools: &[&str]) -> ToolContext {
    ToolContext {
        session_id: session_id.to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: tools.iter().map(|name| (*name).to_owned()).collect(),
        provider_is_remote: true,
        vision_enabled: true,
    }
}

fn read_registry(info: &Arc<FakeInfo>) -> ToolRegistry {
    build_info_tools(
        Arc::clone(info) as Arc<dyn InfoPort>,
        None,
        None,
        false,
        false,
    )
    .expect("build read")
}

fn write_registry(info: &Arc<FakeInfo>) -> ToolRegistry {
    build_info_tools(
        Arc::clone(info) as Arc<dyn InfoPort>,
        None,
        None,
        true,
        false,
    )
    .expect("build write")
}

fn memory_registry(info: &Arc<FakeInfo>, memory: &Arc<FakeMemory>) -> ToolRegistry {
    build_info_tools(
        Arc::clone(info) as Arc<dyn InfoPort>,
        Some(Arc::clone(memory) as Arc<dyn MemoryReadPort>),
        None,
        false,
        true,
    )
    .expect("build memory")
}

/// A registry over both memory ports (read + write) and no info write tools.
fn memory_write_registry(
    info: &Arc<FakeInfo>,
    memory: &Arc<FakeMemory>,
    memory_write: &Arc<FakeMemoryWrite>,
) -> ToolRegistry {
    build_info_tools(
        Arc::clone(info) as Arc<dyn InfoPort>,
        Some(Arc::clone(memory) as Arc<dyn MemoryReadPort>),
        Some(Arc::clone(memory_write) as Arc<dyn MemoryWritePort>),
        false,
        true,
    )
    .expect("build memory write")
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

/// One search hit with an explicit item id (the shared [`hit`] fixture always
/// uses `ITEM_ID`).
fn hit_for(item_id: &str, snippet: &str) -> Value {
    let mut value = hit(snippet);
    value["item_id"] = json!(item_id);
    value
}

/// One semantic entity payload, shaped like the core `semantic_entity_search`.
fn entity_result(kind: &str, hits: Vec<Value>) -> Value {
    let total = hits.len();
    json!({
        "query": "project budget",
        "kind": kind,
        "provider_id": "local_hashing",
        "model": "hashing-v2",
        "dimensions": 512,
        "total": total,
        "hits": hits,
        "degraded": false,
        "degraded_reason": null,
    })
}

/// One entity hit: `key` is the label the expansion filters on.
fn entity_hit(kind: &str, key: &str, score: f64) -> Value {
    json!({
        "kind": kind,
        "key": key,
        "score": score,
        "title": key,
        "summary": null,
        "item_count": 2,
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

    for name in [
        "info_capture",
        "info_update",
        "memory_find",
        "memory_read",
        "memory_upsert",
        "memory_feedback",
    ] {
        let outcome = registry.invoke(name, &JsonMap::new(), &context, &policy, None);
        assert!(!outcome.ok, "{name} must not be registered");
        assert_eq!(
            inflow_agent::outcome_error_code(&outcome),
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
            "info_categories",
            "info_narratives_for_item",
            "info_relations_for_item",
            "info_entity_search",
            "info_folder_entries",
            "info_view_image",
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
    assert_eq!(
        keys,
        vec!["category", "item_id", "kind", "match", "score", "snippet", "tags", "title",]
    );
    assert!(hit.get("document_id").is_none());
    assert!(hit.get("chunk_id").is_none());
    assert_eq!(hit["item_id"], ITEM_ID);
    assert_eq!(hit["kind"], "note");
    assert_eq!(hit["match"]["fts_rank"], 1);
    assert_eq!(hit["match"]["vector_rank"], 2);
    assert_eq!(
        hit["snippet"].as_str().expect("snippet").chars().count(),
        360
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
        inflow_agent::outcome_error_code(&invalid_mode),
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
        inflow_agent::outcome_error_code(&invalid_type),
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
        inflow_agent::outcome_error_code(&missing),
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
        inflow_agent::outcome_error_code(&blank),
        Some("validation_error")
    );
    assert_eq!(blank.output["error"]["details"]["field"], "query");

    assert!(info.search_calls().is_empty());
}

#[test]
fn info_search_forwards_the_updated_window_and_rejects_bad_times() {
    let info = Arc::new(FakeInfo::new());
    info.set_search(search_result(vec![hit("budget")]));
    let registry = read_registry(&info);
    let context = context("search-window");

    let outcome = registry.invoke(
        "info_search",
        &object(json!({
            "query": "budget",
            "updated_after": "2026-01-01T00:00:00Z",
            "updated_before": "2026-02-01T12:30:00+08:00",
        })),
        &context,
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    let call = &info.search_calls()[0];
    assert_eq!(
        call.filters.updated_after(),
        Some(
            DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                .expect("rfc3339")
                .with_timezone(&Utc)
        )
    );
    assert_eq!(
        call.filters.updated_before(),
        Some(
            DateTime::parse_from_rfc3339("2026-02-01T12:30:00+08:00")
                .expect("rfc3339")
                .with_timezone(&Utc)
        )
    );

    let malformed = registry.invoke(
        "info_search",
        &object(json!({"query": "budget", "updated_after": "last friday"})),
        &context,
        &read_policy(),
        None,
    );
    assert!(!malformed.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&malformed),
        Some("validation_error")
    );
    assert_eq!(
        malformed.output["error"]["details"]["field"],
        "updated_after"
    );

    let inverted = registry.invoke(
        "info_search",
        &object(json!({
            "query": "budget",
            "updated_after": "2026-03-01T00:00:00Z",
            "updated_before": "2026-02-01T00:00:00Z",
        })),
        &context,
        &read_policy(),
        None,
    );
    assert!(!inverted.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&inverted),
        Some("validation_error")
    );
    assert_eq!(
        inverted.output["error"]["details"]["field"],
        "updated_before"
    );
    assert_eq!(
        info.search_calls().len(),
        1,
        "invalid filters never reach the port"
    );
}

// ----------------------------------------------------------------------
// info_search entity expansion
// ----------------------------------------------------------------------

#[test]
fn info_search_expansion_constants_match_the_contract() {
    assert_eq!(inflow_agent::tools::ENTITY_EXPANSION_LIMIT, 5);
    assert_eq!(inflow_agent::tools::ENTITY_EXPANSION_MIN_SCORE, 0.5);
    assert_eq!(inflow_agent::tools::ENTITY_EXPANSION_MAX_LABELS, 2);
}

#[test]
fn info_search_expansion_schema_defaults_to_on() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);
    let properties = registry
        .get("info_search")
        .expect("search spec")
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .expect("search properties");
    assert_eq!(properties["expand_entities"]["type"], "boolean");
    assert_eq!(properties["expand_entities"]["default"], true);
    assert!(
        properties["expand_entities"]["description"]
            .as_str()
            .is_some_and(|text| text.contains("expand_entities")),
        "the parameter description must name the switch"
    );
    assert!(
        registry
            .get("info_search")
            .expect("search spec")
            .description
            .contains("expand_entities=false"),
        "the tool description must document the opt-out"
    );

    let invalid = registry.invoke(
        "info_search",
        &object(json!({"query": "budget", "expand_entities": "yes"})),
        &context("search-expansion-schema"),
        &read_policy(),
        None,
    );
    assert!(!invalid.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&invalid),
        Some("invalid_arguments")
    );
    assert!(info.search_calls().is_empty());
}

#[test]
fn info_search_disabling_expansion_keeps_the_plain_baseline() {
    let info = Arc::new(FakeInfo::new());
    info.set_search(search_result(vec![hit("budget")]));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget", "expand_entities": false})),
        &context("search-expansion-off"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["query"], "project budget");
    assert_eq!(outcome.output["count"], 1);
    assert_eq!(outcome.output["degraded"], false);
    assert!(outcome.output["degraded_reason"].is_null());
    assert_eq!(
        outcome.output["expansion"],
        json!({"requested": false, "labels": [], "searches": 0, "error": null})
    );
    assert_eq!(info.search_calls().len(), 1);
    assert_eq!(info.search_calls()[0].query, "project budget");
    assert!(info.entity_calls().is_empty());
}

#[test]
fn info_search_expands_by_label_and_interleaves_the_rankings() {
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![
        hit_for("item-b1", "budget b1"),
        hit_for("item-b2", "budget b2"),
        hit_for("item-b3", "budget b3"),
    ]));
    info.push_search(search_result(vec![
        hit_for("item-c1", "category hit"),
        hit_for("item-shared", "shared hit"),
    ]));
    info.push_search(search_result(vec![
        hit_for("item-t1", "tag hit"),
        hit_for("item-shared", "shared hit"),
    ]));
    info.push_entity(entity_result(
        "category",
        vec![entity_hit("category", "planning", 0.9)],
    ));
    info.push_entity(entity_result("tag", vec![entity_hit("tag", "budget", 0.8)]));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget", "limit": 4})),
        &context("search-expansion-merge"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["count"], 4, "the hit limit is enforced");
    assert_eq!(
        outcome.output["expansion"],
        json!({
            "requested": true,
            "labels": [
                {"kind": "category", "label": "planning", "score": 0.9},
                {"kind": "tag", "label": "budget", "score": 0.8},
            ],
            "searches": 2,
            "error": null,
        })
    );
    let item_ids: Vec<&str> = outcome.output["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|row| row["item_id"].as_str().expect("item id"))
        .collect();
    assert_eq!(
        item_ids,
        vec!["item-c1", "item-t1", "item-shared", "item-b1"],
        "rank 1 of each list, de-duplicated by item id, then the baseline fill"
    );
    let unique: BTreeSet<&str> = item_ids.iter().copied().collect();
    assert_eq!(unique.len(), item_ids.len(), "no item id repeats");

    let calls = info.search_calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].query, "project budget");
    assert_eq!(calls[0].limit, 4);
    assert_eq!(calls[0].mode, SearchMode::Hybrid);
    assert!(calls[0].filters.is_empty());
    assert_eq!(calls[1].query, "project budget");
    assert_eq!(calls[1].filters.category(), Some("planning"));
    assert!(calls[1].filters.tags().is_empty());
    assert_eq!(calls[2].filters.category(), None);
    assert_eq!(calls[2].filters.tags(), ["budget".to_owned()]);
    assert_eq!(
        info.entity_calls(),
        vec![
            ("project budget".to_owned(), "category".to_owned(), 5),
            ("project budget".to_owned(), "tag".to_owned(), 5),
        ]
    );
}

#[test]
fn info_search_expansion_drops_weak_labels_and_caps_each_kind() {
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![
        hit_for("item-b1", "budget b1"),
        hit_for("item-b2", "budget b2"),
        hit_for("item-b3", "budget b3"),
    ]));
    info.push_search(search_result(vec![hit_for("item-z1", "zeta hit")]));
    info.push_search(search_result(vec![hit_for("item-a1", "alpha hit")]));
    info.push_entity(entity_result(
        "category",
        vec![
            entity_hit("category", "zeta", 0.9),
            entity_hit("category", "beta", 0.7),
            entity_hit("category", "alpha", 0.7),
            entity_hit("category", "low", 0.49),
        ],
    ));
    info.push_entity(entity_result(
        "tag",
        vec![
            entity_hit("tag", "weak", 0.499),
            entity_hit("tag", "weaker", 0.2),
        ],
    ));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget", "limit": 3})),
        &context("search-expansion-threshold"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(
        outcome.output["expansion"]["labels"],
        json!([
            {"kind": "category", "label": "zeta", "score": 0.9},
            {"kind": "category", "label": "alpha", "score": 0.7},
        ]),
        "labels below 0.5 are dropped, ties sort by key, and each kind keeps two"
    );
    assert_eq!(outcome.output["expansion"]["searches"], 2);
    assert!(outcome.output["expansion"]["error"].is_null());

    let calls = info.search_calls();
    assert_eq!(calls.len(), 3, "one baseline search plus one per label");
    assert_eq!(calls[1].filters.category(), Some("zeta"));
    assert_eq!(calls[2].filters.category(), Some("alpha"));
    assert_eq!(outcome.output["count"], 3);
    let item_ids: Vec<&str> = outcome.output["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .map(|row| row["item_id"].as_str().expect("item id"))
        .collect();
    assert_eq!(item_ids, vec!["item-z1", "item-a1", "item-b1"]);
}

#[test]
fn info_search_skips_the_kind_the_caller_already_filtered() {
    // Both dimensions are given: nothing is widened.
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![hit("budget")]));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({
            "query": "project budget",
            "category": "finance",
            "tags": ["budget"],
        })),
        &context("search-expansion-both-filtered"),
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    assert_eq!(
        outcome.output["expansion"],
        json!({"requested": true, "labels": [], "searches": 0, "error": null})
    );
    assert_eq!(info.search_calls().len(), 1);
    assert!(info.entity_calls().is_empty());

    // Only the category is given: the tag kind still expands.
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![hit_for("item-b1", "budget")]));
    info.push_search(search_result(vec![hit_for("item-t1", "tag hit")]));
    info.push_entity(entity_result("tag", vec![entity_hit("tag", "tagged", 0.9)]));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget", "category": "finance"})),
        &context("search-expansion-category-filtered"),
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    assert_eq!(
        info.entity_calls(),
        vec![("project budget".to_owned(), "tag".to_owned(), 5)]
    );
    assert_eq!(
        outcome.output["expansion"]["labels"],
        json!([{"kind": "tag", "label": "tagged", "score": 0.9}])
    );
    assert_eq!(outcome.output["expansion"]["searches"], 1);
    let calls = info.search_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].filters.category(), Some("finance"));
    assert_eq!(calls[1].filters.tags(), ["tagged".to_owned()]);

    // Only the tags are given: the category kind still expands.
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![hit_for("item-b1", "budget")]));
    info.push_search(search_result(vec![hit_for("item-c1", "category hit")]));
    info.push_entity(entity_result(
        "category",
        vec![entity_hit("category", "planning", 0.9)],
    ));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget", "tags": ["budget"]})),
        &context("search-expansion-tags-filtered"),
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    assert_eq!(
        info.entity_calls(),
        vec![("project budget".to_owned(), "category".to_owned(), 5)]
    );
    assert_eq!(outcome.output["expansion"]["searches"], 1);
    let calls = info.search_calls();
    assert_eq!(calls[1].filters.category(), Some("planning"));
    assert_eq!(calls[1].filters.tags(), ["budget".to_owned()]);
}

#[test]
fn info_search_fts_mode_never_expands() {
    let info = Arc::new(FakeInfo::new());
    info.set_search(search_result(vec![hit("budget")]));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "budget", "mode": "fts"})),
        &context("search-expansion-fts"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["count"], 1);
    assert_eq!(
        outcome.output["expansion"],
        json!({"requested": false, "labels": [], "searches": 0, "error": null})
    );
    assert_eq!(info.search_calls().len(), 1);
    assert_eq!(info.search_calls()[0].mode, SearchMode::Fts);
    assert!(info.entity_calls().is_empty());
}

#[test]
fn info_search_expansion_failures_fall_back_to_the_baseline() {
    // The entity channel fails: the baseline ranking is returned as-is.
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![hit("budget")]));
    info.push_entity_error(IwError::new(
        ErrorCode::StorageError,
        "entity vectors unavailable",
    ));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget"})),
        &context("search-expansion-entity-error"),
        &read_policy(),
        None,
    );
    assert!(
        outcome.ok,
        "an expansion failure must not fail the tool call"
    );
    assert_eq!(outcome.output["count"], 1);
    assert_eq!(outcome.output["hits"][0]["item_id"], ITEM_ID);
    assert_eq!(
        outcome.output["expansion"],
        json!({"requested": true, "labels": [], "searches": 0, "error": "storage_error"})
    );
    assert_eq!(info.search_calls().len(), 1);

    // A label whose filtered search fails abandons the whole expansion.
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![hit_for("item-b1", "budget")]));
    info.push_search_error(IwError::new(
        ErrorCode::StorageError,
        "filtered search failed",
    ));
    info.push_entity(entity_result(
        "category",
        vec![entity_hit("category", "planning", 0.9)],
    ));
    info.push_entity(entity_result("tag", Vec::new()));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget"})),
        &context("search-expansion-search-error"),
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["count"], 1);
    assert_eq!(outcome.output["hits"][0]["item_id"], "item-b1");
    assert_eq!(
        outcome.output["expansion"],
        json!({"requested": true, "labels": [], "searches": 0, "error": "storage_error"})
    );

    // A malformed entity payload is a controlled internal error.
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![hit_for("item-b1", "budget")]));
    info.push_entity(json!({"query": "project budget", "hits": "not-an-array"}));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget"})),
        &context("search-expansion-entity-shape"),
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["count"], 1);
    assert_eq!(outcome.output["expansion"]["error"], "internal_error");
    assert_eq!(info.entity_calls().len(), 1);

    // A malformed filtered payload is a controlled internal error too.
    let info = Arc::new(FakeInfo::new());
    info.push_search(search_result(vec![hit_for("item-b1", "budget")]));
    info.push_search(json!({"query": "project budget"}));
    info.push_entity(entity_result(
        "category",
        vec![entity_hit("category", "planning", 0.9)],
    ));
    info.push_entity(entity_result("tag", Vec::new()));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project budget"})),
        &context("search-expansion-search-shape"),
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["hits"][0]["item_id"], "item-b1");
    assert_eq!(outcome.output["expansion"]["error"], "internal_error");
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
        inflow_agent::outcome_error_code(&outcome),
        Some("item_not_found")
    );
    assert_eq!(outcome.output["error"]["operation"], "info_get");
    assert_eq!(outcome.output["error"]["details"]["item_id"], ITEM_ID);
    assert_eq!(info.get_calls(), vec![ITEM_ID.to_owned()]);
}

#[test]
fn info_get_merges_narratives_and_related_items() {
    let info = Arc::new(FakeInfo::new());
    let narratives: Vec<Value> = (1..=7)
        .map(|index| {
            json!({
                "id": format!("narrative-{index}"),
                "title": format!("Narrative {index}"),
                "purpose_key": "project",
                "purpose": "Project follow-up",
                "summary": "Narrative summary",
                "status": "active",
                "item_count": 3,
                "item_ids": [ITEM_ID],
            })
        })
        .collect();
    info.set_narratives(json!({"item_id": ITEM_ID, "narratives": narratives}));
    let relations: Vec<Value> = (1..=12)
        .map(|index| {
            json!({
                "relation_id": format!("relation-{index}"),
                "other_item_id": format!("other-{index:02}"),
                "kind": "related_to",
                "score": 0.5,
                "shared_category": "finance",
                "shared_tags": ["budget"],
            })
        })
        .collect();
    info.set_relations(json!({"item_id": ITEM_ID, "relations": relations}));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_get",
        &object(json!({"item_id": ITEM_ID})),
        &context("get-merge"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    let narratives = outcome.output["narratives"].as_array().expect("narratives");
    assert_eq!(narratives.len(), 5);
    let mut keys: Vec<&str> = narratives[0]
        .as_object()
        .expect("narrative object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["id", "purpose", "summary", "title"]);
    assert_eq!(narratives[0]["id"], "narrative-1");

    let related = outcome.output["related"].as_array().expect("related");
    assert_eq!(related.len(), 10);
    let mut keys: Vec<&str> = related[0]
        .as_object()
        .expect("related object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["other_item_id", "score"]);
    assert_eq!(related[0]["other_item_id"], "other-01");
    assert_eq!(related[0]["score"], 0.5);
    assert_eq!(info.narratives_calls(), vec![ITEM_ID.to_owned()]);
    assert_eq!(info.relations_calls(), vec![ITEM_ID.to_owned()]);
}

#[test]
fn info_get_fails_when_either_semantic_read_fails() {
    let info = Arc::new(FakeInfo::new());
    info.set_narratives_error(IwError::new(
        ErrorCode::StorageError,
        "failed while reading the narrative table",
    ));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_get",
        &object(json!({"item_id": ITEM_ID})),
        &context("get-narrative-failure"),
        &read_policy(),
        None,
    );
    assert!(!outcome.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&outcome),
        Some("storage_error")
    );
    assert!(
        info.relations_calls().is_empty(),
        "the failure is not swallowed"
    );

    // The relation read can fail on its own too; the drill-down item and
    // sources must not mask it as "no related items".
    let info = Arc::new(FakeInfo::new());
    info.set_relations_error(IwError::new(ErrorCode::ValidationError, "invalid item id"));
    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_get",
        &object(json!({"item_id": "bad-id"})),
        &context("get-relation-failure"),
        &read_policy(),
        None,
    );
    assert!(!outcome.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&outcome),
        Some("validation_error")
    );
}

// ----------------------------------------------------------------------
// semantic-layer tools
// ----------------------------------------------------------------------

#[test]
fn semantic_tool_specs_are_read_only_scoped_and_schema_bounded() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    for name in [
        "info_categories",
        "info_narratives_for_item",
        "info_relations_for_item",
        "info_entity_search",
    ] {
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

    let categories = registry.get("info_categories").expect("categories");
    assert!(categories.parameters.get("required").is_none());
    assert_eq!(
        categories
            .parameters
            .get("properties")
            .and_then(Value::as_object)
            .map(serde_json::Map::len),
        Some(0)
    );

    for name in ["info_narratives_for_item", "info_relations_for_item"] {
        let spec = registry.get(name).expect("item-scoped spec");
        assert_eq!(
            spec.parameters.get("required"),
            Some(&json!(["item_id"])),
            "{name}"
        );
    }

    let entity = registry.get("info_entity_search").expect("entity search");
    assert_eq!(
        entity.parameters.get("required"),
        Some(&json!(["query", "kind"]))
    );
    let properties = entity
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .expect("entity properties");
    assert_eq!(
        properties["kind"]["enum"],
        json!(["category", "tag", "narrative"])
    );
    assert_eq!(properties["limit"]["minimum"], json!(1));
    assert_eq!(properties["limit"]["maximum"], json!(20));
    assert_eq!(properties["query"]["maxLength"], json!(2_000));
}

#[test]
fn info_categories_caps_the_list_at_the_shared_budget() {
    let info = Arc::new(FakeInfo::new());
    let categories: Vec<Value> = (0..55)
        .map(|index| json!({"name": format!("category-{index:02}"), "count": 55 - index}))
        .collect();
    info.set_categories(json!({"categories": categories}));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_categories",
        &JsonMap::new(),
        &context("categories-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["count"], 50);
    let rows = outcome.output["categories"].as_array().expect("categories");
    assert_eq!(rows.len(), 50);
    let mut keys: Vec<&str> = rows[0]
        .as_object()
        .expect("category object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["count", "name"]);
    assert_eq!(rows[0]["name"], "category-00");
    assert_eq!(rows[0]["count"], 55);
    assert_eq!(info.categories_calls(), 1);
}

#[test]
fn info_categories_rejects_unknown_arguments() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_categories",
        &object(json!({"limit": 5})),
        &context("categories-unknown"),
        &read_policy(),
        None,
    );
    assert!(!outcome.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&outcome),
        Some("invalid_arguments")
    );
    assert_eq!(info.categories_calls(), 0);
}

#[test]
fn info_narratives_for_item_clips_text_and_member_ids() {
    let info = Arc::new(FakeInfo::new());
    let narratives: Vec<Value> = (0..7)
        .map(|index| {
            json!({
                "id": format!("narrative-{index}"),
                "title": "t".repeat(250),
                "purpose_key": "project",
                "purpose": "p".repeat(600),
                "summary": "s".repeat(900),
                "status": "active",
                "item_count": 20,
                "item_ids": (0..20)
                    .map(|member| format!("member-{member:02}"))
                    .collect::<Vec<String>>(),
            })
        })
        .collect();
    info.set_narratives(json!({"item_id": ITEM_ID, "narratives": narratives}));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_narratives_for_item",
        &object(json!({"item_id": ITEM_ID})),
        &context("narratives-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["item_id"], ITEM_ID);
    assert_eq!(outcome.output["count"], 5);
    let rows = outcome.output["narratives"].as_array().expect("narratives");
    assert_eq!(rows.len(), 5);
    let mut keys: Vec<&str> = rows[0]
        .as_object()
        .expect("narrative object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = vec![
        "id",
        "title",
        "purpose",
        "summary",
        "status",
        "item_count",
        "item_ids",
    ];
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert_eq!(
        rows[0]["title"].as_str().expect("title").chars().count(),
        200
    );
    assert_eq!(
        rows[0]["purpose"]
            .as_str()
            .expect("purpose")
            .chars()
            .count(),
        500
    );
    assert_eq!(
        rows[0]["summary"]
            .as_str()
            .expect("summary")
            .chars()
            .count(),
        800
    );
    assert_eq!(rows[0]["item_count"], 20, "the total membership is kept");
    let member_ids = rows[0]["item_ids"].as_array().expect("item ids");
    assert_eq!(member_ids.len(), 12);
    assert_eq!(member_ids[0], "member-00");
    assert_eq!(member_ids[11], "member-11");
    assert_eq!(info.narratives_calls(), vec![ITEM_ID.to_owned()]);
}

#[test]
fn info_narratives_for_item_requires_a_valid_item_id() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let missing = registry.invoke(
        "info_narratives_for_item",
        &JsonMap::new(),
        &context("narratives-missing"),
        &read_policy(),
        None,
    );
    assert!(!missing.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&missing),
        Some("invalid_arguments")
    );

    let blank = registry.invoke(
        "info_narratives_for_item",
        &object(json!({"item_id": "   "})),
        &context("narratives-blank"),
        &read_policy(),
        None,
    );
    assert!(!blank.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&blank),
        Some("validation_error")
    );
    assert_eq!(blank.output["error"]["details"]["field"], "item_id");
    assert!(info.narratives_calls().is_empty());
}

#[test]
fn info_relations_for_item_caps_relations_and_keeps_shared_evidence() {
    let info = Arc::new(FakeInfo::new());
    let relations: Vec<Value> = (0..12)
        .map(|index| {
            json!({
                "relation_id": format!("relation-{index:02}"),
                "other_item_id": format!("other-{index:02}"),
                "kind": "related_to",
                "score": 0.75,
                "shared_category": "finance",
                "shared_tags": ["budget", "q1"],
            })
        })
        .collect();
    info.set_relations(json!({"item_id": ITEM_ID, "relations": relations}));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_relations_for_item",
        &object(json!({"item_id": ITEM_ID})),
        &context("relations-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["item_id"], ITEM_ID);
    assert_eq!(outcome.output["count"], 10);
    let rows = outcome.output["relations"].as_array().expect("relations");
    assert_eq!(rows.len(), 10);
    let mut keys: Vec<&str> = rows[0]
        .as_object()
        .expect("relation object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "kind",
            "other_item_id",
            "score",
            "shared_category",
            "shared_tags"
        ]
    );
    assert_eq!(rows[0]["other_item_id"], "other-00");
    assert_eq!(rows[0]["kind"], "related_to");
    assert_eq!(rows[0]["score"], 0.75);
    assert_eq!(rows[0]["shared_category"], "finance");
    assert_eq!(rows[0]["shared_tags"], json!(["budget", "q1"]));
    assert_eq!(info.relations_calls(), vec![ITEM_ID.to_owned()]);
}

#[test]
fn info_relations_for_item_requires_a_valid_item_id() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let missing = registry.invoke(
        "info_relations_for_item",
        &JsonMap::new(),
        &context("relations-missing"),
        &read_policy(),
        None,
    );
    assert!(!missing.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&missing),
        Some("invalid_arguments")
    );
    assert!(info.relations_calls().is_empty());
}

#[test]
fn info_entity_search_forwards_the_query_kind_and_strict_limit() {
    let info = Arc::new(FakeInfo::new());
    info.set_entity(json!({
        "query": "预算",
        "kind": "tag",
        "provider_id": "local_hashing",
        "model": "hashing-v2",
        "dimensions": 512,
        "total": 4,
        "hits": [
            {
                "kind": "tag",
                "key": "预算",
                "score": 0.123456,
                "title": "预算",
                "summary": null,
                "item_count": 3,
            },
            {
                "kind": "tag",
                "key": "成本",
                "score": 0.5,
                "title": "成本",
                "summary": null,
                "item_count": 2,
            },
            {
                "kind": "tag",
                "key": "should-be-dropped",
                "score": 0.9,
                "title": "should-be-dropped",
                "summary": null,
                "item_count": 1,
            },
        ],
        "degraded": false,
        "degraded_reason": null,
    }));
    let registry = read_registry(&info);

    let outcome = registry.invoke(
        "info_entity_search",
        &object(json!({"query": "预算", "kind": " TAG ", "limit": 2})),
        &context("entity-session"),
        &read_policy(),
        None,
    );

    assert!(outcome.ok);
    assert_eq!(outcome.output["query"], "预算");
    assert_eq!(outcome.output["kind"], "tag");
    assert_eq!(outcome.output["total"], 4);
    let hits = outcome.output["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 2, "the caller budget is enforced");
    let mut keys: Vec<&str> = hits[0]
        .as_object()
        .expect("hit object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["item_count", "key", "kind", "score", "summary", "title"]
    );
    assert_eq!(hits[0]["key"], "预算");
    assert_eq!(hits[0]["score"], 0.123, "scores keep three decimals");
    assert_eq!(hits[0]["item_count"], 3);
    assert_eq!(
        info.entity_calls(),
        vec![("预算".to_owned(), "tag".to_owned(), 2)]
    );
}

#[test]
fn info_entity_search_defaults_the_limit_and_rejects_bad_budgets() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);
    let context = context("entity-budget");

    let defaulted = registry.invoke(
        "info_entity_search",
        &object(json!({"query": "budget", "kind": "category"})),
        &context,
        &read_policy(),
        None,
    );
    assert!(defaulted.ok);
    assert_eq!(
        info.entity_calls(),
        vec![("budget".to_owned(), "category".to_owned(), 10)]
    );

    for limit in [0, 21] {
        let outcome = registry.invoke(
            "info_entity_search",
            &object(json!({"query": "budget", "kind": "category", "limit": limit})),
            &context,
            &read_policy(),
            None,
        );
        assert!(!outcome.ok, "limit {limit}");
        assert_eq!(
            inflow_agent::outcome_error_code(&outcome),
            Some("validation_error"),
            "limit {limit}"
        );
        assert_eq!(outcome.output["error"]["details"]["field"], "limit");
    }
    assert_eq!(info.entity_calls().len(), 1);
}

#[test]
fn info_entity_search_rejects_missing_and_unknown_kinds() {
    let info = Arc::new(FakeInfo::new());
    let registry = read_registry(&info);

    let missing = registry.invoke(
        "info_entity_search",
        &object(json!({"query": "budget"})),
        &context("entity-missing-kind"),
        &read_policy(),
        None,
    );
    assert!(!missing.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&missing),
        Some("invalid_arguments")
    );

    let unknown = registry.invoke(
        "info_entity_search",
        &object(json!({"query": "budget", "kind": "item"})),
        &context("entity-unknown-kind"),
        &read_policy(),
        None,
    );
    assert!(!unknown.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&unknown),
        Some("validation_error")
    );
    assert_eq!(unknown.output["error"]["details"]["field"], "kind");
    assert!(info.entity_calls().is_empty());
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
        inflow_agent::outcome_error_code(&outcome),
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
        inflow_agent::outcome_error_code(&denied_scope),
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
        inflow_agent::outcome_error_code(&denied_write),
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
        inflow_agent::outcome_error_code(&blank),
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
        inflow_agent::outcome_error_code(&outcome),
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
        provider_is_remote: true,
        vision_enabled: true,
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
        inflow_agent::outcome_error_code(&invalid_revision),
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
        provider_is_remote: true,
        vision_enabled: true,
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
        inflow_agent::outcome_error_code(&outcome),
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
        provider_is_remote: true,
        vision_enabled: true,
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
        inflow_agent::outcome_error_code(&outcome),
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

    let no_port = build_info_tools(
        Arc::clone(&info) as Arc<dyn InfoPort>,
        None,
        None,
        false,
        true,
    )
    .expect("build without memory port");
    assert_eq!(
        no_port.names(),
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

    let no_switch = build_info_tools(
        Arc::clone(&info) as Arc<dyn InfoPort>,
        Some(Arc::clone(&memory) as Arc<dyn MemoryReadPort>),
        None,
        false,
        false,
    )
    .expect("build memory switch off");
    assert_eq!(
        no_switch.names(),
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
            "info_categories",
            "info_narratives_for_item",
            "info_relations_for_item",
            "info_entity_search",
            "info_folder_entries",
            "info_view_image",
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
            inflow_agent::outcome_error_code(&outcome),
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
        inflow_agent::outcome_error_code(&oversized),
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
fn memory_demands_on_the_fake_port_do_not_change_find_or_read() {
    // T5.3a extends the read seam with the demand projection used by the
    // retrieval boost. The fake records the call and answers with the empty
    // default set, and the two frozen tools keep their exact behaviour.
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());

    let demands = memory.demands(&[7, 30], 3).expect("fake demands");
    assert_eq!(demands["count"], 0);
    assert_eq!(demands["demands"], json!([]));
    assert_eq!(memory.demands_calls(), vec![(vec![7, 30], 3)]);
    // The default (empty) window list is accepted and forwarded verbatim.
    memory.demands(&[], 5).expect("default windows");
    assert_eq!(memory.demands_calls(), vec![(vec![7, 30], 3), (vec![], 5)]);

    let registry = memory_registry(&info, &memory);
    let found = registry.invoke(
        "memory_find",
        &object(json!({"query": "budget", "limit": 5})),
        &context("memory-demands-session"),
        &memory_policy(),
        None,
    );
    assert!(found.ok);
    assert_eq!(found.output["count"], 0);
    assert_eq!(memory.find_calls(), vec![("budget".to_owned(), 5, 0)]);

    let read = registry.invoke(
        "memory_read",
        &object(json!({"reference": "memory:ref:one"})),
        &context("memory-demands-session"),
        &memory_policy(),
        None,
    );
    assert!(read.ok);
    assert_eq!(read.output["reference"], "memory:ref:one");
    assert_eq!(memory.read_calls(), vec!["memory:ref:one".to_owned()]);
    // Only the explicit demands calls were recorded; tools never read demands.
    assert_eq!(memory.demands_calls().len(), 2);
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
        inflow_agent::outcome_error_code(&outcome),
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
// memory write tools
// ----------------------------------------------------------------------

#[test]
fn memory_write_specs_are_confirmed_high_risk_with_narrow_audits() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let memory_write = Arc::new(FakeMemoryWrite::new());
    let registry = memory_write_registry(&info, &memory, &memory_write);

    assert_eq!(
        registry.names(),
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
            "memory_upsert",
            "memory_feedback",
        ]
    );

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

    let upsert = registry.get("memory_upsert").expect("memory upsert spec");
    assert_eq!(upsert.risk, Risk::HighWrite);
    assert_eq!(upsert.scopes, BTreeSet::from(["memory:write".to_owned()]));
    assert!(upsert.require_confirmation);
    assert_eq!(
        upsert.audit_arguments,
        Some(
            ["intent", "kind"]
                .into_iter()
                .map(ToOwned::to_owned)
                .collect::<BTreeSet<String>>()
        )
    );
    assert_eq!(upsert.audit_error_details, Some(expected_details.clone()));
    let upsert_audit = upsert.audit_arguments.clone().expect("audit whitelist");
    assert!(!upsert_audit.contains("title"));
    assert!(!upsert_audit.contains("content"));
    assert_eq!(
        upsert.parameters.get("required"),
        Some(&json!(["kind", "title", "content"]))
    );
    let upsert_properties = upsert
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .expect("upsert properties");
    assert_eq!(
        upsert_properties["kind"]["enum"],
        json!(["preference", "note"])
    );
    assert_eq!(upsert_properties["title"]["maxLength"], json!(200));
    assert_eq!(upsert_properties["content"]["maxLength"], json!(2_000));
    assert_eq!(upsert_properties["title"]["type"], json!("string"));
    assert_eq!(upsert_properties["content"]["type"], json!("string"));

    let feedback = registry.get("memory_feedback").expect("feedback spec");
    assert_eq!(feedback.risk, Risk::HighWrite);
    assert_eq!(feedback.scopes, BTreeSet::from(["memory:write".to_owned()]));
    assert!(feedback.require_confirmation);
    assert_eq!(
        feedback.audit_arguments,
        Some(
            ["entry_id", "action", "expected_revision"]
                .into_iter()
                .map(ToOwned::to_owned)
                .collect::<BTreeSet<String>>()
        )
    );
    assert_eq!(feedback.audit_error_details, Some(expected_details));
    let feedback_audit = feedback.audit_arguments.clone().expect("audit whitelist");
    assert!(!feedback_audit.contains("title"));
    assert!(!feedback_audit.contains("content"));
    assert_eq!(
        feedback.parameters.get("required"),
        Some(&json!(["entry_id", "action", "expected_revision"]))
    );
    let feedback_properties = feedback
        .parameters
        .get("properties")
        .and_then(Value::as_object)
        .expect("feedback properties");
    assert_eq!(
        feedback_properties["action"]["enum"],
        json!(["confirm", "pin"])
    );
    assert_eq!(
        feedback_properties["expected_revision"]["minimum"],
        json!(1)
    );
    assert_eq!(
        feedback_properties["expected_revision"]["type"],
        json!("integer")
    );
}

#[test]
fn memory_write_tools_are_gated_by_scope_write_and_confirmation() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let memory_write = Arc::new(FakeMemoryWrite::new());
    let registry = memory_write_registry(&info, &memory, &memory_write);
    let arguments = object(json!({
        "kind": "preference",
        "title": "回答语言",
        "content": "用户偏好用中文回答",
    }));

    // 1. `memory:read` alone never implies `memory:write`.
    let denied_scope = registry.invoke(
        "memory_upsert",
        &arguments,
        &context("memory-write-scope"),
        &memory_policy(),
        None,
    );
    assert!(!denied_scope.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&denied_scope),
        Some("scope_not_allowed")
    );
    assert_eq!(
        denied_scope.output["error"]["details"]["required_scopes"],
        json!(["memory:write"])
    );

    // 2. The scope alone does not grant writes while `allow_writes` is false.
    let denied_write = registry.invoke(
        "memory_upsert",
        &arguments,
        &context("memory-write-disabled"),
        &AgentPolicy {
            allowed_scopes: ["info:read", "memory:read", "memory:write"]
                .into_iter()
                .map(ToOwned::to_owned)
                .collect(),
            ..AgentPolicy::default()
        },
        None,
    );
    assert!(!denied_write.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&denied_write),
        Some("write_not_allowed")
    );
    assert_eq!(
        denied_write.output["error"]["details"]["risk"],
        "high_write"
    );

    // 3. With writes allowed, an unconfirmed call still never reaches the port.
    for (name, payload) in [
        (
            "memory_upsert",
            json!({"kind": "preference", "title": "回答语言", "content": "用户偏好用中文回答"}),
        ),
        (
            "memory_feedback",
            json!({"entry_id": "entry-written", "action": "confirm", "expected_revision": 1}),
        ),
    ] {
        let outcome = registry.invoke(
            name,
            &object(payload),
            &context("memory-write-unconfirmed"),
            &memory_write_policy(),
            None,
        );
        assert!(!outcome.ok, "{name}");
        assert_eq!(
            inflow_agent::outcome_error_code(&outcome),
            Some("confirmation_required"),
            "{name}"
        );
        assert_eq!(
            outcome.output["error"]["details"],
            json!({"risk": "high_write", "tool": name}),
            "{name}"
        );
    }
    assert!(memory_write.upsert_calls().is_empty());
    assert!(memory_write.feedback_calls().is_empty());
}

#[test]
fn memory_upsert_writes_one_candidate_and_audits_only_whitelisted_arguments() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let memory_write = Arc::new(FakeMemoryWrite::new());
    let mut registry = memory_write_registry(&info, &memory, &memory_write);
    let audit = audit_fixture();
    registry.set_audit(Some(audit.store.clone()));

    let outcome = registry.invoke(
        "memory_upsert",
        &object(json!({
            "kind": "preference",
            "title": "回答语言",
            "content": "用户偏好用中文回答",
            "intent": "organize",
        })),
        &confirmed_context("memory-write-ok", &["memory_upsert"]),
        &memory_write_policy(),
        None,
    );

    assert!(outcome.ok, "{:?}", outcome.error);
    assert_eq!(outcome.output["ok"], true);
    let entry = outcome.output["entry"].as_object().expect("entry object");
    let mut keys: Vec<&str> = entry.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = MEMORY_ENTRY_KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    assert_eq!(outcome.output["entry"]["status"], "candidate");
    assert_eq!(outcome.output["entry"]["origin"], "agent");
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(
        !rendered.contains("SECRET WRITTEN CONTENT"),
        "the write result must never echo the stored content"
    );

    let calls = memory_write.upsert_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].kind, "preference");
    assert_eq!(calls[0].title, "回答语言");
    assert_eq!(calls[0].content, "用户偏好用中文回答");
    assert_eq!(calls[0].intent.as_deref(), Some("organize"));

    let rows = audit
        .store
        .list(Some("memory-write-ok"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, AuditOutcome::Ok);
    assert_eq!(
        rows[0].arguments,
        object(json!({"kind": "preference", "intent": "organize"}))
    );
    let rendered_audit = serde_json::to_string(&rows[0].to_json()).expect("audit json");
    assert!(!rendered_audit.contains("回答语言"), "{rendered_audit}");
    assert!(
        !rendered_audit.contains("用户偏好用中文回答"),
        "{rendered_audit}"
    );
}

#[test]
fn memory_feedback_confirms_with_the_expected_revision_and_audits_it() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let memory_write = Arc::new(FakeMemoryWrite::new());
    let mut registry = memory_write_registry(&info, &memory, &memory_write);
    let audit = audit_fixture();
    registry.set_audit(Some(audit.store.clone()));

    let outcome = registry.invoke(
        "memory_feedback",
        &object(json!({
            "entry_id": "entry-written",
            "action": "confirm",
            "expected_revision": 1,
        })),
        &confirmed_context("memory-feedback-ok", &["memory_feedback"]),
        &memory_write_policy(),
        None,
    );

    assert!(outcome.ok, "{:?}", outcome.error);
    assert_eq!(outcome.output["entry"]["status"], "active");
    assert_eq!(outcome.output["entry"]["entry_id"], "entry-written");
    let calls = memory_write.feedback_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].entry_id, "entry-written");
    assert_eq!(calls[0].action, "confirm");
    assert_eq!(calls[0].expected_revision, 1);

    let rows = audit
        .store
        .list(Some("memory-feedback-ok"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].arguments,
        object(json!({
            "entry_id": "entry-written",
            "action": "confirm",
            "expected_revision": 1,
        }))
    );
    let rendered = serde_json::to_string(&rows[0].to_json()).expect("json");
    assert!(!rendered.contains("SECRET WRITTEN CONTENT"), "{rendered}");
    assert!(!rendered.contains("回答语言"), "{rendered}");
}

#[test]
fn memory_write_tools_validate_kind_action_and_expected_revision() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let memory_write = Arc::new(FakeMemoryWrite::new());
    let registry = memory_write_registry(&info, &memory, &memory_write);
    let context = confirmed_context(
        "memory-write-validation",
        &["memory_upsert", "memory_feedback"],
    );

    let demand = registry.invoke(
        "memory_upsert",
        &object(json!({
            "kind": "demand",
            "title": "标题",
            "content": "内容",
        })),
        &context,
        &memory_write_policy(),
        None,
    );
    assert!(!demand.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&demand),
        Some("validation_error")
    );
    assert_eq!(demand.output["error"]["details"]["field"], "kind");

    let long_title = "t".repeat(201);
    let oversized = registry.invoke(
        "memory_upsert",
        &object(json!({
            "kind": "note",
            "title": long_title,
            "content": "内容",
        })),
        &context,
        &memory_write_policy(),
        None,
    );
    assert!(!oversized.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&oversized),
        Some("invalid_arguments")
    );
    assert_eq!(oversized.output["error"]["details"]["field"], "title");
    assert_eq!(oversized.output["error"]["details"]["max_length"], 200);

    let long_content = "c".repeat(2_001);
    let oversized = registry.invoke(
        "memory_upsert",
        &object(json!({
            "kind": "note",
            "title": "标题",
            "content": long_content,
        })),
        &context,
        &memory_write_policy(),
        None,
    );
    assert!(!oversized.ok);
    assert_eq!(
        oversized.output["error"]["details"]["field"], "content",
        "{oversized:?}"
    );
    assert_eq!(oversized.output["error"]["details"]["max_length"], 2_000);

    let reject = registry.invoke(
        "memory_feedback",
        &object(json!({
            "entry_id": "entry-written",
            "action": "reject",
            "expected_revision": 1,
        })),
        &context,
        &memory_write_policy(),
        None,
    );
    assert!(!reject.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&reject),
        Some("validation_error")
    );
    assert_eq!(reject.output["error"]["details"]["field"], "action");

    let zero_revision = registry.invoke(
        "memory_feedback",
        &object(json!({
            "entry_id": "entry-written",
            "action": "confirm",
            "expected_revision": 0,
        })),
        &context,
        &memory_write_policy(),
        None,
    );
    assert!(!zero_revision.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&zero_revision),
        Some("validation_error")
    );
    assert_eq!(
        zero_revision.output["error"]["details"]["field"],
        "expected_revision"
    );

    assert!(memory_write.upsert_calls().is_empty());
    assert!(memory_write.feedback_calls().is_empty());
}

#[test]
fn memory_write_error_details_never_echo_the_payload() {
    let info = Arc::new(FakeInfo::new());
    let memory = Arc::new(FakeMemory::new());
    let memory_write = Arc::new(FakeMemoryWrite::new());
    memory_write.set_upsert_error(
        IwError::new(ErrorCode::MemorySuppressed, "memory entry is suppressed")
            .with_detail("field", "content")
            .with_detail("reason", "suppressed")
            .with_detail("content", "PRIVATE MEMORY BODY")
            .with_detail("title", "private title")
            .with_detail("path", "C:\\Users\\alice\\private.db"),
    );
    let mut registry = memory_write_registry(&info, &memory, &memory_write);
    let audit = audit_fixture();
    registry.set_audit(Some(audit.store.clone()));

    let outcome = registry.invoke(
        "memory_upsert",
        &object(json!({
            "kind": "note",
            "title": "private title",
            "content": "PRIVATE MEMORY BODY",
        })),
        &confirmed_context("memory-write-error", &["memory_upsert"]),
        &memory_write_policy(),
        None,
    );

    assert!(!outcome.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&outcome),
        Some("memory_suppressed")
    );
    assert_eq!(
        outcome.output["error"]["details"],
        json!({"field": "content", "reason": "suppressed"})
    );
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("PRIVATE MEMORY BODY"), "{rendered}");
    assert!(!rendered.contains("private title"), "{rendered}");
    assert!(!rendered.contains("alice"), "{rendered}");

    let rows = audit
        .store
        .list(Some("memory-write-error"), 10)
        .expect("list audit");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].error_code.as_deref(), Some("memory_suppressed"));
    let rendered_audit = serde_json::to_string(&rows[0].to_json()).expect("json");
    assert!(
        !rendered_audit.contains("PRIVATE MEMORY BODY"),
        "{rendered_audit}"
    );
    assert!(
        !rendered_audit.contains("private title"),
        "{rendered_audit}"
    );
    assert_eq!(rows[0].arguments, object(json!({"kind": "note"})));

    // The feedback teardown applies the same whitelist.
    memory_write.set_feedback_error(
        IwError::new(
            ErrorCode::MemoryRevisionConflict,
            "memory entry revision conflict",
        )
        .with_detail("entry_id", "entry-written")
        .with_detail("expected_revision", 1)
        .with_detail("title", "private title")
        .with_detail("content", "PRIVATE MEMORY BODY"),
    );
    let outcome = registry.invoke(
        "memory_feedback",
        &object(json!({
            "entry_id": "entry-written",
            "action": "pin",
            "expected_revision": 1,
        })),
        &confirmed_context("memory-feedback-error", &["memory_feedback"]),
        &memory_write_policy(),
        None,
    );
    assert!(!outcome.ok);
    assert_eq!(
        inflow_agent::outcome_error_code(&outcome),
        Some("memory_revision_conflict")
    );
    assert_eq!(
        outcome.output["error"]["details"],
        json!({"entry_id": "entry-written"})
    );
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("PRIVATE MEMORY BODY"), "{rendered}");
    assert!(!rendered.contains("private title"), "{rendered}");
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
        inflow_agent::outcome_error_code(&outcome),
        Some("storage_error")
    );
    assert_eq!(outcome.output["error"]["message"], "<path>");
    let rendered = serde_json::to_string(&outcome.output).expect("json");
    assert!(!rendered.contains("alice"));
    assert!(!rendered.contains("private.db"));
}

#[test]
fn info_search_deduplicates_enriches_folders_and_caps_response_budget() {
    let info = Arc::new(FakeInfo::new());
    let long_hits: Vec<Value> = (0..18)
        .map(|i| {
            let mut h = hit_for(&format!("item-{i}"), &"w".repeat(600));
            h["title"] = json!(format!("Title {i} {}", "x".repeat(250)));
            h["primary_type"] = json!("folder");
            h
        })
        .collect();
    // Add duplicate item-0 with better vector_rank and distinct snippet.
    let mut dup = hit_for("item-0", "secondary distinct match");
    dup["fts_rank"] = json!(null);
    dup["vector_rank"] = json!(1);
    dup["vector_similarity"] = json!(0.95);
    let mut combined = vec![dup];
    combined.extend(long_hits);
    info.set_search(search_result(combined));
    info.set_enrichment(json!({
        "items": {
            "item-0": {
                "kind": "folder",
                "source": "folder:Projects",
                "folder": {
                    "entry_count": 12,
                    "matched_children": [{"entry_id": "e1", "name": "design.md", "kind": "markdown"}]
                },
                "previews": [{"entry_id": "e2", "label": "arch.png", "media_type": "image/png", "width": 640, "height": 480}]
            }
        }
    }));

    let registry = read_registry(&info);
    let outcome = registry.invoke(
        "info_search",
        &object(json!({"query": "project", "limit": 20, "expand_entities": false})),
        &context("search-budget"),
        &read_policy(),
        None,
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["truncated"], json!(true));
    assert_eq!(outcome.output["total_available"], json!(18));
    let count = outcome.output["count"].as_u64().expect("count") as usize;
    assert!(
        (1..18).contains(&count),
        "response should trim hits under budget: {count}"
    );
    let first = &outcome.output["hits"][0];
    assert_eq!(first["item_id"], json!("item-0"));
    assert_eq!(first["kind"], json!("folder"));
    assert_eq!(first["source"], json!("folder:Projects"));
    assert_eq!(first["match"]["fts_rank"], json!(1));
    assert_eq!(first["match"]["vector_rank"], json!(1));
    assert!(first["folder"]["matched_children"].is_array());
    assert!(first["previews"].is_array());
}

#[test]
fn info_get_paginates_document_and_gates_local_only_previews() {
    let info = Arc::new(FakeInfo::new());
    let mut detail = item_detail();
    detail["documents"][1]["canonical_text"] =
        json!(format!("{}{}", "a".repeat(300), "b".repeat(250)));
    detail["previews"] =
        json!([{"label": "receipt.png", "media_type": "image/png", "width": 500, "height": 300}]);
    detail["folder_summary"] = json!({"entry_count": 4});
    info.set_get_result(detail);
    let registry = read_registry(&info);

    // Remote context omits `local_only` previews with explicit reason.
    let page2 = registry.invoke(
        "info_get",
        &object(json!({"item_id": ITEM_ID, "offset": 300, "max_chars": 200})),
        &context("get-page"),
        &read_policy(),
        None,
    );
    assert!(page2.ok);
    assert_eq!(page2.output["document"]["offset"], json!(300));
    assert_eq!(page2.output["document"]["total_chars"], json!(550));
    assert_eq!(page2.output["document"]["text_truncated"], json!(true));
    assert_eq!(page2.output["document"]["next_offset"], json!(500));
    assert!(page2.output["document"]["text"]
        .as_str()
        .expect("slice")
        .starts_with("bbb"));
    assert_eq!(page2.output["folder"]["entry_count"], json!(4));
    assert_eq!(
        page2.output["preview_unavailable_reason"],
        json!("local_only")
    );
    assert!(page2.output.get("previews").is_none());

    // Local (non-remote) context sees `previews`.
    let mut local_ctx = context("get-local");
    local_ctx.provider_is_remote = false;
    let local = registry.invoke(
        "info_get",
        &object(json!({"item_id": ITEM_ID})),
        &local_ctx,
        &read_policy(),
        None,
    );
    assert!(local.ok);
    assert_eq!(local.output["previews"][0]["label"], json!("receipt.png"));
}

#[test]
fn info_folder_entries_and_view_image_keep_base64_out_of_output() {
    let info = Arc::new(FakeInfo::new());
    info.set_folder_entries(json!({
        "item_id": ITEM_ID,
        "total": 3,
        "entries": [{
            "entry_id": "entry-1",
            "path": "docs/spec.md",
            "name": "spec.md",
            "kind": "markdown",
            "size_bytes": 120,
            "excerpt": "x".repeat(300),
            "has_preview": true,
        }]
    }));
    let registry = read_registry(&info);

    let folder = registry.invoke(
        "info_folder_entries",
        &object(json!({"item_id": ITEM_ID, "limit": 1, "offset": 0})),
        &context("folder-list"),
        &read_policy(),
        None,
    );
    assert!(folder.ok);
    assert_eq!(folder.output["has_more"], json!(true));
    assert_eq!(
        folder.output["entries"][0]["excerpt"]
            .as_str()
            .expect("excerpt")
            .chars()
            .count(),
        160
    );

    let mut local_ctx = context("view-local");
    local_ctx.provider_is_remote = false;
    let img = registry.invoke(
        "info_view_image",
        &object(json!({"item_id": ITEM_ID, "entry_id": "entry-1", "detail": "high"})),
        &local_ctx,
        &read_policy(),
        None,
    );
    assert!(img.ok);
    assert_eq!(info.last_allow_local_only(), Some(true));
    assert_eq!(img.attachments.len(), 1);
    assert_eq!(img.attachments[0].base64_data, "FAKEBASE64JPEG==");
    let output_json = serde_json::to_string(&img.output).expect("json");
    assert!(!output_json.contains("FAKEBASE64JPEG"));
    assert_eq!(img.output["attached"], json!(true));

    let mut disabled_ctx = context("view-disabled");
    disabled_ctx.vision_enabled = false;
    let denied = registry.invoke(
        "info_view_image",
        &object(json!({"item_id": ITEM_ID})),
        &disabled_ctx,
        &read_policy(),
        None,
    );
    assert!(!denied.ok);
}

#[test]
fn presentation_registry_registers_semantic_ui_present_without_widget_tool() {
    struct StubPres;
    impl PresentationPort for StubPres {
        fn validate_presentation(&self, _arguments: &JsonMap) -> Result<Value> {
            Ok(json!({ "schemaVersion": 2 }))
        }
    }
    let mut reg = ToolRegistry::new();
    register_presentation_tools(&mut reg, Arc::new(StubPres)).expect("register ui_present");
    assert_eq!(reg.names(), vec!["ui_present"]);
    assert!(reg.get("ui_render_widget").is_none());
    let props = reg.get("ui_present").expect("spec").parameters["properties"]
        .as_object()
        .expect("props");
    for key in [
        "title",
        "summary",
        "layout_hint",
        "items",
        "sections",
        "followups",
    ] {
        assert!(props.contains_key(key), "missing {key}");
    }
}
