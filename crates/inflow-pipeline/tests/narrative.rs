//! Agent narrative stage, dynamic reconciliation and read APIs against a real
//! SQLite database.
//!
//! Every fixture lives under [`inflow_testkit::TempDataDir`] and uses a real [`Db`].
//! Jobs are created through the real queue (`enqueue` + `claim_next`), so
//! `attempts` and `status` match production rows. The only model is a local
//! fake [`ChatProvider`]: it performs no network I/O and records the messages
//! and tool schemas it receives. A router-based fake lets multi-component tests
//! answer from the untrusted envelope the stage actually sent. Successful
//! replies are real `submit_narratives` tool calls; the text protocol is only
//! used to prove it is rejected.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;

use inflow_domain::enums::{CloudPolicy, JobStatus, JobType, SecurityLevel};
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::models::{Document, Item, JsonMap};
use inflow_domain::validate::utc_now;
use inflow_domain::{AiOutputLanguage, ErrorCode, IwError, Locale};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_pipeline::contracts::{
    ItemRelation, Narrative, PipelineSettingValue, PipelineSettings, PipelineStage,
    PipelineStageRun, StageContext, StageDefinition, StageFailure, StageOutcome,
};
use inflow_pipeline::narrative::NarrativeUpdateStage;
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::relation::RelationBuildStage;
use inflow_pipeline::runner::{PipelineOutcome, PipelineRunner};
use inflow_pipeline::settings::default_settings;
use inflow_pipeline::store::{self, PipelineRunSnapshot};
use inflow_rag::{ChatProvider, ChatReply, ToolCall};
use inflow_storage::db::Db;
use inflow_storage::repositories;
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDataDir,
    path: PathBuf,
    db: Arc<Db>,
    queue: JobQueue,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let path = dir.path().join("infoworld.db");
        let db = Arc::new(Db::open(&path).expect("open fresh database"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self {
            _dir: dir,
            path,
            db,
            queue,
        }
    }

    fn insert(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::insert_item(transaction, item))
            .expect("insert item");
    }

    fn update(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::update_item(transaction, item))
            .expect("update item");
    }

    fn load(&self, item_id: ItemId) -> Item {
        self.db
            .read(|connection| repositories::get_item(connection, item_id, true))
            .expect("read item")
            .expect("stored item")
    }

    fn add_document(&self, item: &Item, revision: u32, text: &str) {
        let document = Document::from_parts(
            DocumentId::new_v7(),
            item.id(),
            revision,
            text,
            "test.text",
            "1",
            &"a".repeat(64),
            utc_now(),
            None,
        )
        .expect("valid document");
        self.db
            .write(|transaction| repositories::add_document(transaction, &document, item.title()))
            .expect("insert document");
    }

    fn claim(&self, item_id: ItemId) -> Job {
        self.claim_with_key(item_id, None)
    }

    fn claim_with_key(&self, item_id: ItemId, key: Option<&str>) -> Job {
        self.queue
            .enqueue(item_id, JobType::ProcessPipeline, 0, 3, key, Utc::now())
            .expect("enqueue process_pipeline");
        self.queue
            .claim_next(Utc::now(), 300, Some(JobType::ProcessPipeline))
            .expect("claim a job")
            .expect("a ready job")
    }

    fn snapshot(&self, job: &Job) -> PipelineRunSnapshot {
        self.db
            .read(|connection| store::load_snapshot(connection, &job.id().to_string()))
            .expect("read pipeline snapshot")
            .expect("pipeline snapshot")
    }

    fn link(&self, left: ItemId, right: ItemId) {
        let relation = relation_between(left, right);
        self.db
            .write(|transaction| store::insert_relation(transaction, &relation))
            .expect("insert relation");
    }

    fn narratives(&self) -> Vec<Narrative> {
        self.db
            .read(|connection| store::list_narratives(connection, 200, 0))
            .expect("list narratives")
    }

    fn narratives_for(&self, item_id: ItemId) -> Vec<Narrative> {
        self.db
            .read(|connection| store::narratives_for_item(connection, item_id))
            .expect("narratives for item")
    }

    fn narrative(&self, id: &str) -> Option<Narrative> {
        self.narratives()
            .into_iter()
            .find(|narrative| narrative.id == id)
    }

    fn seed_narrative(
        &self,
        purpose_key: &str,
        title: &str,
        item_ids: &[ItemId],
        status: &str,
        origin: &str,
    ) -> Narrative {
        let now = utc_now();
        let mut members: Vec<String> = item_ids.iter().map(ToString::to_string).collect();
        members.sort();
        let narrative = Narrative {
            id: Uuid::now_v7().to_string(),
            title: title.to_owned(),
            purpose_key: purpose_key.to_owned(),
            purpose: "测试用途".to_owned(),
            summary: "测试摘要".to_owned(),
            status: status.to_owned(),
            origin: origin.to_owned(),
            algorithm_version: 1,
            revision: 1,
            item_ids: members,
            created_at: now,
            updated_at: now,
        };
        self.db
            .write(|transaction| store::insert_narrative(transaction, &narrative))
            .expect("seed narrative");
        narrative
    }
}

fn item_with(title: &str, category: Option<&str>, tags: &[&str]) -> Item {
    let tags: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
    Item::new(ItemId::new_v7(), title)
        .expect("valid item")
        .with_category(category)
        .expect("valid category")
        .with_tags(&tags)
        .expect("valid tags")
}

fn item_with_cloud(
    title: &str,
    category: Option<&str>,
    tags: &[&str],
    cloud_policy: CloudPolicy,
) -> Item {
    item_with(title, category, tags).with_cloud_policy(cloud_policy)
}

fn relation_between(left: ItemId, right: ItemId) -> ItemRelation {
    let mut endpoints = [left.to_string(), right.to_string()];
    endpoints.sort();
    let now = utc_now();
    let mut evidence = JsonMap::new();
    evidence.insert(
        "shared_category".to_owned(),
        Value::String("测试".to_owned()),
    );
    evidence.insert(
        "shared_tags".to_owned(),
        Value::Array(vec![Value::String("测试标签".to_owned())]),
    );
    ItemRelation {
        id: Uuid::now_v7().to_string(),
        from_item_id: endpoints[0].clone(),
        to_item_id: endpoints[1].clone(),
        kind: "related_to".to_owned(),
        origin: "pipeline".to_owned(),
        score: 0.6,
        evidence,
        source_revision: 1,
        created_at: now,
        updated_at: now,
    }
}

// ---------------------------------------------------------------------------
// fake provider
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RecordedCall {
    messages: Vec<JsonMap>,
    tools: Option<Vec<JsonMap>>,
}

type Router = Arc<dyn Fn(&[JsonMap]) -> inflow_domain::Result<ChatReply> + Send + Sync>;

struct FakeProvider {
    available: bool,
    replies: Mutex<VecDeque<inflow_domain::Result<ChatReply>>>,
    calls: Mutex<Vec<RecordedCall>>,
    before_reply: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    router: Option<Router>,
}

impl FakeProvider {
    /// A fake provider whose next reply is the given scripted reply.
    fn replying(reply: &ChatReply) -> Self {
        Self::with_replies(vec![Ok(reply.clone())])
    }

    /// A fake provider that answers with plain text only (no tool call): the
    /// protocol failure path of the tool-only contract.
    fn text_only(text: &str) -> Self {
        Self::with_replies(vec![reply_text(Some(text))])
    }

    fn with_replies(replies: Vec<inflow_domain::Result<ChatReply>>) -> Self {
        Self {
            available: true,
            replies: Mutex::new(replies.into()),
            calls: Mutex::new(Vec::new()),
            before_reply: Mutex::new(None),
            router: None,
        }
    }

    fn unavailable() -> Self {
        Self {
            available: false,
            replies: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
            before_reply: Mutex::new(None),
            router: None,
        }
    }

    fn with_router<F>(router: F) -> Self
    where
        F: Fn(&[JsonMap]) -> inflow_domain::Result<ChatReply> + Send + Sync + 'static,
    {
        Self {
            available: true,
            replies: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
            before_reply: Mutex::new(None),
            router: Some(Arc::new(router)),
        }
    }

    fn with_effect(mut self, effect: impl FnOnce() + Send + 'static) -> Self {
        self.before_reply = Mutex::new(Some(Box::new(effect)));
        self
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("calls lock").len()
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl ChatProvider for FakeProvider {
    fn provider_id(&self) -> &str {
        "fake-narrator"
    }

    fn model(&self) -> &str {
        "fake-narrative-v1"
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        self.available
    }

    fn chat(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
    ) -> inflow_domain::Result<ChatReply> {
        assert!(
            self.available,
            "an unavailable provider must never be called"
        );
        self.calls.lock().expect("calls lock").push(RecordedCall {
            messages: messages.to_vec(),
            tools: tools.map(<[JsonMap]>::to_vec),
        });
        if let Some(effect) = self.before_reply.lock().expect("effect lock").take() {
            effect();
        }
        if let Some(router) = &self.router {
            return router(messages);
        }
        self.replies
            .lock()
            .expect("replies lock")
            .pop_front()
            .expect("scripted reply")
    }
}

fn reply_text(text: Option<&str>) -> inflow_domain::Result<ChatReply> {
    Ok(ChatReply {
        text: text.map(ToOwned::to_owned),
        tool_calls: Vec::new(),
    })
}

/// One scripted tool call; `arguments` must be a JSON object.
fn tool_call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: arguments
            .as_object()
            .expect("tool arguments are an object")
            .clone(),
    }
}

/// A reply carrying exactly the given tool calls and no text.
fn reply_tool_calls(calls: Vec<ToolCall>) -> ChatReply {
    ChatReply {
        text: None,
        tool_calls: calls,
    }
}

fn shared(fake: &Arc<FakeProvider>) -> Option<Arc<dyn ChatProvider>> {
    let concrete: Arc<FakeProvider> = Arc::clone(fake);
    let provider: Arc<dyn ChatProvider> = concrete;
    Some(provider)
}

// ---------------------------------------------------------------------------
// registries, settings, runners
// ---------------------------------------------------------------------------

fn narrative_registry() -> PipelineRegistry {
    let mut registry = PipelineRegistry::new();
    registry
        .register(NarrativeUpdateStage::new())
        .expect("register narrative update");
    registry
}

fn relation_narrative_registry() -> PipelineRegistry {
    let mut registry = PipelineRegistry::new();
    registry
        .register(RelationBuildStage::new())
        .expect("register relation build");
    registry
        .register(NarrativeUpdateStage::new())
        .expect("register narrative update");
    registry
}

fn settings_for(
    registry: &PipelineRegistry,
    max_narratives: f64,
    max_items: f64,
    allow_cloud: bool,
    relation_enabled: bool,
) -> PipelineSettings {
    let mut settings = default_settings(&registry.definitions());
    for stage in &mut settings.stages {
        match stage.id.as_str() {
            "narrative_update" => {
                stage.options.insert(
                    "max_narratives".to_owned(),
                    PipelineSettingValue::Number(max_narratives),
                );
                stage.options.insert(
                    "max_items".to_owned(),
                    PipelineSettingValue::Number(max_items),
                );
                stage.options.insert(
                    "allow_cloud".to_owned(),
                    PipelineSettingValue::Bool(allow_cloud),
                );
            }
            "relation_build" => stage.enabled = relation_enabled,
            _ => {}
        }
    }
    settings
}

fn default_narrative_settings(registry: &PipelineRegistry) -> PipelineSettings {
    settings_for(registry, 4.0, 12.0, false, true)
}

fn make_runner(
    fixture: &Fixture,
    registry: &PipelineRegistry,
    settings: &PipelineSettings,
    provider: Option<Arc<dyn ChatProvider>>,
    remote: bool,
) -> PipelineRunner {
    PipelineRunner::new(
        Arc::clone(&fixture.db),
        registry.clone(),
        settings.clone(),
        provider,
        remote,
    )
}

fn execute(
    fixture: &Fixture,
    job: &Job,
    registry: &PipelineRegistry,
    settings: &PipelineSettings,
    provider: Option<Arc<dyn ChatProvider>>,
    remote: bool,
) -> std::result::Result<PipelineOutcome, StageFailure> {
    make_runner(fixture, registry, settings, provider, remote).execute(job)
}

// ---------------------------------------------------------------------------
// reply helpers
// ---------------------------------------------------------------------------

fn proposal(
    purpose_key: &str,
    title: &str,
    purpose: &str,
    summary: &str,
    item_ids: &[ItemId],
) -> Value {
    json!({
        "purpose_key": purpose_key,
        "title": title,
        "purpose": purpose,
        "summary": summary,
        "item_ids": item_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
    })
}

/// A plain-text reply (no tool call): the tool-only contract rejects it.
fn text_reply(text: &str) -> ChatReply {
    ChatReply {
        text: Some(text.to_owned()),
        tool_calls: Vec::new(),
    }
}

/// A `submit_narratives` tool reply carrying arbitrary arguments.
fn reply_arguments(arguments: Value) -> ChatReply {
    ChatReply {
        text: None,
        tool_calls: vec![tool_call(
            "call-submit-narratives",
            "submit_narratives",
            arguments,
        )],
    }
}

fn reply_with(narratives: Vec<Value>) -> ChatReply {
    reply_arguments(json!({ "narratives": narratives }))
}

/// The tool names one recorded call declared (empty when none were passed).
fn declared_tool_names(call: &RecordedCall) -> Vec<String> {
    call.tools
        .as_ref()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| {
                    tool.get("function")
                        .and_then(|function| function.get("name"))
                        .and_then(Value::as_str)
                })
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn user_payload(call: &RecordedCall) -> Value {
    let content = call.messages[1]
        .get("content")
        .and_then(Value::as_str)
        .expect("user message content");
    let start = content.find('{').expect("JSON payload start");
    serde_json::from_str(&content[start..]).expect("user payload JSON")
}

fn payload_item_ids(payload: &Value) -> Vec<String> {
    payload["untrusted_data"]["items"]
        .as_array()
        .expect("items array")
        .iter()
        .map(|item| item["item_id"].as_str().expect("item id string").to_owned())
        .collect()
}

fn sorted_ids(ids: &[ItemId]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    ids.sort();
    ids
}

// ---------------------------------------------------------------------------
// snapshot assertions
// ---------------------------------------------------------------------------

fn stage_row<'a>(snapshot: &'a PipelineRunSnapshot, stage_id: &str) -> &'a PipelineStageRun {
    snapshot
        .stage_runs
        .iter()
        .find(|run| run.stage_id == stage_id)
        .unwrap_or_else(|| panic!("{stage_id} stage run"))
}

fn stage_attempt_row<'a>(
    snapshot: &'a PipelineRunSnapshot,
    stage_id: &str,
    attempt: u32,
) -> &'a PipelineStageRun {
    snapshot
        .stage_runs
        .iter()
        .find(|run| run.stage_id == stage_id && run.attempt == attempt)
        .unwrap_or_else(|| panic!("{stage_id} stage run for attempt {attempt}"))
}

fn result_string<'a>(stage: &'a PipelineStageRun, key: &str) -> &'a str {
    stage
        .result
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("result field {key} is a string"))
}

fn result_strings(stage: &PipelineStageRun, key: &str) -> Vec<String> {
    stage
        .result
        .get(key)
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("result field {key} is an array"))
        .iter()
        .map(|value| {
            value
                .as_str()
                .unwrap_or_else(|| panic!("result field {key} contains a string"))
                .to_owned()
        })
        .collect()
}

fn result_u64(stage: &PipelineStageRun, key: &str) -> u64 {
    stage
        .result
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("result field {key} is an unsigned integer"))
}

fn logs_for<'a>(
    snapshot: &'a PipelineRunSnapshot,
    event: &str,
) -> Vec<&'a inflow_pipeline::contracts::PipelineLogEntry> {
    snapshot
        .logs
        .iter()
        .filter(|log| log.event == event)
        .collect()
}

fn narrative_ids(snapshot: &PipelineRunSnapshot) -> Vec<String> {
    let stage = stage_row(snapshot, "narrative_update");
    result_strings(stage, "narrative_ids")
}

// ---------------------------------------------------------------------------
// example 1: same repository, different files -> software project narrative
// ---------------------------------------------------------------------------

#[test]
fn same_repository_files_create_a_software_project_narrative() {
    let fixture = Fixture::new();
    let main = item_with("信息流主程序", Some("技术/软件"), &["rust", "inflow"]);
    let library = item_with("信息流领域库", Some("技术/软件"), &["rust", "inflow"]);
    let manifest = item_with("信息流构建清单", Some("技术/软件"), &["rust", "inflow"]);
    for item in [&main, &library, &manifest] {
        fixture.insert(item);
        fixture.add_document(item, 1, &format!("{} 的本地实现正文", item.title()));
    }

    let reply = reply_with(vec![proposal(
        "software_project",
        "信息流项目开发",
        "跟踪该项目的用途与开发现状",
        "这些文件共同实现本地信息处理。",
        &[main.id(), library.id(), manifest.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(main.id());

    let outcome = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect("narrative pipeline completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(fake.call_count(), 1);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.decision.as_deref(), Some("continue"));
    assert_eq!(result_string(stage, "outcome"), "updated");
    assert_eq!(
        result_strings(stage, "affected_item_ids"),
        sorted_ids(&[main.id(), library.id(), manifest.id()])
    );
    assert_eq!(result_u64(stage, "created_count"), 1);
    assert_eq!(narrative_ids(&snapshot).len(), 1);
    assert_eq!(logs_for(&snapshot, "narrative_completed").len(), 1);

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    let narrative = &narratives[0];
    assert_eq!(narrative.title, "信息流项目开发");
    assert_eq!(narrative.purpose_key, "software_project");
    assert_eq!(narrative.status, "active");
    assert_eq!(narrative.origin, "agent");
    assert_eq!(narrative.revision, 1);
    assert_eq!(narrative.algorithm_version, 1);
    assert_eq!(
        narrative.item_ids,
        sorted_ids(&[main.id(), library.id(), manifest.id()])
    );
    assert_eq!(narrative.created_at, narrative.updated_at);
    assert_eq!(narrative.created_at.timestamp_subsec_nanos() % 1000, 0);

    let rendered = format!("{snapshot:?}");
    for marker in ["本地实现正文", "信息流主程序", "信息流领域库"] {
        assert!(
            !rendered.contains(marker),
            "the persisted stage state leaked item content: {marker}"
        );
    }

    let calls = fake.calls();
    // The stage declares exactly its controlled submission tool and nothing else.
    let declared = declared_tool_names(&calls[0]);
    assert_eq!(declared, vec!["submit_narratives"], "{declared:?}");
    let payload = user_payload(&calls[0]);
    assert_eq!(
        payload["untrusted_data"]["target_item_id"].as_str(),
        Some(main.id().to_string().as_str())
    );
    assert_eq!(payload_item_ids(&payload).len(), 3);
    for item in payload["untrusted_data"]["items"]
        .as_array()
        .expect("items")
    {
        assert!(item["title"].as_str().is_some());
        assert_eq!(item["category"].as_str(), Some("技术/软件"));
        assert_eq!(item["revision"].as_u64(), Some(1));
        assert!(item["body_excerpt"].as_str().is_some());
        assert!(item["relations"].as_array().is_some());
    }
}

// ---------------------------------------------------------------------------
// example 2: city location + flight + weather -> travel narrative
// ---------------------------------------------------------------------------

#[test]
fn city_flight_and_weather_create_a_travel_plan_narrative() {
    let fixture = Fixture::new();
    let location = item_with("上海外滩", Some("旅行/上海"), &["上海", "出差"]);
    let flight = item_with("上海机票", Some("旅行/上海"), &["上海", "出差"]);
    let weather = item_with("上海天气预报", Some("旅行/上海"), &["上海", "出差"]);
    for item in [&location, &flight, &weather] {
        fixture.insert(item);
        fixture.add_document(item, 1, &format!("{} 行程信息", item.title()));
    }

    let reply = reply_with(vec![proposal(
        "travel",
        "上海出差安排",
        "安排这次上海出差的交通、地点与天气",
        "机票、地点和天气共同组成同一趟出行。",
        &[location.id(), flight.id(), weather.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(location.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("travel narrative completes"),
        PipelineOutcome::Completed
    );

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    assert_eq!(narratives[0].purpose_key, "travel");
    assert_eq!(narratives[0].title, "上海出差安排");
    assert_eq!(
        narratives[0].item_ids,
        sorted_ids(&[location.id(), flight.id(), weather.id()])
    );
    assert_eq!(
        fixture.narratives_for(location.id()),
        narratives,
        "the item read must return the same narrative"
    );
}

// ---------------------------------------------------------------------------
// many-to-many: one item belongs to two narratives
// ---------------------------------------------------------------------------

#[test]
fn one_item_can_belong_to_two_different_purpose_narratives() {
    let fixture = Fixture::new();
    let shared_item = item_with("Alpha 项目资料", Some("技术/软件"), &["alpha"]);
    let code = item_with("Alpha 代码", Some("技术/软件"), &["alpha"]);
    let trip = item_with("北京机票", Some("旅行/北京"), &["alpha"]);
    for item in [&shared_item, &code, &trip] {
        fixture.insert(item);
    }
    fixture.link(shared_item.id(), code.id());
    fixture.link(shared_item.id(), trip.id());

    let reply = reply_with(vec![
        proposal(
            "software_project",
            "Alpha 项目",
            "跟踪 Alpha 的开发",
            "Alpha 正在开发中。",
            &[shared_item.id(), code.id()],
        ),
        proposal(
            "business_trip",
            "北京出差",
            "准备去北京出差",
            "机票与项目资料指向同一趟出差。",
            &[shared_item.id(), trip.id()],
        ),
    ]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(shared_item.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("two narratives complete"),
        PipelineOutcome::Completed
    );

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 2);
    let memberships = fixture.narratives_for(shared_item.id());
    assert_eq!(memberships.len(), 2);
    let purposes: Vec<&str> = narratives
        .iter()
        .map(|narrative| narrative.purpose_key.as_str())
        .collect();
    assert!(purposes.contains(&"software_project"));
    assert!(purposes.contains(&"business_trip"));
    for narrative in &narratives {
        assert!(narrative.item_ids.contains(&shared_item.id().to_string()));
    }
}

// ---------------------------------------------------------------------------
// growth: same purpose keeps the UUID and replaces the member set
// ---------------------------------------------------------------------------

#[test]
fn component_growth_reuses_the_uuid_and_updates_members() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha 主文件", Some("技术/软件"), &["alpha"]);
    let beta = item_with("Alpha 辅助文件", Some("技术/软件"), &["alpha"]);
    let gamma = item_with("Alpha 测试文件", Some("技术/软件"), &["alpha"]);
    for item in [&alpha, &beta, &gamma] {
        fixture.insert(item);
    }
    fixture.link(alpha.id(), beta.id());
    fixture.link(alpha.id(), gamma.id());
    let seeded = fixture.seed_narrative(
        "software_project",
        "旧的 Alpha 项目",
        &[alpha.id(), beta.id()],
        "active",
        "agent",
    );

    let reply = reply_with(vec![proposal(
        "  Software Project ",
        "Alpha 项目开发",
        "跟踪 Alpha 的用途与开发现状",
        "组件增长后加入了测试文件。",
        &[alpha.id(), beta.id(), gamma.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("growth completes"),
        PipelineOutcome::Completed
    );

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1, "the matched narrative is reused");
    let narrative = &narratives[0];
    assert_eq!(narrative.id, seeded.id);
    assert_eq!(narrative.purpose_key, "software_project");
    assert_eq!(narrative.title, "Alpha 项目开发");
    assert_eq!(narrative.revision, 2);
    assert_eq!(narrative.status, "active");
    assert_eq!(
        narrative.created_at, seeded.created_at,
        "reconciliation keeps the original creation time"
    );
    assert_eq!(
        narrative.item_ids,
        sorted_ids(&[alpha.id(), beta.id(), gamma.id()])
    );
}

// ---------------------------------------------------------------------------
// shrink: empty narrative deleted, outside members keep the narrative stale
// ---------------------------------------------------------------------------

#[test]
fn shrink_deletes_empty_narratives_and_preserves_outside_members() {
    let fixture = Fixture::new();
    let current = item_with("当前旧条目", Some("旧项目"), &["旧标签"]);
    let old_neighbour = item_with("旧邻居", Some("旧项目"), &["旧标签"]);
    let outside = item_with("范围外条目", Some("其他"), &["其他"]);
    for item in [&current, &old_neighbour, &outside] {
        fixture.insert(item);
    }
    fixture.link(current.id(), old_neighbour.id());
    let empty = fixture.seed_narrative(
        "old_project",
        "将被清空的叙事",
        &[current.id(), old_neighbour.id()],
        "active",
        "agent",
    );
    let mixed = fixture.seed_narrative(
        "mixed_purpose",
        "保留范围外成员的叙事",
        &[current.id(), outside.id()],
        "active",
        "agent",
    );
    let manual = fixture.seed_narrative(
        "manual",
        "人工叙事",
        &[current.id(), outside.id()],
        "active",
        "user",
    );

    // Revision 2 no longer shares anything with the old neighbour, so the
    // relation stage removes the old edge and creates no new one.
    let updated = fixture
        .load(current.id())
        .with_current_revision(2)
        .expect("revision 2")
        .with_category(Some("新项目"))
        .expect("category")
        .with_tags(&["新标签".to_owned()])
        .expect("tags");
    fixture.update(&updated);

    let current_id = current.id();
    let reply = reply_with(vec![proposal(
        "standalone_note",
        "当前条目的独立叙事",
        "记录当前条目本身的用途",
        "该条目不再与旧邻居相连，仍然单独成篇。",
        &[current_id],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim_with_key(current.id(), Some("narrative-shrink"));

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("shrink completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fake.call_count(),
        1,
        "the isolated target still gets one standalone call"
    );

    let snapshot = fixture.snapshot(&job);
    let skips = logs_for(&snapshot, "narrative_component_skipped");
    assert_eq!(
        skips.len(),
        1,
        "only the isolated non-target affected member is skipped"
    );
    assert_eq!(
        skips[0].data.get("member_count").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        skips[0].data.get("reason").and_then(Value::as_str),
        Some("insufficient_eligible_items")
    );
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(result_string(stage, "outcome"), "updated");
    assert_eq!(result_u64(stage, "created_count"), 1);
    assert_eq!(result_u64(stage, "deleted_count"), 1);
    assert_eq!(result_u64(stage, "staled_count"), 1);
    assert!(fixture.narrative(&empty.id).is_none());
    let standalone = fixture
        .narratives()
        .into_iter()
        .find(|narrative| narrative.purpose_key == "standalone_note")
        .expect("the standalone narrative was created");
    assert_eq!(standalone.item_ids, vec![current_id.to_string()]);
    assert_eq!(standalone.status, "active");
    let mixed_after = fixture
        .narrative(&mixed.id)
        .expect("the mixed narrative remains");
    assert_eq!(mixed_after.status, "stale");
    assert_eq!(mixed_after.item_ids, vec![outside.id().to_string()]);
    assert_eq!(
        mixed_after.revision, 1,
        "cleanup does not pretend to be a model update"
    );
    let manual_after = fixture
        .narrative(&manual.id)
        .expect("the user narrative remains");
    assert_eq!(manual_after.status, "active");
    assert_eq!(
        manual_after.item_ids,
        sorted_ids(&[current.id(), outside.id()])
    );
}

// ---------------------------------------------------------------------------
// split / two components in one pass
// ---------------------------------------------------------------------------

#[test]
fn split_components_are_processed_separately_and_keep_the_matching_uuid() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", Some("新项目"), &["alpha-shared"]);
    let beta = item_with("Beta", Some("新项目"), &["alpha-shared"]);
    let gamma = item_with("Gamma", Some("归档项目"), &["archive"]);
    let delta = item_with("Delta", Some("归档项目"), &["archive"]);
    for item in [&alpha, &beta, &gamma, &delta] {
        fixture.insert(item);
    }
    // The graph starts as one four-item component; when Alpha is rebuilt the
    // Alpha/Beta side splits from the Gamma/Delta side.
    fixture.link(alpha.id(), beta.id());
    fixture.link(alpha.id(), gamma.id());
    fixture.link(alpha.id(), delta.id());
    fixture.link(gamma.id(), delta.id());
    let seeded = fixture.seed_narrative(
        "software_project",
        "旧的联合叙事",
        &[alpha.id(), beta.id(), gamma.id(), delta.id()],
        "active",
        "agent",
    );

    let alpha_id = alpha.id();
    let beta_id = beta.id();
    let gamma_id = gamma.id();
    let delta_id = delta.id();
    let fake = Arc::new(FakeProvider::with_router(move |messages| {
        let call = RecordedCall {
            messages: messages.to_vec(),
            tools: None,
        };
        let payload = user_payload(&call);
        let ids = payload_item_ids(&payload);
        if ids.contains(&gamma_id.to_string()) && ids.contains(&delta_id.to_string()) {
            return Ok(reply_with(vec![proposal(
                "archive_project",
                "归档项目",
                "整理归档资料",
                "这组信息用于归档。",
                &[gamma_id, delta_id],
            )]));
        }
        assert!(
            ids.contains(&alpha_id.to_string()) && ids.contains(&beta_id.to_string()),
            "unexpected component: {ids:?}"
        );
        Ok(reply_with(vec![proposal(
            "software_project",
            "Alpha/Beta 项目",
            "跟踪 Alpha 与 Beta 的开发",
            "组件拆分后仍保留项目用途。",
            &[alpha_id, beta_id],
        )]))
    }));
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("split components complete"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fake.call_count(),
        2,
        "each component is one separate model call"
    );

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 2);
    let reused = fixture
        .narrative(&seeded.id)
        .expect("the matching narrative keeps its UUID");
    assert_eq!(reused.purpose_key, "software_project");
    assert_eq!(reused.item_ids, sorted_ids(&[alpha.id(), beta.id()]));
    assert_eq!(reused.revision, 2);
    let archive = narratives
        .iter()
        .find(|narrative| narrative.purpose_key == "archive_project")
        .expect("the second component created a new narrative");
    assert_ne!(archive.id, seeded.id);
    assert_eq!(archive.item_ids, sorted_ids(&[gamma.id(), delta.id()]));
    assert_eq!(archive.revision, 1);
    assert!(
        narratives
            .iter()
            .all(|narrative| narrative.status == "active"),
        "no stale members remain after the split"
    );
}

// ---------------------------------------------------------------------------
// isolated target: one standalone narrative
// ---------------------------------------------------------------------------

#[test]
fn isolated_target_creates_a_single_standalone_narrative() {
    let fixture = Fixture::new();
    let lonely = item_with("孤立条目", Some("归档"), &["solo"]);
    fixture.insert(&lonely);
    fixture.add_document(&lonely, 1, "孤立条目的本地正文。");
    let lonely_id = lonely.id();
    let reply = reply_with(vec![proposal(
        "archive_note",
        "孤立条目叙事",
        "记录这条孤立信息本身的用途",
        "这条信息没有动态关系，但仍然单独成篇。",
        &[lonely_id],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(lonely_id);

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("a relation-less pipeline still narrates the target"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fake.call_count(),
        1,
        "an isolated target gets exactly one standalone model call"
    );

    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.decision.as_deref(), Some("continue"));
    assert_eq!(
        result_string(stage, "outcome"),
        "updated",
        "a completed standalone call never reports no_relations"
    );
    assert_eq!(
        stage.result.get("standalone").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(result_u64(stage, "created_count"), 1);
    assert_eq!(
        result_u64(stage, "relation_count"),
        0,
        "the standalone pass truthfully reports zero relations"
    );
    assert_eq!(narrative_ids(&snapshot).len(), 1);
    let completed = logs_for(&snapshot, "narrative_completed");
    assert_eq!(completed.len(), 1);
    assert_eq!(
        completed[0]
            .data
            .get("relation_count")
            .and_then(Value::as_u64),
        Some(0)
    );
    assert_eq!(
        completed[0].data.get("standalone").and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        logs_for(&snapshot, "narrative_component_skipped").is_empty(),
        "the target component is never skipped"
    );

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    let narrative = &narratives[0];
    assert_eq!(narrative.item_ids, vec![lonely_id.to_string()]);
    assert_eq!(narrative.status, "active");
    assert_eq!(narrative.origin, "agent");
    assert_eq!(narrative.revision, 1);
    assert_eq!(narrative.purpose_key, "archive_note");
    assert_eq!(fixture.narratives_for(lonely_id), narratives);

    // The prompt must be explicit about a single narrative and may only
    // reference the one target item.
    let calls = fake.calls();
    let declared = declared_tool_names(&calls[0]);
    assert_eq!(declared, vec!["submit_narratives"], "{declared:?}");
    let system = calls[0].messages[0]
        .get("content")
        .and_then(Value::as_str)
        .expect("system content");
    assert!(
        system.contains("exactly 1 narrative"),
        "the standalone prompt must ask for exactly one narrative: {system}"
    );
    assert!(
        system.contains(&lonely_id.to_string()),
        "the standalone prompt must name the only allowed item id: {system}"
    );
    let payload = user_payload(&calls[0]);
    assert_eq!(
        payload["untrusted_data"]["target_item_id"].as_str(),
        Some(lonely_id.to_string().as_str())
    );
    assert_eq!(payload_item_ids(&payload), vec![lonely_id.to_string()]);
    assert!(
        payload["untrusted_data"]["items"][0]["relations"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "the standalone prompt carries no relation evidence"
    );

    // The declared schema mirrors the standalone contract: exactly one
    // narrative referencing exactly the single target.
    let tool = calls[0]
        .tools
        .as_ref()
        .and_then(|tools| tools.first())
        .expect("the submission tool schema");
    let parameters = &tool["function"]["parameters"];
    assert_eq!(tool["function"]["name"], "submit_narratives");
    let narratives = &parameters["properties"]["narratives"];
    assert_eq!(narratives["minItems"], json!(1));
    assert_eq!(narratives["maxItems"], json!(1));
    let item_ids = &narratives["items"]["properties"]["item_ids"];
    assert_eq!(item_ids["minItems"], json!(1));
    assert_eq!(item_ids["maxItems"], json!(1));
}

#[test]
fn standalone_rerun_is_idempotent_and_updates_the_same_narrative() {
    let fixture = Fixture::new();
    let lonely = item_with("孤立条目", Some("归档"), &["solo"]);
    fixture.insert(&lonely);
    let lonely_id = lonely.id();
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);

    let first_reply = reply_with(vec![proposal(
        "archive_note",
        "孤立条目叙事",
        "记录用途",
        "第一次摘要。",
        &[lonely_id],
    )]);
    let first_fake = Arc::new(FakeProvider::replying(&first_reply));
    let first_job = fixture.claim_with_key(lonely_id, Some("standalone-first"));
    assert_eq!(
        execute(
            &fixture,
            &first_job,
            &registry,
            &settings,
            shared(&first_fake),
            false
        )
        .expect("the first standalone pass completes"),
        PipelineOutcome::Completed
    );
    let created = fixture.narratives();
    assert_eq!(created.len(), 1);
    let original = created[0].clone();
    assert_eq!(original.item_ids, vec![lonely_id.to_string()]);

    // The exact same reply must not create a second narrative.
    let second_fake = Arc::new(FakeProvider::replying(&first_reply));
    let second_job = fixture.claim_with_key(lonely_id, Some("standalone-second"));
    assert_eq!(
        execute(
            &fixture,
            &second_job,
            &registry,
            &settings,
            shared(&second_fake),
            false
        )
        .expect("the repeated standalone pass completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(second_fake.call_count(), 1);
    let second_snapshot = fixture.snapshot(&second_job);
    let second_stage = stage_row(&second_snapshot, "narrative_update");
    assert_eq!(
        result_string(second_stage, "outcome"),
        "unchanged",
        "an unchanged standalone rerun is not no_relations"
    );
    assert_eq!(result_u64(second_stage, "created_count"), 0);
    assert_eq!(result_u64(second_stage, "updated_count"), 0);
    assert_eq!(
        narrative_ids(&second_snapshot),
        vec![original.id.clone()],
        "the unchanged rerun reports the existing narrative"
    );
    let after_second = fixture.narratives();
    assert_eq!(
        after_second.len(),
        1,
        "a rerun must not duplicate the standalone narrative"
    );
    assert_eq!(after_second[0].id, original.id);
    assert_eq!(
        after_second[0].revision, 1,
        "an unchanged reply is not a rewrite"
    );

    // A changed reply updates that same narrative in place.
    let changed_reply = reply_with(vec![proposal(
        "archive_note",
        "改名后的孤立条目叙事",
        "记录用途",
        "第二次摘要。",
        &[lonely_id],
    )]);
    let third_fake = Arc::new(FakeProvider::replying(&changed_reply));
    let third_job = fixture.claim_with_key(lonely_id, Some("standalone-third"));
    assert_eq!(
        execute(
            &fixture,
            &third_job,
            &registry,
            &settings,
            shared(&third_fake),
            false
        )
        .expect("the changed standalone pass completes"),
        PipelineOutcome::Completed
    );
    let third_snapshot = fixture.snapshot(&third_job);
    let third_stage = stage_row(&third_snapshot, "narrative_update");
    assert_eq!(result_string(third_stage, "outcome"), "updated");
    assert_eq!(result_u64(third_stage, "created_count"), 0);
    assert_eq!(result_u64(third_stage, "updated_count"), 1);
    let after_third = fixture.narratives();
    assert_eq!(after_third.len(), 1);
    assert_eq!(
        after_third[0].id, original.id,
        "the changed reply updates the same narrative id"
    );
    assert_eq!(after_third[0].title, "改名后的孤立条目叙事");
    assert_eq!(after_third[0].summary, "第二次摘要。");
    assert_eq!(after_third[0].revision, 2);
    assert_eq!(after_third[0].item_ids, vec![lonely_id.to_string()]);
    assert_eq!(after_third[0].created_at, original.created_at);
}

#[test]
fn standalone_proposal_never_overwrites_a_multi_member_narrative() {
    let fixture = Fixture::new();
    let lonely = item_with("孤立条目", Some("归档"), &["solo"]);
    let partner = item_with("旧伙伴条目", Some("归档"), &["solo"]);
    fixture.insert(&lonely);
    fixture.insert(&partner);
    let lonely_id = lonely.id();
    let partner_id = partner.id();
    let seeded = fixture.seed_narrative(
        "archive_note",
        "旧的多成员叙事",
        &[lonely_id, partner_id],
        "active",
        "agent",
    );

    let reply = reply_with(vec![proposal(
        "archive_note",
        "孤立条目叙事",
        "记录这条孤立信息的用途",
        "只有目标条目单独成篇。",
        &[lonely_id],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    // Without a relation stage result the writable range is the current item
    // alone, so the seeded partner member survives outside it.
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(lonely_id);

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("the standalone detach completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(result_u64(stage, "created_count"), 1);
    assert_eq!(result_u64(stage, "staled_count"), 1);
    assert_eq!(result_u64(stage, "deleted_count"), 0);

    let narratives = fixture.narratives();
    assert_eq!(
        narratives.len(),
        2,
        "the standalone proposal created its own narrative"
    );
    let created = narratives
        .iter()
        .find(|narrative| narrative.id != seeded.id)
        .expect("the new standalone narrative");
    assert_eq!(created.purpose_key, "archive_note");
    assert_eq!(created.item_ids, vec![lonely_id.to_string()]);
    assert_eq!(created.status, "active");
    let old = fixture
        .narrative(&seeded.id)
        .expect("the multi-member narrative survives without the target");
    assert_eq!(old.item_ids, vec![partner_id.to_string()]);
    assert_eq!(old.status, "stale");
    assert_eq!(old.revision, 1, "cleanup is not a model update");
    assert_eq!(
        fixture.narratives_for(lonely_id).len(),
        1,
        "the target left the old multi-member narrative"
    );
}

#[test]
fn isolated_non_target_affected_member_is_skipped_without_an_extra_call() {
    let fixture = Fixture::new();
    let target = item_with("当前条目", Some("旧项目"), &["旧标签"]);
    let neighbour = item_with("旧邻居", Some("旧项目"), &["旧标签"]);
    fixture.insert(&target);
    fixture.insert(&neighbour);
    fixture.link(target.id(), neighbour.id());
    let target_id = target.id();
    let neighbour_id = neighbour.id();

    // Revision 2 shares nothing with the old neighbour, so `relation_build`
    // removes the only edge: the target becomes isolated while the old
    // neighbour stays in the affected range without being the target.
    let updated = fixture
        .load(target_id)
        .with_current_revision(2)
        .expect("revision 2")
        .with_category(Some("新项目"))
        .expect("category")
        .with_tags(&["新标签".to_owned()])
        .expect("tags");
    fixture.update(&updated);

    let reply = reply_with(vec![proposal(
        "standalone_note",
        "当前条目叙事",
        "记录当前条目本身的用途",
        "当前条目单独成篇。",
        &[target_id],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim_with_key(target_id, Some("standalone-non-target-scope"));

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("the rebuilt scope completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fake.call_count(),
        1,
        "only the target component may call the model"
    );
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(
        result_strings(stage, "affected_item_ids"),
        sorted_ids(&[target_id, neighbour_id])
    );
    let skips = logs_for(&snapshot, "narrative_component_skipped");
    assert_eq!(
        skips.len(),
        1,
        "the isolated non-target affected member is skipped"
    );
    assert_eq!(
        skips[0].data.get("member_count").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        skips[0].data.get("reason").and_then(Value::as_str),
        Some("insufficient_eligible_items")
    );
    let calls = fake.calls();
    assert_eq!(
        payload_item_ids(&user_payload(&calls[0])),
        vec![target_id.to_string()],
        "the non-target member never enters the prompt"
    );
    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    assert_eq!(narratives[0].item_ids, vec![target_id.to_string()]);
}

#[test]
fn isolated_target_still_respects_provider_and_cloud_gates() {
    let fixture = Fixture::new();
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);

    // No configured provider: the historical skip, no narrative.
    let no_provider = item_with("无模型孤立条目", None, &[]);
    fixture.insert(&no_provider);
    let job = fixture.claim(no_provider.id());
    assert_eq!(
        execute(&fixture, &job, &registry, &settings, None, false)
            .expect("the provider-less pipeline converges"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(stage.status, "skipped");
    assert_eq!(result_string(stage, "reason"), "model_unavailable");
    assert!(fixture.narratives_for(no_provider.id()).is_empty());

    // An unavailable provider is never called.
    let unavailable = Arc::new(FakeProvider::unavailable());
    let offline = item_with("离线孤立条目", None, &[]);
    fixture.insert(&offline);
    let job = fixture.claim(offline.id());
    assert_eq!(
        execute(
            &fixture,
            &job,
            &registry,
            &settings,
            shared(&unavailable),
            false
        )
        .expect("the unavailable-provider pipeline converges"),
        PipelineOutcome::Completed
    );
    assert_eq!(unavailable.call_count(), 0);
    assert!(fixture.narratives_for(offline.id()).is_empty());

    // A remote provider with a local-only target keeps the cloud skip.
    let local_only = item_with_cloud("本地限定孤立条目", None, &[], CloudPolicy::LocalOnly);
    fixture.insert(&local_only);
    let remote_settings = settings_for(&registry, 4.0, 12.0, true, true);
    let cloud_denied = Arc::new(FakeProvider::with_replies(Vec::new()));
    let job = fixture.claim(local_only.id());
    assert_eq!(
        execute(
            &fixture,
            &job,
            &registry,
            &remote_settings,
            shared(&cloud_denied),
            true
        )
        .expect("the cloud skip converges"),
        PipelineOutcome::Completed
    );
    assert_eq!(cloud_denied.call_count(), 0);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(stage.status, "skipped");
    assert_eq!(result_string(stage, "reason"), "cloud_policy_denied");
    assert!(fixture.narratives_for(local_only.id()).is_empty());

    // A cloud-allowed target under the same remote provider still gets one call.
    let cloud_ok = item_with_cloud("云端孤立条目", None, &[], CloudPolicy::CloudAllowed);
    fixture.insert(&cloud_ok);
    let cloud_id = cloud_ok.id();
    let reply = reply_with(vec![proposal(
        "cloud_note",
        "云端孤立条目叙事",
        "记录用途",
        "摘要。",
        &[cloud_id],
    )]);
    let remote = Arc::new(FakeProvider::replying(&reply));
    let job = fixture.claim(cloud_id);
    assert_eq!(
        execute(
            &fixture,
            &job,
            &registry,
            &remote_settings,
            shared(&remote),
            true
        )
        .expect("the cloud standalone pass completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(remote.call_count(), 1);
    let created = fixture.narratives_for(cloud_id);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].item_ids, vec![cloud_id.to_string()]);
}

#[test]
fn standalone_reply_must_be_exactly_one_narrative_about_the_target() {
    let fixture = Fixture::new();
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let marker = "STANDALONE-RAW-MARKER-s42";

    // Two narratives: a standalone prompt allows exactly one.
    let two_narratives_item = item_with("孤立-两条", None, &[]);
    fixture.insert(&two_narratives_item);
    let two_id = two_narratives_item.id();
    let reply = reply_with(vec![
        proposal("first", "标题一", "用途", "摘要", &[two_id]),
        proposal("second", "标题二", "用途", "摘要", &[two_id]),
    ]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let job = fixture.claim_with_key(two_id, Some("standalone-two-narratives"));
    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("two standalone narratives are rejected");
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert!(!failure.retryable);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(
        stage_row(&snapshot, "narrative_update").status,
        "failed",
        "the standalone overrun is a final failure"
    );
    assert_eq!(logs_for(&snapshot, "narrative_invalid_output").len(), 1);

    // A second item id is not in the standalone prompt.
    let extra_member_item = item_with("孤立-多余成员", None, &[]);
    let outsider = item_with("提示外条目", None, &[]);
    fixture.insert(&extra_member_item);
    fixture.insert(&outsider);
    let extra_id = extra_member_item.id();
    let reply = reply_with(vec![proposal(
        "p",
        "标题",
        "用途",
        "摘要",
        &[extra_id, outsider.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let job = fixture.claim_with_key(extra_id, Some("standalone-extra-id"));
    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a standalone reply may not reference another item");
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert!(!failure.retryable);
    assert_eq!(
        failure.error.message(),
        "the model reply referenced an item id that was not provided"
    );

    // An empty item id array is rejected.
    let empty_ids_item = item_with("孤立-空成员", None, &[]);
    fixture.insert(&empty_ids_item);
    let empty_id = empty_ids_item.id();
    let reply = reply_with(vec![json!({
        "purpose_key": "p",
        "title": "标题",
        "purpose": "用途",
        "summary": "摘要",
        "item_ids": [],
    })]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let job = fixture.claim_with_key(empty_id, Some("standalone-empty-ids"));
    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("an empty standalone membership is rejected");
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert!(!failure.retryable);
    assert_eq!(
        failure.error.message(),
        "a standalone narrative must reference exactly one item"
    );

    // A duplicated target id is still rejected.
    let duplicate_item = item_with("孤立-重复成员", None, &[]);
    fixture.insert(&duplicate_item);
    let duplicate_id = duplicate_item.id();
    let reply = reply_with(vec![proposal(
        "p",
        "标题",
        "用途",
        "摘要",
        &[duplicate_id, duplicate_id],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let job = fixture.claim_with_key(duplicate_id, Some("standalone-duplicate-id"));
    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a duplicate standalone id is rejected");
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert!(!failure.retryable);
    assert_eq!(
        failure.error.message(),
        "item_ids must not contain duplicates"
    );

    // A truncated reply keeps the retryable `invalid_json` path.
    let truncated_item = item_with("孤立-截断", None, &[]);
    fixture.insert(&truncated_item);
    let truncated_id = truncated_item.id();
    let fake = Arc::new(FakeProvider::text_only(&format!(
        "{marker} {{\"narratives\":["
    )));
    let job = fixture.claim_with_key(truncated_id, Some("standalone-truncated"));
    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a truncated standalone reply is retryable");
    assert!(failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::InvalidJson);
    assert_eq!(
        failure.error.message(),
        "model output is not a submit_narratives tool call"
    );
    assert!(
        !format!("{:?}", fixture.snapshot(&job)).contains(marker),
        "the raw standalone reply must never be persisted"
    );

    assert!(
        fixture.narratives().is_empty(),
        "a rejected standalone reply wrote a narrative row"
    );
}

// ---------------------------------------------------------------------------
// provider / cloud gating
// ---------------------------------------------------------------------------

#[test]
fn missing_or_unavailable_provider_marks_affected_narratives_stale() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", Some("技术"), &["rust"]);
    let beta = item_with("Beta", Some("技术"), &["rust"]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let seeded = fixture.seed_narrative(
        "software_project",
        "Alpha 项目",
        &[alpha.id(), beta.id()],
        "active",
        "agent",
    );
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, None, false)
            .expect("the pipeline converges without a provider"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(stage.status, "skipped");
    assert_eq!(stage.decision.as_deref(), Some("skip"));
    assert_eq!(result_string(stage, "reason"), "model_unavailable");
    assert_eq!(
        result_strings(stage, "affected_item_ids"),
        sorted_ids(&[alpha.id()]),
        "without a relation stage result only the current item is the scope"
    );
    let warnings = logs_for(&snapshot, "narrative_skipped");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].level, "warning");
    assert_eq!(
        warnings[0].data.get("reason").and_then(Value::as_str),
        Some("model_unavailable")
    );

    let after = fixture
        .narrative(&seeded.id)
        .expect("the narrative is never deleted on a skip");
    assert_eq!(after.status, "stale");
    assert_eq!(after.item_ids, seeded.item_ids);
    assert_eq!(after.revision, 1, "a skip is not a successful update");

    // An unavailable provider takes the same safe path and is never called.
    let unavailable = Arc::new(FakeProvider::unavailable());
    let second_alpha = item_with("Second Alpha", Some("技术"), &["rust"]);
    let second_beta = item_with("Second Beta", Some("技术"), &["rust"]);
    fixture.insert(&second_alpha);
    fixture.insert(&second_beta);
    fixture.link(second_alpha.id(), second_beta.id());
    let second = fixture.seed_narrative(
        "software_project",
        "Second Alpha 项目",
        &[second_alpha.id(), second_beta.id()],
        "active",
        "agent",
    );
    let second_job = fixture.claim(second_alpha.id());
    assert_eq!(
        execute(
            &fixture,
            &second_job,
            &registry,
            &settings,
            shared(&unavailable),
            false
        )
        .expect("the pipeline converges with an unavailable provider"),
        PipelineOutcome::Completed
    );
    assert_eq!(unavailable.call_count(), 0);
    let after = fixture
        .narrative(&second.id)
        .expect("the second narrative remains");
    assert_eq!(after.status, "stale");
    assert_eq!(after.item_ids, second.item_ids);
}

#[test]
fn cloud_denial_skips_remote_calls_and_preserves_members() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", Some("技术"), &["rust"]);
    let beta = item_with("Beta", Some("技术"), &["rust"]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let seeded = fixture.seed_narrative(
        "software_project",
        "Alpha 项目",
        &[alpha.id(), beta.id()],
        "active",
        "agent",
    );
    let fake = Arc::new(FakeProvider::with_replies(Vec::new()));
    let registry = narrative_registry();
    let settings = settings_for(&registry, 4.0, 12.0, true, true);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), true)
            .expect("cloud-denied pipeline converges"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 0);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(stage.status, "skipped");
    assert_eq!(result_string(stage, "reason"), "cloud_policy_denied");
    let warnings = logs_for(&snapshot, "narrative_skipped");
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0]
            .data
            .get("remote_provider")
            .and_then(Value::as_bool),
        Some(true)
    );
    let after = fixture
        .narrative(&seeded.id)
        .expect("cloud denial never clears a narrative");
    assert_eq!(after.status, "stale");
    assert_eq!(after.item_ids, seeded.item_ids);

    // The same applies when the stage itself forbids the cloud provider.
    let second_alpha = item_with_cloud(
        "Second Alpha",
        Some("技术"),
        &["rust"],
        CloudPolicy::CloudAllowed,
    );
    let second_beta = item_with_cloud(
        "Second Beta",
        Some("技术"),
        &["rust"],
        CloudPolicy::CloudAllowed,
    );
    fixture.insert(&second_alpha);
    fixture.insert(&second_beta);
    fixture.link(second_alpha.id(), second_beta.id());
    let second = fixture.seed_narrative(
        "software_project",
        "Second Alpha 项目",
        &[second_alpha.id(), second_beta.id()],
        "active",
        "agent",
    );
    let second_job = fixture.claim(second_alpha.id());
    let denied_settings = settings_for(&registry, 4.0, 12.0, false, true);
    assert_eq!(
        execute(
            &fixture,
            &second_job,
            &registry,
            &denied_settings,
            shared(&fake),
            true
        )
        .expect("stage-side cloud denial converges"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fixture.narrative(&second.id).expect("narrative").status,
        "stale"
    );
}

#[test]
fn remote_prompt_excludes_every_local_only_reference() {
    let fixture = Fixture::new();
    let alpha = item_with_cloud(
        "允许云端的 Alpha",
        Some("旅行/上海"),
        &["上海"],
        CloudPolicy::CloudAllowed,
    );
    let beta = item_with_cloud(
        "允许云端的 Beta",
        Some("旅行/上海"),
        &["上海"],
        CloudPolicy::CloudAllowed,
    );
    let hidden = item_with_cloud(
        "本地私有参考",
        Some("旅行/上海"),
        &["LOCAL_ONLY_TAG"],
        CloudPolicy::LocalOnly,
    );
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.insert(&hidden);
    fixture.add_document(&alpha, 1, "ALPHA-BODY");
    fixture.add_document(&beta, 1, "BETA-BODY");
    fixture.add_document(&hidden, 1, "HIDDEN-LOCAL-MARKER");
    let unrelated = item_with("范围外归档", None, &["archived"]);
    fixture.insert(&unrelated);
    let local_only_narrative = fixture.seed_narrative(
        "local_only_archive",
        "本地参考归档",
        &[hidden.id(), unrelated.id()],
        "active",
        "agent",
    );

    let reply = reply_with(vec![proposal(
        "travel",
        "上海行程",
        "整理上海出行",
        "只使用允许云端的条目。",
        &[alpha.id(), beta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = settings_for(&registry, 4.0, 12.0, true, true);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), true)
            .expect("filtered remote narrative completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
    let calls = fake.calls();
    let payload = user_payload(&calls[0]);
    assert_eq!(
        payload_item_ids(&payload),
        sorted_ids(&[alpha.id(), beta.id()])
    );
    let rendered = format!("{payload}");
    for needle in [
        "本地私有参考",
        "HIDDEN-LOCAL-MARKER",
        "LOCAL_ONLY_TAG",
        hidden.id().to_string().as_str(),
    ] {
        assert!(
            !rendered.contains(needle),
            "a local-only reference leaked into the prompt: {needle}"
        );
    }
    let narratives = fixture.narratives();
    let travel = narratives
        .iter()
        .find(|narrative| narrative.purpose_key == "travel")
        .expect("the remote narrative was created");
    assert_eq!(travel.item_ids, sorted_ids(&[alpha.id(), beta.id()]));
    assert!(!travel.item_ids.contains(&hidden.id().to_string()));
    let preserved = fixture
        .narrative(&local_only_narrative.id)
        .expect("a narrative touching a filtered local-only member is preserved");
    assert_eq!(preserved.status, "stale");
    assert_eq!(preserved.item_ids, local_only_narrative.item_ids);
}

#[test]
fn cloud_proposal_never_reuses_a_narrative_holding_a_blocked_local_only_member() {
    let fixture = Fixture::new();
    let alpha = item_with_cloud(
        "允许云端的 Alpha",
        Some("旅行/上海"),
        &["上海"],
        CloudPolicy::CloudAllowed,
    );
    let beta = item_with_cloud(
        "允许云端的 Beta",
        Some("旅行/上海"),
        &["上海"],
        CloudPolicy::CloudAllowed,
    );
    let hidden = item_with_cloud(
        "本地私有参考",
        Some("旅行/上海"),
        &["LOCAL_ONLY_TAG"],
        CloudPolicy::LocalOnly,
    );
    let outside = item_with("范围外成员", None, &["archived"]);
    for item in [&alpha, &beta, &hidden, &outside] {
        fixture.insert(item);
    }
    fixture.add_document(&alpha, 1, "ALPHA-BODY");
    fixture.add_document(&beta, 1, "BETA-BODY");
    fixture.add_document(&hidden, 1, "HIDDEN-LOCAL-MARKER");
    // The seeded narrative has the same purpose key and overlaps the proposal
    // through `alpha`, so before the blocked-member guard it would be reused
    // and its hidden/outside members would be dropped.
    let seeded = fixture.seed_narrative(
        "travel",
        "旧旅行叙事",
        &[alpha.id(), hidden.id(), outside.id()],
        "active",
        "agent",
    );

    let reply = reply_with(vec![proposal(
        "travel",
        "上海行程",
        "整理上海出行",
        "只使用允许云端的条目。",
        &[alpha.id(), beta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = settings_for(&registry, 4.0, 12.0, true, true);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), true)
            .expect("the blocked-preserving remote narrative completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
    let calls = fake.calls();
    let payload = user_payload(&calls[0]);
    assert_eq!(
        payload_item_ids(&payload),
        sorted_ids(&[alpha.id(), beta.id()])
    );
    let rendered = format!("{payload}");
    for needle in [
        "本地私有参考",
        "HIDDEN-LOCAL-MARKER",
        "LOCAL_ONLY_TAG",
        hidden.id().to_string().as_str(),
    ] {
        assert!(
            !rendered.contains(needle),
            "a blocked local-only member leaked into the prompt: {needle}"
        );
    }

    let preserved = fixture
        .narrative(&seeded.id)
        .expect("the blocked narrative is preserved under its original UUID");
    assert_eq!(preserved.status, "stale");
    assert_eq!(preserved.revision, 1);
    assert_eq!(preserved.item_ids, seeded.item_ids);
    let created = fixture
        .narratives()
        .into_iter()
        .find(|narrative| narrative.id != seeded.id)
        .expect("the cloud proposal creates a separate narrative");
    assert_eq!(created.purpose_key, "travel");
    assert_eq!(created.status, "active");
    assert_eq!(created.revision, 1);
    assert_eq!(created.item_ids, sorted_ids(&[alpha.id(), beta.id()]));
    assert_eq!(fixture.narratives().len(), 2);
}

// ---------------------------------------------------------------------------
// strict output validation
// ---------------------------------------------------------------------------

#[test]
fn strictly_invalid_model_outputs_write_nothing() {
    struct Case {
        name: &'static str,
        /// The scripted model reply: a `submit_narratives` call with these
        /// arguments, or plain text only (the protocol rejection path).
        reply: ChatReply,
        expected: ErrorCode,
        max_narratives: f64,
        max_items: f64,
    }

    /// The arguments JSON of one valid submission, for the text-protocol cases.
    fn valid_arguments(ids: &[ItemId], purpose: &str) -> String {
        json!({"narratives": [proposal(
            purpose,
            "合法标题",
            "合法用途",
            "合法摘要",
            ids,
        )]})
        .to_string()
    }

    let alpha = ItemId::new_v7();
    let beta = ItemId::new_v7();
    let gamma = ItemId::new_v7();
    let alpha_text = alpha.to_string();
    let beta_text = beta.to_string();
    let marker = "NARRATIVE-RAW-MARKER-c19";
    let cases = vec![
        Case {
            name: "truncated_json",
            reply: text_reply(&format!("{marker} {{\"narratives\":[")),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "empty_text",
            reply: text_reply(""),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "blank_text",
            reply: text_reply("   \n "),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        // The text protocol is gone: even a perfectly valid arguments object is
        // rejected when it arrives as text instead of a tool call.
        Case {
            name: "valid_text_json",
            reply: text_reply(&valid_arguments(&[alpha, beta], "p")),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "fenced_text_json",
            reply: text_reply(&format!(
                "```json\n{}\n```",
                valid_arguments(&[alpha, beta], "p")
            )),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "top_level_array",
            reply: text_reply(&format!("[{}]", valid_arguments(&[alpha, beta], "p"))),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "top_level_string",
            reply: text_reply(&format!("\"{marker} with {{braces}}\"")),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "top_level_number",
            reply: text_reply("42"),
            expected: ErrorCode::InvalidJson,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "unknown_top_level_field",
            reply: reply_arguments(json!({
                "narratives": [],
                "extra": true,
            })),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "missing_narratives",
            reply: reply_arguments(json!({})),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "narratives_not_array",
            reply: reply_arguments(json!({"narratives": {}})),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "missing_title",
            reply: reply_arguments(json!({
                "narratives": [{
                    "purpose_key": "p",
                    "purpose": "用途",
                    "summary": "摘要",
                    "item_ids": [alpha_text, beta_text],
                }],
            })),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "missing_purpose",
            reply: reply_arguments(json!({
                "narratives": [{
                    "purpose_key": "p",
                    "title": "标题",
                    "summary": "摘要",
                    "item_ids": [alpha_text, beta_text],
                }],
            })),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "missing_summary",
            reply: reply_arguments(json!({
                "narratives": [{
                    "purpose_key": "p",
                    "title": "标题",
                    "purpose": "用途",
                    "item_ids": [alpha_text, beta_text],
                }],
            })),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "missing_purpose_key",
            reply: reply_arguments(json!({
                "narratives": [{
                    "title": "标题",
                    "purpose": "用途",
                    "summary": "摘要",
                    "item_ids": [alpha_text, beta_text],
                }],
            })),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "missing_item_ids",
            reply: reply_arguments(json!({
                "narratives": [{
                    "purpose_key": "p",
                    "title": "标题",
                    "purpose": "用途",
                    "summary": "摘要",
                }],
            })),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "unknown_member_field",
            reply: reply_arguments(json!({
                "narratives": [{
                    "purpose_key": "p",
                    "title": "标题",
                    "purpose": "用途",
                    "summary": "摘要",
                    "item_ids": [alpha_text, beta_text],
                    "extra": true,
                }],
            })),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "empty_title",
            reply: reply_with(vec![proposal("p", "   ", "用途", "摘要", &[alpha, beta])]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "empty_purpose",
            reply: reply_with(vec![proposal("p", "标题", " \t ", "摘要", &[alpha, beta])]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "empty_purpose_key",
            reply: reply_with(vec![proposal(
                "   ",
                "标题",
                "用途",
                "摘要",
                &[alpha, beta],
            )]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "unknown_item_id",
            reply: reply_with(vec![proposal("p", "标题", "用途", "摘要", &[alpha, gamma])]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "duplicate_item",
            reply: reply_with(vec![proposal("p", "标题", "用途", "摘要", &[alpha, alpha])]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "single_member",
            reply: reply_with(vec![proposal("p", "标题", "用途", "摘要", &[alpha])]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "too_many_members",
            reply: reply_with(vec![proposal(
                "p",
                "标题",
                "用途",
                "摘要",
                &[alpha, beta, gamma],
            )]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 2.0,
        },
        Case {
            name: "too_many_narratives",
            reply: reply_with(vec![
                proposal("a", "标题", "用途", "摘要", &[alpha, beta]),
                proposal("b", "标题", "用途", "摘要", &[alpha, beta]),
            ]),
            expected: ErrorCode::ValidationError,
            max_narratives: 1.0,
            max_items: 12.0,
        },
        Case {
            name: "oversized_title",
            reply: reply_with(vec![proposal(
                "p",
                &"t".repeat(201),
                "用途",
                "摘要",
                &[alpha, beta],
            )]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "oversized_purpose_key",
            reply: reply_with(vec![proposal(
                &"k".repeat(101),
                "标题",
                "用途",
                "摘要",
                &[alpha, beta],
            )]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "oversized_purpose",
            reply: reply_with(vec![proposal(
                "p",
                "标题",
                &"p".repeat(2001),
                "摘要",
                &[alpha, beta],
            )]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
        Case {
            name: "oversized_summary",
            reply: reply_with(vec![proposal(
                "p",
                "标题",
                "用途",
                &"s".repeat(2001),
                &[alpha, beta],
            )]),
            expected: ErrorCode::ValidationError,
            max_narratives: 4.0,
            max_items: 12.0,
        },
    ];

    let fixture = Fixture::new();
    let registry = narrative_registry();
    let mut expected_calls = 0usize;
    for case in &cases {
        let current = item_with(&format!("current-{}", case.name), None, &[]);
        let reference = item_with(&format!("reference-{}", case.name), None, &[]);
        fixture.insert(&current);
        fixture.insert(&reference);
        fixture.link(current.id(), reference.id());
        let fake = Arc::new(FakeProvider::replying(&case.reply));
        let settings = settings_for(&registry, case.max_narratives, case.max_items, false, true);
        let job = fixture.claim_with_key(current.id(), Some(case.name));
        let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect_err("an invalid reply must fail the stage");
        let expected_retryable = case.expected == ErrorCode::InvalidJson;
        assert_eq!(
            failure.retryable, expected_retryable,
            "{} retryability",
            case.name
        );
        assert_eq!(failure.error.code(), case.expected, "{}", case.name);
        if expected_retryable {
            assert_eq!(
                failure.error.message(),
                "model output is not a submit_narratives tool call",
                "{}",
                case.name
            );
        }
        assert_eq!(fake.call_count(), 1);
        expected_calls += 1;
        let snapshot = fixture.snapshot(&job);
        if expected_retryable {
            assert!(
                !format!("{snapshot:?}").contains(marker),
                "{} leaked the raw model output",
                case.name
            );
        }
        let stage = stage_row(&snapshot, "narrative_update");
        assert_eq!(stage.status, "failed", "{}", case.name);
        assert_eq!(
            stage.error_code.as_deref(),
            Some(case.expected.as_str()),
            "{}",
            case.name
        );
        assert_eq!(
            logs_for(&snapshot, "narrative_invalid_output").len(),
            1,
            "{}",
            case.name
        );
    }
    assert!(
        fixture.narratives().is_empty(),
        "invalid output wrote a narrative row"
    );
    assert_eq!(expected_calls, cases.len());

    // A text-only reply must also leave existing narratives byte-for-byte alone.
    let current = item_with("existing-current", None, &[]);
    let reference = item_with("existing-reference", None, &[]);
    fixture.insert(&current);
    fixture.insert(&reference);
    fixture.link(current.id(), reference.id());
    let baseline = fixture.seed_narrative(
        "software_project",
        "已有叙事",
        &[current.id(), reference.id()],
        "active",
        "agent",
    );
    let fake = Arc::new(FakeProvider::text_only(&format!(
        "{marker} {{\"narratives\":["
    )));
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim_with_key(current.id(), Some("invalid-preserves-existing"));
    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a text-only reply is rejected");
    assert!(failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::InvalidJson);
    assert_eq!(
        failure.error.message(),
        "model output is not a submit_narratives tool call"
    );
    let snapshot = fixture.snapshot(&job);
    assert!(!format!("{snapshot:?}").contains(marker));
    assert_eq!(
        fixture.narrative(&baseline.id).expect("baseline narrative"),
        baseline
    );
}

#[test]
fn a_text_protocol_reply_is_rejected_even_when_it_is_valid_json() {
    // Every wrapper a provider used to tolerate is now plain text: the stage
    // only reads the `submit_narratives` tool call, so all of them are the
    // retryable `invalid_json` protocol failure and write nothing.
    type Wrapper = fn(&str) -> String;
    let cases: &[(&str, Wrapper)] = &[
        ("bare", |arguments| arguments.to_owned()),
        ("fence_json", |arguments| {
            format!("```json\n{arguments}\n```")
        }),
        ("fence_plain", |arguments| format!("```\n{arguments}\n```")),
        ("prefixed", |arguments| {
            format!("Here is the JSON:\n{arguments}")
        }),
        ("suffixed", |arguments| format!("{arguments}\nThat is all.")),
        ("braces_in_text", |arguments| format!("Answer: {arguments}")),
    ];

    let fixture = Fixture::new();
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);

    for &(name, wrap) in cases {
        let current = item_with(&format!("文本协议-{name}-current"), None, &[]);
        let reference = item_with(&format!("文本协议-{name}-reference"), None, &[]);
        fixture.insert(&current);
        fixture.insert(&reference);
        fixture.link(current.id(), reference.id());
        let arguments = json!({"narratives": [proposal(
            &format!("text_protocol_{name}"),
            "容忍标题",
            "容忍用途",
            "摘要里含 {大括号} 与 \"引号\"",
            &[current.id(), reference.id()],
        )]})
        .to_string();
        let fake = Arc::new(FakeProvider::text_only(&wrap(&arguments)));
        let job = fixture.claim_with_key(current.id(), Some(name));
        let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect_err("text JSON is not accepted");
        assert!(failure.retryable, "{name}");
        assert_eq!(failure.error.code(), ErrorCode::InvalidJson, "{name}");
        assert_eq!(
            failure.error.message(),
            "model output is not a submit_narratives tool call",
            "{name}"
        );
        assert_eq!(fake.call_count(), 1, "{name}");
        let snapshot = fixture.snapshot(&job);
        assert_eq!(
            logs_for(&snapshot, "narrative_invalid_output").len(),
            1,
            "{name}"
        );
    }

    assert!(
        fixture.narratives().is_empty(),
        "a text-protocol reply wrote a narrative row"
    );
}

#[test]
fn multiple_or_misnamed_tool_calls_are_fatal() {
    let fixture = Fixture::new();
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);

    // The contract keeps degenerate tool traffic non-retryable: exactly one
    // `submit_narratives` call is the only accepted submission shape.
    let cases: Vec<(&str, ChatReply)> = vec![
        (
            "two_calls",
            reply_tool_calls(vec![
                tool_call("call-a", "submit_narratives", json!({"narratives": []})),
                tool_call("call-b", "submit_narratives", json!({"narratives": []})),
            ]),
        ),
        (
            "wrong_name",
            reply_tool_calls(vec![tool_call(
                "call-a",
                "submit_classification",
                json!({"narratives": []}),
            )]),
        ),
    ];

    for (name, reply) in &cases {
        let current = item_with(&format!("多调用-{name}-current"), None, &[]);
        let reference = item_with(&format!("多调用-{name}-reference"), None, &[]);
        fixture.insert(&current);
        fixture.insert(&reference);
        fixture.link(current.id(), reference.id());
        let fake = Arc::new(FakeProvider::replying(reply));
        let job = fixture.claim_with_key(current.id(), Some(name));
        let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect_err("an invalid tool call set must fail the stage");
        assert!(!failure.retryable, "{name} must be fatal");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError, "{name}");
        assert_eq!(fake.call_count(), 1, "{name}");
        let snapshot = fixture.snapshot(&job);
        let stage = stage_row(&snapshot, "narrative_update");
        assert_eq!(stage.status, "failed", "{name}");
        assert_eq!(
            stage.error_code.as_deref(),
            Some("validation_error"),
            "{name}"
        );
        assert_eq!(
            logs_for(&snapshot, "narrative_invalid_output").len(),
            1,
            "{name}"
        );
        // The rejected calls carry no arguments and must never be persisted.
        assert!(
            !format!("{snapshot:?}").contains("submit_classification"),
            "{name} leaked the rejected tool name"
        );
    }

    assert!(
        fixture.narratives().is_empty(),
        "an invalid tool call set wrote a narrative row"
    );
}

#[test]
fn the_stage_declares_only_the_submit_narratives_tool() {
    let fixture = Fixture::new();
    let alpha = item_with("工具声明 Alpha", None, &[]);
    let beta = item_with("工具声明 Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let reply = reply_with(vec![proposal(
        "tool_schema",
        "工具声明",
        "用途",
        "摘要",
        &[alpha.id(), beta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = narrative_registry();
    let settings = settings_for(&registry, 4.0, 12.0, false, true);
    let job = fixture.claim(alpha.id());
    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("the tool submission completes"),
        PipelineOutcome::Completed
    );

    let calls = fake.calls();
    let tools = calls[0].tools.as_ref().expect("tool schemas are passed");
    assert_eq!(tools.len(), 1, "only the submission tool is exposed");
    let tool = Value::Object(tools[0].clone());
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["function"]["name"], "submit_narratives");
    let parameters = &tool["function"]["parameters"];
    assert_eq!(parameters["type"], "object");
    assert_eq!(parameters["additionalProperties"], false);
    assert_eq!(parameters["required"], json!(["narratives"]));
    let narratives = &parameters["properties"]["narratives"];
    assert_eq!(narratives["type"], "array");
    assert_eq!(
        narratives["maxItems"],
        json!(4),
        "max_narratives is honoured"
    );
    assert!(
        narratives.get("minItems").is_none(),
        "a normal component keeps the empty-array semantics: {narratives}"
    );
    assert_eq!(
        narratives["items"]["required"],
        json!(["purpose_key", "title", "purpose", "summary", "item_ids"])
    );
    assert_eq!(narratives["items"]["additionalProperties"], false);
    assert_eq!(
        narratives["items"]["properties"]["purpose"]["maxLength"],
        json!(2000)
    );
    let item_ids = &narratives["items"]["properties"]["item_ids"];
    assert_eq!(item_ids["minItems"], json!(2));
    assert_eq!(item_ids["maxItems"], json!(12));
    assert_eq!(item_ids["uniqueItems"], true);

    // The system prompt names the tool and forbids a text answer.
    let system = calls[0].messages[0]
        .get("content")
        .and_then(Value::as_str)
        .expect("system content");
    assert!(system.contains("submit_narratives"), "{system}");
    assert!(system.contains("exactly once"), "{system}");
    assert!(system.contains("Do not answer in plain text"), "{system}");
    assert!(system.contains("purpose at most 2000"), "{system}");
}

#[test]
fn purpose_key_is_trimmed_lowercased_and_whitespace_is_underscored() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let reply = reply_with(vec![proposal(
        "  Software   Project  ",
        "项目",
        "用途",
        "摘要",
        &[alpha.id(), beta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());
    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("normalised purpose key completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fixture.narratives()[0].purpose_key, "software_project");
}

#[test]
fn overlap_matching_prefers_same_purpose_then_largest_intersection() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    let gamma = item_with("Gamma", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.insert(&gamma);
    fixture.link(alpha.id(), beta.id());
    fixture.link(alpha.id(), gamma.id());
    let same_purpose = fixture.seed_narrative(
        "software_project",
        "同用途叙事",
        &[alpha.id(), beta.id()],
        "active",
        "agent",
    );
    let other_purpose = fixture.seed_narrative(
        "travel",
        "不同用途叙事",
        &[alpha.id(), gamma.id()],
        "active",
        "agent",
    );

    let reply = reply_with(vec![proposal(
        "software_project",
        "更新后的项目",
        "用途",
        "摘要",
        &[alpha.id(), beta.id(), gamma.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());
    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("same-purpose match completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fixture
            .narrative(&same_purpose.id)
            .expect("same purpose")
            .item_ids,
        sorted_ids(&[alpha.id(), beta.id(), gamma.id()])
    );
    let other = fixture
        .narrative(&other_purpose.id)
        .expect("other purpose remains");
    assert_eq!(other.status, "stale");
    assert_eq!(other.item_ids, vec![gamma.id().to_string()]);

    // Without a same-purpose candidate the largest member overlap wins, even
    // when the purpose key changes.
    let delta = item_with("Delta", None, &[]);
    let epsilon = item_with("Epsilon", None, &[]);
    let zeta = item_with("Zeta", None, &[]);
    fixture.insert(&delta);
    fixture.insert(&epsilon);
    fixture.insert(&zeta);
    fixture.link(delta.id(), epsilon.id());
    fixture.link(delta.id(), zeta.id());
    let fallback = fixture.seed_narrative(
        "old_purpose",
        "旧用途",
        &[delta.id(), epsilon.id()],
        "active",
        "agent",
    );
    let reply = reply_with(vec![proposal(
        "new_purpose",
        "新用途",
        "新用途说明",
        "摘要",
        &[delta.id(), epsilon.id(), zeta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let job = fixture.claim_with_key(delta.id(), Some("narrative-fallback-match"));
    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("fallback match completes"),
        PipelineOutcome::Completed
    );
    let updated = fixture
        .narrative(&fallback.id)
        .expect("the largest overlap keeps its UUID");
    assert_eq!(updated.purpose_key, "new_purpose");
    assert_eq!(updated.revision, 2);
    assert_eq!(
        updated.item_ids,
        sorted_ids(&[delta.id(), epsilon.id(), zeta.id()])
    );
}

// ---------------------------------------------------------------------------
// provider errors and guards
// ---------------------------------------------------------------------------

#[test]
fn provider_errors_are_retryable_and_sanitized() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let raw = "network timeout at C:\\Users\\Alice\\secret\\provider.rs api_key=sk-live-abc";
    let fake = Arc::new(FakeProvider::with_replies(vec![Err(IwError::new(
        ErrorCode::LlmProviderError,
        raw,
    ))]));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());

    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a provider failure fails the stage");
    assert!(failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::LlmProviderError);
    assert_eq!(failure.error.message(), "the narrative model call failed");
    let snapshot = fixture.snapshot(&job);
    let rendered = format!("{snapshot:?}");
    for needle in [
        "Alice",
        "C:\\Users",
        "sk-live",
        "api_key",
        "network timeout",
    ] {
        assert!(
            !rendered.contains(needle),
            "provider diagnostic leaked {needle}"
        );
    }
    assert!(fixture.narratives().is_empty());
}

#[test]
fn stale_input_revision_stops_without_calling_the_model() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let seeded = fixture.seed_narrative(
        "software_project",
        "旧项目",
        &[alpha.id(), beta.id()],
        "active",
        "agent",
    );
    let fake = Arc::new(FakeProvider::with_replies(vec![Ok(reply_with(vec![
        proposal(
            "software_project",
            "新项目",
            "用途",
            "摘要",
            &[alpha.id(), beta.id()],
        ),
    ]))]));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());
    assert_eq!(job.item_revision(), Some(1));

    let updated = fixture
        .load(alpha.id())
        .with_current_revision(2)
        .expect("revision 2");
    fixture.update(&updated);

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("a stale revision stops"),
        PipelineOutcome::Stopped
    );
    assert_eq!(fake.call_count(), 0);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(stage.decision.as_deref(), Some("stop"));
    assert_eq!(result_string(stage, "outcome"), "superseded");
    assert!(fixture
        .narrative(&seeded.id)
        .is_some_and(|narrative| narrative.status == "active" && narrative.revision == 1));
}

#[test]
fn relation_change_during_the_model_call_returns_retryable_conflict() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    let gamma = item_with("Gamma", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.insert(&gamma);
    fixture.link(alpha.id(), beta.id());
    let seeded = fixture.seed_narrative(
        "software_project",
        "旧项目",
        &[alpha.id(), beta.id()],
        "active",
        "agent",
    );

    let db = Arc::clone(&fixture.db);
    let alpha_id = alpha.id();
    let gamma_id = gamma.id();
    let fake = Arc::new(
        FakeProvider::replying(&reply_with(vec![proposal(
            "software_project",
            "新项目",
            "用途",
            "摘要",
            &[alpha.id(), beta.id()],
        )]))
        .with_effect(move || {
            db.write(|transaction| {
                store::insert_relation(transaction, &relation_between(alpha_id, gamma_id))
            })
            .expect("concurrent relation");
        }),
    );
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());

    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a relation change must conflict");
    assert!(failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::RevisionConflict);
    let after = fixture.narrative(&seeded.id).expect("seeded narrative");
    assert_eq!(after, seeded);
    assert!(fixture.narratives_for(gamma.id()).is_empty());
}

#[test]
fn member_revision_change_during_the_model_call_returns_retryable_conflict() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());

    let db = Arc::clone(&fixture.db);
    let beta_id = beta.id();
    let fake = Arc::new(
        FakeProvider::replying(&reply_with(vec![proposal(
            "software_project",
            "项目",
            "用途",
            "摘要",
            &[alpha.id(), beta.id()],
        )]))
        .with_effect(move || {
            db.write(|transaction| {
                let current = repositories::get_item(transaction, beta_id, true)?
                    .ok_or_else(|| IwError::item_not_found(beta_id))?;
                repositories::update_item(transaction, &current.with_current_revision(2)?)
            })
            .expect("concurrent revision");
        }),
    );
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());

    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a member revision change must conflict");
    assert!(failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::RevisionConflict);
    assert!(fixture.narratives().is_empty());
}

#[test]
fn an_old_attempt_cannot_commit_a_narrative() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let job = fixture.claim(alpha.id());
    assert_eq!(job.attempts(), 1);

    let queue = fixture.queue.clone();
    let job_id = job.id();
    let fake = Arc::new(
        FakeProvider::replying(&reply_with(vec![proposal(
            "software_project",
            "项目",
            "用途",
            "摘要",
            &[alpha.id(), beta.id()],
        )]))
        .with_effect(move || {
            queue
                .fail(
                    job_id,
                    "internal_error",
                    Some("simulated worker takeover"),
                    true,
                    Utc::now(),
                    Some(0),
                )
                .expect("fail the old attempt");
            let next = queue
                .claim_next(Utc::now(), 300, None)
                .expect("claim the next attempt")
                .expect("a ready next attempt");
            assert_eq!(next.attempts(), 2);
        }),
    );
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);

    let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
        .expect_err("a reclaimed attempt must not commit");
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);
    assert!(!failure.retryable);
    assert!(fixture.narratives().is_empty());
    let current = fixture.queue.get(job.id()).expect("job row");
    assert_eq!(current.status(), JobStatus::Running);
    assert_eq!(current.attempts(), 2);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "running");
    assert!(stage_row(&snapshot, "narrative_update").result.is_empty());
}

// ---------------------------------------------------------------------------
// cleanup with legal empty proposals, user narratives untouched
// ---------------------------------------------------------------------------

#[test]
fn empty_proposals_clean_stale_agent_narratives_but_never_user_narratives() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", Some("技术"), &["rust"]);
    let beta = item_with("Beta", Some("技术"), &["rust"]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let agent = fixture.seed_narrative(
        "software_project",
        "Agent 项目",
        &[alpha.id(), beta.id()],
        "active",
        "agent",
    );
    let user = fixture.seed_narrative(
        "manual",
        "人工项目",
        &[alpha.id(), beta.id()],
        "active",
        "user",
    );
    // An explicit empty `narratives` array is a legitimate "no purpose" answer.
    let fake = Arc::new(FakeProvider::with_replies(vec![Ok(reply_with(vec![]))]));
    let registry = relation_narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("empty proposals complete"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
    assert!(
        fixture.narrative(&agent.id).is_none(),
        "an affected Agent narrative with no remaining member is deleted"
    );
    let user_after = fixture
        .narrative(&user.id)
        .expect("a user narrative is never deleted");
    assert_eq!(user_after.status, "active");
    assert_eq!(user_after.item_ids, user.item_ids);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, "narrative_update");
    assert_eq!(result_u64(stage, "deleted_count"), 1);
    assert_eq!(result_string(stage, "outcome"), "updated");
}

// ---------------------------------------------------------------------------
// relation-stage-disabled scope
// ---------------------------------------------------------------------------

#[test]
fn disabled_relation_stage_falls_back_to_the_current_item_scope() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let reply = reply_with(vec![proposal(
        "software_project",
        "项目",
        "用途",
        "摘要",
        &[alpha.id(), beta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = relation_narrative_registry();
    let settings = settings_for(&registry, 4.0, 12.0, false, false);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("disabled relation stage still updates narratives"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&job);
    let relation = stage_row(&snapshot, "relation_build");
    assert_eq!(relation.status, "skipped");
    let narrative = stage_row(&snapshot, "narrative_update");
    assert_eq!(
        result_strings(narrative, "affected_item_ids"),
        vec![alpha.id().to_string()],
        "without a relation result the current item is the whole scope"
    );
    assert_eq!(fake.call_count(), 1);
    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    assert_eq!(
        narratives[0].item_ids,
        sorted_ids(&[alpha.id(), beta.id()]),
        "the BFS still traverses existing current edges"
    );
}

// ---------------------------------------------------------------------------
// prompt bounds
// ---------------------------------------------------------------------------

#[test]
fn max_items_bounds_each_prompt_and_keeps_the_target_item() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    let gamma = item_with("Gamma", None, &[]);
    let delta = item_with("Delta", None, &[]);
    for item in [&alpha, &beta, &gamma, &delta] {
        fixture.insert(item);
    }
    fixture.link(alpha.id(), beta.id());
    fixture.link(alpha.id(), gamma.id());
    fixture.link(alpha.id(), delta.id());

    let alpha_id = alpha.id();
    let router = move |messages: &[JsonMap]| {
        let call = RecordedCall {
            messages: messages.to_vec(),
            tools: None,
        };
        let payload = user_payload(&call);
        let ids = payload_item_ids(&payload);
        assert_eq!(ids.len(), 2, "max_items must bound the prompt");
        assert!(
            ids.contains(&alpha_id.to_string()),
            "the target item must always be present"
        );
        let members: Vec<ItemId> = ids
            .iter()
            .map(|id| ItemId::parse(id, "item_id").expect("prompt id"))
            .collect();
        Ok(reply_with(vec![proposal(
            "bounded",
            "受限组件",
            "用途",
            "摘要",
            &members,
        )]))
    };
    let fake = Arc::new(FakeProvider::with_router(router));
    let registry = narrative_registry();
    let settings = settings_for(&registry, 4.0, 2.0, false, true);
    let job = fixture.claim(alpha.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("bounded prompt completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    assert_eq!(narratives[0].item_ids.len(), 2);
    assert!(narratives[0].item_ids.contains(&alpha.id().to_string()));

    // The declared schema follows the dynamic stage limits: 4 narratives and
    // 2 members per narrative for this run.
    let calls = fake.calls();
    let tool = calls[0]
        .tools
        .as_ref()
        .and_then(|tools| tools.first())
        .expect("the submission tool schema");
    let schema_narratives = &tool["function"]["parameters"]["properties"]["narratives"];
    assert_eq!(schema_narratives["maxItems"], json!(4));
    assert!(schema_narratives.get("minItems").is_none());
    let item_ids = &schema_narratives["items"]["properties"]["item_ids"];
    assert_eq!(item_ids["minItems"], json!(2));
    assert_eq!(item_ids["maxItems"], json!(2));
}

#[test]
fn max_items_preserves_existing_narrative_with_pruned_member() {
    let fixture = Fixture::new();
    let alpha_id = ItemId::parse("10000000-0000-4000-8000-000000000001", "id").unwrap();
    let beta_id = ItemId::parse("20000000-0000-4000-8000-000000000002", "id").unwrap();
    let gamma_id = ItemId::parse("30000000-0000-4000-8000-000000000003", "id").unwrap();
    let alpha = Item::new(alpha_id, "Alpha").unwrap();
    let beta = Item::new(beta_id, "Beta").unwrap();
    let gamma = Item::new(gamma_id, "Gamma").unwrap();
    for item in [&alpha, &beta, &gamma] {
        fixture.insert(item);
    }
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE items SET created_at = 1000, updated_at = 2000 WHERE id = ?1",
                rusqlite::params![beta_id.to_string()],
            )
            .expect("update beta updated_at");
            tx.execute(
                "UPDATE items SET created_at = 1000, updated_at = 1000 WHERE id = ?1",
                rusqlite::params![gamma_id.to_string()],
            )
            .expect("update gamma updated_at");
            Ok(())
        })
        .expect("set deterministic updated_at");
    fixture.link(alpha_id, beta_id);
    fixture.link(alpha_id, gamma_id);

    let seeded = fixture.seed_narrative(
        "project",
        "三成员旧叙事",
        &[alpha_id, beta_id, gamma_id],
        "active",
        "agent",
    );

    let fake = Arc::new(FakeProvider::with_router(move |messages| {
        let call = RecordedCall {
            messages: messages.to_vec(),
            tools: None,
        };
        let ids = payload_item_ids(&user_payload(&call));
        assert_eq!(ids, sorted_ids(&[alpha_id, beta_id]));
        Ok(reply_with(vec![proposal(
            "project",
            "更新叙事",
            "用途",
            "摘要",
            &[alpha_id, beta_id],
        )]))
    }));
    let registry = narrative_registry();
    let settings = settings_for(&registry, 4.0, 2.0, false, true);
    let job = fixture.claim(alpha_id);

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("pruned narrative pass completes"),
        PipelineOutcome::Completed
    );

    let preserved = fixture
        .narrative(&seeded.id)
        .expect("existing 3-member narrative must not be overwritten or deleted");
    assert_eq!(preserved.status, "stale");
    assert_eq!(
        preserved.item_ids,
        sorted_ids(&[alpha_id, beta_id, gamma_id])
    );

    let created = fixture
        .narratives()
        .into_iter()
        .find(|n| n.id != seeded.id)
        .expect("new proposal creates separate narrative");
    assert_eq!(created.status, "active");
    assert_eq!(created.item_ids, sorted_ids(&[alpha_id, beta_id]));
}

#[test]
fn max_items_pruned_affected_member_is_not_removed_on_empty_proposal() {
    let fixture = Fixture::new();
    let alpha_id = ItemId::parse("10000000-0000-4000-8000-000000000001", "id").unwrap();
    let beta_id = ItemId::parse("20000000-0000-4000-8000-000000000002", "id").unwrap();
    let gamma_id = ItemId::parse("30000000-0000-4000-8000-000000000003", "id").unwrap();
    let outside_id = ItemId::parse("40000000-0000-4000-8000-000000000004", "id").unwrap();
    let alpha = Item::new(alpha_id, "Alpha")
        .unwrap()
        .with_category(Some("项目"))
        .unwrap();
    let beta = Item::new(beta_id, "Beta")
        .unwrap()
        .with_category(Some("项目"))
        .unwrap();
    let gamma = Item::new(gamma_id, "Gamma")
        .unwrap()
        .with_category(Some("项目"))
        .unwrap();
    let outside = Item::new(outside_id, "Outside").unwrap();
    for item in [&alpha, &beta, &gamma, &outside] {
        fixture.insert(item);
    }
    fixture
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE items SET created_at = 1000, updated_at = 2000 WHERE id = ?1",
                rusqlite::params![beta_id.to_string()],
            )
            .expect("update beta updated_at");
            tx.execute(
                "UPDATE items SET created_at = 1000, updated_at = 1000 WHERE id = ?1",
                rusqlite::params![gamma_id.to_string()],
            )
            .expect("update gamma updated_at");
            Ok(())
        })
        .expect("set deterministic updated_at");

    // Seed an existing narrative containing `gamma` (which is in `affected`,
    // since it shares category with `alpha`, and will be pruned by `max_items=2`)
    // plus `outside`.
    let seeded = fixture.seed_narrative(
        "gamma_story",
        "被裁剪受影响成员的叙事",
        &[gamma_id, outside_id],
        "active",
        "agent",
    );

    let fake = Arc::new(FakeProvider::with_router(move |messages| {
        let call = RecordedCall {
            messages: messages.to_vec(),
            tools: None,
        };
        let ids = payload_item_ids(&user_payload(&call));
        assert_eq!(ids, sorted_ids(&[alpha_id, beta_id]));
        // Empty proposal: unmatched cleanup must still preserve `gamma` because
        // `gamma` was withheld from the model prompt.
        Ok(reply_with(Vec::new()))
    }));
    let registry = relation_narrative_registry();
    let settings = settings_for(&registry, 4.0, 2.0, false, true);
    let job = fixture.claim(alpha_id);

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("pipeline completes"),
        PipelineOutcome::Completed
    );

    let preserved = fixture
        .narrative(&seeded.id)
        .expect("existing narrative preserved");
    assert_eq!(preserved.status, "stale");
    assert_eq!(preserved.item_ids, sorted_ids(&[gamma_id, outside_id]));
}

#[test]
fn two_hop_withheld_member_protects_existing_narrative() {
    // 1) Two-hop cloud_policy local_only under remote provider.
    {
        let fixture = Fixture::new();
        let alpha_id = ItemId::parse("10000000-0000-4000-8000-000000000001", "id").unwrap();
        let beta_id = ItemId::parse("20000000-0000-4000-8000-000000000002", "id").unwrap();
        let gamma_id = ItemId::parse("30000000-0000-4000-8000-000000000003", "id").unwrap();
        let alpha = Item::new(alpha_id, "Alpha")
            .unwrap()
            .with_category(Some("旅行"))
            .unwrap()
            .with_cloud_policy(CloudPolicy::CloudAllowed);
        let beta = Item::new(beta_id, "Beta")
            .unwrap()
            .with_category(Some("旅行"))
            .unwrap()
            .with_cloud_policy(CloudPolicy::CloudAllowed);
        let gamma = Item::new(gamma_id, "Gamma")
            .unwrap()
            .with_cloud_policy(CloudPolicy::LocalOnly);
        for item in [&alpha, &beta, &gamma] {
            fixture.insert(item);
        }
        // Only beta <-> gamma is pre-linked; alpha <-> beta is built by relation_build,
        // so `affected` for alpha's job is `{alpha, beta}` and `gamma` is a 2-hop member.
        fixture.link(beta_id, gamma_id);
        let seeded = fixture.seed_narrative(
            "travel",
            "两跳本地参考叙事",
            &[alpha_id, beta_id, gamma_id],
            "active",
            "agent",
        );

        let reply = reply_with(vec![proposal(
            "travel",
            "云端可见部分",
            "用途",
            "摘要",
            &[alpha_id, beta_id],
        )]);
        let fake = Arc::new(FakeProvider::replying(&reply));
        let registry = relation_narrative_registry();
        let settings = settings_for(&registry, 4.0, 12.0, true, true);
        let job = fixture.claim(alpha_id);

        assert_eq!(
            execute(&fixture, &job, &registry, &settings, shared(&fake), true)
                .expect("remote narrative completes"),
            PipelineOutcome::Completed
        );
        let preserved = fixture.narrative(&seeded.id).expect("preserved");
        assert_eq!(preserved.status, "stale");
        assert_eq!(
            preserved.item_ids,
            sorted_ids(&[alpha_id, beta_id, gamma_id])
        );
    }

    // 2) Two-hop member pruned by max_items = 2.
    {
        let fixture = Fixture::new();
        let alpha_id = ItemId::parse("10000000-0000-4000-8000-000000000001", "id").unwrap();
        let beta_id = ItemId::parse("20000000-0000-4000-8000-000000000002", "id").unwrap();
        let gamma_id = ItemId::parse("30000000-0000-4000-8000-000000000003", "id").unwrap();
        let alpha = Item::new(alpha_id, "Alpha")
            .unwrap()
            .with_category(Some("旅行"))
            .unwrap();
        let beta = Item::new(beta_id, "Beta")
            .unwrap()
            .with_category(Some("旅行"))
            .unwrap();
        let gamma = Item::new(gamma_id, "Gamma").unwrap();
        for item in [&alpha, &beta, &gamma] {
            fixture.insert(item);
        }
        fixture.link(beta_id, gamma_id);
        let seeded = fixture.seed_narrative(
            "travel",
            "两跳裁剪叙事",
            &[alpha_id, beta_id, gamma_id],
            "active",
            "agent",
        );

        let reply = reply_with(vec![proposal(
            "travel",
            "前两个成员",
            "用途",
            "摘要",
            &[alpha_id, beta_id],
        )]);
        let fake = Arc::new(FakeProvider::replying(&reply));
        let registry = relation_narrative_registry();
        let settings = settings_for(&registry, 4.0, 2.0, false, true);
        let job = fixture.claim(alpha_id);

        assert_eq!(
            execute(&fixture, &job, &registry, &settings, shared(&fake), false)
                .expect("pruned two-hop narrative completes"),
            PipelineOutcome::Completed
        );
        let preserved = fixture.narrative(&seeded.id).expect("preserved");
        assert_eq!(preserved.status, "stale");
        assert_eq!(
            preserved.item_ids,
            sorted_ids(&[alpha_id, beta_id, gamma_id])
        );
    }
}

#[test]
fn max_items_selects_higher_relation_score_members_before_uuid_order() {
    let fixture = Fixture::new();
    let alpha_id = ItemId::parse("10000000-0000-4000-8000-000000000001", "id").unwrap();
    let beta_id = ItemId::parse("20000000-0000-4000-8000-000000000002", "id").unwrap();
    let gamma_id = ItemId::parse("30000000-0000-4000-8000-000000000003", "id").unwrap();
    let alpha = Item::new(alpha_id, "Alpha").unwrap();
    let beta = Item::new(beta_id, "Beta").unwrap();
    let gamma = Item::new(gamma_id, "Gamma").unwrap();
    for item in [&alpha, &beta, &gamma] {
        fixture.insert(item);
    }
    let mut low = relation_between(alpha_id, beta_id);
    low.score = 0.4;
    let mut high = relation_between(alpha_id, gamma_id);
    high.score = 0.9;
    fixture
        .db
        .write(|tx| {
            store::insert_relation(tx, &low)?;
            store::insert_relation(tx, &high)?;
            Ok(())
        })
        .expect("insert scored relations");

    let fake = Arc::new(FakeProvider::with_router(move |messages| {
        let call = RecordedCall {
            messages: messages.to_vec(),
            tools: None,
        };
        let ids = payload_item_ids(&user_payload(&call));
        assert_eq!(
            ids,
            sorted_ids(&[alpha_id, gamma_id]),
            "higher relation score member (gamma) must beat lower UUID member (beta)"
        );
        Ok(reply_with(vec![proposal(
            "top_scored",
            "高分优先",
            "用途",
            "摘要",
            &[alpha_id, gamma_id],
        )]))
    }));
    let registry = narrative_registry();
    let settings = settings_for(&registry, 4.0, 2.0, false, true);
    let job = fixture.claim(alpha_id);

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("pipeline completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
}

// ---------------------------------------------------------------------------
// settings validation and fatal guards
// ---------------------------------------------------------------------------

#[test]
fn invalid_narrative_options_fail_closed_before_the_model() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let registry = narrative_registry();
    let fake = Arc::new(FakeProvider::with_replies(Vec::new()));

    let cases = [
        (0.0, 12.0),
        (9.0, 12.0),
        (2.5, 12.0),
        (4.0, 1.0),
        (4.0, 51.0),
        (4.0, 2.5),
    ];
    for (index, (max_narratives, max_items)) in cases.into_iter().enumerate() {
        let settings = settings_for(&registry, max_narratives, max_items, false, true);
        let key = format!("invalid-narrative-option-{index}");
        let job = fixture.claim_with_key(alpha.id(), Some(&key));
        let failure = execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect_err("an unvalidated option must fail closed");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError);
        assert!(!failure.retryable);
    }
    assert_eq!(fake.call_count(), 0);
    assert!(fixture.narratives().is_empty());

    // A wrong option type is rejected just like an out-of-range number.
    let mut wrong_type = default_narrative_settings(&registry);
    if let Some(stage) = wrong_type
        .stages
        .iter_mut()
        .find(|stage| stage.id == "narrative_update")
    {
        stage.options.insert(
            "max_items".to_owned(),
            PipelineSettingValue::Text("many".to_owned()),
        );
    }
    let job = fixture.claim_with_key(alpha.id(), Some("invalid-narrative-option-type"));
    let failure = execute(&fixture, &job, &registry, &wrong_type, shared(&fake), false)
        .expect_err("a wrong option type must fail closed");
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert!(!failure.retryable);

    for (index, invalid_purpose_cap) in [
        PipelineSettingValue::Number(99.0),
        PipelineSettingValue::Number(10_001.0),
        PipelineSettingValue::Number(2000.5),
        PipelineSettingValue::Text("long".to_owned()),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad_purpose = default_narrative_settings(&registry);
        if let Some(stage) = bad_purpose
            .stages
            .iter_mut()
            .find(|stage| stage.id == "narrative_update")
        {
            stage
                .options
                .insert("max_purpose_chars".to_owned(), invalid_purpose_cap);
        }
        let key = format!("invalid-narrative-purpose-option-{index}");
        let job = fixture.claim_with_key(alpha.id(), Some(&key));
        let failure = execute(
            &fixture,
            &job,
            &registry,
            &bad_purpose,
            shared(&fake),
            false,
        )
        .expect_err("an invalid max_purpose_chars option must fail closed");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError);
        assert!(!failure.retryable);
    }
    assert_eq!(fake.call_count(), 0);
}

#[test]
fn max_purpose_chars_setting_controls_prompt_tool_schema_validation_and_persistence() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let registry = narrative_registry();

    // Default settings accept and persist a 2000-character purpose (>500).
    let purpose_2000 = "用".repeat(2000);
    let reply_2000 = reply_with(vec![proposal(
        "default_2k",
        "默认两千字用途",
        &purpose_2000,
        "摘要",
        &[alpha.id(), beta.id()],
    )]);
    let fake_2000 = Arc::new(FakeProvider::replying(&reply_2000));
    let default_settings = default_narrative_settings(&registry);
    let job = fixture.claim_with_key(alpha.id(), Some("purpose-default-2000"));
    assert_eq!(
        execute(
            &fixture,
            &job,
            &registry,
            &default_settings,
            shared(&fake_2000),
            false,
        )
        .expect("default 2000-char purpose completes"),
        PipelineOutcome::Completed
    );
    let stored = fixture.narratives();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].purpose, purpose_2000);

    // Lowering max_purpose_chars to 300 propagates to prompt/schema and rejects 301 chars.
    let mut settings_300 = default_narrative_settings(&registry);
    if let Some(stage) = settings_300
        .stages
        .iter_mut()
        .find(|stage| stage.id == "narrative_update")
    {
        stage.options.insert(
            "max_purpose_chars".to_owned(),
            PipelineSettingValue::Number(300.0),
        );
    }
    let reply_301 = reply_with(vec![proposal(
        "cap_300",
        "三百字上限",
        &"p".repeat(301),
        "摘要",
        &[alpha.id(), beta.id()],
    )]);
    let fake_301 = Arc::new(FakeProvider::replying(&reply_301));
    let job_301 = fixture.claim_with_key(alpha.id(), Some("purpose-custom-300-reject"));
    let failure = execute(
        &fixture,
        &job_301,
        &registry,
        &settings_300,
        shared(&fake_301),
        false,
    )
    .expect_err("301-char purpose must be rejected when max_purpose_chars=300");
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert!(!failure.retryable);
    assert_eq!(
        failure.error.message(),
        "purpose must be at most 300 characters"
    );
    let calls_301 = fake_301.calls();
    let system_301 = calls_301[0].messages[0]["content"]
        .as_str()
        .expect("system prompt");
    assert!(system_301.contains("purpose at most 300"), "{system_301}");
    let tools_301 = calls_301[0].tools.as_ref().expect("tool schema");
    assert_eq!(
        tools_301[0]["function"]["parameters"]["properties"]["narratives"]["items"]["properties"]
            ["purpose"]["maxLength"],
        json!(300)
    );

    // Raising max_purpose_chars to 3000 accepts and persists 2500 chars into SQLite.
    let mut settings_3000 = default_narrative_settings(&registry);
    if let Some(stage) = settings_3000
        .stages
        .iter_mut()
        .find(|stage| stage.id == "narrative_update")
    {
        stage.options.insert(
            "max_purpose_chars".to_owned(),
            PipelineSettingValue::Number(3000.0),
        );
    }
    let purpose_2500 = "拓".repeat(2500);
    let reply_2500 = reply_with(vec![proposal(
        "default_2k",
        "三千字上限",
        &purpose_2500,
        "摘要",
        &[alpha.id(), beta.id()],
    )]);
    let fake_2500 = Arc::new(FakeProvider::replying(&reply_2500));
    let job_2500 = fixture.claim_with_key(alpha.id(), Some("purpose-custom-3000-accept"));
    assert_eq!(
        execute(
            &fixture,
            &job_2500,
            &registry,
            &settings_3000,
            shared(&fake_2500),
            false,
        )
        .expect("2500-char purpose completes when max_purpose_chars=3000"),
        PipelineOutcome::Completed
    );
    let stored_after = fixture.narratives();
    assert_eq!(stored_after.len(), 1);
    assert_eq!(stored_after[0].purpose, purpose_2500);
    let calls_2500 = fake_2500.calls();
    let system_2500 = calls_2500[0].messages[0]["content"]
        .as_str()
        .expect("system prompt");
    assert!(
        system_2500.contains("purpose at most 3000"),
        "{system_2500}"
    );
    let tools_2500 = calls_2500[0].tools.as_ref().expect("tool schema");
    assert_eq!(
        tools_2500[0]["function"]["parameters"]["properties"]["narratives"]["items"]["properties"]
            ["purpose"]["maxLength"],
        json!(3000)
    );
}

#[test]
fn secret_deleted_or_wrong_type_subjects_are_fatal_before_the_model() {
    let fixture = Fixture::new();
    let secret = item_with("Secret", None, &[]).with_security_level(SecurityLevel::Secret);
    fixture.insert(&secret);
    let fake = Arc::new(FakeProvider::with_replies(Vec::new()));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);

    let secret_job = fixture.claim(secret.id());
    let failure = execute(
        &fixture,
        &secret_job,
        &registry,
        &settings,
        shared(&fake),
        false,
    )
    .expect_err("a secret subject is fatal");
    assert_eq!(failure.error.code(), ErrorCode::SecretNotSupported);
    assert!(!failure.retryable);

    let deleted = item_with("Deleted", None, &[]);
    fixture.insert(&deleted);
    let deleted_job = fixture.claim(deleted.id());
    fixture.update(&deleted.with_deleted_at(Some(Utc::now())));
    let failure = execute(
        &fixture,
        &deleted_job,
        &registry,
        &settings,
        shared(&fake),
        false,
    )
    .expect_err("a deleted subject is fatal");
    assert_eq!(failure.error.code(), ErrorCode::ItemNotFound);
    assert!(!failure.retryable);

    let alpha = item_with("Wrong type", None, &[]);
    fixture.insert(&alpha);
    let setting = settings
        .stages
        .iter()
        .find(|stage| stage.id == "narrative_update")
        .expect("narrative setting")
        .clone();
    let wrong_job = Job::new(
        Some(alpha.id()),
        JobType::ParseDocument,
        &alpha.id().to_string(),
        "wrong-job-type",
        0,
        3,
        Some(1),
        Utc::now(),
    )
    .expect("synthetic job");
    let provider = shared(&fake).expect("provider");
    let mut context = StageContext::new(
        fixture.db.as_ref(),
        &wrong_job,
        "test-stage-run",
        1,
        &setting,
        Some(provider),
        false,
    );
    let failure = NarrativeUpdateStage::new()
        .execute(&mut context)
        .expect_err("a parse job is not a pipeline job");
    assert_eq!(failure.error.code(), ErrorCode::UnsupportedOperation);
    assert!(!failure.retryable);
    assert_eq!(fake.call_count(), 0);
    assert!(fixture.narratives().is_empty());
}

// ---------------------------------------------------------------------------
// builtin registry
// ---------------------------------------------------------------------------

#[test]
fn builtin_registry_orders_the_four_stages_and_really_executes_them() {
    let registry = PipelineRegistry::builtin().expect("the builtin registry must build");
    let definitions = registry.definitions();
    let ids: Vec<&str> = definitions
        .iter()
        .map(|definition| definition.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "semantic_classification",
            "relation_build",
            "narrative_update",
            "semantic_index",
            "folder_synthesis"
        ]
    );
    let ordinals: Vec<u32> = definitions
        .iter()
        .map(|definition| definition.ordinal)
        .collect();
    assert_eq!(ordinals, [10, 20, 30, 40, 50]);
    assert_eq!(registry.len(), 5);
    assert_eq!(
        registry
            .stage("narrative_update")
            .expect("registered narrative stage")
            .definition()
            .ordinal,
        30
    );

    let fixture = Fixture::new();
    let current = item_with("信息流新文件", None, &[]);
    let neighbour = item_with("信息流已有文件", Some("技术/软件"), &["rust", "inflow"]);
    fixture.insert(&current);
    fixture.insert(&neighbour);
    fixture.add_document(&current, 1, "信息流使用本地 SQLite 存储。");
    fixture.add_document(&neighbour, 1, "信息流的 Rust 实现。");

    let classification_reply = json!({
        "category": "技术/软件",
        "tags": ["rust", "inflow"],
        "rationale": "正文讨论 Rust 与 SQLite",
    })
    .to_string();
    let narrative_reply = reply_with(vec![proposal(
        "software_project",
        "信息流项目开发",
        "跟踪项目用途与开发",
        "两个文件共同实现本地信息处理。",
        &[current.id(), neighbour.id()],
    )]);
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(&classification_reply)),
        Ok(narrative_reply),
    ]));
    let settings = default_settings(&registry.definitions());
    let job = fixture.claim(current.id());

    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("the builtin pipeline completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 2);
    let snapshot = fixture.snapshot(&job);
    for stage_id in [
        "semantic_classification",
        "relation_build",
        "narrative_update",
    ] {
        let stage = stage_row(&snapshot, stage_id);
        assert_eq!(stage.status, "succeeded", "{stage_id}");
        assert_eq!(stage.decision.as_deref(), Some("continue"), "{stage_id}");
    }
    // No embedder was injected into this runner, so the last stage records a
    // clean skip instead of failing the pipeline.
    let semantic = stage_row(&snapshot, "semantic_index");
    assert_eq!(semantic.status, "skipped");
    assert_eq!(semantic.decision.as_deref(), Some("skip"));
    assert_eq!(semantic.result["reason"], "embedding_unavailable");
    assert_eq!(fixture.load(current.id()).category(), Some("技术/软件"));
    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    assert_eq!(
        narratives[0].item_ids,
        sorted_ids(&[current.id(), neighbour.id()])
    );
}

// ---------------------------------------------------------------------------
// persistence across reopen
// ---------------------------------------------------------------------------

#[test]
fn narratives_are_readable_after_reopen_with_stable_membership_order() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", None, &[]);
    let beta = item_with("Beta", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.link(alpha.id(), beta.id());
    let reply = reply_with(vec![proposal(
        "software_project",
        "项目",
        "用途",
        "摘要",
        &[alpha.id(), beta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = narrative_registry();
    let settings = default_narrative_settings(&registry);
    let job = fixture.claim(alpha.id());
    assert_eq!(
        execute(&fixture, &job, &registry, &settings, shared(&fake), false)
            .expect("persistable narrative completes"),
        PipelineOutcome::Completed
    );
    let before = fixture.narratives();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].item_ids, sorted_ids(&[alpha.id(), beta.id()]));

    let Fixture {
        _dir,
        path,
        db,
        queue,
    } = fixture;
    drop(db);
    drop(queue);

    let reopened = Db::open(&path).expect("reopen the database");
    let after = reopened
        .read(|connection| store::list_narratives(connection, 10, 0))
        .expect("list narratives after reopen");
    assert_eq!(after, before);
    assert_eq!(
        after[0].created_at.timestamp_subsec_nanos() % 1000,
        0,
        "timestamps cross the boundary as UTC microseconds"
    );
    let for_item = reopened
        .read(|connection| store::narratives_for_item(connection, alpha.id()))
        .expect("narratives for item after reopen");
    assert_eq!(for_item, after);
    let batched = reopened
        .read(|connection| store::narratives_for_items(connection, &[alpha.id(), beta.id()]))
        .expect("batched narratives after reopen");
    assert_eq!(batched, after);

    for invalid in [0, 201] {
        let error = reopened
            .read(|connection| store::list_narratives(connection, invalid, 0))
            .expect_err("an out-of-range limit is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
    }

    drop(_dir);
}

// ---------------------------------------------------------------------------
// cross-attempt checkpoint reuse with relation_build
// ---------------------------------------------------------------------------

struct FailOnceDownstreamStage {
    definition: StageDefinition,
    should_fail: Arc<AtomicBool>,
    calls: AtomicUsize,
}

impl FailOnceDownstreamStage {
    fn new(should_fail: Arc<AtomicBool>) -> Self {
        Self {
            definition: StageDefinition {
                id: "downstream_probe".to_owned(),
                name: "Downstream Probe".to_owned(),
                description: "Test stage controlling retry failure".to_owned(),
                ordinal: 40,
                options: Vec::new(),
            },
            should_fail,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl PipelineStage for FailOnceDownstreamStage {
    fn definition(&self) -> &StageDefinition {
        &self.definition
    }

    fn execute(
        &self,
        _context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.should_fail.load(Ordering::SeqCst) {
            Err(StageFailure::retryable(IwError::internal(
                "simulated downstream transient failure",
            )))
        } else {
            Ok(StageOutcome::completed(JsonMap::new()))
        }
    }
}

#[test]
fn relation_build_to_narrative_update_reuses_checkpoint_across_retry_with_edges() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", Some("技术/软件"), &["rust"]);
    let beta = item_with("Beta", Some("技术/软件"), &["rust"]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.add_document(&alpha, 1, "Alpha rust pipeline design");
    fixture.add_document(&beta, 1, "Beta rust storage design");

    let should_fail = Arc::new(AtomicBool::new(true));
    let downstream = Arc::new(FailOnceDownstreamStage::new(Arc::clone(&should_fail)));
    let mut registry = relation_narrative_registry();
    registry
        .register_shared(Arc::clone(&downstream) as Arc<dyn PipelineStage>)
        .expect("register downstream probe");
    let settings = settings_for(&registry, 4.0, 12.0, false, true);

    let reply = reply_with(vec![proposal(
        "software_project",
        "信息流项目",
        "追踪设计",
        "共同讨论 Rust 架构。",
        &[alpha.id(), beta.id()],
    )]);
    let fake = Arc::new(FakeProvider::replying(&reply));
    let job1 = fixture.claim(alpha.id());

    let err = execute(&fixture, &job1, &registry, &settings, shared(&fake), false)
        .expect_err("attempt 1 fails at downstream probe");
    assert!(err.retryable);
    assert_eq!(fake.call_count(), 1);
    assert_eq!(downstream.calls(), 1);

    let snapshot1 = fixture.snapshot(&job1);
    let rel_1 = stage_attempt_row(&snapshot1, "relation_build", 1);
    assert_eq!(rel_1.result["relation_count"], json!(1));
    assert_eq!(rel_1.result["removed_count"], json!(0));
    let rel_id_1 = rel_1.result["relations"][0]["relation_id"]
        .as_str()
        .expect("attempt 1 relation_id")
        .to_owned();
    let nar_1 = stage_attempt_row(&snapshot1, "narrative_update", 1);
    assert_eq!(nar_1.status, "succeeded");
    assert!(nar_1.input_fingerprint.is_some());

    fixture
        .queue
        .fail(
            job1.id(),
            err.error.code().as_str(),
            Some(err.error.message()),
            true,
            Utc::now(),
            Some(0),
        )
        .expect("move job to retry_wait");
    let job2 = fixture
        .queue
        .claim_next(Utc::now(), 300, Some(JobType::ProcessPipeline))
        .expect("claim attempt 2")
        .expect("ready attempt 2");
    assert_eq!(job2.attempts(), 2);

    should_fail.store(false, Ordering::SeqCst);
    let outcome = execute(&fixture, &job2, &registry, &settings, shared(&fake), false)
        .expect("attempt 2 completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(
        fake.call_count(),
        1,
        "narrative_update must reuse attempt 1 checkpoint despite new relation_id and removed_count"
    );
    assert_eq!(downstream.calls(), 2);

    let snapshot2 = fixture.snapshot(&job2);
    let rel_2 = stage_attempt_row(&snapshot2, "relation_build", 2);
    assert_eq!(rel_2.result["relation_count"], json!(1));
    assert_eq!(rel_2.result["removed_count"], json!(1));
    let rel_id_2 = rel_2.result["relations"][0]["relation_id"]
        .as_str()
        .expect("attempt 2 relation_id")
        .to_owned();
    assert_ne!(
        rel_id_2, rel_id_1,
        "relation_build generates a new UUID on attempt 2"
    );

    let nar_1 = stage_attempt_row(&snapshot2, "narrative_update", 1);
    let nar_2 = stage_attempt_row(&snapshot2, "narrative_update", 2);
    assert_eq!(nar_2.status, "succeeded");
    assert_eq!(nar_2.decision.as_deref(), Some("continue"));
    assert_eq!(nar_2.input_fingerprint, nar_1.input_fingerprint);
    assert_eq!(nar_2.result, nar_1.result);
    assert!(snapshot2.logs.iter().any(|log| {
        log.attempt == 2
            && log.event == "stage_reused"
            && log.stage_id.as_deref() == Some("narrative_update")
    }));

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    assert_eq!(narratives[0].item_ids, sorted_ids(&[alpha.id(), beta.id()]));
}

#[test]
fn relation_build_change_between_attempts_invalidates_narrative_checkpoint() {
    let fixture = Fixture::new();
    let alpha = item_with("Alpha", Some("技术/软件"), &["rust"]);
    let beta = item_with("Beta", Some("技术/软件"), &["rust"]);
    let gamma = item_with("Gamma", None, &[]);
    fixture.insert(&alpha);
    fixture.insert(&beta);
    fixture.insert(&gamma);
    fixture.add_document(&alpha, 1, "Alpha rust pipeline design");
    fixture.add_document(&beta, 1, "Beta rust storage design");
    fixture.add_document(&gamma, 1, "Gamma rust search design");

    let should_fail = Arc::new(AtomicBool::new(true));
    let downstream = Arc::new(FailOnceDownstreamStage::new(Arc::clone(&should_fail)));
    let mut registry = relation_narrative_registry();
    registry
        .register_shared(Arc::clone(&downstream) as Arc<dyn PipelineStage>)
        .expect("register downstream probe");
    let settings = settings_for(&registry, 4.0, 12.0, false, true);

    let reply1 = reply_with(vec![proposal(
        "software_project",
        "信息流项目",
        "追踪设计",
        "Alpha 与 Beta。",
        &[alpha.id(), beta.id()],
    )]);
    let reply2 = reply_with(vec![proposal(
        "software_project",
        "信息流项目",
        "追踪设计",
        "Alpha、Beta 与 Gamma。",
        &[alpha.id(), beta.id(), gamma.id()],
    )]);
    let fake = Arc::new(FakeProvider::with_replies(vec![Ok(reply1), Ok(reply2)]));
    let job1 = fixture.claim(alpha.id());

    let err = execute(&fixture, &job1, &registry, &settings, shared(&fake), false)
        .expect_err("attempt 1 fails at downstream probe");
    assert_eq!(fake.call_count(), 1);
    let snapshot1 = fixture.snapshot(&job1);
    assert_eq!(
        stage_attempt_row(&snapshot1, "relation_build", 1).result["relation_count"],
        json!(1)
    );

    fixture
        .queue
        .fail(
            job1.id(),
            err.error.code().as_str(),
            Some(err.error.message()),
            true,
            Utc::now(),
            Some(0),
        )
        .expect("move job to retry_wait");
    let job2 = fixture
        .queue
        .claim_next(Utc::now(), 300, Some(JobType::ProcessPipeline))
        .expect("claim attempt 2")
        .expect("ready attempt 2");
    assert_eq!(job2.attempts(), 2);

    // Update gamma so attempt 2's relation_build produces an additional edge.
    let updated_gamma = gamma
        .with_category(Some("技术/软件"))
        .expect("category")
        .with_tags(&["rust".to_owned()])
        .expect("tags");
    fixture.update(&updated_gamma);
    should_fail.store(false, Ordering::SeqCst);

    let outcome = execute(&fixture, &job2, &registry, &settings, shared(&fake), false)
        .expect("attempt 2 completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(
        fake.call_count(),
        2,
        "changed relation_build output must invalidate narrative_update checkpoint"
    );

    let snapshot2 = fixture.snapshot(&job2);
    assert_eq!(
        stage_attempt_row(&snapshot2, "relation_build", 2).result["relation_count"],
        json!(2)
    );
    let nar_1 = stage_attempt_row(&snapshot2, "narrative_update", 1);
    let nar_2 = stage_attempt_row(&snapshot2, "narrative_update", 2);
    assert_ne!(nar_2.input_fingerprint, nar_1.input_fingerprint);
    assert!(!snapshot2.logs.iter().any(|log| {
        log.attempt == 2
            && log.event == "stage_reused"
            && log.stage_id.as_deref() == Some("narrative_update")
    }));

    let narratives = fixture.narratives();
    assert_eq!(narratives.len(), 1);
    assert_eq!(
        narratives[0].item_ids,
        sorted_ids(&[alpha.id(), beta.id(), updated_gamma.id()])
    );
}

#[test]
fn narrative_prompt_and_checkpoint_respect_ai_output_language() {
    let fixture = Fixture::new();
    let registry = relation_narrative_registry();
    let settings = settings_for(&registry, 4.0, 12.0, true, true);
    let cases = [
        (
            AiOutputLanguage::FollowContent,
            Locale::ZhCn,
            "in the dominant language of the items (if the items are language-neutral, use Simplified Chinese).",
        ),
        (
            AiOutputLanguage::FollowContent,
            Locale::En,
            "in the dominant language of the items (if the items are language-neutral, use English).",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::ZhCn,
            "Write title, purpose, and summary in Simplified Chinese.",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::En,
            "Write title, purpose, and summary in English.",
        ),
        (
            AiOutputLanguage::ZhCn,
            Locale::En,
            "Write title, purpose, and summary in Simplified Chinese.",
        ),
        (
            AiOutputLanguage::En,
            Locale::ZhCn,
            "Write title, purpose, and summary in English.",
        ),
    ];

    for (index, (policy, ui_locale, expected_fragment)) in cases.into_iter().enumerate() {
        let item = item_with_cloud(
            &format!("Item-{index}"),
            Some(&format!("cat-{index}")),
            &[],
            CloudPolicy::CloudAllowed,
        );
        fixture.insert(&item);
        fixture.add_document(&item, 1, "Architecture notes");
        let job = fixture.claim(item.id());

        let reply = reply_with(vec![proposal(
            &format!("arch_{index}"),
            "Architecture",
            "Design",
            "Notes",
            &[item.id()],
        )]);
        let fake = Arc::new(FakeProvider::replying(&reply));
        let outcome = make_runner(&fixture, &registry, &settings, shared(&fake), true)
            .with_language(policy, ui_locale)
            .execute(&job)
            .expect("narrative stage runs");
        assert_eq!(outcome, PipelineOutcome::Completed);

        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        let system = calls[0].messages[0]
            .get("content")
            .and_then(Value::as_str)
            .expect("system");
        assert!(
            system.contains(expected_fragment),
            "policy={policy:?}, ui_locale={ui_locale:?}, system={system}"
        );
        assert!(system.contains("Keep purpose_key in lowercase ASCII snake_case"));
    }

    let cp_item = item_with_cloud(
        "CheckpointTarget",
        Some("cp_cat"),
        &[],
        CloudPolicy::CloudAllowed,
    );
    fixture.insert(&cp_item);
    fixture.add_document(&cp_item, 1, "Checkpoint body");
    let cp_job = fixture.claim(cp_item.id());
    let stage = registry.stage("narrative_update").expect("stage");
    let narrative_setting = settings
        .stages
        .iter()
        .find(|s| s.id == "narrative_update")
        .expect("setting");
    let provider: Arc<dyn ChatProvider> = Arc::new(FakeProvider::with_replies(Vec::new()));
    let mut ctx_a = StageContext::new(
        fixture.db.as_ref(),
        &cp_job,
        "",
        1,
        narrative_setting,
        Some(Arc::clone(&provider)),
        true,
    );
    ctx_a.ai_output_language = AiOutputLanguage::FollowUi;
    ctx_a.ui_locale = Locale::ZhCn;
    let mut ctx_b = StageContext::new(
        fixture.db.as_ref(),
        &cp_job,
        "",
        1,
        narrative_setting,
        Some(provider),
        true,
    );
    ctx_b.ai_output_language = AiOutputLanguage::FollowUi;
    ctx_b.ui_locale = Locale::En;
    assert_ne!(
        stage.checkpoint_policy(&ctx_a),
        stage.checkpoint_policy(&ctx_b)
    );
}
