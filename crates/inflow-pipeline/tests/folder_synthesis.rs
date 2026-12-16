//! Integration tests for the L2 `folder_synthesis` pipeline stage.
//!
//! Every fixture lives under [`inflow_testkit::TempDataDir`] and uses a real
//! [`Db`]; jobs are created through the real queue (`enqueue` + `claim_next`).
//! The only model is a local fake [`ChatProvider`]: it performs no network I/O,
//! records the messages and tool schemas it receives and replays scripted
//! replies. The stage must accept the analysis **only** through one
//! `submit_folder_analysis` tool call.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use chrono::Utc;

use inflow_domain::enums::{CloudPolicy, ItemFormat, ItemType, JobType, SecurityLevel, SourceKind};
use inflow_domain::ids::{DocumentId, ItemId, SourceId};
use inflow_domain::models::{Document, Item, JsonMap, Source};
use inflow_domain::validate::utc_now;
use inflow_domain::{AiOutputLanguage, ErrorCode, Locale};
use inflow_jobs::{Job, JobQueue};
use inflow_pipeline::contracts::{PipelineLogEntry, PipelineStageRun};
use inflow_pipeline::folder_synthesis::FolderSynthesisStage;
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::runner::{PipelineOutcome, PipelineRunner};
use inflow_pipeline::settings::default_settings;
use inflow_pipeline::store::{self, PipelineRunSnapshot};
use inflow_rag::{ChatProvider, ChatReply, ToolCall};
use inflow_storage::db::Db;
use inflow_storage::folders::{self, FolderKind, FolderScanStatus, NewFolderSnapshot};
use inflow_storage::repositories;
use inflow_testkit::TempDataDir;
use serde_json::Value;

/// Absolute root path seeded for every folder; it must never reach the model.
const SECRET_ROOT: &str = r"C:\Users\TopSecretUser\PrivateWorkspace\DemoRepo";
/// Marker placed in model text/arguments to prove neither is logged.
const RAW_MARKER: &str = "RAW-MODEL-OUTPUT-f74";
/// The L1 summary written before the stage runs.
const L1_SUMMARY: &str = "L1 规则摘要";

/// One valid submission body reused by several tests.
fn valid_arguments() -> Value {
    serde_json::json!({
        "overview": "这是一个基于 Rust 的本地优先桌面应用代码库。",
        "purpose": "桌面客户端开发与构建",
        "structureNotes": [{"path": "crates/", "role": "核心后端"}],
        "keyFindings": ["使用 SQLite 持久化"],
        "recommendedFiles": [{"path": "README.md", "reason": "项目总览"}]
    })
}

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
        let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open database"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self {
            _dir: dir,
            db,
            queue,
        }
    }

    fn claim(&self, item: ItemId) -> Job {
        self.queue
            .enqueue(item, JobType::ProcessPipeline, 0, 3, None, Utc::now())
            .expect("enqueue process_pipeline");
        self.queue
            .claim_next(Utc::now(), 300, None)
            .expect("claim a job")
            .expect("a ready job")
    }

    fn snapshot(&self, job: &Job) -> PipelineRunSnapshot {
        self.db
            .read(|connection| store::load_snapshot(connection, &job.id().to_string()))
            .expect("read pipeline snapshot")
            .expect("pipeline snapshot")
    }

    fn analysis_json(&self, item: ItemId) -> Option<String> {
        self.db
            .read(|connection| folders::latest_snapshot_for_item(connection, item))
            .expect("read snapshot")
            .expect("folder snapshot")
            .analysis_json
    }

    fn stored_item(&self, item: ItemId) -> Item {
        self.db
            .read(|connection| repositories::get_item(connection, item, false))
            .expect("read item")
            .expect("stored item")
    }

    fn seed_folder(&self, name: &str, cloud_policy: CloudPolicy) -> ItemId {
        let now = utc_now();
        let item_id = ItemId::new_v7();
        let item = Item::from_parts(
            item_id,
            name,
            ItemType::Folder,
            SecurityLevel::Normal,
            cloud_policy,
            1,
            now,
            now,
            Some(L1_SUMMARY),
            None,
            Some("文件夹"),
            &[],
            Some(ItemFormat::Folder.as_str()),
        )
        .expect("valid folder item");
        let source = Source::new(SourceId::new_v7(), item_id, SourceKind::Folder, SECRET_ROOT)
            .expect("valid folder source");
        let document = Document::from_parts(
            DocumentId::new_v7(),
            item_id,
            1,
            "# DemoRepo\n\n## [文件] README.md\nRust 桌面应用。",
            "core.folder",
            "1",
            &"a".repeat(64),
            now,
            Some("folder:DemoRepo"),
        )
        .expect("valid document");

        self.db
            .write(|transaction| {
                repositories::insert_item(transaction, &item)?;
                repositories::add_source(transaction, &source)?;
                repositories::add_document(transaction, &document, item.title())?;
                folders::upsert_snapshot_with_entries(
                    transaction,
                    &NewFolderSnapshot {
                        item_id,
                        revision: 1,
                        root_path: SECRET_ROOT.to_owned(),
                        fingerprint: "b".repeat(64),
                        folder_kind: FolderKind::CodeRepo,
                        scan_status: FolderScanStatus::Complete,
                        total_files: 12,
                        total_dirs: 3,
                        total_bytes: 12_000,
                        indexed_files: 12,
                        sampled_files: 2,
                        skipped_ignored: 1,
                        skipped_unreadable: 0,
                        max_depth_reached: 2,
                        latest_mtime: Some(now),
                        stats_json: r#"{"tech_signals":["Rust"]}"#.to_owned(),
                        analysis_json: None,
                        diff_json: None,
                        scanned_at: now,
                    },
                    &[],
                )?;
                Ok(())
            })
            .expect("seed folder");
        item_id
    }

    fn seed_note(&self) -> ItemId {
        let note_id = ItemId::new_v7();
        let note = Item::new(note_id, "普通笔记").expect("valid note");
        self.db
            .write(|transaction| repositories::insert_item(transaction, &note))
            .expect("insert note");
        note_id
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

struct FakeProvider {
    available: bool,
    replies: Mutex<VecDeque<inflow_domain::Result<ChatReply>>>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl FakeProvider {
    fn with_replies(replies: Vec<inflow_domain::Result<ChatReply>>) -> Self {
        Self {
            available: true,
            replies: Mutex::new(replies.into()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn submitting(arguments: Value) -> Self {
        Self::with_replies(vec![reply_tool("call-submit", arguments)])
    }

    fn unavailable() -> Self {
        Self {
            available: false,
            replies: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
        }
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
        "fake-folder"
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
        self.calls.lock().expect("calls lock").push(RecordedCall {
            messages: messages.to_vec(),
            tools: tools.map(<[JsonMap]>::to_vec),
        });
        self.replies
            .lock()
            .expect("replies lock")
            .pop_front()
            .expect("scripted reply")
    }
}

fn reply_tool(id: &str, arguments: Value) -> inflow_domain::Result<ChatReply> {
    reply_tools(vec![tool_call(id, "submit_folder_analysis", arguments)])
}

fn reply_tools(calls: Vec<ToolCall>) -> inflow_domain::Result<ChatReply> {
    Ok(ChatReply {
        text: None,
        tool_calls: calls,
    })
}

fn reply_text(text: Option<&str>) -> inflow_domain::Result<ChatReply> {
    Ok(ChatReply {
        text: text.map(ToOwned::to_owned),
        tool_calls: Vec::new(),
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

// ---------------------------------------------------------------------------
// runner helpers
// ---------------------------------------------------------------------------

fn runner(fixture: &Fixture, provider: Arc<FakeProvider>) -> PipelineRunner {
    let mut registry = PipelineRegistry::new();
    registry
        .register(FolderSynthesisStage::new())
        .expect("register folder synthesis");
    let settings = default_settings(&registry.definitions());
    let provider: Arc<dyn ChatProvider> = provider;
    PipelineRunner::new(
        Arc::clone(&fixture.db),
        registry,
        settings,
        Some(provider),
        true,
    )
}

fn stage_row(snapshot: &PipelineRunSnapshot) -> &PipelineStageRun {
    snapshot
        .stage_runs
        .iter()
        .find(|run| run.stage_id == "folder_synthesis" && run.attempt == 1)
        .expect("folder synthesis stage row")
}

fn logs_for<'a>(snapshot: &'a PipelineRunSnapshot, event: &str) -> Vec<&'a PipelineLogEntry> {
    snapshot
        .logs
        .iter()
        .filter(|log| log.event == event)
        .collect()
}

fn result_count(stage: &PipelineStageRun, key: &str) -> u64 {
    stage
        .result
        .get(key)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("result field {key} is a number"))
}

fn user_content(call: &RecordedCall) -> &str {
    call.messages[1]
        .get("content")
        .and_then(Value::as_str)
        .expect("user message content")
}

fn system_content(call: &RecordedCall) -> &str {
    call.messages[0]
        .get("content")
        .and_then(Value::as_str)
        .expect("system message content")
}

// ---------------------------------------------------------------------------
// success path
// ---------------------------------------------------------------------------

#[test]
fn folder_synthesis_submits_one_tool_call_and_never_sends_the_root_path() {
    let fixture = Fixture::new();
    let item_id = fixture.seed_folder("DemoRepo", CloudPolicy::CloudAllowed);
    let job = fixture.claim(item_id);

    let fake = Arc::new(FakeProvider::submitting(valid_arguments()));
    let outcome = runner(&fixture, Arc::clone(&fake))
        .execute(&job)
        .expect("folder synthesis completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(fake.call_count(), 1, "exactly one model call");

    let calls = fake.calls();
    let call = &calls[0];
    // The tool contract is the only submission path.
    let tools = call.tools.as_ref().expect("tool schemas are passed");
    assert_eq!(tools.len(), 1, "only the submission tool is exposed");
    let tool = Value::Object(tools[0].clone());
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["function"]["name"], "submit_folder_analysis");
    let parameters = &tool["function"]["parameters"];
    assert_eq!(parameters["type"], "object");
    assert_eq!(parameters["additionalProperties"], false);
    assert_eq!(
        parameters["required"],
        serde_json::json!([
            "overview",
            "purpose",
            "structureNotes",
            "keyFindings",
            "recommendedFiles"
        ])
    );
    assert_eq!(
        parameters["properties"]["structureNotes"]["maxItems"],
        serde_json::json!(10)
    );
    assert_eq!(
        parameters["properties"]["keyFindings"]["maxItems"],
        serde_json::json!(8)
    );
    assert_eq!(
        parameters["properties"]["recommendedFiles"]["maxItems"],
        serde_json::json!(8)
    );

    // The system prompt names the tool and requires calling it.
    let system = system_content(call);
    assert!(system.contains("submit_folder_analysis"));
    assert!(system.contains("Always call the tool"));

    // The envelope must never carry the absolute root path or the user name.
    let sent = user_content(call);
    assert!(!sent.contains("TopSecretUser"), "{sent}");
    assert!(!sent.contains("PrivateWorkspace"), "{sent}");
    assert!(!sent.contains(SECRET_ROOT), "{sent}");

    // The tool arguments are persisted and the item summary follows the overview.
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    let stage = stage_row(&snapshot);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.decision.as_deref(), Some("continue"));
    assert_eq!(result_count(stage, "structure_note_count"), 1);
    assert_eq!(result_count(stage, "key_finding_count"), 1);
    assert_eq!(result_count(stage, "recommended_file_count"), 1);
    let analysis = fixture.analysis_json(item_id).expect("analysis_json");
    assert!(analysis.contains("本地优先桌面应用"));
    assert!(!analysis.contains("TopSecretUser"));
    assert_eq!(
        fixture.stored_item(item_id).summary(),
        Some("这是一个基于 Rust 的本地优先桌面应用代码库。")
    );
}

#[test]
fn folder_synthesis_sanitizes_tool_paths_and_caps_the_arrays() {
    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(vec![
        // Unsafe paths are dropped and the overview is bounded.
        reply_tool(
            "call-1",
            serde_json::json!({
                "overview": "说".repeat(320),
                "purpose": "用途",
                "structureNotes": [
                    {"path": "C:\\Users\\Private\\secret", "role": "绝对路径必须被丢弃"},
                    {"path": "../escape", "role": "相对越过必须被丢弃"}
                ],
                "keyFindings": ["有效发现"],
                "recommendedFiles": [
                    {"path": "/etc/passwd", "reason": "绝对路径必须被丢弃"},
                    {"path": "README.md", "reason": "项目总览"}
                ]
            }),
        ),
        // Twelve structure notes collapse to the first ten.
        reply_tool(
            "call-2",
            serde_json::json!({
                "overview": "第二个文件夹的概览",
                "purpose": "用途",
                "structureNotes": (0..12)
                    .map(|index| serde_json::json!({
                        "path": format!("crates/{index}"),
                        "role": "目录职责"
                    }))
                    .collect::<Vec<_>>(),
                "keyFindings": ["有效发现"],
                "recommendedFiles": []
            }),
        ),
    ]));
    let runner = runner(&fixture, Arc::clone(&fake));

    let first_item = fixture.seed_folder("DemoRepo", CloudPolicy::CloudAllowed);
    let first_job = fixture.claim(first_item);
    let first = runner
        .execute(&first_job)
        .expect("first submission completes");
    assert_eq!(first, PipelineOutcome::Completed);
    let analysis = fixture.analysis_json(first_item).expect("analysis_json");
    assert!(
        !analysis.contains("C:") && !analysis.contains("../") && !analysis.contains("/etc"),
        "unsafe paths are dropped: {analysis}"
    );
    assert!(
        analysis.contains("README.md"),
        "safe paths survive: {analysis}"
    );
    let stored = fixture.stored_item(first_item);
    let summary = stored.summary().unwrap_or_default();
    assert_eq!(
        summary.chars().count(),
        300,
        "the overview is bounded to 300 characters"
    );
    assert!(!summary.contains("C:"));
    assert_eq!(
        result_count(
            stage_row(&fixture.snapshot(&first_job)),
            "recommended_file_count"
        ),
        1
    );

    let second_item = fixture.seed_folder("SecondRepo", CloudPolicy::CloudAllowed);
    let second_job = fixture.claim(second_item);
    let second = runner
        .execute(&second_job)
        .expect("second submission completes");
    assert_eq!(second, PipelineOutcome::Completed);
    let snapshot = fixture.snapshot(&second_job);
    assert_eq!(
        result_count(stage_row(&snapshot), "structure_note_count"),
        10,
        "at most ten structure notes are kept"
    );
    let analysis = fixture.analysis_json(second_item).expect("analysis_json");
    assert!(analysis.contains("crates/9"));
    assert!(!analysis.contains("crates/10"));
}

// ---------------------------------------------------------------------------
// provider diagnostics
// ---------------------------------------------------------------------------

#[test]
fn provider_http_status_is_logged_without_the_response_body() {
    let fixture = Fixture::new();
    let item_id = fixture.seed_folder("DemoRepo", CloudPolicy::CloudAllowed);
    let fake = Arc::new(FakeProvider::with_replies(vec![Err(
        inflow_domain::IwError::new(
            ErrorCode::LlmProviderError,
            format!("model endpoint returned HTTP 429: {RAW_MARKER}"),
        )
        .with_detail("status", 429)
        .with_detail("reason", "http_status"),
    )]));
    let runner = runner(&fixture, fake);
    let job = fixture.claim(item_id);
    let failure = runner.execute(&job).expect_err("provider call fails");
    assert!(failure.retryable);

    let snapshot = fixture.snapshot(&job);
    let logs = logs_for(&snapshot, "folder_synthesis_provider_error");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].data["http_status"], 429);
    assert_eq!(logs[0].data["reason"], "http_status");
    assert_eq!(logs[0].data["error_code"], "llm_provider_error");
    assert!(!format!("{snapshot:?}").contains(RAW_MARKER));
    assert!(fixture.analysis_json(item_id).is_none());
}

// ---------------------------------------------------------------------------
// protocol rejections
// ---------------------------------------------------------------------------

#[test]
fn text_json_without_a_tool_call_is_a_retryable_invalid_json() {
    let cases: Vec<(&str, Option<String>)> = vec![
        (
            "valid_text_json",
            Some(
                serde_json::json!({
                    "overview": format!("{RAW_MARKER} 文本里的合法 JSON"),
                    "purpose": "用途",
                    "structureNotes": [],
                    "keyFindings": [],
                    "recommendedFiles": []
                })
                .to_string(),
            ),
        ),
        ("empty_text", None),
        ("blank_text", Some("   \n ".to_owned())),
    ];

    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(
        cases
            .iter()
            .map(|case| reply_text(case.1.as_deref()))
            .collect(),
    ));
    let runner = runner(&fixture, Arc::clone(&fake));

    for (name, _) in &cases {
        let item_id = fixture.seed_folder("DemoRepo", CloudPolicy::CloudAllowed);
        let job = fixture.claim(item_id);
        let failure = runner
            .execute(&job)
            .expect_err("a reply without a tool call must fail the stage");
        assert!(failure.retryable, "{name} must stay retryable");
        assert_eq!(failure.error.code(), ErrorCode::InvalidJson, "{name}");
        assert_eq!(
            failure.error.message(),
            "model output is not a submit_folder_analysis tool call",
            "{name}"
        );

        let snapshot = fixture.snapshot(&job);
        assert_eq!(snapshot.run.status, "failed", "{name}");
        let stage = stage_row(&snapshot);
        assert_eq!(stage.error_code.as_deref(), Some("invalid_json"), "{name}");
        assert_eq!(
            logs_for(&snapshot, "folder_synthesis_invalid_output").len(),
            1,
            "{name}"
        );
        assert_eq!(
            logs_for(&snapshot, "stage_failed")[0].data["retryable"],
            Value::Bool(true),
            "{name}"
        );
        assert!(
            fixture.analysis_json(item_id).is_none(),
            "{name} must not write an analysis"
        );
        assert_eq!(fixture.stored_item(item_id).summary(), Some(L1_SUMMARY));
        assert!(
            !format!("{snapshot:?}").contains(RAW_MARKER),
            "{name} leaked the raw model text"
        );
    }
    assert_eq!(fake.call_count(), cases.len());
}

#[test]
fn multiple_or_misnamed_tool_calls_are_fatal_validation_errors() {
    let cases: Vec<(&str, Vec<ToolCall>)> = vec![
        (
            "two_calls",
            vec![
                tool_call("call-a", "submit_folder_analysis", valid_arguments()),
                tool_call("call-b", "submit_folder_analysis", valid_arguments()),
            ],
        ),
        (
            "wrong_name",
            vec![tool_call(
                "call-a",
                "submit_classification",
                valid_arguments(),
            )],
        ),
    ];

    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(
        cases
            .iter()
            .flat_map(|(_, calls)| std::iter::repeat_with(|| reply_tools(calls.clone())).take(3))
            .collect(),
    ));
    let runner = runner(&fixture, Arc::clone(&fake));

    for (name, _) in &cases {
        let item_id = fixture.seed_folder("DemoRepo", CloudPolicy::CloudAllowed);
        let job = fixture.claim(item_id);
        let failure = runner
            .execute(&job)
            .expect_err("an invalid tool call set must fail the stage");
        assert!(!failure.retryable, "{name} must be fatal");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError, "{name}");
        // The runner deliberately replaces the stage error with a sanitized one
        // (code + safe message + `stage_id`), so the stage-level
        // `details.field = "tool_calls"` contract is asserted by the unit tests
        // in `src/folder_synthesis.rs`; here the persisted code is the evidence.
        assert_eq!(failure.error.details()["stage_id"], "folder_synthesis");

        let snapshot = fixture.snapshot(&job);
        assert_eq!(
            stage_row(&snapshot).error_code.as_deref(),
            Some("validation_error"),
            "{name}"
        );
        assert!(
            fixture.analysis_json(item_id).is_none(),
            "{name} must not write an analysis"
        );
        assert_eq!(fixture.stored_item(item_id).summary(), Some(L1_SUMMARY));
        assert!(
            !format!("{snapshot:?}").contains("本地优先桌面应用"),
            "{name} leaked the tool arguments"
        );
    }
    assert_eq!(fake.call_count(), cases.len() * 3);
}

#[test]
fn invalid_tool_arguments_are_fatal_without_writing() {
    let cases: Vec<(&str, Value)> = vec![
        (
            "missing_overview",
            serde_json::json!({
                "purpose": "用途",
                "structureNotes": [],
                "keyFindings": [],
                "recommendedFiles": []
            }),
        ),
        (
            "blank_overview",
            serde_json::json!({
                "overview": "   ",
                "purpose": format!("{RAW_MARKER} 用途"),
                "structureNotes": [],
                "keyFindings": [],
                "recommendedFiles": []
            }),
        ),
        (
            "non_string_overview",
            serde_json::json!({
                "overview": 7,
                "purpose": "用途",
                "structureNotes": [],
                "keyFindings": [],
                "recommendedFiles": []
            }),
        ),
    ];

    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(
        cases
            .iter()
            .flat_map(|(_, arguments)| {
                std::iter::repeat_with(|| reply_tool("call-a", arguments.clone())).take(3)
            })
            .collect(),
    ));
    let runner = runner(&fixture, Arc::clone(&fake));

    for (name, _) in &cases {
        let item_id = fixture.seed_folder("DemoRepo", CloudPolicy::CloudAllowed);
        let job = fixture.claim(item_id);
        let failure = runner
            .execute(&job)
            .expect_err("invalid arguments must fail the stage");
        assert!(!failure.retryable, "{name} must be fatal");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError, "{name}");
        assert_eq!(failure.error.details()["stage_id"], "folder_synthesis");
        assert_eq!(
            stage_row(&fixture.snapshot(&job)).error_code.as_deref(),
            Some("validation_error"),
            "{name}"
        );
        assert!(
            fixture.analysis_json(item_id).is_none(),
            "{name} must not write an analysis"
        );
        let snapshot = fixture.snapshot(&job);
        assert!(
            !format!("{snapshot:?}").contains(RAW_MARKER),
            "{name} leaked the tool arguments"
        );
    }
    assert_eq!(fake.call_count(), cases.len() * 3);
}

#[test]
fn validation_retry_recovers_after_strict_schema_error() {
    let fixture = Fixture::new();
    let item_id = fixture.seed_folder("RetryRepo", CloudPolicy::CloudAllowed);
    let partial = serde_json::json!({
        "overview": "仅提交了 overview 与数组",
        "structureNotes": [],
        "keyFindings": [],
        "recommendedFiles": []
    });
    let fake = Arc::new(FakeProvider::with_replies(vec![
        reply_tool("call-bad", partial),
        reply_tool("call-good", valid_arguments()),
    ]));
    let runner = runner(&fixture, Arc::clone(&fake));
    let job = fixture.claim(item_id);

    let outcome = runner
        .execute(&job)
        .expect("second reply after validation feedback completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(fake.call_count(), 2);

    let snapshot = fixture.snapshot(&job);
    let stage = stage_row(&snapshot);
    assert_eq!(stage.status, "succeeded");
    assert_eq!(stage.result["validation_retries"], 1);
    assert_eq!(
        logs_for(&snapshot, "folder_synthesis_validation_retry").len(),
        1
    );
    assert!(fixture.analysis_json(item_id).is_some());
}

#[test]
fn strict_schema_rejects_overview_only_or_unknown_fields_after_retries() {
    let cases: Vec<(&str, Value)> = vec![
        (
            "overview_only",
            serde_json::json!({
                "overview": format!("{RAW_MARKER} 只有概览")
            }),
        ),
        (
            "unknown_field",
            serde_json::json!({
                "overview": "概览",
                "purpose": "用途",
                "structureNotes": [],
                "keyFindings": [],
                "recommendedFiles": [],
                "extraField": RAW_MARKER
            }),
        ),
    ];

    let fixture = Fixture::new();
    let fake = Arc::new(FakeProvider::with_replies(
        cases
            .iter()
            .flat_map(|(_, arguments)| {
                std::iter::repeat_with(|| reply_tool("call-a", arguments.clone())).take(3)
            })
            .collect(),
    ));
    let runner = runner(&fixture, Arc::clone(&fake));

    for (name, _) in &cases {
        let item_id = fixture.seed_folder("StrictFailRepo", CloudPolicy::CloudAllowed);
        let job = fixture.claim(item_id);
        let failure = runner
            .execute(&job)
            .expect_err("strict schema must reject non-conforming payload after retries");
        assert!(!failure.retryable, "{name} must be fatal");
        assert_eq!(failure.error.code(), ErrorCode::ValidationError, "{name}");
        assert!(fixture.analysis_json(item_id).is_none(), "{name}");
        let snapshot = fixture.snapshot(&job);
        assert_eq!(
            logs_for(&snapshot, "folder_synthesis_validation_retry").len(),
            2,
            "{name}"
        );
        assert!(
            !format!("{snapshot:?}").contains(RAW_MARKER),
            "{name} leaked untrusted model text"
        );
    }
    assert_eq!(fake.call_count(), cases.len() * 3);
}

// ---------------------------------------------------------------------------
// unchanged skip behaviour
// ---------------------------------------------------------------------------

#[test]
fn folder_synthesis_skips_local_only_folder_and_non_folder_items() {
    let fixture = Fixture::new();
    // Available but with no scripted reply: any model call would panic.
    let fake = Arc::new(FakeProvider::with_replies(Vec::new()));
    let skip_runner = runner(&fixture, Arc::clone(&fake));

    let local_folder = fixture.seed_folder("LocalRepo", CloudPolicy::LocalOnly);
    let note_id = fixture.seed_note();

    for (target, expected_reason) in [
        (local_folder, "cloud_policy_denied"),
        (note_id, "not_a_folder"),
    ] {
        let job = fixture.claim(target);
        let outcome = skip_runner.execute(&job).expect("the stage skips");
        assert_eq!(outcome, PipelineOutcome::Completed);
        let snapshot = fixture.snapshot(&job);
        assert_eq!(snapshot.stage_runs.len(), 1);
        let stage = stage_row(&snapshot);
        assert_eq!(stage.status, "skipped");
        assert_eq!(
            stage.result.get("reason").and_then(Value::as_str),
            Some(expected_reason)
        );
    }

    assert_eq!(
        fake.call_count(),
        0,
        "neither a local_only folder nor a plain note may call the model"
    );

    // An unavailable provider skips before the model call and before the cloud
    // policy decision, and still writes nothing.
    let unavailable = Arc::new(FakeProvider::unavailable());
    let no_model_folder = fixture.seed_folder("NoModelRepo", CloudPolicy::CloudAllowed);
    let no_model_job = fixture.claim(no_model_folder);
    let no_model_runner = runner(&fixture, Arc::clone(&unavailable));
    let outcome = no_model_runner
        .execute(&no_model_job)
        .expect("the stage skips without a provider");
    assert_eq!(outcome, PipelineOutcome::Completed);
    let snapshot = fixture.snapshot(&no_model_job);
    let stage = stage_row(&snapshot);
    assert_eq!(stage.status, "skipped");
    assert_eq!(
        stage.result.get("reason").and_then(Value::as_str),
        Some("model_unavailable")
    );
    assert_eq!(unavailable.call_count(), 0);
    assert!(fixture.analysis_json(no_model_folder).is_none());
}

#[test]
fn folder_synthesis_prompt_and_checkpoint_respect_ai_output_language() {
    let fixture = Fixture::new();
    let cases = [
        (
            AiOutputLanguage::FollowContent,
            Locale::ZhCn,
            "in the dominant language of the folder's contents and filenames (if the folder is language-neutral, use Simplified Chinese)",
        ),
        (
            AiOutputLanguage::FollowContent,
            Locale::En,
            "in the dominant language of the folder's contents and filenames (if the folder is language-neutral, use English)",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::ZhCn,
            "in Simplified Chinese.",
        ),
        (
            AiOutputLanguage::FollowUi,
            Locale::En,
            "in English.",
        ),
        (
            AiOutputLanguage::ZhCn,
            Locale::En,
            "in Simplified Chinese.",
        ),
        (
            AiOutputLanguage::En,
            Locale::ZhCn,
            "in English.",
        ),
    ];

    for (policy, ui_locale, expected_fragment) in cases {
        let item_id = fixture.seed_folder("LangRepo", CloudPolicy::CloudAllowed);
        let job = fixture.claim(item_id);
        let fake = Arc::new(FakeProvider::submitting(valid_arguments()));
        let lang_runner = runner(&fixture, Arc::clone(&fake)).with_language(policy, ui_locale);
        let outcome = lang_runner.execute(&job).expect("folder synthesis runs");
        assert_eq!(outcome, PipelineOutcome::Completed);

        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        let system = calls[0].messages[0]
            .get("content")
            .and_then(Value::as_str)
            .expect("system prompt");
        assert!(
            system.contains(expected_fragment),
            "policy={policy:?}, ui_locale={ui_locale:?}, system={system}"
        );
        assert!(
            !system.contains("submit exactly one analysis in Simplified Chinese"),
            "legacy hardcoded Chinese instruction must be gone: {system}"
        );
    }

    // Changing effective output language invalidates the stage checkpoint fingerprint.
    let item_id = fixture.seed_folder("CheckpointLangRepo", CloudPolicy::CloudAllowed);
    let mut registry = PipelineRegistry::new();
    registry
        .register(FolderSynthesisStage::new())
        .expect("register folder synthesis");
    let settings = default_settings(&registry.definitions());
    let job = fixture.claim(item_id);
    let stage = registry.stage("folder_synthesis").expect("stage");

    let zh_ctx = inflow_pipeline::contracts::StageContext::new(
        fixture.db.as_ref(),
        &job,
        "",
        1,
        &settings.stages[0],
        Some(Arc::new(FakeProvider::submitting(valid_arguments())) as Arc<dyn ChatProvider>),
        true,
    );
    let mut en_ctx = inflow_pipeline::contracts::StageContext::new(
        fixture.db.as_ref(),
        &job,
        "",
        1,
        &settings.stages[0],
        Some(Arc::new(FakeProvider::submitting(valid_arguments())) as Arc<dyn ChatProvider>),
        true,
    );
    en_ctx.ai_output_language = AiOutputLanguage::En;
    en_ctx.ui_locale = Locale::ZhCn;
    assert_ne!(
        stage.checkpoint_policy(&zh_ctx),
        stage.checkpoint_policy(&en_ctx),
        "checkpoint policy must reflect output language change"
    );
}
