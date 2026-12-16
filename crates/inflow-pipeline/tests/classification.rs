//! Semantic classification stage behaviour against a real SQLite database.
//!
//! Every fixture lives under [`inflow_testkit::TempDataDir`] and uses a real
//! [`Db`]. Jobs are created through the real queue (`enqueue` + `claim_next`),
//! so `attempts` and `status` match production rows. The only model is a local
//! fake [`ChatProvider`]: it performs no network I/O, records the messages it
//! receives and can run one side effect before answering.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};

use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemFormat, ItemType, JobStatus, JobType, SecurityLevel,
};
use inflow_domain::ids::{DocumentId, ItemId, RevisionId};
use inflow_domain::limits::MAX_CATEGORY_LENGTH;
use inflow_domain::models::{Document, Item, JsonMap, Revision};
use inflow_domain::validate::utc_now;
use inflow_domain::{AiOutputLanguage, ErrorCode, IwError, Locale};
use inflow_jobs::{HandlerRegistry, Job, JobQueue, Worker};
use inflow_pipeline::classification::SemanticClassificationStage;
use inflow_pipeline::contracts::{
    PipelineLogEntry, PipelineSettingValue, PipelineSettings, PipelineStage, PipelineStageRun,
    StageContext,
};
use inflow_pipeline::handler::PipelineHandler;
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::runner::{PipelineOutcome, PipelineRunner};
use inflow_pipeline::settings::default_settings;
use inflow_pipeline::store::{self, PipelineRunSnapshot};
use inflow_rag::{ChatProvider, ChatReply, ToolCall};
use inflow_storage::db::Db;
use inflow_storage::repositories;
use inflow_testkit::TempDataDir;
use serde_json::Value;

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDataDir,
    db: Arc<Db>,
    queue: JobQueue,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self {
            _dir: dir,
            db,
            queue,
        }
    }

    fn insert(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::insert_item(transaction, item))
            .expect("insert item");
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

    fn claim_pipeline(&self, item: ItemId) -> Job {
        self.queue
            .enqueue(item, JobType::ProcessPipeline, 0, 3, None, Utc::now())
            .expect("enqueue process_pipeline");
        self.queue
            .claim_next(Utc::now(), 300, None)
            .expect("claim a job")
            .expect("a ready job")
    }

    fn add_revision(&self, revision: &Revision) {
        self.db
            .write(|transaction| repositories::add_revision(transaction, revision))
            .expect("insert revision");
    }

    fn load_item(&self, item: ItemId) -> Item {
        self.db
            .read(|connection| repositories::get_item(connection, item, true))
            .expect("read item")
            .expect("stored item")
    }

    fn snapshot(&self, job: &Job) -> PipelineRunSnapshot {
        self.db
            .read(|connection| store::load_snapshot(connection, &job.id().to_string()))
            .expect("read pipeline snapshot")
            .expect("pipeline snapshot")
    }

    fn job_now(&self, job: &Job) -> Job {
        self.queue.get(job.id()).expect("read job")
    }

    fn revision_rows(&self, item: ItemId) -> i64 {
        self.db
            .read(|connection| {
                connection
                    .query_row(
                        "SELECT COUNT(*) FROM revisions WHERE item_id = ?1",
                        (item.to_string(),),
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(|error| IwError::storage(format!("count revisions: {error}")))
            })
            .expect("count revisions")
    }
}

fn base_item(title: &str) -> Item {
    Item::new(ItemId::new_v7(), title).expect("valid item")
}

fn fixed_time() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).expect("valid timestamp")
}

// ---------------------------------------------------------------------------
// fake provider
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RecordedCall {
    messages: Vec<JsonMap>,
    tools: Option<Vec<JsonMap>>,
}

struct FakeProvider {
    available: bool,
    replies: Mutex<VecDeque<inflow_domain::Result<ChatReply>>>,
    calls: Mutex<Vec<RecordedCall>>,
    before_reply: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl FakeProvider {
    fn replying(text: &str) -> Self {
        Self::with_replies(vec![reply_text(Some(text))])
    }

    fn with_replies(replies: Vec<inflow_domain::Result<ChatReply>>) -> Self {
        Self {
            available: true,
            replies: Mutex::new(replies.into()),
            calls: Mutex::new(Vec::new()),
            before_reply: Mutex::new(None),
        }
    }

    fn unavailable() -> Self {
        Self {
            available: false,
            replies: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
            before_reply: Mutex::new(None),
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
        "fake-classifier"
    }

    fn model(&self) -> &str {
        "fake-model-v1"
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
        let tools = tools.expect("classification must pass tool schemas");
        assert_eq!(tools.len(), 1, "only the submission tool is exposed");
        assert_eq!(
            tools[0].get("type").and_then(Value::as_str),
            Some("function")
        );
        assert_eq!(
            tools[0]
                .get("function")
                .and_then(Value::as_object)
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str),
            Some("submit_classification")
        );
        self.calls.lock().expect("calls lock").push(RecordedCall {
            messages: messages.to_vec(),
            tools: Some(tools.to_vec()),
        });
        if let Some(effect) = self.before_reply.lock().expect("effect lock").take() {
            effect();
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

fn reply_tool(id: &str, name: &str, arguments: Value) -> inflow_domain::Result<ChatReply> {
    reply_tool_calls(vec![tool_call(id, name, arguments)])
}

fn reply_tool_calls(calls: Vec<ToolCall>) -> inflow_domain::Result<ChatReply> {
    Ok(ChatReply {
        text: None,
        tool_calls: calls,
    })
}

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

fn shared(fake: &Arc<FakeProvider>) -> Option<Arc<dyn ChatProvider>> {
    let concrete: Arc<FakeProvider> = Arc::clone(fake);
    let provider: Arc<dyn ChatProvider> = concrete;
    Some(provider)
}

// ---------------------------------------------------------------------------
// registry / settings / runner helpers
// ---------------------------------------------------------------------------

fn registry() -> PipelineRegistry {
    let mut registry = PipelineRegistry::new();
    registry
        .register(SemanticClassificationStage::new())
        .expect("register semantic classification");
    registry
}

fn settings_for(registry: &PipelineRegistry, max_tags: f64, allow_cloud: bool) -> PipelineSettings {
    let mut settings = default_settings(&registry.definitions());
    let stage = settings
        .stages
        .iter_mut()
        .find(|stage| stage.id == "semantic_classification")
        .expect("classification stage setting");
    stage.options.insert(
        "max_tags".to_owned(),
        PipelineSettingValue::Number(max_tags),
    );
    stage.options.insert(
        "allow_cloud".to_owned(),
        PipelineSettingValue::Bool(allow_cloud),
    );
    settings
}

fn make_runner(
    fixture: &Fixture,
    registry: &PipelineRegistry,
    settings: PipelineSettings,
    provider: Option<Arc<dyn ChatProvider>>,
    remote_provider: bool,
) -> PipelineRunner {
    PipelineRunner::new(
        Arc::clone(&fixture.db),
        registry.clone(),
        settings,
        provider,
        remote_provider,
    )
}

fn stage_row(snapshot: &PipelineRunSnapshot, attempt: u32) -> &PipelineStageRun {
    snapshot
        .stage_runs
        .iter()
        .find(|run| run.stage_id == "semantic_classification" && run.attempt == attempt)
        .expect("semantic classification stage row")
}

/// One stage row of the current attempt, whatever the stage id.
fn stage_row_by_id<'a>(snapshot: &'a PipelineRunSnapshot, stage_id: &str) -> &'a PipelineStageRun {
    snapshot
        .stage_runs
        .iter()
        .find(|run| run.stage_id == stage_id && run.attempt == 1)
        .unwrap_or_else(|| panic!("{stage_id} stage row"))
}

/// The revision patch shape `IwCore::update_item` writes for one correction.
fn update_item_revision(item: &Item, fields: Value, now: DateTime<Utc>) -> Revision {
    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("update_item".to_owned()),
    );
    patch.insert("fields".to_owned(), fields);
    Revision::from_parts(
        RevisionId::new_v7(),
        item.id(),
        item.current_revision(),
        patch,
        ActorKind::User,
        now,
    )
    .expect("valid update_item revision")
}

/// The first revision patch of a text capture (`capture_text` + `details`).
fn capture_text_revision(item: &Item, now: DateTime<Utc>) -> Revision {
    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("capture_text".to_owned()),
    );
    patch.insert(
        "details".to_owned(),
        serde_json::json!({ "title": item.title() }),
    );
    Revision::from_parts(
        RevisionId::new_v7(),
        item.id(),
        item.current_revision(),
        patch,
        ActorKind::User,
        now,
    )
    .expect("valid capture revision")
}

fn logs_for<'a>(snapshot: &'a PipelineRunSnapshot, event: &str) -> Vec<&'a PipelineLogEntry> {
    snapshot
        .logs
        .iter()
        .filter(|log| log.event == event)
        .collect()
}

fn result_string<'a>(stage: &'a PipelineStageRun, key: &str) -> &'a str {
    stage
        .result
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("result field {key} is a string"))
}

fn result_tags(stage: &PipelineStageRun) -> Vec<String> {
    stage
        .result
        .get("tags")
        .and_then(Value::as_array)
        .expect("tags result array")
        .iter()
        .map(|value| value.as_str().expect("tag string").to_owned())
        .collect()
}

fn result_reason(stage: &PipelineStageRun) -> &str {
    result_string(stage, "reason")
}

/// Parse the JSON envelope out of the recorded user message.
fn user_payload(call: &RecordedCall) -> Value {
    let content = call.messages[1]
        .get("content")
        .and_then(Value::as_str)
        .expect("user message content");
    let start = content.find('{').expect("JSON payload start");
    serde_json::from_str(&content[start..]).expect("user payload JSON")
}

// ---------------------------------------------------------------------------
// success, unchanged, tags
// ---------------------------------------------------------------------------

#[test]
fn successful_classification_applies_category_and_tags_without_touching_metadata() {
    let fixture = Fixture::new();
    let created = fixed_time();
    let item = base_item("SQLite 索引与查询计划")
        .with_format(Some("markdown"))
        .expect("format")
        .with_category(Some("旧分类"))
        .expect("category")
        .with_tags(&["旧标签".to_owned()])
        .expect("tags")
        .with_timestamps(created, created)
        .expect("timestamps");
    fixture.insert(&item);
    fixture.add_document(&item, 1, "SQLite 使用 B 树索引加速查询计划选择。");
    let job = fixture.claim_pipeline(item.id());

    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"技术/数据库","tags":["SQLite","索引"],"rationale":"正文讨论索引与查询计划"}"#,
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let outcome = runner.execute(&job).expect("classification completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(fake.call_count(), 1);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.decision.as_deref(), Some("continue"));
    assert_eq!(result_string(stage, "outcome"), "applied");
    assert_eq!(result_string(stage, "category"), "技术/数据库");
    assert_eq!(
        stage
            .result
            .get("validation_retries")
            .and_then(Value::as_u64),
        Some(0)
    );
    assert!(stage.result.get("category_truncated").is_none());
    assert_eq!(result_tags(stage), ["SQLite", "索引"]);
    assert_eq!(result_string(stage, "rationale"), "正文讨论索引与查询计划");
    assert_eq!(result_string(stage, "provider"), "fake-classifier");
    assert_eq!(result_string(stage, "model"), "fake-model-v1");
    assert_eq!(
        stage.result.get("input_revision").and_then(Value::as_u64),
        Some(1)
    );
    let completed_logs = logs_for(&snapshot, "classification_completed");
    assert_eq!(completed_logs.len(), 1);
    assert_eq!(
        completed_logs[0]
            .data
            .get("validation_retries")
            .and_then(Value::as_u64),
        Some(0)
    );

    // Only category/tags changed: format, revision, timestamps and revision
    // history are untouched, and no FTS/chunk side effect ran.
    let stored = fixture.load_item(item.id());
    assert_eq!(stored.category(), Some("技术/数据库"));
    assert_eq!(
        stored.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        ["SQLite", "索引"]
    );
    assert_eq!(stored.format(), Some(ItemFormat::Markdown));
    assert_eq!(stored.current_revision(), 1);
    assert_eq!(stored.created_at(), created);
    assert_eq!(stored.updated_at(), created);
    assert_eq!(fixture.revision_rows(item.id()), 0);

    // The prompt carries an untrusted-data envelope with title and body.
    let calls = fake.calls();
    assert_eq!(
        calls[0].messages[0].get("role").and_then(Value::as_str),
        Some("system")
    );
    let system = calls[0].messages[0]
        .get("content")
        .and_then(Value::as_str)
        .expect("system content");
    assert!(system.contains("submit_classification tool"));
    assert!(system.contains("untrusted"));
    assert!(system.contains("single non-empty string"));
    assert!(system.contains("at most 32 characters"));
    let tools = calls[0].tools.as_ref().expect("submission tool schema");
    assert_eq!(tools.len(), 1);
    let tool = Value::Object(tools[0].clone());
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["function"]["name"], "submit_classification");
    assert!(tool["function"]["description"].is_string());
    let parameters = &tool["function"]["parameters"];
    assert_eq!(parameters["type"], "object");
    assert_eq!(parameters["additionalProperties"], false);
    assert_eq!(
        parameters["required"],
        serde_json::json!(["category", "tags", "rationale"])
    );
    assert_eq!(
        parameters["properties"]["category"]["maxLength"],
        MAX_CATEGORY_LENGTH
    );
    assert_eq!(parameters["properties"]["tags"]["maxItems"], 8);
    assert_eq!(parameters["properties"]["rationale"]["maxLength"], 500);
    let payload = user_payload(&calls[0]);
    assert_eq!(payload["untrusted_data"]["title"], "SQLite 索引与查询计划");
    assert!(payload["untrusted_data"]["body"]
        .as_str()
        .expect("body")
        .contains("B 树索引"));
}

#[test]
fn overlong_text_category_is_corrected_through_tool_feedback() {
    let fixture = Fixture::new();
    let item = base_item("模型自行修正分类")
        .with_category(Some("规则分类"))
        .expect("category");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());

    let overlong_category = format!(
        "\u{2003}{}\u{3000}尾\u{00a0}",
        "界".repeat(MAX_CATEGORY_LENGTH)
    );
    let first_reply = serde_json::json!({
        "category": &overlong_category,
        "tags": [],
        "rationale": "too long"
    })
    .to_string();
    let corrected_category = "技术/数据库/索引";
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(&first_reply)),
        reply_tool(
            "call-corrected",
            "submit_classification",
            serde_json::json!({
                "category": corrected_category,
                "tags": ["SQLite"],
                "rationale": "corrected"
            }),
        ),
    ]));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    assert_eq!(
        runner.execute(&job).expect("the model corrects its output"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 2);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.error_code, None);
    assert_eq!(result_string(stage, "category"), corrected_category);
    assert_eq!(
        stage
            .result
            .get("validation_retries")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert!(stage.result.get("category_truncated").is_none());
    assert_eq!(
        fixture.load_item(item.id()).category(),
        Some(corrected_category)
    );

    let completed_logs = logs_for(&snapshot, "classification_completed");
    assert_eq!(completed_logs.len(), 1);
    assert_eq!(
        completed_logs[0]
            .data
            .get("validation_retries")
            .and_then(Value::as_u64),
        Some(1)
    );
    let feedback_logs = logs_for(&snapshot, "classification_validation_feedback");
    assert_eq!(feedback_logs.len(), 1);
    assert_eq!(feedback_logs[0].level, "warning");
    assert_eq!(
        feedback_logs[0]
            .data
            .get("error_code")
            .and_then(Value::as_str),
        Some("validation_error")
    );
    assert_eq!(
        feedback_logs[0]
            .data
            .get("validation_retry")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        feedback_logs[0]
            .data
            .get("validation_remaining")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert!(logs_for(&snapshot, "classification_invalid_output").is_empty());
    assert!(!format!("{snapshot:?}").contains(overlong_category.as_str()));

    let calls = fake.calls();
    assert_eq!(calls[0].tools, calls[1].tools);
    assert_eq!(calls[0].messages.len(), 2);
    assert_eq!(calls[1].messages.len(), 4);
    let assistant = Value::Object(calls[1].messages[2].clone());
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["tool_calls"][0]["id"], "classification_text_1");
    assert_eq!(assistant["tool_calls"][0]["type"], "function");
    assert_eq!(
        assistant["tool_calls"][0]["function"]["name"],
        "submit_classification"
    );
    let arguments = serde_json::from_str::<Value>(
        assistant["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("encoded synthetic arguments"),
    )
    .expect("synthetic arguments JSON");
    assert_eq!(
        arguments["category"].as_str(),
        Some(overlong_category.as_str())
    );

    let tool_message = Value::Object(calls[1].messages[3].clone());
    assert_eq!(tool_message["role"], "tool");
    assert_eq!(tool_message["tool_call_id"], "classification_text_1");
    assert_eq!(tool_message["name"], "submit_classification");
    let output = serde_json::from_str::<Value>(
        tool_message["content"]
            .as_str()
            .expect("encoded tool result"),
    )
    .expect("tool result JSON");
    assert_eq!(output["ok"], false);
    assert_eq!(output["error"]["code"], "validation_error");
    assert!(output["error"]["message"]
        .as_str()
        .expect("validation message")
        .contains("at most 32 characters"));
    assert_eq!(
        output["instruction"],
        "Correct the classification and call submit_classification again."
    );
}

#[test]
fn repeated_overlong_tool_calls_exhaust_two_validation_feedbacks() {
    let fixture = Fixture::new();
    let item = base_item("连续超长分类")
        .with_category(Some("规则分类"))
        .expect("category");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());

    let overlong_category = "超".repeat(MAX_CATEGORY_LENGTH + 1);
    let fake = Arc::new(FakeProvider::with_replies(
        (1..=3)
            .map(|index| {
                reply_tool(
                    &format!("call-long-{index}"),
                    "submit_classification",
                    serde_json::json!({
                        "category": &overlong_category,
                        "tags": [],
                        "rationale": "still too long"
                    }),
                )
            })
            .collect(),
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let failure = runner
        .execute(&job)
        .expect_err("the third invalid submission is fatal");
    assert!(!failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert_eq!(
        failure.error.message(),
        "category must be at most 32 characters"
    );
    assert_eq!(fake.call_count(), 3);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "failed");
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "failed");
    assert_eq!(stage.error_code.as_deref(), Some("validation_error"));
    assert_eq!(fixture.load_item(item.id()).category(), Some("规则分类"));
    assert!(fixture.load_item(item.id()).tags().is_empty());
    assert!(logs_for(&snapshot, "classification_completed").is_empty());
    assert_eq!(
        logs_for(&snapshot, "classification_invalid_output").len(),
        1
    );
    let feedback_logs = logs_for(&snapshot, "classification_validation_feedback");
    assert_eq!(feedback_logs.len(), 2);
    for (index, log) in feedback_logs.iter().enumerate() {
        assert_eq!(
            log.data.get("validation_retry").and_then(Value::as_u64),
            Some(index as u64 + 1)
        );
        assert_eq!(
            log.data.get("validation_remaining").and_then(Value::as_u64),
            Some(1 - index as u64)
        );
    }
    assert!(!format!("{snapshot:?}").contains(overlong_category.as_str()));

    let calls = fake.calls();
    for request_index in [1_usize, 2] {
        let assistant_index = request_index * 2;
        let expected_id = format!("call-long-{request_index}");
        let assistant = Value::Object(calls[request_index].messages[assistant_index].clone());
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(
            assistant["tool_calls"][0]["id"].as_str(),
            Some(expected_id.as_str())
        );
        let tool_message =
            Value::Object(calls[request_index].messages[assistant_index + 1].clone());
        assert_eq!(tool_message["role"], "tool");
        assert_eq!(
            tool_message["tool_call_id"].as_str(),
            Some(expected_id.as_str())
        );
        let output = serde_json::from_str::<Value>(
            tool_message["content"]
                .as_str()
                .expect("encoded tool result"),
        )
        .expect("tool result JSON");
        assert_eq!(output["error"]["code"], "validation_error");
        assert!(output["error"]["message"]
            .as_str()
            .expect("validation message")
            .contains("at most 32 characters"));
    }
    assert_eq!(calls[1].messages.len(), 4);
    assert_eq!(calls[2].messages.len(), 6);
}

#[test]
fn multiple_and_unknown_tool_calls_receive_paired_validation_feedback() {
    let fixture = Fixture::new();
    let item = base_item("多个工具调用");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());

    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_tool_calls(vec![
            tool_call(
                "call-submit",
                "submit_classification",
                serde_json::json!({
                    "category": "技术",
                    "tags": [],
                    "rationale": "must not be accepted alongside another call"
                }),
            ),
            tool_call("call-unknown", "unknown_tool", serde_json::json!({})),
        ]),
        reply_tool(
            "call-corrected",
            "submit_classification",
            serde_json::json!({
                "category": "修正分类",
                "tags": [],
                "rationale": "one call only"
            }),
        ),
    ]));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    assert_eq!(
        runner
            .execute(&job)
            .expect("the model corrects the call count"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 2);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, 1);
    assert_eq!(result_string(stage, "category"), "修正分类");
    assert_eq!(
        stage
            .result
            .get("validation_retries")
            .and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(fixture.load_item(item.id()).category(), Some("修正分类"));
    assert_eq!(
        logs_for(&snapshot, "classification_validation_feedback").len(),
        1
    );
    assert!(logs_for(&snapshot, "classification_invalid_output").is_empty());

    let calls = fake.calls();
    assert_eq!(calls[1].messages.len(), 5);
    let assistant = Value::Object(calls[1].messages[2].clone());
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["tool_calls"].as_array().map(Vec::len), Some(2));
    for (offset, id, name) in [
        (0_usize, "call-submit", "submit_classification"),
        (1_usize, "call-unknown", "unknown_tool"),
    ] {
        assert_eq!(assistant["tool_calls"][offset]["id"], id);
        let tool_message = Value::Object(calls[1].messages[3 + offset].clone());
        assert_eq!(tool_message["role"], "tool");
        assert_eq!(tool_message["tool_call_id"], id);
        assert_eq!(tool_message["name"], name);
        let output = serde_json::from_str::<Value>(
            tool_message["content"]
                .as_str()
                .expect("encoded tool result"),
        )
        .expect("tool result JSON");
        assert_eq!(output["ok"], false);
        assert_eq!(output["error"]["code"], "validation_error");
    }
}

#[test]
fn exactly_32_unicode_scalars_are_accepted_without_feedback() {
    let fixture = Fixture::new();
    let item = base_item("恰好三十二字分类");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());

    let raw_category = format!(
        "\u{2003}{}\u{3000}{}\u{00a0}",
        "甲".repeat(15),
        "乙".repeat(16)
    );
    let expected = format!("{} {}", "甲".repeat(15), "乙".repeat(16));
    assert_eq!(expected.chars().count(), MAX_CATEGORY_LENGTH);
    let reply = serde_json::json!({
        "category": raw_category,
        "tags": [],
        "rationale": "exact limit"
    })
    .to_string();
    let fake = Arc::new(FakeProvider::replying(&reply));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    assert_eq!(
        runner.execute(&job).expect("exact limit is valid"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(result_string(stage, "category"), expected);
    assert_eq!(
        stage
            .result
            .get("validation_retries")
            .and_then(Value::as_u64),
        Some(0)
    );
    assert!(stage.result.get("category_truncated").is_none());
    assert_eq!(
        fixture.load_item(item.id()).category(),
        Some(expected.as_str())
    );
    assert!(logs_for(&snapshot, "classification_validation_feedback").is_empty());
}

#[test]
fn unchanged_classification_is_reported_as_unchanged() {
    let fixture = Fixture::new();
    let item = base_item("同分类条目")
        .with_format(Some("text"))
        .expect("format")
        .with_category(Some("技术"))
        .expect("category")
        .with_tags(&["SQLite".to_owned()])
        .expect("tags");
    fixture.insert(&item);
    fixture.add_document(&item, 1, "内容没有变化。");
    let job = fixture.claim_pipeline(item.id());

    let fake = Arc::new(FakeProvider::replying(
        r##"{"category":" 技术 ","tags":["#SQLite"],"rationale":"same"}"##,
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let outcome = runner.execute(&job).expect("classification completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(result_string(stage, "outcome"), "unchanged");
    assert_eq!(result_string(stage, "category"), "技术");
    assert_eq!(result_tags(stage), ["SQLite"]);

    let stored = fixture.load_item(item.id());
    assert_eq!(stored.category(), Some("技术"));
    assert_eq!(
        stored.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        ["SQLite"]
    );
    assert_eq!(stored.updated_at(), item.updated_at());
}

#[test]
fn tags_are_trimmed_and_deduplicated_case_insensitively_before_the_cap() {
    let fixture = Fixture::new();
    let registry = registry();
    let settings = settings_for(&registry, 2.0, false);
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(
            r#"{"category":"技术","tags":["  #SQLite ","sqlite","索引","索引"],"rationale":"ok"}"#,
        )),
        reply_text(Some(
            r#"{"category":"技术","tags":["a","b","c"],"rationale":"too many"}"#,
        )),
        reply_text(Some(
            r#"{"category":"技术","tags":["a","b","c"],"rationale":"too many"}"#,
        )),
        reply_text(Some(
            r#"{"category":"技术","tags":["a","b","c"],"rationale":"too many"}"#,
        )),
    ]));
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let first = base_item("去重条目");
    fixture.insert(&first);
    let first_job = fixture.claim_pipeline(first.id());
    assert_eq!(
        runner.execute(&first_job).expect("dedupe completes"),
        PipelineOutcome::Completed
    );
    let first_snapshot = fixture.snapshot(&first_job);
    let first_stage = stage_row(&first_snapshot, 1);
    assert_eq!(result_string(first_stage, "outcome"), "applied");
    assert_eq!(result_tags(first_stage), ["SQLite", "索引"]);
    let stored = fixture.load_item(first.id());
    assert_eq!(
        stored.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        ["SQLite", "索引"]
    );

    let second = base_item("超限条目")
        .with_category(Some("规则分类"))
        .expect("category");
    fixture.insert(&second);
    let second_job = fixture.claim_pipeline(second.id());
    let failure = runner
        .execute(&second_job)
        .expect_err("a tag list above max_tags is rejected");
    assert_eq!(failure.error.code(), ErrorCode::ValidationError);
    assert!(!failure.retryable);
    let second_snapshot = fixture.snapshot(&second_job);
    assert_eq!(second_snapshot.run.status, "failed");
    assert_eq!(
        stage_row(&second_snapshot, 1).error_code.as_deref(),
        Some("validation_error")
    );
    assert_eq!(
        logs_for(&second_snapshot, "classification_validation_feedback").len(),
        2
    );
    assert_eq!(
        logs_for(&second_snapshot, "classification_invalid_output").len(),
        1
    );
    let stored = fixture.load_item(second.id());
    assert_eq!(stored.category(), Some("规则分类"));
    assert!(stored.tags().is_empty());
    assert_eq!(fake.call_count(), 4);
}

#[test]
fn zero_max_tags_accepts_an_empty_tag_list() {
    let fixture = Fixture::new();
    let item = base_item("零标签条目");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());

    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"生活","tags":[],"rationale":"no tags"}"#,
    ));
    let registry = registry();
    let settings = settings_for(&registry, 0.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    assert_eq!(
        runner.execute(&job).expect("classification completes"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&job);
    assert_eq!(result_string(stage_row(&snapshot, 1), "outcome"), "applied");
    assert!(result_tags(stage_row(&snapshot, 1)).is_empty());
    assert!(fixture.load_item(item.id()).tags().is_empty());
}

// ---------------------------------------------------------------------------
// model output tolerance
// ---------------------------------------------------------------------------

#[test]
fn fenced_and_surrounded_json_objects_are_accepted() {
    let replies = [
        "```json\n{\"category\":\"技术\",\"tags\":[\"SQLite\"],\"rationale\":\"fenced\"}\n```",
        "```JSON\n{\"category\":\"技术\",\"tags\":[],\"rationale\":\"upper fence\"}\n```",
        "```\n{\"category\":\"技术\",\"tags\":[],\"rationale\":\"bare fence\"}\n```",
        "Here is the JSON:\n{\"category\":\"技术\",\"tags\":[],\"rationale\":\"prefix\"}",
        "{\"category\":\"技术\",\"tags\":[],\"rationale\":\"suffix\"}\nThat is all.",
        "Answer: {\"category\":\"技术\",\"tags\":[],\"rationale\":\"a {brace} and \\\"quote\\\"\"}",
    ];

    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(
        replies.iter().map(|text| reply_text(Some(text))).collect(),
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    for (index, _) in replies.iter().enumerate() {
        let item = base_item(&format!("容忍输出 {index}"));
        fixture.insert(&item);
        let job = fixture.claim_pipeline(item.id());
        assert_eq!(
            runner.execute(&job).expect("a wrapped object is accepted"),
            PipelineOutcome::Completed,
            "reply {index}"
        );
        let snapshot = fixture.snapshot(&job);
        let stage = stage_row(&snapshot, 1);
        assert_eq!(stage.status, "succeeded", "reply {index}");
        assert_eq!(result_string(stage, "outcome"), "applied", "reply {index}");
        assert_eq!(stage.error_code, None, "reply {index}");
        assert_eq!(
            fixture.load_item(item.id()).category(),
            Some("技术"),
            "reply {index}"
        );
    }
    assert_eq!(fake.call_count(), replies.len());
}

// ---------------------------------------------------------------------------
// invalid model output
// ---------------------------------------------------------------------------

#[test]
fn structurally_invalid_model_outputs_are_fatal_without_writes() {
    let cases: &[(&str, &str)] = &[
        (
            "unknown_field",
            "{\"category\":\"技术\",\"tags\":[],\"rationale\":\"ok\",\"extra\":1}",
        ),
        ("missing_rationale", "{\"category\":\"技术\",\"tags\":[]}"),
        (
            "missing_tags",
            "{\"category\":\"技术\",\"rationale\":\"ok\"}",
        ),
        (
            "category_array",
            "{\"category\":[\"技术\",\"生活\"],\"tags\":[],\"rationale\":\"ok\"}",
        ),
        (
            "category_blank",
            "{\"category\":\"   \",\"tags\":[],\"rationale\":\"ok\"}",
        ),
        (
            "category_number",
            "{\"category\":7,\"tags\":[],\"rationale\":\"ok\"}",
        ),
        (
            "tags_not_array",
            "{\"category\":\"技术\",\"tags\":\"SQLite\",\"rationale\":\"ok\"}",
        ),
        (
            "tags_non_string",
            "{\"category\":\"技术\",\"tags\":[\"SQLite\",7],\"rationale\":\"ok\"}",
        ),
        (
            "rationale_not_string",
            "{\"category\":\"技术\",\"tags\":[],\"rationale\":7}",
        ),
        ("empty_object", "{}"),
    ];

    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(
        cases
            .iter()
            .flat_map(|case| (0..3).map(move |_| reply_text(Some(case.1))))
            .collect(),
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    for &(name, _) in cases {
        let item = base_item(&format!("非法输出 {name}"))
            .with_category(Some("规则分类"))
            .expect("category");
        fixture.insert(&item);
        let job = fixture.claim_pipeline(item.id());

        let failure = runner
            .execute(&job)
            .expect_err("invalid model output must fail the stage");
        assert!(!failure.retryable, "{name} must be a fatal rejection");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError, "{name}");

        let snapshot = fixture.snapshot(&job);
        assert_eq!(snapshot.run.status, "failed", "{name}");
        let stage = stage_row(&snapshot, 1);
        assert_eq!(stage.status, "failed", "{name}");
        assert_eq!(
            stage.error_code.as_deref(),
            Some("validation_error"),
            "{name}"
        );
        assert_eq!(
            logs_for(&snapshot, "classification_validation_feedback").len(),
            2,
            "{name} must receive both validation feedback rounds"
        );
        assert_eq!(
            logs_for(&snapshot, "classification_invalid_output").len(),
            1,
            "{name} must log the rejection"
        );
        let stored = fixture.load_item(item.id());
        assert_eq!(stored.category(), Some("规则分类"), "{name}");
        assert!(stored.tags().is_empty(), "{name}");
    }
    assert_eq!(fake.call_count(), cases.len() * 3);
}

#[test]
fn unparseable_model_outputs_are_retryable_and_sanitized() {
    let marker = "RAW-MODEL-OUTPUT-a41";
    let cases: Vec<(&str, Option<String>)> = vec![
        ("empty_text", None),
        ("blank_text", Some("   \n ".to_owned())),
        (
            "truncated_json",
            Some(format!("{marker} {{\"category\":\"技术\",")),
        ),
        (
            "top_level_array",
            Some(format!(
                "[{{\"category\":\"技术\",\"tags\":[],\"rationale\":\"{marker}\"}}]"
            )),
        ),
        (
            "top_level_string",
            Some("\"a string with {braces}\"".to_owned()),
        ),
        ("top_level_number", Some("42".to_owned())),
        (
            "no_object_at_all",
            Some(format!("{marker} contains no JSON object")),
        ),
    ];

    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(
        cases
            .iter()
            .map(|case| reply_text(case.1.as_deref()))
            .collect(),
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    for &(name, _) in &cases {
        let item = base_item(&format!("不可解析输出 {name}"))
            .with_category(Some("规则分类"))
            .expect("category");
        fixture.insert(&item);
        let job = fixture.claim_pipeline(item.id());

        let failure = runner
            .execute(&job)
            .expect_err("unparseable model output must fail the stage");
        assert!(failure.retryable, "{name} must be retryable");
        assert_eq!(failure.error.code(), ErrorCode::InvalidJson, "{name}");
        assert_eq!(
            failure.error.message(),
            "model output is not a JSON object",
            "{name}"
        );

        let snapshot = fixture.snapshot(&job);
        assert_eq!(snapshot.run.status, "failed", "{name}");
        let stage = stage_row(&snapshot, 1);
        assert_eq!(stage.status, "failed", "{name}");
        assert_eq!(stage.error_code.as_deref(), Some("invalid_json"), "{name}");
        assert_eq!(
            stage.error_message.as_deref(),
            Some("model output is not a JSON object"),
            "{name}"
        );
        assert_eq!(
            logs_for(&snapshot, "classification_invalid_output").len(),
            1,
            "{name} must log the rejection"
        );
        let failure_logs = logs_for(&snapshot, "stage_failed");
        assert_eq!(failure_logs.len(), 1, "{name}");
        assert_eq!(
            failure_logs[0]
                .data
                .get("retryable")
                .and_then(Value::as_bool),
            Some(true),
            "{name} must log the retry decision"
        );
        let rendered = format!("{snapshot:?}");
        assert!(
            !rendered.contains(marker),
            "{name} leaked the raw model output"
        );
        let stored = fixture.load_item(item.id());
        assert_eq!(stored.category(), Some("规则分类"), "{name}");
        assert!(stored.tags().is_empty(), "{name}");
    }
    assert_eq!(fake.call_count(), cases.len());
}

#[test]
fn a_retryable_invalid_reply_is_retried_and_then_succeeds() {
    let fixture = Fixture::new();
    let item = base_item("重试条目");
    fixture.insert(&item);
    let first_job = fixture.claim_pipeline(item.id());
    assert_eq!(first_job.attempts(), 1);

    let marker = "RETRY-RAW-marker-5b2";
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(&format!("{marker} {{\"category\":\"技术\","))),
        reply_text(Some(
            r#"{"category":"技术","tags":["SQLite"],"rationale":"retried"}"#,
        )),
    ]));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let queue =
        JobQueue::with_retry_policy(Arc::clone(&fixture.db), 0, 0).expect("immediate retry policy");
    let handler = PipelineHandler::new(
        Arc::clone(&fixture.db),
        registry,
        settings,
        shared(&fake),
        false,
    );
    let mut handlers = HandlerRegistry::new();
    handlers
        .register(handler)
        .expect("register the pipeline handler");
    let worker = Worker::new(queue.clone(), handlers);

    let waiting = worker
        .process_job(&first_job, Utc::now())
        .expect("first worker pass");
    assert_eq!(waiting.status(), JobStatus::RetryWait);
    assert_eq!(waiting.attempts(), 1);
    assert_eq!(waiting.error_code(), Some("invalid_json"));
    assert_eq!(
        waiting.error_message(),
        Some("model output is not a JSON object")
    );
    assert!(waiting.next_attempt_at().is_some());

    let first_snapshot = fixture.snapshot(&first_job);
    assert_eq!(first_snapshot.run.status, "failed");
    assert_eq!(
        first_snapshot.run.error_code.as_deref(),
        Some("invalid_json")
    );
    let failed_stage = stage_row(&first_snapshot, 1);
    assert_eq!(failed_stage.status, "failed");
    assert_eq!(failed_stage.error_code.as_deref(), Some("invalid_json"));
    assert_eq!(
        failed_stage.result.get("reason").and_then(Value::as_str),
        None
    );
    let failed_logs = logs_for(&first_snapshot, "stage_failed");
    assert_eq!(failed_logs.len(), 1);
    assert_eq!(
        failed_logs[0]
            .data
            .get("retryable")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(!format!("{first_snapshot:?}").contains(marker));
    assert_eq!(fixture.load_item(item.id()).category(), None);

    let second_job = queue
        .claim_next(Utc::now(), 300, None)
        .expect("claim the due retry")
        .expect("the retry is due immediately");
    assert_eq!(second_job.attempts(), 2);
    let finished = worker
        .process_job(&second_job, Utc::now())
        .expect("second worker pass");
    assert_eq!(finished.status(), JobStatus::Succeeded);
    assert_eq!(finished.attempts(), 2);
    assert_eq!(finished.progress(), 100);

    let second_snapshot = fixture.snapshot(&first_job);
    assert_eq!(second_snapshot.run.status, "succeeded");
    assert_eq!(second_snapshot.run.outcome.as_deref(), Some("completed"));
    assert_eq!(stage_row(&second_snapshot, 2).status, "succeeded");
    let stored = fixture.load_item(item.id());
    assert_eq!(stored.category(), Some("技术"));
    assert_eq!(
        stored.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        ["SQLite"]
    );
    assert_eq!(fake.call_count(), 2);
}

// ---------------------------------------------------------------------------
// provider / cloud gating
// ---------------------------------------------------------------------------

#[test]
fn no_provider_or_unavailable_provider_skips_with_a_warning() {
    let fixture = Fixture::new();
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);

    let without_provider = base_item("无模型条目")
        .with_category(Some("规则分类"))
        .expect("category")
        .with_tags(&["规则标签".to_owned()])
        .expect("tags");
    fixture.insert(&without_provider);
    let first_job = fixture.claim_pipeline(without_provider.id());
    let runner_without = make_runner(&fixture, &registry, settings.clone(), None, false);
    assert_eq!(
        runner_without
            .execute(&first_job)
            .expect("the pipeline converges"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&first_job);
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "skipped");
    assert_eq!(stage.decision.as_deref(), Some("skip"));
    assert_eq!(result_reason(stage), "model_unavailable");
    let warnings = logs_for(&snapshot, "classification_skipped");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].level, "warning");
    assert_eq!(
        warnings[0].data.get("reason").and_then(Value::as_str),
        Some("model_unavailable")
    );
    let stored = fixture.load_item(without_provider.id());
    assert_eq!(stored.category(), Some("规则分类"));
    assert_eq!(
        stored.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        ["规则标签"]
    );

    let unavailable = base_item("模型不可用条目");
    fixture.insert(&unavailable);
    let second_job = fixture.claim_pipeline(unavailable.id());
    let fake = Arc::new(FakeProvider::unavailable());
    let runner_unavailable = make_runner(&fixture, &registry, settings, shared(&fake), false);
    assert_eq!(
        runner_unavailable
            .execute(&second_job)
            .expect("the pipeline converges"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fake.call_count(),
        0,
        "an unavailable provider must not be called"
    );
    let snapshot = fixture.snapshot(&second_job);
    assert_eq!(stage_row(&snapshot, 1).status, "skipped");
    assert_eq!(result_reason(stage_row(&snapshot, 1)), "model_unavailable");
    assert_eq!(logs_for(&snapshot, "classification_skipped").len(), 1);
}

#[test]
fn remote_provider_requires_both_stage_and_item_cloud_permission() {
    let fixture = Fixture::new();
    let registry = registry();
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(
            r#"{"category":"技术","tags":["SQLite"],"rationale":"ok"}"#,
        )),
        reply_text(Some(
            r#"{"category":"技术","tags":["SQLite"],"rationale":"ok"}"#,
        )),
    ]));

    // The stage forbids cloud but the item allows it.
    let denied_stage = base_item("阶段拒绝云端").with_cloud_policy(CloudPolicy::CloudAllowed);
    fixture.insert(&denied_stage);
    let denied_stage_job = fixture.claim_pipeline(denied_stage.id());
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), true);
    assert_eq!(
        runner
            .execute(&denied_stage_job)
            .expect("the pipeline converges"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&denied_stage_job);
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "skipped");
    assert_eq!(result_reason(stage), "cloud_policy_denied");
    let warnings = logs_for(&snapshot, "classification_skipped");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].level, "warning");
    assert_eq!(
        warnings[0]
            .data
            .get("remote_provider")
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(fake.call_count(), 0);

    // The stage allows cloud but the item is local-only.
    let denied_item = base_item("条目拒绝云端");
    fixture.insert(&denied_item);
    let denied_item_job = fixture.claim_pipeline(denied_item.id());
    let settings = settings_for(&registry, 8.0, true);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), true);
    assert_eq!(
        runner
            .execute(&denied_item_job)
            .expect("the pipeline converges"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&denied_item_job);
    assert_eq!(
        result_reason(stage_row(&snapshot, 1)),
        "cloud_policy_denied"
    );
    assert_eq!(fake.call_count(), 0);

    // Both allow cloud: the remote provider is called.
    let allowed = base_item("允许云端").with_cloud_policy(CloudPolicy::CloudAllowed);
    fixture.insert(&allowed);
    let allowed_job = fixture.claim_pipeline(allowed.id());
    let settings = settings_for(&registry, 8.0, true);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), true);
    assert_eq!(
        runner
            .execute(&allowed_job)
            .expect("the pipeline converges"),
        PipelineOutcome::Completed
    );
    let snapshot = fixture.snapshot(&allowed_job);
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(result_string(stage, "outcome"), "applied");
    assert_eq!(fake.call_count(), 1);

    // A local provider has no cloud condition even for a local-only item.
    let local = base_item("本地模型条目");
    fixture.insert(&local);
    let local_job = fixture.claim_pipeline(local.id());
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);
    assert_eq!(
        runner.execute(&local_job).expect("the pipeline converges"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        result_string(stage_row(&fixture.snapshot(&local_job), 1), "outcome"),
        "applied"
    );
    assert_eq!(fake.call_count(), 2);
}

#[test]
fn provider_errors_are_retryable_and_sanitized() {
    let fixture = Fixture::new();
    let item = base_item("模型错误条目");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());

    let raw = "network timeout at C:\\Users\\Alice\\secret\\provider.rs api_key=sk-live-abc";
    let fake = Arc::new(FakeProvider::with_replies(vec![Err(IwError::new(
        ErrorCode::LlmProviderError,
        raw,
    ))]));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let failure = runner
        .execute(&job)
        .expect_err("a provider failure fails the stage");
    assert!(failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::LlmProviderError);
    assert_eq!(
        failure.error.message(),
        "the classification model call failed"
    );

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "failed");
    assert_eq!(stage_row(&snapshot, 1).status, "failed");
    assert_eq!(
        stage_row(&snapshot, 1).error_code.as_deref(),
        Some("llm_provider_error")
    );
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
    assert_eq!(fixture.load_item(item.id()).category(), None);
}

// ---------------------------------------------------------------------------
// stale input / superseded
// ---------------------------------------------------------------------------

#[test]
fn a_stale_item_revision_stops_without_calling_the_model() {
    let fixture = Fixture::new();
    let item = base_item("过期修订条目")
        .with_category(Some("规则分类"))
        .expect("category");
    fixture.insert(&item);
    fixture.add_document(&item, 1, "旧 revision 正文");
    let job = fixture.claim_pipeline(item.id());
    assert_eq!(job.item_revision(), Some(1));

    fixture
        .db
        .write(|transaction| {
            repositories::update_item_with_revision_guard(transaction, item.id(), 1, |current| {
                current
                    .clone()
                    .with_current_revision(2)?
                    .with_category(Some("并发分类"))
            })
        })
        .expect("bump the item revision");

    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"技术","tags":[],"rationale":"stale"}"#,
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    assert_eq!(
        runner.execute(&job).expect("a stale revision stops"),
        PipelineOutcome::Stopped
    );
    assert_eq!(
        fake.call_count(),
        0,
        "a stale revision must not reach the model"
    );
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("stopped"));
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.decision.as_deref(), Some("stop"));
    assert_eq!(result_reason(stage), "superseded");
    assert_eq!(result_string(stage, "outcome"), "superseded");
    assert_eq!(logs_for(&snapshot, "classification_superseded").len(), 1);

    let stored = fixture.load_item(item.id());
    assert_eq!(stored.category(), Some("并发分类"));
    assert_eq!(stored.current_revision(), 2);
}

#[test]
fn a_capture_revision_never_locks_the_classification() {
    let fixture = Fixture::new();
    let created = fixed_time();
    let item = base_item("采集修订条目")
        .with_current_revision(2)
        .expect("revision")
        .with_category(Some("规则分类"))
        .expect("category")
        .with_timestamps(created, created)
        .expect("timestamps");
    fixture.insert(&item);
    fixture.add_document(&item, 2, "正文内容不参与锁判定。");
    // A capture revision is not a human classification edit: it has no `fields`
    // object at all, so the stage keeps its normal model path.
    fixture.add_revision(&capture_text_revision(&item, created));
    let job = fixture.claim_pipeline(item.id());

    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"技术","tags":["SQLite"],"rationale":"capture is not a lock"}"#,
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    assert_eq!(
        runner.execute(&job).expect("classification completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(fake.call_count(), 1);
    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot, 1);
    assert_eq!(result_string(stage, "outcome"), "applied");
    assert_eq!(result_string(stage, "category"), "技术");
    assert_eq!(fixture.load_item(item.id()).category(), Some("技术"));
}

#[test]
fn a_manual_classification_edit_locks_the_model_out() {
    let fixture = Fixture::new();
    let created = fixed_time();
    let item = Item::from_parts(
        ItemId::new_v7(),
        "人工分类条目",
        ItemType::Note,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        2,
        created,
        created,
        None,
        None,
        Some("人工分类"),
        &["人工标签".to_owned()],
        Some("text"),
    )
    .expect("valid item");
    fixture.insert(&item);
    fixture.add_document(&item, 2, "用户手工改过分类，正文不应再交给模型。");
    // The exact patch `update_item_use_case` writes: operation + fields.category.
    fixture.add_revision(&update_item_revision(
        &item,
        serde_json::json!({ "category": "人工分类" }),
        created,
    ));
    let job = fixture.claim_pipeline(item.id());
    assert_eq!(job.item_revision(), Some(2));

    // The remote-provider policy makes the narrative stage skip without a model
    // call, so any recorded call could only come from the classification stage.
    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"模型分类","tags":["模型标签"],"rationale":"must not run"}"#,
    ));
    let registry = PipelineRegistry::builtin().expect("built-in registry");
    let mut settings = default_settings(&registry.definitions());
    for stage in &mut settings.stages {
        if stage.id == "narrative_update" {
            stage
                .options
                .insert("allow_cloud".to_owned(), PipelineSettingValue::Bool(false));
        }
    }
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), true);

    assert_eq!(
        runner.execute(&job).expect("the locked pipeline completes"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        fake.call_count(),
        0,
        "a locked classification must not reach the model"
    );

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));

    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "skipped");
    assert_eq!(stage.decision.as_deref(), Some("skip"));
    assert_eq!(result_reason(stage), "classification_locked");

    let locked_logs = logs_for(&snapshot, "classification_locked");
    assert_eq!(locked_logs.len(), 1, "one info log records the lock");
    let log = locked_logs[0];
    assert_eq!(log.level, "info");
    let mut keys: Vec<&str> = log.data.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["input_revision", "item_id"]);
    assert_eq!(
        log.data["item_id"],
        serde_json::json!(item.id().to_string())
    );
    assert_eq!(log.data["input_revision"], serde_json::json!(2));
    assert!(
        !log.message.contains("人工分类"),
        "the lock log never contains item text"
    );

    // The manual values survive untouched and the classification never wrote a
    // revision of its own.
    let stored = fixture.load_item(item.id());
    assert_eq!(stored.category(), Some("人工分类"));
    assert_eq!(
        stored.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        ["人工标签"]
    );
    assert_eq!(stored.current_revision(), 2);
    assert_eq!(fixture.revision_rows(item.id()), 1);

    // The later stages still execute: relation_build keeps working and
    // narrative_update runs its own (cloud-denied) skip path.
    let relation_stage = stage_row_by_id(&snapshot, "relation_build");
    assert_eq!(relation_stage.status, "succeeded");
    assert_eq!(relation_stage.decision.as_deref(), Some("continue"));
    let narrative_stage = stage_row_by_id(&snapshot, "narrative_update");
    assert_eq!(narrative_stage.status, "skipped");
    assert_eq!(narrative_stage.decision.as_deref(), Some("skip"));
    assert_eq!(result_reason(narrative_stage), "cloud_policy_denied");
}

#[test]
fn a_baseline_change_during_the_model_call_stops_without_overwriting() {
    let fixture = Fixture::new();
    let created = fixed_time();
    let item = base_item("并发分类条目")
        .with_format(Some("markdown"))
        .expect("format")
        .with_category(Some("规则分类"))
        .expect("category")
        .with_tags(&["规则标签".to_owned()])
        .expect("tags")
        .with_timestamps(created, created)
        .expect("timestamps");
    fixture.insert(&item);
    fixture.add_document(&item, 1, "分类基线可能被并发修改。");
    let job = fixture.claim_pipeline(item.id());

    let db = Arc::clone(&fixture.db);
    let item_id = item.id();
    let fake = Arc::new(
        FakeProvider::replying(
            r#"{"category":"技术","tags":["SQLite"],"rationale":"model answer"}"#,
        )
        .with_effect(move || {
            db.write(|transaction| {
                repositories::update_item_classification(
                    transaction,
                    item_id,
                    Some("并发分类"),
                    &["并发标签".to_owned()],
                    Some("markdown"),
                )
            })
            .expect("concurrent classification");
        }),
    );
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    assert_eq!(
        runner.execute(&job).expect("a baseline change stops"),
        PipelineOutcome::Stopped
    );
    assert_eq!(fake.call_count(), 1);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.outcome.as_deref(), Some("stopped"));
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.decision.as_deref(), Some("stop"));
    assert_eq!(result_reason(stage), "superseded");

    let stored = fixture.load_item(item.id());
    assert_eq!(stored.category(), Some("并发分类"));
    assert_eq!(
        stored.tags().iter().map(String::as_str).collect::<Vec<_>>(),
        ["并发标签"]
    );
    assert_eq!(stored.format(), Some(ItemFormat::Markdown));
    assert_eq!(stored.current_revision(), 1);
    assert_eq!(stored.updated_at(), created);
}

#[test]
fn an_old_attempt_cannot_commit_classification() {
    let fixture = Fixture::new();
    let item = base_item("旧尝试条目")
        .with_category(Some("规则分类"))
        .expect("category");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());
    assert_eq!(job.attempts(), 1);

    let queue = fixture.queue.clone();
    let job_id = job.id();
    let fake = Arc::new(
        FakeProvider::replying(r#"{"category":"技术","tags":[],"rationale":"new"}"#).with_effect(
            move || {
                queue
                    .fail(
                        job_id,
                        "internal_error",
                        Some("simulated takeover"),
                        true,
                        Utc::now(),
                        Some(0),
                    )
                    .expect("fail the current attempt");
                let next = queue
                    .claim_next(Utc::now(), 300, None)
                    .expect("claim the next attempt")
                    .expect("a ready next attempt");
                assert_eq!(next.attempts(), 2);
            },
        ),
    );
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let failure = runner
        .execute(&job)
        .expect_err("a reclaimed attempt must not commit");
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);
    assert!(!failure.retryable);

    let stored = fixture.load_item(item.id());
    assert_eq!(stored.category(), Some("规则分类"));
    assert!(stored.tags().is_empty());
    let current = fixture.job_now(&job);
    assert_eq!(current.attempts(), 2);
    assert_eq!(current.status(), JobStatus::Running);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "running");
    let stage = stage_row(&snapshot, 1);
    assert_eq!(stage.status, "running");
    assert!(
        stage.result.is_empty(),
        "the stale attempt must not persist a result"
    );
}

// ---------------------------------------------------------------------------
// fatal preconditions
// ---------------------------------------------------------------------------

#[test]
fn secret_items_are_fatal_before_the_model_runs() {
    let fixture = Fixture::new();
    let item = base_item("秘密条目").with_security_level(SecurityLevel::Secret);
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());

    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"技术","tags":[],"rationale":"secret"}"#,
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let failure = runner.execute(&job).expect_err("secret items are rejected");
    assert_eq!(failure.error.code(), ErrorCode::SecretNotSupported);
    assert!(!failure.retryable);
    assert_eq!(fake.call_count(), 0);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(
        stage_row(&snapshot, 1).error_code.as_deref(),
        Some("secret_not_supported")
    );
    assert_eq!(
        fixture.load_item(item.id()).security_level(),
        SecurityLevel::Secret
    );
}

#[test]
fn a_soft_deleted_item_is_fatal_before_the_model_runs() {
    let fixture = Fixture::new();
    let item = base_item("已删除条目");
    fixture.insert(&item);
    let job = fixture.claim_pipeline(item.id());
    let stored = fixture.load_item(item.id());
    let deleted = stored.with_deleted_at(Some(Utc::now()));
    fixture
        .db
        .write(|transaction| repositories::update_item(transaction, &deleted))
        .expect("soft delete the item");

    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"技术","tags":[],"rationale":"deleted"}"#,
    ));
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let failure = runner
        .execute(&job)
        .expect_err("deleted items are rejected");
    assert_eq!(failure.error.code(), ErrorCode::ItemNotFound);
    assert!(!failure.retryable);
    assert_eq!(fake.call_count(), 0);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(
        stage_row(&snapshot, 1).error_code.as_deref(),
        Some("item_not_found")
    );
}

#[test]
fn a_wrong_job_type_is_fatal_without_touching_the_database() {
    let fixture = Fixture::new();
    let item = base_item("错误任务类型");
    fixture.insert(&item);
    let job = Job::new(
        Some(item.id()),
        JobType::ParseDocument,
        &item.id().to_string(),
        "wrong-job-type",
        0,
        3,
        Some(1),
        Utc::now(),
    )
    .expect("valid job");

    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let setting = settings
        .stages
        .iter()
        .find(|stage| stage.id == "semantic_classification")
        .expect("classification setting")
        .clone();
    let fake = Arc::new(FakeProvider::replying(
        r#"{"category":"技术","tags":[],"rationale":"wrong type"}"#,
    ));
    let provider = shared(&fake).expect("provider");
    let mut context = StageContext::new(
        &fixture.db,
        &job,
        "stage-run",
        1,
        &setting,
        Some(provider),
        false,
    );

    let failure = SemanticClassificationStage::new()
        .execute(&mut context)
        .expect_err("a parse job is not a pipeline job");
    assert_eq!(failure.error.code(), ErrorCode::UnsupportedOperation);
    assert!(!failure.retryable);
    assert_eq!(fake.call_count(), 0);
    assert_eq!(fixture.load_item(item.id()).category(), None);
}

// ---------------------------------------------------------------------------
// leak and prompt-boundary checks
// ---------------------------------------------------------------------------

#[test]
fn results_and_logs_do_not_leak_body_paths_or_secrets() {
    let fixture = Fixture::new();
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(
            r#"{"category":"技术","tags":["SQLite"],"rationale":"open C:\\Users\\Alice\\secret\\plan.txt"}"#,
        )),
        reply_text(Some(
            r#"{"category":"技术","tags":["SQLite"],"rationale":"Authorization: Bearer sk-live-abc123"}"#,
        )),
    ]));
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);
    let body_marker = "BODY-MARKER-9f2";

    for (title, expected_rationale) in [
        ("Leak probe path", "<path>"),
        ("Leak probe secret", "<secret>"),
    ] {
        let item = base_item(title);
        fixture.insert(&item);
        fixture.add_document(&item, 1, &format!("{body_marker} 正文内容"));
        let job = fixture.claim_pipeline(item.id());
        assert_eq!(
            runner.execute(&job).expect("classification completes"),
            PipelineOutcome::Completed
        );

        let snapshot = fixture.snapshot(&job);
        let stage = stage_row(&snapshot, 1);
        assert_eq!(result_string(stage, "rationale"), expected_rationale);

        let rendered = format!("{snapshot:?}");
        for needle in [
            body_marker,
            "Alice",
            "C:\\Users",
            "sk-live",
            "plan.txt",
            "正文内容",
        ] {
            assert!(
                !rendered.contains(needle),
                "persisted classification state leaked {needle}"
            );
        }
        for log in &snapshot.logs {
            let data = format!("{:?}", log.data);
            assert!(!data.contains(body_marker), "log data leaked the item body");
        }

        let calls = fake.calls();
        let call = calls.last().expect("provider call");
        let payload = user_payload(call);
        assert!(payload["untrusted_data"]["body"]
            .as_str()
            .expect("body")
            .contains(body_marker));
    }
    assert_eq!(fake.call_count(), 2);
}

#[test]
fn body_is_bounded_to_8000_chars_and_absent_bodies_are_not_fabricated() {
    let fixture = Fixture::new();
    let registry = registry();
    let settings = settings_for(&registry, 8.0, false);
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(r#"{"category":"技术","tags":[],"rationale":"one"}"#)),
        reply_text(Some(r#"{"category":"生活","tags":[],"rationale":"two"}"#)),
        reply_text(Some(r#"{"category":"新闻","tags":[],"rationale":"three"}"#)),
    ]));
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), false);

    let bounded = base_item("长正文条目");
    fixture.insert(&bounded);
    fixture.add_document(&bounded, 1, &format!("{}TAIL-MARKER", "a".repeat(8000)));
    let bounded_job = fixture.claim_pipeline(bounded.id());
    assert_eq!(
        runner
            .execute(&bounded_job)
            .expect("the bounded body completes"),
        PipelineOutcome::Completed
    );

    let title_only = base_item("只有标题条目");
    fixture.insert(&title_only);
    let title_job = fixture.claim_pipeline(title_only.id());
    assert_eq!(
        runner
            .execute(&title_job)
            .expect("the title-only item completes"),
        PipelineOutcome::Completed
    );

    // A document from another revision must never reach the prompt.
    let mismatched = base_item("文档修订不匹配条目");
    fixture.insert(&mismatched);
    fixture.add_document(&mismatched, 2, "NEWER-REVISION-BODY");
    let mismatched_job = fixture.claim_pipeline(mismatched.id());
    assert_eq!(
        runner
            .execute(&mismatched_job)
            .expect("the mismatched document completes"),
        PipelineOutcome::Completed
    );

    let calls = fake.calls();
    assert_eq!(calls.len(), 3);

    let first = user_payload(&calls[0]);
    let body = first["untrusted_data"]["body"]
        .as_str()
        .expect("bounded body");
    assert_eq!(body.chars().count(), 8000);
    assert!(body.starts_with('a'));
    assert!(!body.contains("TAIL-MARKER"));

    let second = user_payload(&calls[1]);
    assert_eq!(second["untrusted_data"]["title"], "只有标题条目");
    assert!(
        second["untrusted_data"]["body"].is_null(),
        "a missing body must not be invented"
    );

    let third = user_payload(&calls[2]);
    assert!(
        third["untrusted_data"]["body"].is_null(),
        "a document from another revision must not be used"
    );
}

#[test]
fn classification_passes_has_secret_flag_for_vault_items_without_secret_bytes() {
    let fixture = Fixture::new();
    let registry = registry();
    let settings = settings_for(&registry, 8.0, true);
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_text(Some(
            r#"{"category":"安全凭证","tags":["密码","npm","恢复码"],"rationale":"vault item"}"#,
        )),
        reply_text(Some(
            r#"{"category":"笔记","tags":["代码"],"rationale":"plain item"}"#,
        )),
    ]));
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), true);

    let vault_item = base_item("npm 恢复code").with_cloud_policy(CloudPolicy::CloudAllowed);
    fixture.insert(&vault_item);
    fixture.add_document(&vault_item, 1, "npm 恢复code");
    fixture
        .db
        .write(|tx| {
            inflow_storage::vault::upsert_secret(
                tx,
                "123e4567-e89b-42d3-a456-426614174099",
                &vault_item.id().to_string(),
                &inflow_storage::vault::SealedSecret {
                    key_id: inflow_storage::vault::VAULT_KEY_ID.to_owned(),
                    nonce: vec![0x42u8; 12],
                    ciphertext: b"OPAQUE-CIPHERTEXT-BYTES-12345".to_vec(),
                },
            )
        })
        .expect("seed vault row");
    let vault_job = fixture.claim_pipeline(vault_item.id());
    assert_eq!(
        runner.execute(&vault_job).expect("vault classification"),
        PipelineOutcome::Completed
    );

    let plain_item = base_item("普通代码笔记").with_cloud_policy(CloudPolicy::CloudAllowed);
    fixture.insert(&plain_item);
    fixture.add_document(&plain_item, 1, "普通代码笔记");
    let plain_job = fixture.claim_pipeline(plain_item.id());
    assert_eq!(
        runner.execute(&plain_job).expect("plain classification"),
        PipelineOutcome::Completed
    );

    let calls = fake.calls();
    assert_eq!(calls.len(), 2);
    let vault_payload = user_payload(&calls[0]);
    assert_eq!(vault_payload["untrusted_data"]["has_secret"], true);
    assert!(
        !format!("{:?}", calls[0].messages).contains("OPAQUE-CIPHERTEXT"),
        "secret ciphertext must never reach the model prompt"
    );

    let plain_payload = user_payload(&calls[1]);
    assert!(
        plain_payload["untrusted_data"].get("has_secret").is_none(),
        "ordinary items omit has_secret"
    );
}

#[test]
fn classification_writes_optional_summary_for_non_folder_and_preserves_folder_summary() {
    let fixture = Fixture::new();
    let registry = registry();
    let settings = settings_for(&registry, 8.0, true);
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_tool(
            "call-web",
            "submit_classification",
            serde_json::json!({
                "category": "技术文章",
                "tags": ["Rust", "网页抓取"],
                "rationale": "正文介绍 Rust 网页抓取方案",
                "summary": "本文总结了基于 Rust 的离线网页解析与图片归档流程。"
            }),
        ),
        reply_tool(
            "call-folder",
            "submit_classification",
            serde_json::json!({
                "category": "工程目录",
                "tags": ["项目", "源码"],
                "rationale": "项目源码目录",
                "summary": "SHOULD NOT OVERWRITE FOLDER SUMMARY"
            }),
        ),
    ]));
    let runner = make_runner(&fixture, &registry, settings, shared(&fake), true);

    let now = utc_now();
    let webpage = Item::from_parts(
        ItemId::new_v7(),
        "Rust 网页抓取实践",
        ItemType::Webpage,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        Some("原始 meta 描述"),
        None,
        Some("网页"),
        &[],
        Some("html"),
    )
    .expect("webpage item");
    fixture.insert(&webpage);
    fixture.add_document(&webpage, 1, "Rust 网页抓取实践正文与图片解析细节");
    let web_job = fixture.claim_pipeline(webpage.id());
    assert_eq!(
        runner.execute(&web_job).expect("webpage classification"),
        PipelineOutcome::Completed
    );

    let stored_web = fixture
        .db
        .read(|conn| repositories::get_item(conn, webpage.id(), false))
        .expect("read webpage")
        .expect("webpage exists");
    assert_eq!(stored_web.category(), Some("技术文章"));
    assert_eq!(stored_web.tags(), &["Rust", "网页抓取"]);
    assert_eq!(
        stored_web.summary(),
        Some("本文总结了基于 Rust 的离线网页解析与图片归档流程。")
    );

    let folder = Item::from_parts(
        ItemId::new_v7(),
        "InfoWorld",
        ItemType::Folder,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        Some("原有目录综述"),
        None,
        Some("文件夹"),
        &[],
        Some("folder"),
    )
    .expect("folder item");
    fixture.insert(&folder);
    fixture.add_document(&folder, 1, "目录索引正文");
    let folder_job = fixture.claim_pipeline(folder.id());
    assert_eq!(
        runner.execute(&folder_job).expect("folder classification"),
        PipelineOutcome::Completed
    );

    let stored_folder = fixture
        .db
        .read(|conn| repositories::get_item(conn, folder.id(), false))
        .expect("read folder")
        .expect("folder exists");
    assert_eq!(stored_folder.category(), Some("工程目录"));
    assert_eq!(
        stored_folder.summary(),
        Some("原有目录综述"),
        "folder summary remains owned by folder_synthesis"
    );
}

#[test]
fn classification_prompt_and_checkpoint_respect_ai_output_language() {
    let fixture = Fixture::new();
    let reg = registry();
    let settings = settings_for(&reg, 6.0, true);
    let cases = [
        (
            AiOutputLanguage::FollowContent,
            Locale::ZhCn,
            "in the dominant language of the item's title and body (if the item is language-neutral, use Simplified Chinese).",
        ),
        (
            AiOutputLanguage::FollowContent,
            Locale::En,
            "in the dominant language of the item's title and body (if the item is language-neutral, use English).",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::ZhCn,
            "Write category, tags, rationale, and summary in Simplified Chinese.",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::En,
            "Write category, tags, rationale, and summary in English.",
        ),
        (
            AiOutputLanguage::ZhCn,
            Locale::En,
            "Write category, tags, rationale, and summary in Simplified Chinese.",
        ),
        (
            AiOutputLanguage::En,
            Locale::ZhCn,
            "Write category, tags, rationale, and summary in English.",
        ),
    ];

    for (policy, ui_locale, expected_fragment) in cases {
        let item = Item::from_parts(
            ItemId::new_v7(),
            "季度复盘",
            ItemType::Note,
            SecurityLevel::Normal,
            CloudPolicy::CloudAllowed,
            1,
            utc_now(),
            utc_now(),
            None,
            None,
            Some("笔记"),
            &[],
            None,
        )
        .expect("note");
        fixture.insert(&item);
        fixture.add_document(&item, 1, "Q4 planning notes");
        let job = fixture.claim_pipeline(item.id());

        let fake = Arc::new(FakeProvider::with_replies(vec![reply_tool(
            "c1",
            "submit_classification",
            serde_json::json!({
                "category": "Notes",
                "tags": ["planning"],
                "rationale": "quarterly notes"
            }),
        )]));
        let runner = make_runner(&fixture, &reg, settings.clone(), shared(&fake), true)
            .with_language(policy, ui_locale);
        assert_eq!(
            runner.execute(&job).expect("classification runs"),
            PipelineOutcome::Completed
        );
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
    }

    let cp_item = Item::from_parts(
        ItemId::new_v7(),
        "Checkpoint item",
        ItemType::Note,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        utc_now(),
        utc_now(),
        None,
        None,
        Some("笔记"),
        &[],
        None,
    )
    .expect("cp item");
    fixture.insert(&cp_item);
    fixture.add_document(&cp_item, 1, "body");
    let cp_job = fixture.claim_pipeline(cp_item.id());
    let stage = reg.stage("semantic_classification").expect("stage");
    let provider: Arc<dyn ChatProvider> = Arc::new(FakeProvider::with_replies(Vec::new()));
    let mut ctx_a = StageContext::new(
        fixture.db.as_ref(),
        &cp_job,
        "",
        1,
        &settings.stages[0],
        Some(Arc::clone(&provider)),
        true,
    );
    ctx_a.ai_output_language = AiOutputLanguage::FollowContent;
    ctx_a.ui_locale = Locale::ZhCn;
    let mut ctx_b = StageContext::new(
        fixture.db.as_ref(),
        &cp_job,
        "",
        1,
        &settings.stages[0],
        Some(provider),
        true,
    );
    ctx_b.ai_output_language = AiOutputLanguage::En;
    ctx_b.ui_locale = Locale::ZhCn;
    assert_ne!(
        stage.checkpoint_policy(&ctx_a),
        stage.checkpoint_policy(&ctx_b)
    );
}
