//! M7 desktop command acceptance tests at the `iw-core` seam.
//!
//! The Tauri commands are thin `spawn_blocking` wrappers over the typed facades
//! exercised here. Every test opens a real `IwCore` over a throw-away data
//! directory, uses the real SQLite/object-store/parser/worker paths and asserts
//! on the DTOs the generated TypeScript types are built from. No mock
//! persistence is involved.

mod support;

use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use iw_core::dto::{
    AgentAskInput, AgentStartInput, CaptureFileInput, CaptureTextInput, DeleteItemResult,
    JobStatus, ModelListInput, ModelProbeInput, ModelProviderInput, ModelProviderKeyInput,
    ModelProviderKind, ModelProvidersPatch,
};
use iw_core::IwCore;
use iw_domain::ids::ItemId;
use iw_domain::models::{Item, JsonMap};
use iw_domain::validate::utc_now;
use iw_domain::{ErrorCode, IwError};
use iw_parsing::load_settings as load_parsing_settings;
use iw_pipeline::store;
use iw_pipeline::{ItemRelation, Narrative};
use iw_storage::db::Db;
use iw_storage::repositories;
use iw_testkit::{EnvVarGuard, TempDataDir};

use support::{MockResponse, MockServer};

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a second storage handle")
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

fn file_input(path: PathBuf) -> CaptureFileInput {
    CaptureFileInput {
        path: path.to_string_lossy().into_owned(),
        enqueue_parse: true,
        ..CaptureFileInput::default()
    }
}

fn write_text(dir: &TempDataDir, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("write the fixture file");
    path
}

/// Poll `check` until it returns true or the deadline passes.
fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        sleep(Duration::from_millis(25));
    }
}

fn job_status(core: &IwCore, job_id: &str) -> JobStatus {
    let job = core.get_job(job_id).expect("read the job");
    let raw = job["status"].as_str().expect("status text");
    JobStatus::parse(raw, "status").expect("known status")
}

fn read_item(db: &Db, id: ItemId) -> Item {
    db.read(|connection| {
        repositories::get_item(connection, id, false)?.ok_or_else(|| IwError::item_not_found(id))
    })
    .expect("read the item row")
}

#[test]
fn item_detail_facade_keeps_the_python_shape_and_missing_policy() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let text = "项目预算为 1000 元，由财务在周五前确认。\n\n负责人：张明。";
    let captured = core
        .capture_text(text_input(text, "预算"))
        .expect("capture the note");
    let item_id = captured.item.id.clone();

    let detail = core.get_item_detail(&item_id).expect("item detail");
    assert_eq!(detail["id"], item_id);
    assert_eq!(detail["title"], "预算");
    assert_eq!(detail["primary_type"], "note");
    assert_eq!(detail["current_revision"], 1);
    assert_eq!(detail["security_level"], "normal");
    assert_eq!(detail["cloud_policy"], "cloud_allowed");
    assert!(detail["created_at"].as_str().is_some(), "created_at");
    assert_eq!(detail["sources"].as_array().map(Vec::len), Some(1));
    assert_eq!(detail["sources"][0]["kind"], "text");
    assert_eq!(detail["sources"][0]["uri"], format!("inline:{item_id}"));
    assert!(detail["assets"].as_array().is_some_and(Vec::is_empty));
    assert_eq!(detail["documents"].as_array().map(Vec::len), Some(1));
    assert_eq!(detail["documents"][0]["canonical_text"], text);
    assert_eq!(detail["documents"][0]["parser_id"], "core.text");
    assert_eq!(detail["revisions"].as_array().map(Vec::len), Some(1));
    assert_eq!(detail["latest_document_id"], detail["documents"][0]["id"]);

    // The lightweight `get_item` semantics are unchanged.
    let item = core.get_item(&item_id).expect("light get").expect("item");
    assert_eq!(item.id, item_id);
    assert_eq!(item.content, text);
    assert_eq!(item.primary_type.as_str(), "note");

    // Unknown / malformed ids keep their stable policies.
    let unknown = ItemId::new_v7().to_string();
    let error = core
        .get_item_detail(&unknown)
        .expect_err("unknown item detail");
    assert_eq!(error.code(), ErrorCode::ItemNotFound);
    let error = core
        .get_item_detail("not-an-id")
        .expect_err("malformed item id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "item_id");

    // Soft-deleted items are hidden by default and visible explicitly.
    let db = storage_db(&dir);
    let parsed = ItemId::parse(&item_id, "item_id").expect("uuid");
    let stored = read_item(&db, parsed);
    db.write(|transaction| {
        repositories::update_item(transaction, &stored.with_deleted_at(Some(utc_now())))?;
        Ok(())
    })
    .expect("soft delete the item");
    let error = core
        .get_item_detail(&item_id)
        .expect_err("deleted item detail");
    assert_eq!(error.code(), ErrorCode::ItemNotFound);
    let deleted_detail = core
        .get_item_detail_including_deleted(&item_id, true)
        .expect("deleted detail");
    assert!(deleted_detail["deleted_at"].is_string());
    assert_eq!(
        deleted_detail["documents"].as_array().map(Vec::len),
        Some(1),
        "an explicit include-deleted read still exposes the children"
    );
}

#[test]
fn job_facade_queries_by_id_and_builds_task_rows() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let first = core
        .capture_text(text_input("第一条任务来源", "第一条"))
        .expect("first capture");
    let second = core
        .capture_text(text_input("第二条任务来源", "第二条"))
        .expect("second capture");
    let first_job = first.job_id.clone().expect("embed job id");
    let second_job = second.job_id.clone().expect("embed job id");

    // Direct lookup by id, independent of the newest-page limit.
    let job = core.get_job(&first_job).expect("get the older job");
    assert_eq!(job["id"], first_job);
    assert_eq!(job["type"], "embed_document");
    assert_eq!(job["item_id"], first.item.id);
    assert_eq!(job["status"], "queued");
    let error = core
        .get_job("11111111-1111-4111-8111-111111111111")
        .expect_err("unknown job");
    assert_eq!(error.code(), ErrorCode::JobNotFound);
    let error = core.get_job("not-an-id").expect_err("malformed job id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "job_id");

    // The task center builds typed rows from the same payload.
    let page = core.desktop_list_jobs(None, 50).expect("task rows");
    assert_eq!(
        page.len(),
        4,
        "each capture enqueues its embedding and its pipeline job"
    );
    let row = page
        .iter()
        .find(|row| row.id == first_job)
        .expect("first job row");
    assert_eq!(row.item_id, first.item.id);
    assert_eq!(row.item_title.as_deref(), Some("第一条"));
    assert_eq!(row.job_type, "embed_document");
    assert_eq!(row.status, JobStatus::Queued);
    assert_eq!(row.progress, 0);
    assert!(row.max_attempts >= 1, "a persisted attempt budget");
    assert!(row.error_code.is_none());

    // The oldest entry is outside the newest-1 page but still queryable by id.
    let newest = core.desktop_list_jobs(None, 1).expect("one row");
    assert_eq!(newest.len(), 1);
    assert_ne!(newest[0].id, first_job);
    assert!(core.get_job(&first_job).is_ok());

    let counts = core.desktop_job_counts().expect("job counts");
    assert!(counts.queued >= 4);

    let cancelled = core.desktop_cancel_job(&first_job).expect("cancel job");
    assert_eq!(cancelled.id, first_job);
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    let retried = core.desktop_retry_job(&first_job).expect("retry job");
    assert_eq!(retried.id, first_job);
    assert_eq!(retried.status, JobStatus::Queued);
    assert_eq!(
        core.desktop_cancel_job(&second_job)
            .expect("cancel second")
            .status,
        JobStatus::Cancelled
    );

    let error = core
        .desktop_list_jobs(Some("bogus"), 50)
        .expect_err("unknown status");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "status");
    let error = core.desktop_list_jobs(None, 0).expect_err("zero limit");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "limit");
}

#[test]
fn worker_lifecycle_processes_real_files_starts_stops_and_fails_honestly() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    assert!(
        !core.is_worker_running(),
        "the explicit pass is the default"
    );

    let marker = "悬浮球支持拖放本地文件";
    let path = write_text(&dir, "note.txt", &format!("{marker}\n\n第二段。"));

    core.start_worker().expect("start the desktop worker");
    assert!(core.is_worker_running());
    let error = core.start_worker().expect_err("second start is rejected");
    assert_eq!(error.code(), ErrorCode::JobStateError);

    let captured = core
        .capture_file(file_input(path))
        .expect("capture the file");
    let job_id = captured.job_id.clone().expect("parse job id");
    assert!(
        matches!(
            job_status(&core, &job_id),
            JobStatus::Queued | JobStatus::Running
        ),
        "the running worker may claim the parse job immediately"
    );
    let item_id = captured.item.id.clone();

    assert!(
        wait_until(Duration::from_secs(30), || {
            let item = core.get_item(&item_id).ok().flatten();
            item.is_some_and(|item| item.content.contains(marker))
        }),
        "the worker must parse the file and update the item content"
    );
    assert_eq!(job_status(&core, &job_id), JobStatus::Succeeded);
    let hits = core.search(marker, 10).expect("search the parsed file");
    assert!(hits.iter().any(|item| item.id == item_id));

    // A second core cannot silently steal the worker lock.
    let second = open_core(&dir);
    let error = second.start_worker().expect_err("worker lock is held");
    assert_eq!(error.code(), ErrorCode::JobStateError);
    assert!(!second.is_worker_running());
    drop(second);

    // Shutdown stops agent runs first and then the worker.
    let started = core
        .agent_start("悬浮球", None, iw_core::AgentMode::Auto, 8)
        .expect("start an agent run");
    let run_id = started["run_id"].as_str().expect("run id").to_owned();
    core.shutdown();
    assert!(!core.is_worker_running());
    assert_eq!(
        core.agent_events(&run_id, 0)
            .expect_err("closed run")
            .code(),
        ErrorCode::AgentRunNotFound
    );

    // After shutdown the captured work stays queued instead of being faked.
    let pending = core
        .capture_file(file_input(write_text(&dir, "second.txt", "worker stopped")))
        .expect("capture while stopped");
    let pending_job = pending.job_id.expect("parse job id");
    sleep(Duration::from_millis(700));
    assert_eq!(job_status(&core, &pending_job), JobStatus::Queued);

    // A stopped pool can be started again and drains the pending job.
    core.start_worker().expect("restart the desktop worker");
    assert!(core.is_worker_running());
    assert!(
        wait_until(Duration::from_secs(30), || {
            job_status(&core, &pending_job) == JobStatus::Succeeded
        }),
        "the restarted worker must drain the queued job"
    );
    core.stop_worker().expect("stop the worker");
    assert!(!core.is_worker_running());
    core.stop_worker().expect("stop is idempotent");
}

#[test]
fn typed_agent_and_history_facades_round_trip_offline() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    core.capture_text(text_input(
        "项目预算为 1000 元，由财务在周五前确认。",
        "预算",
    ))
    .expect("capture");
    core.process_jobs(8).expect("process the derived embed job");

    let answer = core
        .desktop_agent_ask(&AgentAskInput {
            question: "项目预算".to_owned(),
            session_id: Some("desktop-ask".to_owned()),
        })
        .expect("typed agent ask");
    assert_eq!(answer.mode, "deterministic");
    assert_eq!(answer.status, "answered");
    assert!(!answer.answer.clone().unwrap_or_default().is_empty());
    assert_eq!(answer.citations.len(), 1);
    assert_eq!(answer.citations[0].title, "预算");
    assert!(!answer.citations[0].item_id.is_empty());

    let started = core
        .desktop_agent_start(&AgentStartInput {
            question: "项目预算".to_owned(),
            session_id: None,
            mode: None,
            limit: None,
        })
        .expect("typed agent start");
    assert!(started.run_id.starts_with("run-"));
    assert!(started.session_id.starts_with("agent-"));

    let mut cursor = 0;
    let mut texts = String::new();
    let mut result = None;
    assert!(
        wait_until(Duration::from_secs(30), || {
            let page = core
                .desktop_agent_events(&started.run_id, cursor)
                .expect("events");
            for event in &page.events {
                if event.kind == "text" {
                    texts.push_str(event.text.as_deref().unwrap_or_default());
                }
            }
            cursor = page.cursor;
            if page.done {
                result = page.result;
                return true;
            }
            false
        }),
        "the typed streaming run finishes"
    );
    let result = result.expect("typed final result");
    assert_eq!(result.mode, "deterministic");
    assert_eq!(result.status, "answered");
    assert!(!texts.is_empty());
    let cancel = core
        .desktop_agent_cancel(&started.run_id)
        .expect("cancel finished run");
    assert!(!cancel.cancelled, "a finished run is not cancelled");
    let error = core
        .desktop_agent_events("run-00000000-0000-4000-8000-000000000000", 0)
        .expect_err("unknown run");
    assert_eq!(error.code(), ErrorCode::AgentRunNotFound);

    let sessions = core
        .desktop_list_agent_sessions(30, 0)
        .expect("typed sessions");
    assert_eq!(sessions.total, 1);
    assert_eq!(sessions.sessions[0].session_id, started.session_id);
    assert_eq!(sessions.sessions[0].message_count, 2);
    let detail = core
        .desktop_get_agent_session(&started.session_id)
        .expect("typed session detail");
    assert_eq!(detail.session_id, started.session_id);
    assert_eq!(detail.messages.len(), 2);
    assert_eq!(detail.messages[0].role, "user");
    assert_eq!(detail.messages[1].role, "agent");
    assert!(!detail.messages[1].citations.is_empty());
    assert!(detail.messages[1].created_at.ends_with("+00:00"));

    // Unknown modes fail before any history write.
    let error = core
        .desktop_agent_start(&AgentStartInput {
            question: "问题".to_owned(),
            session_id: None,
            mode: Some("bogus".to_owned()),
            limit: None,
        })
        .expect_err("unknown agent mode");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "mode");
}

#[test]
fn typed_model_settings_keep_keys_write_only_and_discovery_typed() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let initial = core.desktop_model_settings().expect("initial settings");
    assert_eq!(initial.active_provider, "");
    assert!(initial.providers.is_empty());
    assert!(!initial.available);

    let patch = ModelProvidersPatch {
        providers: vec![ModelProviderInput {
            id: "local-ollama".to_owned(),
            label: "本地 Ollama".to_owned(),
            kind: ModelProviderKind::Ollama,
            model: "qwen2.5:7b".to_owned(),
            enabled_models: vec!["qwen2.5:7b".to_owned()],
            base_url: "http://127.0.0.1:11434".to_owned(),
            api_key_env: String::new(),
        }],
        active_provider: "local-ollama".to_owned(),
    };
    let saved = core
        .desktop_save_model_providers(&patch)
        .expect("typed save");
    assert_eq!(saved.active_provider, "local-ollama");
    assert_eq!(saved.providers.len(), 1);
    assert_eq!(saved.providers[0].kind, ModelProviderKind::Ollama);
    assert_eq!(saved.providers[0].enabled_models, vec!["qwen2.5:7b"]);
    assert!(!saved.providers[0].api_key_configured);
    assert!(saved.available, "ollama is available without a key");

    // The secret only goes in through the write-only input and never comes back.
    let secret = "sk-desktop-only-secret-marker";
    let with_key = core
        .desktop_update_model_provider_key(&ModelProviderKeyInput {
            provider_id: "local-ollama".to_owned(),
            api_key: Some(secret.to_owned()),
            clear_api_key: None,
        })
        .expect("store the provider key");
    assert!(with_key.providers[0].api_key_configured);
    assert_eq!(with_key.providers[0].api_key_source.as_str(), "store");
    let wire = serde_json::to_value(&with_key).expect("serialize settings");
    assert!(
        !wire.to_string().contains(secret),
        "a read DTO must never echo the stored key"
    );
    let cleared = core
        .desktop_update_model_provider_key(&ModelProviderKeyInput {
            provider_id: "local-ollama".to_owned(),
            api_key: None,
            clear_api_key: Some(true),
        })
        .expect("clear the provider key");
    assert!(!cleared.providers[0].api_key_configured);

    // Error paths must not echo the submitted key either.
    let error = core
        .desktop_update_model_provider_key(&ModelProviderKeyInput {
            provider_id: "missing-provider".to_owned(),
            api_key: Some(secret.to_owned()),
            clear_api_key: None,
        })
        .expect_err("unknown provider");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "provider_id");
    let error_wire = serde_json::to_string(&error).unwrap_or_default();
    assert!(
        !error_wire.contains(secret),
        "the error must not echo the key"
    );

    // Draft discovery and probing decode into the typed DTOs.
    let server = MockServer::new(vec![
        MockResponse::json(200, r#"{"data":[{"id":"draft-model"}]}"#),
        MockResponse::json(200, r#"{"choices":[{"message":{"content":"pong"}}]}"#),
    ]);
    let base = server.url("/v1");
    let models = core
        .desktop_list_models(&ModelListInput {
            provider_id: None,
            provider: Some("openai_compatible".to_owned()),
            base_url: Some(base.clone()),
            api_key_env: Some(String::new()),
            api_key: None,
        })
        .expect("typed model list");
    assert_eq!(models.provider, ModelProviderKind::OpenAiCompatible);
    assert_eq!(models.models, vec!["draft-model"]);
    let probe = core
        .desktop_test_model(&ModelProbeInput {
            provider_id: None,
            provider: Some("openai_compatible".to_owned()),
            model: Some("draft-model".to_owned()),
            base_url: Some(base),
            api_key_env: Some(String::new()),
            api_key: None,
        })
        .expect("typed model probe");
    assert_eq!(probe.provider, ModelProviderKind::OpenAiCompatible);
    assert_eq!(probe.model, "draft-model");
    assert_eq!(probe.reply, "pong");

    // The draft key is absent and the probe really sends the selected model.
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method(), "GET");
    assert_eq!(requests[0].path(), "/v1/models");
    assert!(requests[0].header("authorization").is_none());
    assert_eq!(requests[1].method(), "POST");
    assert_eq!(requests[1].path(), "/v1/chat/completions");
    assert_eq!(
        requests[1].body_json()["model"].as_str(),
        Some("draft-model")
    );
}

#[test]
fn typed_parsing_settings_round_trip_and_reject_retired_engines() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let defaults = core.desktop_parsing_settings().expect("default settings");
    assert_eq!(defaults.ocr_engine, "auto");
    assert_eq!(defaults.asr_engine, "auto");
    assert_eq!(defaults.ocr_languages, "chi_sim+eng");

    let mut update = defaults.clone();
    update.ocr_engine = "off".to_owned();
    update.asr_engine = "off".to_owned();
    update.tesseract_path = "   ".to_owned();
    let saved = core
        .desktop_update_parsing_settings(&update)
        .expect("save parsing settings");
    assert_eq!(saved.ocr_engine, "off");
    assert_eq!(saved.asr_engine, "off");
    assert_eq!(saved.tesseract_path, "");
    let reread = core.desktop_parsing_settings().expect("reread settings");
    assert_eq!(reread, saved);
    let stored = load_parsing_settings(&storage_db(&dir)).expect("stored settings");
    assert_eq!(stored.ocr_engine(), "off");

    let status = core.desktop_parsing_status().expect("parsing status");
    assert_eq!(status.settings.ocr_engine, "off");
    assert_eq!(status.ocr.mode, "off");
    assert!(!status.ocr.available);
    assert!(!status.asr.available);

    let mut retired = saved.clone();
    retired.asr_engine = "faster_whisper".to_owned();
    let error = core
        .desktop_update_parsing_settings(&retired)
        .expect_err("retired engine");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "asr_engine");
    let mut bogus = saved.clone();
    bogus.ocr_engine = "bogus".to_owned();
    let error = core
        .desktop_update_parsing_settings(&bogus)
        .expect_err("unknown engine");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "ocr_engine");
    assert_eq!(
        core.desktop_parsing_settings()
            .expect("settings unchanged")
            .asr_engine,
        "off"
    );
}

#[test]
fn storage_settings_report_source_and_locator_restart() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let settings = core.desktop_storage_settings().expect("storage settings");
    assert_eq!(settings.source.as_str(), "explicit");
    assert!(!settings.can_update);
    assert!(!settings.restart_required);
    assert_eq!(
        Path::new(&settings.data_dir).file_name(),
        dir.path().file_name(),
        "the reported running directory is the resolved one"
    );
    assert!(!settings.default_data_dir.is_empty());
    assert_eq!(
        settings.configured_data_dir, settings.default_data_dir,
        "no locator exists yet, so configured falls back to the default root"
    );
    let error = core
        .desktop_update_storage_settings(dir.path().to_string_lossy().as_ref())
        .expect_err("explicit source outranks the locator");
    assert_eq!(error.code(), ErrorCode::StorageUpdateForbidden);
    assert_eq!(error.details()["source"], "explicit");

    // A home-isolated core can rewrite the locator; the running directory stays.
    let home = TempDataDir::new();
    let _home = EnvVarGuard::set("INFOWORLD_HOME", home.path());
    let default_core = IwCore::open(None).expect("open from the isolated home");
    let before = default_core
        .desktop_storage_settings()
        .expect("default settings");
    assert_eq!(before.source.as_str(), "default");
    assert!(before.can_update);
    let target = home.join("library");
    let after = default_core
        .desktop_update_storage_settings(target.to_string_lossy().as_ref())
        .expect("write the locator");
    assert_eq!(after.source.as_str(), "default");
    assert_eq!(
        Path::new(&after.data_dir),
        Path::new(&before.data_dir),
        "the running core does not move"
    );
    assert_eq!(Path::new(&after.configured_data_dir), target.as_path());
    assert!(after.restart_required);
    drop(default_core);

    // The next start resolves the locator as the active data directory.
    let reopened = IwCore::open(None).expect("reopen from the locator");
    let moved = reopened.desktop_storage_settings().expect("moved settings");
    assert_eq!(moved.source.as_str(), "settings");
    assert_eq!(Path::new(&moved.data_dir), target.as_path());
    assert!(!moved.restart_required);
    assert!(moved.can_update, "the settings source stays editable");
}

/// One seeded narrative with a fixed shape; the deletion test only varies
/// origin, id and membership.
fn seeded_narrative(
    id: &str,
    origin: &str,
    item_ids: Vec<String>,
    now: DateTime<Utc>,
) -> Narrative {
    Narrative {
        id: id.to_owned(),
        title: "删除测试叙事".to_owned(),
        purpose_key: "software_project".to_owned(),
        purpose: "跟踪项目用途".to_owned(),
        summary: "删除成员测试。".to_owned(),
        status: "active".to_owned(),
        origin: origin.to_owned(),
        algorithm_version: 1,
        revision: 1,
        item_ids,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn delete_item_soft_deletes_hides_the_item_and_never_bumps_the_revision() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let kept = core
        .capture_text(text_input("保留下来的正文。", "保留"))
        .expect("capture the kept note");
    let removed = core
        .capture_text(text_input("删除测试正文：预算终稿。", "删除目标"))
        .expect("capture the deleted note");
    let item_id = removed.item.id.clone();
    assert_eq!(removed.item.revision, 1);

    let result = core
        .desktop_delete_item(&item_id)
        .expect("soft-delete the item");
    assert_eq!(
        result,
        DeleteItemResult {
            item_id: item_id.clone()
        }
    );
    let wire = serde_json::to_value(&result).expect("serialize the delete result");
    assert_eq!(wire, serde_json::json!({ "itemId": item_id }));

    // The three default reads hide the row from then on.
    assert!(
        core.get_item(&item_id).expect("soft-deleted get").is_none(),
        "get_item hides a soft-deleted item"
    );
    let error = core
        .get_item_detail(&item_id)
        .expect_err("soft-deleted detail");
    assert_eq!(error.code(), ErrorCode::ItemNotFound);
    assert!(
        core.list(100, 0)
            .expect("list")
            .iter()
            .all(|item| item.id != item_id),
        "list hides the deleted item"
    );
    assert!(
        core.search("预算终稿", 10).expect("search").is_empty(),
        "search hides the deleted item"
    );

    // Soft deletion keeps the children and the revision: only the delete
    // marker and `updated_at` change.
    let deleted = core
        .get_item_including_deleted(&item_id, true)
        .expect("include-deleted read")
        .expect("stored row");
    assert_eq!(
        deleted.revision, removed.item.revision,
        "a soft deletion is not a content revision"
    );
    assert!(deleted.deleted_at.is_some(), "deleted_at is recorded");
    assert!(deleted.updated_at >= removed.item.updated_at);
    let detail = core
        .get_item_detail_including_deleted(&item_id, true)
        .expect("detail including deleted");
    assert!(detail["deleted_at"].is_string());
    assert_eq!(detail["current_revision"], 1);
    assert_eq!(
        detail["documents"].as_array().map(Vec::len),
        Some(1),
        "documents stay recoverable"
    );

    // Idempotent deletion is `item_not_found`; a malformed id is validation.
    let error = core
        .desktop_delete_item(&item_id)
        .expect_err("second delete is item_not_found");
    assert_eq!(error.code(), ErrorCode::ItemNotFound);
    let error = core
        .desktop_delete_item("not-an-id")
        .expect_err("malformed id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "item_id");

    // The other item is untouched.
    assert!(core.get_item(&kept.item.id).expect("kept item").is_some());
    assert!(core
        .list(100, 0)
        .expect("list")
        .iter()
        .any(|item| item.id == kept.item.id));
}

#[test]
fn delete_item_removes_every_pipeline_relation_on_both_endpoints() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let alpha = core
        .capture_text(text_input("关联删除正文甲。", "关联甲"))
        .expect("capture the first note");
    let beta = core
        .capture_text(text_input("关联删除正文乙。", "关联乙"))
        .expect("capture the second note");
    let mut endpoints = [alpha.item.id.clone(), beta.item.id.clone()];
    endpoints.sort();

    let now = utc_now();
    let relation = ItemRelation {
        id: "44444444-4444-4444-8444-444444444444".to_owned(),
        from_item_id: endpoints[0].clone(),
        to_item_id: endpoints[1].clone(),
        kind: "related_to".to_owned(),
        origin: "pipeline".to_owned(),
        score: 0.6,
        evidence: JsonMap::new(),
        source_revision: 1,
        created_at: now,
        updated_at: now,
    };
    let db = storage_db(&dir);
    db.write(|transaction| store::insert_relation(transaction, &relation))
        .expect("seed the pipeline relation");
    assert_eq!(
        core.relations_for_item(&alpha.item.id)
            .expect("relations before deletion")
            .len(),
        1
    );
    assert_eq!(
        core.relations_for_item(&beta.item.id)
            .expect("reverse relations before deletion")
            .len(),
        1
    );

    core.desktop_delete_item(&alpha.item.id)
        .expect("delete the first endpoint");

    for endpoint in [&alpha.item.id, &beta.item.id] {
        assert!(
            core.relations_for_item(endpoint)
                .expect("relations after deletion")
                .is_empty(),
            "a relation touching the deleted item is removed on both ends"
        );
    }
}

#[test]
fn delete_item_edits_agent_narratives_and_leaves_user_narratives_intact() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let alpha = core
        .capture_text(text_input("叙事删除正文甲。", "叙事甲"))
        .expect("capture the first note");
    let beta = core
        .capture_text(text_input("叙事删除正文乙。", "叙事乙"))
        .expect("capture the second note");
    let alpha_id = alpha.item.id.clone();
    let beta_id = beta.item.id.clone();
    let mut membership = vec![alpha_id.clone(), beta_id.clone()];
    membership.sort();

    let now = utc_now();
    let shared = seeded_narrative(
        "11111111-1111-4111-8111-111111111111",
        "agent",
        membership.clone(),
        now,
    );
    let solo = seeded_narrative(
        "22222222-2222-4222-8222-222222222222",
        "agent",
        vec![alpha_id.clone()],
        now,
    );
    let user = seeded_narrative(
        "33333333-3333-4333-8333-333333333333",
        "user",
        membership.clone(),
        now,
    );
    let db = storage_db(&dir);
    db.write(|transaction| {
        store::insert_narrative(transaction, &shared)?;
        store::insert_narrative(transaction, &solo)?;
        store::insert_narrative(transaction, &user)?;
        Ok(())
    })
    .expect("seed the narratives");

    core.desktop_delete_item(&alpha_id)
        .expect("delete the item");

    let page = core.list_narratives(10, 0).expect("narrative page");
    assert_eq!(
        page.len(),
        2,
        "the agent narrative emptied by the deletion is removed"
    );
    let shared_after = page
        .iter()
        .find(|narrative| narrative.id == shared.id)
        .expect("the surviving agent narrative");
    assert_eq!(shared_after.item_ids, vec![beta_id.clone()]);
    assert_eq!(shared_after.status, "stale");
    assert_eq!(shared_after.revision, shared.revision + 1);
    assert_eq!(shared_after.created_at, shared.created_at);
    assert!(shared_after.updated_at >= shared.updated_at);
    assert!(
        !page.iter().any(|narrative| narrative.id == solo.id),
        "an agent narrative with only the deleted member is removed"
    );

    let user_after = page
        .iter()
        .find(|narrative| narrative.id == user.id)
        .expect("the user narrative stays");
    assert_eq!(
        user_after, &user,
        "a user-authored narrative is never rewritten by a soft deletion"
    );

    // Membership cleanup is visible from both sides: the deleted item is only
    // still referenced by the untouched user narrative.
    let for_alpha = core
        .narratives_for_item(&alpha_id)
        .expect("narratives for the deleted item");
    assert_eq!(for_alpha.len(), 1);
    assert_eq!(for_alpha[0].id, user.id);
    let for_beta = core
        .narratives_for_item(&beta_id)
        .expect("narratives for the surviving item");
    let beta_ids: Vec<&str> = for_beta
        .iter()
        .map(|narrative| narrative.id.as_str())
        .collect();
    assert!(beta_ids.contains(&shared.id.as_str()));
    assert!(beta_ids.contains(&user.id.as_str()));
}
