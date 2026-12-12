//! T3 integration tests: pipeline enqueue points, task details, settings and
//! narrative reads over the real core, worker and SQLite database.

use std::time::{Duration, Instant};

use chrono::Utc;
use serde_json::Value;

use inflow_core::dto::{
    CaptureFileInput, CaptureTextInput, CaptureUrlInput, JobStatus, PipelineOptionKind,
    PipelineSettingValue,
};
use inflow_core::{ErrorCode, IwCore, Narrative};
use inflow_domain::enums::{CloudPolicy, JobType};
use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_jobs::queue::JobQueue;
use inflow_pipeline::store;
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a storage handle")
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

fn url_input(url: &str) -> CaptureUrlInput {
    CaptureUrlInput {
        url: url.to_owned(),
        ..CaptureUrlInput::default()
    }
}

fn jobs_for_item(core: &IwCore, item_id: &str) -> Vec<Value> {
    let page = core
        .list_jobs(None, Some(item_id), 50, 0)
        .expect("list jobs for the item");
    page["jobs"].as_array().cloned().expect("jobs array")
}

fn only_job_of_type(core: &IwCore, item_id: &str, job_type: &str) -> Value {
    let matching: Vec<Value> = jobs_for_item(core, item_id)
        .into_iter()
        .filter(|job| job["type"] == job_type)
        .collect();
    assert_eq!(matching.len(), 1, "one {job_type} job: {matching:?}");
    matching[0].clone()
}

fn job_id(job: &Value) -> String {
    job["id"].as_str().expect("job id").to_owned()
}

fn process_and_find(
    processed: &[inflow_jobs::models::Job],
    job_type: JobType,
) -> &inflow_jobs::models::Job {
    processed
        .iter()
        .find(|job| job.job_type() == job_type)
        .unwrap_or_else(|| panic!("the pass must claim a {job_type} job"))
}

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn text_url_and_revision_captures_enqueue_one_pipeline_job_each() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let text = core
        .capture_text(text_input("文本收入进入语义流水线。", "流水线收入"))
        .expect("capture the text");
    let embed_id = text.job_id.clone().expect("the embed job id is returned");
    let embed = core.get_job(&embed_id).expect("read the returned job");
    assert_eq!(embed["type"], "embed_document");
    assert_eq!(embed["item_id"], text.item.id);

    let jobs = jobs_for_item(&core, &text.item.id);
    assert_eq!(jobs.len(), 2, "an embedding and a pipeline job: {jobs:?}");
    let pipeline = only_job_of_type(&core, &text.item.id, "process_pipeline");
    assert_eq!(pipeline["status"], "queued");
    assert_eq!(pipeline["item_revision"], 1);
    assert_eq!(
        pipeline["priority"],
        inflow_domain::limits::PIPELINE_JOB_PRIORITY
    );
    assert_eq!(
        only_job_of_type(&core, &text.item.id, "embed_document")["priority"],
        inflow_domain::limits::DERIVED_JOB_PRIORITY
    );

    // A URL has no document but still enters the pipeline (URL/title rules).
    let url = core
        .capture_url(url_input("https://example.com/docs/page?q=1#section"))
        .expect("capture the URL");
    let url_jobs = jobs_for_item(&core, &url.item.id);
    assert_eq!(url_jobs.len(), 1);
    assert_eq!(url_jobs[0]["type"], "process_pipeline");
    assert_eq!(url_jobs[0]["item_revision"], 1);

    // Every explicit item revision enqueues a new pipeline job, even without a
    // document to re-index.
    let mut patch = JsonMap::new();
    patch.insert(
        "summary".to_owned(),
        Value::String("用于项目跟踪".to_owned()),
    );
    core.update_item(&url.item.id, 1, &patch)
        .expect("update the URL item metadata");
    let url_jobs = jobs_for_item(&core, &url.item.id);
    assert_eq!(url_jobs.len(), 2, "one job per revision: {url_jobs:?}");
    assert!(url_jobs.iter().all(|job| job["type"] == "process_pipeline"));
    assert!(url_jobs.iter().any(|job| job["item_revision"] == 2));
}

#[test]
fn parse_completion_enqueues_the_pipeline_and_repeated_parses_are_idempotent() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let source = dir.join("pipeline-parse.txt");
    std::fs::write(&source, "解析完成之后进入语义流水线 pipeline-parse-needle")
        .expect("write the source file");
    let captured = core
        .capture_file(CaptureFileInput {
            path: source.to_string_lossy().into_owned(),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the file");
    let parse_id = captured.job_id.clone().expect("the parse job id");
    assert_eq!(jobs_for_item(&core, &captured.item.id).len(), 1);

    let processed = core.process_jobs(10).expect("worker pass");
    assert_eq!(
        processed.len(),
        3,
        "parse, its embedding and its pipeline job"
    );
    let parse = process_and_find(&processed, JobType::ParseDocument);
    assert_eq!(parse.id().to_string(), parse_id);
    assert_eq!(parse.status(), JobStatus::Succeeded);
    let pipeline = process_and_find(&processed, JobType::ProcessPipeline);
    assert_eq!(pipeline.status(), JobStatus::Succeeded);

    // The idempotent parse path (the item already owns its document) reuses
    // both derived jobs instead of creating duplicates.
    let item_id = ItemId::parse(&captured.item.id, "item_id").expect("item id");
    core.process_jobs(10).expect("idle pass");
    let manual = JobQueue::new(core_db(&dir))
        .enqueue(
            item_id,
            JobType::ParseDocument,
            0,
            3,
            Some("pipeline-idempotent-parse"),
            Utc::now(),
        )
        .expect("enqueue a manual parse")
        .job;
    let processed = core.process_jobs(10).expect("idempotent parse pass");
    assert_eq!(processed.len(), 1);
    assert_eq!(processed[0].id(), manual.id());
    assert_eq!(processed[0].status(), JobStatus::Succeeded);
    let jobs = jobs_for_item(&core, &captured.item.id);
    assert_eq!(
        jobs.iter()
            .filter(|job| job["type"] == "process_pipeline")
            .count(),
        1,
        "the idempotent parse must not duplicate the pipeline job: {jobs:?}"
    );
    assert_eq!(
        jobs.iter()
            .filter(|job| job["type"] == "embed_document")
            .count(),
        1
    );
}

/// A `JobQueue` over a second handle: only used to enqueue a manual test job.
fn core_db(dir: &TempDataDir) -> std::sync::Arc<Db> {
    std::sync::Arc::new(storage_db(dir))
}

#[test]
fn pipeline_runs_without_a_model_and_records_four_stages() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_text(text_input(
            "数据库索引的会议纪要，记录查询计划。",
            "索引会议",
        ))
        .expect("capture the note");
    let processed = core.process_jobs(10).expect("worker pass");
    let pipeline_job = process_and_find(&processed, JobType::ProcessPipeline);
    assert_eq!(pipeline_job.status(), JobStatus::Succeeded);
    let pipeline_id = pipeline_job.id().to_string();

    let details = core
        .desktop_job_details(&pipeline_id)
        .expect("pipeline details");
    assert_eq!(details.job.id, pipeline_id);
    assert_eq!(details.job.job_type, "process_pipeline");
    assert_eq!(details.job.status, JobStatus::Succeeded);
    let pipeline = details.pipeline.expect("the pipeline projection");
    assert_eq!(pipeline.job_id, pipeline_id);
    assert_eq!(pipeline.item_id, captured.item.id);
    assert_eq!(pipeline.input_revision, 1);
    assert_eq!(pipeline.status, "succeeded");
    assert_eq!(pipeline.outcome.as_deref(), Some("completed"));
    assert!(pipeline.error_code.is_none());
    assert_eq!(pipeline.stages.len(), 5, "all five stages are recorded");
    let stage_ids: Vec<&str> = pipeline
        .stages
        .iter()
        .map(|stage| stage.stage_id.as_str())
        .collect();
    assert_eq!(
        stage_ids,
        vec![
            "semantic_classification",
            "relation_build",
            "narrative_update",
            "semantic_index",
            "folder_synthesis"
        ]
    );

    let classification = &pipeline.stages[0];
    assert_eq!(classification.status, "skipped");
    assert_eq!(classification.decision.as_deref(), Some("skip"));
    assert_eq!(classification.result["reason"], "model_unavailable");
    let relation = &pipeline.stages[1];
    assert_eq!(relation.status, "succeeded");
    assert_eq!(relation.decision.as_deref(), Some("continue"));
    assert!(
        relation.result.contains_key("relation_count"),
        "the relation result keeps its evidence: {:?}",
        relation.result
    );
    assert!(relation.result["affected_item_ids"]
        .as_array()
        .is_some_and(|ids| ids.iter().any(|id| id == &captured.item.id)));
    let narrative = &pipeline.stages[2];
    assert_eq!(narrative.status, "skipped");
    assert_eq!(narrative.result["reason"], "model_unavailable");
    // The local hashing embedder is available even without a chat model, so the
    // semantic entity stage still writes the rule-based category/tag vectors.
    let semantic = &pipeline.stages[3];
    assert_eq!(semantic.status, "succeeded");
    assert_eq!(semantic.decision.as_deref(), Some("continue"));
    assert!(
        semantic.result["total"].as_u64().unwrap_or(0) >= 1,
        "the semantic index result keeps its counts: {:?}",
        semantic.result
    );
    assert!(
        pipeline
            .logs
            .iter()
            .any(|log| log.level == "warning" && log.event == "classification_skipped"),
        "the skip is explained in the log: {:?}",
        pipeline.logs
    );
    assert!(chrono::DateTime::parse_from_rfc3339(&pipeline.created_at).is_ok());
    assert!(chrono::DateTime::parse_from_rfc3339(&pipeline.updated_at).is_ok());

    // A non-pipeline job still returns its task-center row with no projection.
    let embed_id = captured.job_id.expect("the embed job id");
    let embed_details = core.desktop_job_details(&embed_id).expect("embed details");
    assert_eq!(embed_details.job.job_type, "embed_document");
    assert!(embed_details.pipeline.is_none());
}

#[test]
fn job_details_survive_reopen_with_results_logs_and_failures() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let first = core
        .capture_text(text_input("成功流水线的正文。", "成功流水线"))
        .expect("capture the first note");
    let processed = core.process_jobs(10).expect("successful pass");
    let pipeline_id = process_and_find(&processed, JobType::ProcessPipeline)
        .id()
        .to_string();
    let embed_id = first.job_id.clone().expect("the embed job id");

    // A second item that is soft-deleted before its pipeline runs: the
    // classification stage fails with `item_not_found` and the later stages are
    // skipped, so the details expose a real error and its logs.
    let doomed = core
        .capture_text(text_input("即将删除的正文。", "失败流水线"))
        .expect("capture the second note");
    let doomed_embed = doomed.job_id.clone().expect("the second embed job id");
    core.cancel_job(&doomed_embed)
        .expect("cancel the embedding");
    let db = storage_db(&dir);
    let doomed_id = ItemId::parse(&doomed.item.id, "item_id").expect("item id");
    db.write(|transaction| {
        transaction
            .execute(
                "UPDATE items SET deleted_at = ?1 WHERE id = ?2",
                (Utc::now().timestamp_micros(), doomed.item.id.as_str()),
            )
            .map(|_| ())
            .map_err(|error| inflow_domain::IwError::storage(format!("soft delete: {error}")))
    })
    .expect("soft delete the doomed item");
    let failed_pass = core.process_jobs(10).expect("failing pass");
    assert_eq!(failed_pass.len(), 1);
    assert_eq!(failed_pass[0].status(), JobStatus::Failed);
    let failed_id = failed_pass[0].id().to_string();

    drop(core);
    let reopened = open_core(&dir);

    let details = reopened
        .desktop_job_details(&pipeline_id)
        .expect("successful details after reopen");
    let pipeline = details.pipeline.expect("successful projection");
    assert_eq!(pipeline.status, "succeeded");
    assert!(pipeline
        .stages
        .iter()
        .any(|stage| stage.stage_id == "relation_build" && !stage.result.is_empty()));
    assert!(!pipeline.logs.is_empty(), "a run records its logs");

    let failed = reopened
        .desktop_job_details(&failed_id)
        .expect("failed details after reopen");
    assert_eq!(failed.job.status, JobStatus::Failed);
    let failed_pipeline = failed.pipeline.expect("failed projection");
    assert_eq!(failed_pipeline.status, "failed");
    assert_eq!(
        failed_pipeline.error_code.as_deref(),
        Some("item_not_found")
    );
    assert_eq!(failed_pipeline.stages[0].status, "failed");
    assert_eq!(
        failed_pipeline.stages[0].error_code.as_deref(),
        Some("item_not_found")
    );
    assert!(failed_pipeline.stages[1..]
        .iter()
        .all(|stage| stage.status == "skipped" && stage.result["reason"] == "upstream_failure"));
    assert!(failed_pipeline
        .logs
        .iter()
        .any(|log| log.level == "error" && log.event == "stage_failed"));

    let embed_details = reopened
        .desktop_job_details(&embed_id)
        .expect("embed details after reopen");
    assert!(embed_details.pipeline.is_none());

    // A structurally valid JSON value that violates the settings contract is an
    // explicit internal error, not a silently replaced default. (The schema's
    // json_valid CHECK correctly rejects malformed JSON before this read path.)
    let db = storage_db(&dir);
    db.write(|transaction| {
        transaction
            .execute(
                "UPDATE pipeline_runs SET settings_json = '{\"unexpected\":true}' WHERE job_id = ?1",
                (pipeline_id.as_str(),),
            )
            .map(|_| ())
            .map_err(|error| inflow_domain::IwError::storage(format!("corrupt settings: {error}")))
    })
    .expect("corrupt the run settings snapshot");
    let error = reopened
        .desktop_job_details(&pipeline_id)
        .expect_err("corrupt settings must be internal");
    assert_eq!(error.code(), ErrorCode::InternalError);

    let unknown = inflow_domain::ids::JobId::new_v7().to_string();
    let error = reopened
        .desktop_job_details(&unknown)
        .expect_err("unknown job");
    assert_eq!(error.code(), ErrorCode::JobNotFound);
    let error = reopened
        .desktop_job_details("not-an-id")
        .expect_err("malformed job id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "job_id");

    // Keep the doomed item's id referenced so the fixture's intent is clear.
    assert_eq!(doomed.item.id, doomed_id.to_string());
}

#[test]
fn pipeline_settings_round_trip_and_strict_validation() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let initial = core
        .desktop_pipeline_settings()
        .expect("read the pipeline settings");
    assert_eq!(initial.settings.version, 1);
    assert!(initial.settings.enabled);
    assert_eq!(initial.settings.stages.len(), 5);
    let definition_stage_ids: Vec<&str> = initial
        .definitions
        .iter()
        .map(|definition| definition.id.as_str())
        .collect();
    assert_eq!(
        definition_stage_ids,
        vec![
            "semantic_classification",
            "relation_build",
            "narrative_update",
            "semantic_index",
            "folder_synthesis"
        ]
    );
    assert_eq!(
        initial
            .definitions
            .iter()
            .map(|definition| definition.ordinal)
            .collect::<Vec<_>>(),
        vec![10, 20, 30, 40, 50]
    );
    assert!(initial.definitions.iter().any(|definition| definition
        .options
        .iter()
        .any(|option| option.key == "max_tags" && option.kind == PipelineOptionKind::Integer)));
    assert!(initial
        .definitions
        .iter()
        .all(|definition| !definition.options.is_empty()));

    let mut changed = initial.settings.clone();
    changed.enabled = false;
    for stage in &mut changed.stages {
        if stage.id == "relation_build" {
            stage.enabled = false;
            stage
                .options
                .insert("min_score".to_owned(), PipelineSettingValue::Number(0.8));
        }
        if stage.id == "semantic_classification" {
            stage
                .options
                .insert("max_tags".to_owned(), PipelineSettingValue::Number(5.0));
        }
    }
    let saved = core
        .desktop_update_pipeline_settings(&changed)
        .expect("save the pipeline settings");
    assert!(!saved.settings.enabled);
    let relation = saved
        .settings
        .stages
        .iter()
        .find(|stage| stage.id == "relation_build")
        .expect("relation stage");
    assert!(!relation.enabled);
    assert_eq!(
        relation.options["min_score"],
        PipelineSettingValue::Number(0.8)
    );
    let classification = saved
        .settings
        .stages
        .iter()
        .find(|stage| stage.id == "semantic_classification")
        .expect("classification stage");
    assert_eq!(
        classification.options["max_tags"],
        PipelineSettingValue::Number(5.0)
    );
    // A second read returns exactly the persisted canonical form.
    assert_eq!(
        core.desktop_pipeline_settings()
            .expect("re-read the settings")
            .settings,
        saved.settings
    );

    let mut wrong_version = saved.settings.clone();
    wrong_version.version = 2;
    assert_eq!(
        core.desktop_update_pipeline_settings(&wrong_version)
            .expect_err("wrong version")
            .code(),
        ErrorCode::ValidationError
    );

    let mut unknown_stage = saved.settings.clone();
    unknown_stage.stages.push(unknown_stage.stages[0].clone());
    unknown_stage.stages.last_mut().expect("pushed stage").id = "unknown_stage".to_owned();
    let error = core
        .desktop_update_pipeline_settings(&unknown_stage)
        .expect_err("unknown stage");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "stage_id");

    let mut missing_stage = saved.settings.clone();
    missing_stage.stages.pop();
    assert_eq!(
        core.desktop_update_pipeline_settings(&missing_stage)
            .expect_err("missing stage")
            .code(),
        ErrorCode::ValidationError
    );

    let mut wrong_kind = saved.settings.clone();
    let classification = wrong_kind
        .stages
        .iter_mut()
        .find(|stage| stage.id == "semantic_classification")
        .expect("classification stage");
    classification.options.insert(
        "max_tags".to_owned(),
        PipelineSettingValue::Text("five".to_owned()),
    );
    assert_eq!(
        core.desktop_update_pipeline_settings(&wrong_kind)
            .expect_err("wrong option kind")
            .code(),
        ErrorCode::ValidationError
    );

    let mut out_of_range = saved.settings.clone();
    let classification = out_of_range
        .stages
        .iter_mut()
        .find(|stage| stage.id == "semantic_classification")
        .expect("classification stage");
    classification
        .options
        .insert("max_tags".to_owned(), PipelineSettingValue::Number(99.0));
    assert_eq!(
        core.desktop_update_pipeline_settings(&out_of_range)
            .expect_err("out-of-range option")
            .code(),
        ErrorCode::ValidationError
    );

    // Invalid saves write nothing: the persisted form is unchanged.
    assert_eq!(
        core.desktop_pipeline_settings()
            .expect("settings after rejected saves")
            .settings,
        saved.settings
    );

    // A corrupt persisted row is rendered fail-closed, never permissive.
    let db = storage_db(&dir);
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO app_metadata(key, value) VALUES ('pipeline_settings', '{bad json')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [],
            )
            .map(|_| ())
            .map_err(|error| inflow_domain::IwError::storage(format!("corrupt settings: {error}")))
    })
    .expect("corrupt the stored settings");
    let fail_closed = core
        .desktop_pipeline_settings()
        .expect("fail-closed settings view");
    assert!(!fail_closed.settings.enabled);
    assert!(fail_closed
        .settings
        .stages
        .iter()
        .all(|stage| !stage.enabled));
    assert_eq!(fail_closed.definitions.len(), 5);
}

#[test]
fn narrative_reads_use_the_store_and_validate_item_ids() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_text(text_input("叙事读取的正文。", "叙事读取"))
        .expect("capture the note");
    core.process_jobs(10).expect("worker pass");

    assert!(
        core.list_narratives(10, 0)
            .expect("empty narrative page")
            .is_empty(),
        "no model provider means no fabricated narrative"
    );
    assert!(core
        .narratives_for_item(&captured.item.id)
        .expect("empty item narratives")
        .is_empty());

    let error = core
        .narratives_for_item("not-an-id")
        .expect_err("malformed item id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "item_id");
    let error = core.list_narratives(0, 0).expect_err("zero limit");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "limit");

    // Seed one narrative through the public store contract: both reads return
    // the membership and an unrelated valid item returns an empty list.
    let db = storage_db(&dir);
    let now = Utc::now();
    let narrative = Narrative {
        id: "11111111-1111-4111-8111-111111111111".to_owned(),
        title: "项目用途".to_owned(),
        purpose_key: "software_project".to_owned(),
        purpose: "跟踪项目用途".to_owned(),
        summary: "索引与正文共同描述项目。".to_owned(),
        status: "active".to_owned(),
        origin: "agent".to_owned(),
        algorithm_version: 1,
        revision: 1,
        item_ids: vec![captured.item.id.clone()],
        created_at: now,
        updated_at: now,
    };
    db.write(|transaction| store::insert_narrative(transaction, &narrative))
        .expect("insert the narrative");
    let page = core.list_narratives(10, 0).expect("narrative page");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].id, narrative.id);
    assert_eq!(page[0].item_ids, vec![captured.item.id.clone()]);
    let by_item = core
        .narratives_for_item(&captured.item.id)
        .expect("narratives for the item");
    assert_eq!(by_item.len(), 1);
    assert_eq!(by_item[0].id, narrative.id);

    // The desktop projection maps every field and keeps the newest-first store
    // order; the item id format and both timestamps stay stable.
    let summaries = core
        .desktop_narratives_for_item(&captured.item.id)
        .expect("desktop narratives for the item");
    assert_eq!(summaries.len(), 1);
    let summary = &summaries[0];
    assert_eq!(summary.id, narrative.id);
    assert_eq!(summary.title, narrative.title);
    assert_eq!(summary.purpose_key, narrative.purpose_key);
    assert_eq!(summary.purpose, narrative.purpose);
    assert_eq!(summary.summary, narrative.summary);
    assert_eq!(summary.status, narrative.status);
    assert_eq!(summary.origin, narrative.origin);
    assert_eq!(summary.algorithm_version, narrative.algorithm_version);
    assert_eq!(summary.revision, narrative.revision);
    assert_eq!(summary.item_ids, vec![captured.item.id.clone()]);
    assert!(
        summary.created_at.ends_with("+00:00") && summary.created_at.contains('.'),
        "the projection uses the shared microsecond RFC 3339 format: {}",
        summary.created_at
    );
    let error = core
        .desktop_narratives_for_item("not-an-id")
        .expect_err("desktop narrative read rejects a malformed id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "item_id");

    let unrelated = ItemId::new_v7().to_string();
    assert!(core
        .narratives_for_item(&unrelated)
        .expect("unrelated item")
        .is_empty());
    assert!(core
        .desktop_narratives_for_item(&unrelated)
        .expect("unknown item has no desktop narratives")
        .is_empty());
}

#[test]
fn cloud_policy_gates_remote_stages_and_cloud_allowed_reaches_the_model_check() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    // A remote provider that is configured and available but is never called:
    // the local_only item is refused by the cloud-policy gate before any model
    // request. The loopback URL is dead, so an accidental call fails fast and
    // cannot reach the network.
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind a probe listener");
    let address = listener.local_addr().expect("probe address");
    drop(listener);
    let providers = serde_json::json!([{
        "id": "remote_stage",
        "label": "Remote stage test",
        "kind": "openai_compatible",
        "model": "test-model",
        "base_url": format!("http://{address}/v1"),
        "api_key_env": "",
    }]);
    core.save_model_providers(&serde_json::json!({
        "providers": providers,
        "active_provider": "remote_stage",
    }))
    .expect("save the remote provider");

    // Both cloud-gated stages opt into remote providers.
    let mut view = core
        .desktop_pipeline_settings()
        .expect("read the pipeline settings");
    for stage in &mut view.settings.stages {
        if matches!(
            stage.id.as_str(),
            "semantic_classification" | "narrative_update"
        ) {
            stage
                .options
                .insert("allow_cloud".to_owned(), PipelineSettingValue::Bool(true));
        }
    }
    core.desktop_update_pipeline_settings(&view.settings)
        .expect("enable allow_cloud");

    // An explicit local_only item is skipped with `cloud_policy_denied`.
    let mut denied_input = text_input("只允许本地处理的正文。", "本地条目");
    denied_input.cloud_policy = Some(CloudPolicy::LocalOnly);
    let denied = core
        .capture_text(denied_input)
        .expect("capture the local-only item")
        .item;
    assert_eq!(denied.cloud_policy, CloudPolicy::LocalOnly);
    let processed = core.process_jobs(10).expect("worker pass for local_only");
    let denied_pipeline = process_and_find(&processed, JobType::ProcessPipeline)
        .id()
        .to_string();
    let details = core
        .desktop_job_details(&denied_pipeline)
        .expect("local-only pipeline details");
    let classification = &details
        .pipeline
        .expect("local-only pipeline projection")
        .stages[0];
    assert_eq!(classification.result["reason"], "cloud_policy_denied");

    // With no provider configured the cloud-allowed item is not denied: it
    // reaches the model-availability check and reports `model_unavailable`.
    core.save_model_providers(&serde_json::json!({
        "providers": [],
        "active_provider": "",
    }))
    .expect("clear the providers");
    let mut allowed_input = text_input("允许远端模型处理的正文。", "云端条目");
    allowed_input.cloud_policy = Some(CloudPolicy::CloudAllowed);
    let allowed = core
        .capture_text(allowed_input)
        .expect("capture the cloud-allowed item")
        .item;
    assert_eq!(allowed.cloud_policy, CloudPolicy::CloudAllowed);
    let processed = core
        .process_jobs(10)
        .expect("worker pass for cloud_allowed");
    let allowed_pipeline = process_and_find(&processed, JobType::ProcessPipeline)
        .id()
        .to_string();
    let details = core
        .desktop_job_details(&allowed_pipeline)
        .expect("cloud-allowed pipeline details");
    let pipeline = details.pipeline.expect("cloud-allowed pipeline projection");
    let classification = &pipeline.stages[0];
    assert_eq!(classification.result["reason"], "model_unavailable");
    assert_ne!(classification.result["reason"], "cloud_policy_denied");
    let narrative = &pipeline.stages[2];
    assert_eq!(narrative.result["reason"], "model_unavailable");
}

#[test]
fn the_desktop_worker_pool_claims_process_pipeline_jobs() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    core.start_worker().expect("start the desktop worker");
    let captured = core
        .capture_url(url_input("https://example.com/worker/page"))
        .expect("capture the URL");
    let pipeline = only_job_of_type(&core, &captured.item.id, "process_pipeline");
    let pipeline_id = job_id(&pipeline);
    assert!(
        wait_until(Duration::from_secs(30), || {
            core.get_job(&pipeline_id)
                .ok()
                .and_then(|job| {
                    job["status"]
                        .as_str()
                        .and_then(|status| JobStatus::parse(status, "status").ok())
                })
                .is_some_and(|status| status == JobStatus::Succeeded)
        }),
        "the default worker pool must execute the pipeline job"
    );
    core.stop_worker().expect("stop the desktop worker");
    let details = core
        .desktop_job_details(&pipeline_id)
        .expect("worker pipeline details");
    assert!(details.pipeline.is_some());
    assert_eq!(details.job.status, JobStatus::Succeeded);
}

#[test]
fn desktop_list_narratives_pages_the_shared_projection() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_text(text_input("叙事分页的正文。", "叙事分页"))
        .expect("capture the note");
    let item_id = captured.item.id.clone();

    // Seed three narratives through the public store contract, one second
    // apart, so "most recently updated first" is a real ordering.
    let db = storage_db(&dir);
    let base = Utc::now();
    let mut seeded = Vec::new();
    for index in 0..3_u32 {
        let stamp = base + chrono::Duration::seconds(i64::from(index));
        let narrative = Narrative {
            id: format!("22222222-2222-4222-8222-{index:012}"),
            title: format!("叙事 {index}"),
            purpose_key: "software_project".to_owned(),
            purpose: "跟踪项目用途".to_owned(),
            summary: format!("摘要 {index}"),
            status: "active".to_owned(),
            origin: "agent".to_owned(),
            algorithm_version: 1,
            revision: 1,
            item_ids: vec![item_id.clone()],
            created_at: stamp,
            updated_at: stamp,
        };
        db.write(|transaction| store::insert_narrative(transaction, &narrative))
            .expect("insert the narrative");
        seeded.push(narrative);
    }

    // The first page is the two newest narratives, mapping every field.
    let first = core.desktop_list_narratives(2, 0).expect("the first page");
    assert_eq!(first.len(), 2);
    let titles: Vec<&str> = first.iter().map(|entry| entry.title.as_str()).collect();
    assert_eq!(titles, ["叙事 2", "叙事 1"], "updated_at DESC");
    let newest = &seeded[2];
    let mapped = &first[0];
    assert_eq!(mapped.id, newest.id);
    assert_eq!(mapped.purpose_key, newest.purpose_key);
    assert_eq!(mapped.purpose, newest.purpose);
    assert_eq!(mapped.summary, newest.summary);
    assert_eq!(mapped.status, newest.status);
    assert_eq!(mapped.origin, newest.origin);
    assert_eq!(mapped.algorithm_version, newest.algorithm_version);
    assert_eq!(mapped.revision, newest.revision);
    assert_eq!(mapped.item_ids, vec![item_id.clone()]);
    assert!(
        mapped.created_at.ends_with("+00:00") && mapped.created_at.contains('.'),
        "the projection keeps the shared microsecond RFC 3339 format: {}",
        mapped.created_at
    );

    // The second page holds the oldest narrative and the page past the end is an
    // ordinary empty result.
    let second = core.desktop_list_narratives(2, 2).expect("the second page");
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].title, "叙事 0");
    assert!(core
        .desktop_list_narratives(2, 3)
        .expect("a page past the end")
        .is_empty());

    // Both narrative reads share one mapping: the paged list and the per-item
    // list must be identical for the same item.
    let all = core
        .desktop_list_narratives(200, 0)
        .expect("every narrative");
    assert_eq!(all.len(), 3);
    assert_eq!(
        all,
        core.desktop_narratives_for_item(&item_id)
            .expect("the narratives of the item")
    );

    // The store-level read is unchanged and the desktop page validates 1–200.
    assert_eq!(core.list_narratives(2, 0).expect("the store page").len(), 2);
    for limit in [0_u32, 201] {
        let error = core
            .desktop_list_narratives(limit, 0)
            .expect_err("an out-of-range page is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "limit");
    }
}
