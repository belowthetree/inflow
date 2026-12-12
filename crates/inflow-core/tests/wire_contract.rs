//! Frozen JSON wire contracts for the `serde_json::Value` facades in `inflow-core`.
//!
//! The desktop wire layer ([`inflow_core::desktop`]) maps these snake_case payloads
//! straight into the camelCase DTOs of `crate::dto` (one typed wire struct per
//! payload, no second JSON decode). A typed-wire refactor must not move a single
//! top-level (or array-element) key, so every payload exercised here is compared
//! against a complete frozen key set — never a subset — and a failure prints
//! `added=[...] missing=[...]` with the exact drift so the refactor can be
//! located.
//!
//! Every test opens a real [`IwCore`] over a throw-away [`TempDataDir`], builds
//! its fixtures through public use cases only (`capture_text`, `process_jobs`,
//! `agent_start`, `memory_upsert`), and never writes the database directly.
//! Payloads that are empty by design (a text capture has no asset, a fresh
//! model settings payload has no provider, memory has no maintenance job yet)
//! are reported through [`SkipLedger`] with an explicit reason and counted, so a
//! silently disappeared assertion shows up as a changed skip count.

mod support;

use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use inflow_core::dto::CaptureTextInput;
use inflow_core::{AgentMode, IwCore};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

use support::{MockResponse, MockServer};

const NOTE_TEXT: &str = "项目预算为 1000 元，由财务在周五前确认。\n\n负责人：张明。";
const QUESTION: &str = "项目预算";

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn text_input(text: &str, title: &str) -> CaptureTextInput {
    CaptureTextInput {
        text: text.to_owned(),
        title: Some(title.to_owned()),
        item_type: None,
        security_level: None,
        source_app: None,
        metadata: None,
        cloud_policy: None,
    }
}

/// The sorted key set of one JSON object (empty for a non-object).
fn object_keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}

fn format_set(keys: &BTreeSet<String>) -> String {
    format!(
        "{{{}}}",
        keys.iter().cloned().collect::<Vec<_>>().join(", ")
    )
}

/// Assert that one payload's top-level key set is exactly `expected`.
///
/// The comparison is equality on the full set: an added or removed key fails
/// and prints `added=[...] missing=[...]`, and payload content is never echoed
/// (only key names leave this helper).
fn assert_keys(label: &str, payload: &Value, expected: &[&str]) {
    assert!(
        payload.is_object(),
        "{label} wire payload is no longer a JSON object"
    );
    let actual = object_keys(payload);
    let expected: BTreeSet<String> = expected.iter().map(|key| (*key).to_owned()).collect();
    let added: Vec<String> = actual.difference(&expected).cloned().collect();
    let missing: Vec<String> = expected.difference(&actual).cloned().collect();
    assert!(
        added.is_empty() && missing.is_empty(),
        "{label} wire key set changed: added=[{}] missing=[{}]",
        added.join(", "),
        missing.join(", ")
    );
}

/// Assert that two payloads expose exactly the same top-level key set.
fn assert_same_keys(label: &str, left: &Value, right: &Value) {
    let left = object_keys(left);
    let right = object_keys(right);
    let added: Vec<String> = left.difference(&right).cloned().collect();
    let missing: Vec<String> = right.difference(&left).cloned().collect();
    assert!(
        added.is_empty() && missing.is_empty(),
        "{label} wire key set changed: added=[{}] missing=[{}]",
        added.join(", "),
        missing.join(", ")
    );
}

/// Assert the complete set of key shapes observed across one array payload.
///
/// Element objects legitimately differ per event kind (a tool start, a tool end
/// and a text event), so the frozen contract is the *set of key sets*; a new or
/// vanished shape fails with the same `added=[...] missing=[...]` report.
fn assert_key_variants(label: &str, values: &[Value], expected: &[&[&str]]) {
    let actual: BTreeSet<BTreeSet<String>> = values.iter().map(object_keys).collect();
    let expected: BTreeSet<BTreeSet<String>> = expected
        .iter()
        .map(|keys| keys.iter().map(|key| (*key).to_owned()).collect())
        .collect();
    let added: Vec<String> = actual.difference(&expected).map(format_set).collect();
    let missing: Vec<String> = expected.difference(&actual).map(format_set).collect();
    assert!(
        added.is_empty() && missing.is_empty(),
        "{label} wire key shapes changed: added=[{}] missing=[{}]",
        added.join(" | "),
        missing.join(" | ")
    );
}

/// Explicit, counted record of assertions that could not run on an empty payload.
struct SkipLedger {
    test: &'static str,
    skipped: Vec<String>,
}

impl SkipLedger {
    fn new(test: &'static str) -> Self {
        Self {
            test,
            skipped: Vec::new(),
        }
    }

    fn note(&mut self, label: &str, reason: &str) {
        println!("[skip] {} {label}: {reason}", self.test);
        self.skipped.push(label.to_owned());
    }

    /// Fail when the number of skipped element assertions changed, so an
    /// accidentally empty fixture can never quietly shrink the contract.
    fn assert_count(&self, expected: usize) {
        assert_eq!(
            self.skipped.len(),
            expected,
            "{} skipped element assertions changed: {:?}",
            self.test,
            self.skipped
        );
        println!(
            "[skip-summary] {} skipped={} {:?}",
            self.test,
            self.skipped.len(),
            self.skipped
        );
    }
}

/// Poll one streaming run to its terminal page, returning every collected event
/// and the `done` page itself.
fn poll_done(core: &IwCore, run_id: &str) -> (Vec<Value>, Value) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut cursor = 0_u64;
    let mut events: Vec<Value> = Vec::new();
    loop {
        let page = core
            .agent_events(run_id, cursor)
            .expect("agent events page");
        cursor = page["cursor"].as_u64().expect("event cursor");
        events.extend(page["events"].as_array().cloned().unwrap_or_default());
        if page["done"].as_bool() == Some(true) {
            return (events, page);
        }
        assert!(Instant::now() < deadline, "the streaming run must finish");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn item_detail_wire_keys_are_frozen() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_text(text_input(NOTE_TEXT, "预算"))
        .expect("capture the note");
    let mut skips = SkipLedger::new("item_detail");

    let detail = core
        .get_item_detail(&captured.item.id)
        .expect("item detail payload");
    assert_keys(
        "get_item_detail",
        &detail,
        &[
            "assets",
            "category",
            "cloud_policy",
            "created_at",
            "current_revision",
            "deleted_at",
            "documents",
            "format",
            "id",
            "latest_document_id",
            "primary_type",
            "revisions",
            "security_level",
            "sources",
            "summary",
            "tags",
            "title",
            "updated_at",
        ],
    );

    // The soft-deletion-aware facade must produce the very same wire shape.
    let including = core
        .get_item_detail_including_deleted(&captured.item.id, true)
        .expect("item detail with deleted rows");
    assert_same_keys("get_item_detail_including_deleted", &including, &detail);

    let sources = detail["sources"].as_array().expect("sources array");
    assert_eq!(sources.len(), 1, "a text capture has exactly one source");
    assert_keys(
        "get_item_detail.sources[0]",
        &sources[0],
        &["captured_at", "id", "kind", "source_app", "uri"],
    );

    let documents = detail["documents"].as_array().expect("documents array");
    assert_eq!(
        documents.len(),
        1,
        "a text capture has exactly one document"
    );
    assert_keys(
        "get_item_detail.documents[0]",
        &documents[0],
        &[
            "canonical_text",
            "content_hash",
            "created_at",
            "id",
            "item_id",
            "parser_id",
            "parser_version",
            "revision",
            "source_locator",
        ],
    );

    let revisions = detail["revisions"].as_array().expect("revisions array");
    assert_eq!(revisions.len(), 1, "a new note has one revision");
    assert_keys(
        "get_item_detail.revisions[0]",
        &revisions[0],
        &["actor", "created_at", "id", "item_id", "patch", "revision"],
    );

    let assets = detail["assets"].as_array().expect("assets array");
    if assets.is_empty() {
        skips.note(
            "get_item_detail.assets[0]",
            "an inline text capture stores no asset; the asset element shape is not exercised",
        );
    } else {
        assert_keys(
            "get_item_detail.assets[0]",
            &assets[0],
            &[
                "created_at",
                "id",
                "mime_type",
                "object_key",
                "original_name",
                "sha256",
                "size_bytes",
                "storage_mode",
            ],
        );
    }
    skips.assert_count(1);
}

#[test]
fn job_wire_keys_are_frozen() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    core.capture_text(text_input(NOTE_TEXT, "预算"))
        .expect("capture the note");
    core.process_jobs(8).expect("process the capture jobs");

    let page = core.list_jobs(None, None, 10, 0).expect("job list payload");
    assert_keys("list_jobs", &page, &["count", "jobs", "limit", "offset"]);

    let jobs = page["jobs"].as_array().expect("jobs array");
    assert!(
        !jobs.is_empty(),
        "processing a capture must enqueue durable jobs; an empty page cannot freeze the job row"
    );
    assert_keys(
        "list_jobs.jobs[0]",
        &jobs[0],
        &[
            "attempts",
            "created_at",
            "embedding_generation",
            "error_code",
            "error_message",
            "finished_at",
            "id",
            "idempotency_key",
            "index_generation",
            "item_id",
            "item_revision",
            "item_title",
            "item_type",
            "lease_expires_at",
            "max_attempts",
            "next_attempt_at",
            "priority",
            "progress",
            "started_at",
            "status",
            "subject_id",
            "subject_type",
            "type",
            "updated_at",
        ],
    );

    let job_id = jobs[0]["id"].as_str().expect("job id").to_owned();
    let job = core.get_job(&job_id).expect("job payload");
    assert_keys(
        "get_job",
        &job,
        &[
            "attempts",
            "created_at",
            "embedding_generation",
            "error_code",
            "error_message",
            "finished_at",
            "id",
            "idempotency_key",
            "index_generation",
            "item_id",
            "item_revision",
            "lease_expires_at",
            "max_attempts",
            "next_attempt_at",
            "priority",
            "progress",
            "started_at",
            "status",
            "subject_id",
            "subject_type",
            "type",
            "updated_at",
        ],
    );
}

#[test]
fn agent_wire_keys_are_frozen() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    core.capture_text(text_input(NOTE_TEXT, "预算"))
        .expect("capture the note");
    core.process_jobs(8).expect("process the capture jobs");

    let started = core
        .agent_start(QUESTION, None, AgentMode::Auto, 8)
        .expect("start the streaming run");
    assert_keys("agent_start", &started, &["run_id", "session_id"]);
    let run_id = started["run_id"].as_str().expect("run id").to_owned();
    let session_id = started["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();

    let (events, done) = poll_done(&core, &run_id);
    assert_keys(
        "agent_events",
        &done,
        &["cursor", "done", "events", "result", "run_id"],
    );
    assert_keys(
        "agent_events.result",
        &done["result"],
        &[
            "answer",
            "citations",
            "mode",
            "session_id",
            "status",
            "steps",
            "tool_trace",
        ],
    );

    // The deterministic plan emits exactly three event shapes: an opening tool
    // event, its completion (plus `ok`) and the streamed text.
    assert!(
        !events.is_empty(),
        "the deterministic plan must emit events"
    );
    assert_keys(
        "agent_events.events[0]",
        &events[0],
        &["name", "phase", "type"],
    );
    assert_key_variants(
        "agent_events.events",
        &events,
        &[
            &["name", "phase", "type"],
            &["name", "ok", "phase", "type"],
            &["text", "type"],
        ],
    );
    let citations = done["result"]["citations"]
        .as_array()
        .expect("result citations");
    assert!(
        !citations.is_empty(),
        "the deterministic answer cites the note"
    );
    assert_keys(
        "agent_events.result.citations[0]",
        &citations[0],
        &[
            "chunk_id",
            "document_id",
            "index",
            "item_id",
            "snippet",
            "source_locator",
            "title",
        ],
    );

    let session = core
        .get_agent_session(&session_id)
        .expect("agent session payload");
    assert_keys(
        "get_agent_session",
        &session,
        &[
            "created_at",
            "messages",
            "session_id",
            "title",
            "updated_at",
        ],
    );
    let messages = session["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 2, "one user turn and one agent turn");
    for message in messages {
        assert_keys(
            "get_agent_session.messages[]",
            message,
            &[
                "citations",
                "content",
                "created_at",
                "id",
                "mode",
                "role",
                "status",
                "steps",
            ],
        );
    }
    let message_citations = messages[1]["citations"]
        .as_array()
        .expect("message citations");
    assert!(
        !message_citations.is_empty(),
        "the agent turn keeps its citations"
    );
    assert_keys(
        "get_agent_session.messages[1].citations[0]",
        &message_citations[0],
        &[
            "chunk_id",
            "document_id",
            "index",
            "item_id",
            "snippet",
            "source_locator",
            "title",
        ],
    );
}

#[test]
fn model_wire_keys_are_frozen() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let mut skips = SkipLedger::new("model");

    // No provider configured: the top-level shape and the empty provider list.
    let empty = core.model_settings().expect("initial model settings");
    assert_keys(
        "model_settings",
        &empty,
        &["active_provider", "available", "providers"],
    );
    let providers = empty["providers"].as_array().expect("providers array");
    if providers.is_empty() {
        skips.note(
            "model_settings.providers[0]",
            "a fresh data dir has no configured provider; the provider element shape is frozen after the save below",
        );
    } else {
        assert_keys(
            "model_settings.providers[0]",
            &providers[0],
            &[
                "api_key_configured",
                "api_key_env",
                "api_key_source",
                "available",
                "base_url",
                "enabled_models",
                "id",
                "kind",
                "label",
                "model",
                "reasoning_effort",
                "vision_enabled",
            ],
        );
    }

    let saved = core
        .save_model_providers(&json!({
            "providers": [{
                "id": "local-ollama",
                "label": "本地 Ollama",
                "kind": "ollama",
                "model": "qwen2.5:7b",
                "enabled_models": ["qwen2.5:7b"],
                "base_url": "http://127.0.0.1:11434",
                "api_key_env": "",
            }],
            "active_provider": "local-ollama",
        }))
        .expect("save one provider");
    assert_keys(
        "model_settings.after_save",
        &saved,
        &["active_provider", "available", "providers"],
    );
    let providers = saved["providers"].as_array().expect("providers array");
    assert_eq!(providers.len(), 1, "the saved provider is echoed back");
    assert_keys(
        "model_settings.providers[0]",
        &providers[0],
        &[
            "api_key_configured",
            "api_key_env",
            "api_key_source",
            "available",
            "base_url",
            "enabled_models",
            "id",
            "kind",
            "label",
            "model",
            "reasoning_effort",
            "vision_enabled",
        ],
    );

    // Draft discovery and the connection probe need a loopback endpoint; the
    // scripted server keeps the test offline and deterministic.
    let server = MockServer::new(vec![
        MockResponse::json(200, r#"{"data":[{"id":"draft-model"}]}"#),
        MockResponse::json(200, r#"{"choices":[{"message":{"content":"pong"}}]}"#),
    ]);
    let base = server.url("/v1");
    let models = core
        .list_models(Some(&json!({
            "provider": "openai_compatible",
            "base_url": base.clone(),
            "api_key_env": "",
        })))
        .expect("model list payload");
    assert_keys("list_models", &models, &["models", "provider"]);
    assert_eq!(
        models["models"],
        json!(["draft-model"]),
        "the discovered model list is part of the wire contract"
    );

    let probe = core
        .test_model(Some(&json!({
            "provider": "openai_compatible",
            "model": "draft-model",
            "base_url": base,
            "api_key_env": "",
        })))
        .expect("model probe payload");
    assert_keys("test_model", &probe, &["model", "provider", "reply"]);

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "discovery then one probe request");
    assert_eq!(requests[0].method(), "GET");
    assert_eq!(requests[0].path(), "/v1/models");
    assert!(requests[0].header("authorization").is_none());
    assert_eq!(requests[1].method(), "POST");
    assert_eq!(requests[1].path(), "/v1/chat/completions");
    assert_eq!(requests[1].body_json()["model"], "draft-model");

    skips.assert_count(1);
}

#[test]
fn parsing_status_wire_keys_are_frozen() {
    let dir = TempDataDir::new();
    // The typed `inflow_parsing::build_parsing_status` payload is the source of
    // truth; the desktop facade maps its fields straight into the DTO. The
    // frozen key set is asserted on that payload read from the core's database
    // file (read-only, second handle).
    let core = open_core(&dir);
    drop(core);
    let db = Db::open(dir.join("infoworld.db")).expect("open the data directory database");
    let settings = inflow_parsing::load_settings(&db).expect("persisted parsing settings");
    let status = inflow_parsing::build_parsing_status(&settings).expect("parsing status payload");
    // The typed payload is the source of truth; serialize it into the public
    // snake_case `Value` shape before asserting the frozen key set.
    let status = serde_json::to_value(status).expect("parsing status wire");

    assert_keys(
        "parsing_status",
        &status,
        &["asr", "model3d", "ocr", "settings"],
    );
    assert_keys(
        "parsing_status.settings",
        &status["settings"],
        &[
            "asr_command",
            "asr_engine",
            "asr_language",
            "asr_model",
            "faster_whisper_model",
            "model_renderer",
            "model_snapshot_size",
            "model_snapshot_views",
            "ocr_engine",
            "ocr_languages",
            "tesseract_path",
            "windows_ocr_language",
        ],
    );
    for block in ["ocr", "asr", "model3d"] {
        assert_keys(
            &format!("parsing_status.{block}"),
            &status[block],
            &["available", "detail", "engine", "mode"],
        );
    }
}

#[test]
fn memory_wire_keys_are_frozen() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let mut skips = SkipLedger::new("memory");

    let status = core.memory_status().expect("memory status payload");
    assert_keys(
        "memory_status",
        &status,
        &[
            "algorithm_versions",
            "audit",
            "collection",
            "counts",
            "coverage",
            "integrity",
            "jobs",
            "outbox",
            "permission_epoch",
            "projections",
            "schema_version",
            "settings",
            "snapshots",
        ],
    );
    assert_keys(
        "memory_status.counts",
        &status["counts"],
        &["demands", "entries", "events", "suppressions"],
    );
    assert_keys(
        "memory_status.snapshots",
        &status["snapshots"],
        &[
            "building_count",
            "failed_count",
            "latest",
            "ready_count",
            "stale_count",
        ],
    );
    let job_rows = status["jobs"].as_object().expect("jobs block");
    if job_rows.is_empty() {
        skips.note(
            "memory_status.jobs",
            "no maintenance job ran in a fresh data dir; the jobs block is an empty object",
        );
    }

    core.memory_upsert(
        "note",
        "Project alpha",
        "Ship the migration next week",
        None,
        None,
        None,
        None,
    )
    .expect("create one memory entry");

    let found = core.memory_find(&json!({})).expect("memory find payload");
    assert_keys(
        "memory_find",
        &found,
        &[
            "audience", "count", "coverage", "cursor", "entries", "limit",
        ],
    );
    let entries = found["entries"].as_array().expect("entries array");
    assert_eq!(entries.len(), 1, "the upserted entry is listed");
    assert_keys(
        "memory_find.entries[0]",
        &entries[0],
        &[
            "algorithm_version",
            "cloud_policy",
            "confirmed_evidence_epoch",
            "confirmed_revision",
            "content",
            "content_hash",
            "created_at",
            "entry_id",
            "evidence_epoch",
            "evidence_state",
            "intent",
            "is_derived",
            "kind",
            "last_activity_at",
            "last_evidence_at",
            "origin",
            "pinned",
            "ref",
            "revision",
            "security_level",
            "status",
            "subject",
            "subject_hash",
            "title",
            "updated_at",
            "user_confirmed_at",
        ],
    );

    let empty = core
        .memory_find(&json!({"query": "no-such-entry-marker"}))
        .expect("empty memory find payload");
    assert_keys(
        "memory_find.empty",
        &empty,
        &[
            "audience", "count", "coverage", "cursor", "entries", "limit",
        ],
    );
    let empty_entries = empty["entries"].as_array().expect("entries array");
    if empty_entries.is_empty() {
        skips.note(
            "memory_find.empty.entries[0]",
            "the literal search matches nothing; the entry element shape is frozen by the non-empty page above",
        );
    }
    skips.assert_count(2);
}
