//! Task-center and narrative commands: durable jobs, job details and the
//! narrative reads (one page, and the narratives of one item).

use std::sync::Arc;

use inflow_core::dto::{
    BackgroundJob, ClearJobsResult, DeleteJobResult, JobCounts, JobDetails, NarrativeSummary,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::{
    run_core_blocking, DEFAULT_JOB_LIMIT, DEFAULT_NARRATIVE_LIMIT, DEFAULT_NARRATIVE_OFFSET,
    MAX_JOB_LIMIT,
};

#[tauri::command]
pub async fn list_jobs(
    status: Option<String>,
    limit: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<BackgroundJob>, IwError> {
    let core = Arc::clone(core.inner());
    let limit = limit.unwrap_or(DEFAULT_JOB_LIMIT).clamp(1, MAX_JOB_LIMIT);
    run_core_blocking(move || core.desktop_list_jobs(status.as_deref(), limit)).await
}

#[tauri::command]
pub async fn job_counts(core: State<'_, Arc<IwCore>>) -> Result<JobCounts, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_job_counts()).await
}

#[tauri::command]
pub async fn cancel_job(
    job_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<BackgroundJob, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_cancel_job(&job_id)).await
}

#[tauri::command]
pub async fn retry_job(
    job_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<BackgroundJob, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_retry_job(&job_id)).await
}

#[tauri::command]
pub async fn delete_job(
    job_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<DeleteJobResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_delete_job(&job_id)).await
}

#[tauri::command]
pub async fn clear_jobs(core: State<'_, Arc<IwCore>>) -> Result<ClearJobsResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_clear_jobs()).await
}

/// One durable job plus its optional pipeline projection.
///
/// Works for every job type: a non-pipeline job returns `pipeline: null`, an
/// unknown id is `job_not_found` and a malformed id is `validation_error`.
/// Reading details never retries or re-executes the job.
#[tauri::command]
pub async fn get_job_details(
    job_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<JobDetails, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_job_details(&job_id)).await
}

/// Every narrative that contains one item, most recently updated first.
///
/// A malformed id is the core's `validation_error`
/// (`details["field"] = "item_id"`); an unknown (but well-formed) id is a normal
/// empty list. The read never rebuilds narratives or touches a model.
#[tauri::command]
pub async fn narratives_for_item(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<NarrativeSummary>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_narratives_for_item(&item_id)).await
}

/// One page of narratives, most recently updated first.
///
/// `limit` defaults to 50 and `offset` to 0. The core keeps its 1–200
/// validation, so an out-of-range page is the stable
/// `validation_error(field=limit)` instead of a silent clamp. The payload is the
/// same [`NarrativeSummary`] the per-item read returns: membership ids only, no
/// document bodies, and reading never rebuilds a narrative or calls a model.
#[tauri::command]
pub async fn list_narratives(
    limit: Option<u32>,
    offset: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<NarrativeSummary>, IwError> {
    let core = Arc::clone(core.inner());
    let limit = limit.unwrap_or(DEFAULT_NARRATIVE_LIMIT);
    let offset = offset.unwrap_or(DEFAULT_NARRATIVE_OFFSET);
    run_core_blocking(move || core.desktop_list_narratives(limit, offset)).await
}

#[cfg(test)]
mod jobs_tests {
    use std::sync::Arc;

    use inflow_core::dto::{
        CaptureTextInput, ClearJobsResult, DeleteJobResult, PipelineModelInput, PipelineModelOption,
    };
    use inflow_core::IwCore;
    use inflow_testkit::TempDataDir;

    use crate::support::run_core_blocking;

    use super::{DEFAULT_NARRATIVE_LIMIT, DEFAULT_NARRATIVE_OFFSET};

    fn open_core(dir: &TempDataDir) -> IwCore {
        IwCore::open(Some(dir.path())).expect("open the embedded core")
    }

    fn input(text: &str) -> CaptureTextInput {
        CaptureTextInput {
            text: text.to_owned(),
            title: None,
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        }
    }

    #[test]
    fn list_narratives_command_pages_with_the_desktop_defaults_and_core_limits() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));

        // The desktop defaults are fixed and are what the command falls back to.
        assert_eq!(DEFAULT_NARRATIVE_LIMIT, 50);
        assert_eq!(DEFAULT_NARRATIVE_OFFSET, 0);

        // An empty library answers an empty page: no narrative is fabricated and
        // no model is called.
        let page = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_list_narratives(DEFAULT_NARRATIVE_LIMIT, DEFAULT_NARRATIVE_OFFSET)
        }))
        .expect("the narrative page of an empty library");
        assert!(page.is_empty());

        // The core keeps the 1–200 validation: no clamp, stable error field.
        for limit in [0_u32, 201] {
            let error = tauri::async_runtime::block_on(run_core_blocking({
                let core = Arc::clone(&core);
                move || core.desktop_list_narratives(limit, 0)
            }))
            .expect_err("an out-of-range narrative page is rejected");
            assert_eq!(error.code().as_str(), "validation_error");
            assert_eq!(error.details()["field"], "limit");
            assert_eq!(error.details()["max"], 200);
        }

        // An offset past the end is an ordinary empty page, never an error.
        let page = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_list_narratives(50, 7)
        }))
        .expect("an offset past the end");
        assert!(page.is_empty());
    }

    #[test]
    fn job_details_command_returns_the_projection_and_passes_errors_through() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        core.capture_text(input("流水线详情正文。"))
            .expect("capture the note");
        core.process_jobs(10).expect("one worker pass");

        let jobs = core
            .desktop_list_jobs(None, 200)
            .expect("the task-center page");
        let pipeline_id = jobs
            .iter()
            .find(|job| job.job_type == "process_pipeline")
            .expect("the process_pipeline job")
            .id
            .clone();

        let details = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let job_id = pipeline_id.clone();
            move || core.desktop_job_details(&job_id)
        }))
        .expect("pipeline details");
        assert_eq!(details.job.id, pipeline_id);
        assert_eq!(details.job.job_type, "process_pipeline");
        let pipeline = details.pipeline.as_ref().expect("the pipeline projection");
        let stage_ids: Vec<&str> = pipeline
            .stages
            .iter()
            .map(|stage| stage.stage_id.as_str())
            .collect();
        assert_eq!(
            stage_ids,
            [
                "semantic_classification",
                "relation_build",
                "narrative_update",
                "semantic_index",
                "folder_synthesis"
            ]
        );
        assert!(!pipeline.logs.is_empty(), "a run keeps its durable logs");

        // The generated wire shape is what the page receives: camelCase keys and
        // `durationMs` as number|null.
        let wire = serde_json::to_value(&details).expect("serialize the job details");
        assert!(
            wire["job"].get("jobType").is_none(),
            "the job type keeps its frozen wire name"
        );
        assert_eq!(wire["job"]["type"], "process_pipeline");
        assert!(wire["pipeline"]["inputRevision"].is_number());
        assert!(wire["pipeline"]["stages"][0].get("durationMs").is_some());

        // A non-pipeline job still returns its task-center row without a
        // projection; reading details never fabricates stage runs or logs.
        let embed_id = jobs
            .iter()
            .find(|job| job.job_type == "embed_document")
            .expect("the embed job")
            .id
            .clone();
        let embed = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let job_id = embed_id.clone();
            move || core.desktop_job_details(&job_id)
        }))
        .expect("embed details");
        assert_eq!(embed.job.id, embed_id);
        assert!(embed.pipeline.is_none());

        // Unknown and malformed ids keep the core's stable codes.
        let unknown = "00000000-0000-7000-8000-000000000000".to_owned();
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_job_details(&unknown)
        }))
        .expect_err("unknown job");
        assert_eq!(error.code().as_str(), "job_not_found");

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_job_details("not-a-job-id")
        }))
        .expect_err("malformed job id");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "job_id");
    }

    #[test]
    fn narrative_and_pipeline_model_commands_read_and_round_trip_through_the_core() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));

        // `narratives_for_item`: an empty library answers an empty list and a
        // malformed id is the core's validation_error passed through unchanged.
        let unknown = "00000000-0000-7000-8000-000000000000".to_owned();
        let narratives = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_narratives_for_item(&unknown)
        }))
        .expect("narratives for an unknown item");
        assert!(narratives.is_empty());

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_narratives_for_item("not-an-id")
        }))
        .expect_err("a malformed item id is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "item_id");

        // `get_pipeline_model`: the options are the saved provider's models and
        // nothing is selected before the first save.
        core.save_model_providers(&serde_json::json!({
            "providers": [{
                "id": "alpha",
                "label": "Alpha",
                "kind": "openai_compatible",
                "model": "a-model",
                "enabled_models": ["a-model", "a2-model"],
                "base_url": "http://127.0.0.1:9/v1",
                "api_key_env": "",
            }],
            "active_provider": "alpha",
        }))
        .expect("save the test provider");
        let view = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_pipeline_model()
        }))
        .expect("the pipeline model view");
        assert_eq!(view.options.len(), 2);
        assert_eq!(view.options[1].model, "a2-model");
        assert_eq!(view.options[1].provider_label, "Alpha");
        assert!(view.selected.is_none());

        // `update_pipeline_model`: the returned view and a fresh re-read agree.
        let saved = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_update_pipeline_model(&PipelineModelInput {
                    provider_id: Some("alpha".to_owned()),
                    model: Some("a2-model".to_owned()),
                })
            }
        }))
        .expect("save the pipeline model");
        let selected = saved.selected.clone().expect("the saved selection");
        assert_eq!(
            selected,
            PipelineModelOption {
                provider_id: "alpha".to_owned(),
                provider_label: "Alpha".to_owned(),
                model: "a2-model".to_owned(),
            }
        );
        let view = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_pipeline_model()
        }))
        .expect("re-read the pipeline model view");
        assert_eq!(view.selected, Some(selected.clone()));

        // An invalid pair keeps the stable validation_error and writes nothing.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_update_pipeline_model(&PipelineModelInput {
                    provider_id: Some("alpha".to_owned()),
                    model: Some("missing-model".to_owned()),
                })
            }
        }))
        .expect_err("an unknown pipeline model is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "model");
        let view = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_pipeline_model()
        }))
        .expect("the unchanged pipeline model view");
        assert_eq!(view.selected, Some(selected));
    }

    #[test]
    fn delete_and_clear_jobs_commands_run_through_blocking_pool_and_preserve_codes() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));

        core.capture_text(input("待删除任务正文。"))
            .expect("capture first item");
        core.capture_text(input("待清空任务正文。"))
            .expect("capture second item");

        let jobs = core.desktop_list_jobs(None, 200).expect("list jobs");
        assert!(jobs.len() >= 4);
        let first_id = jobs[0].id.clone();

        let deleted = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let job_id = first_id.clone();
            move || core.desktop_delete_job(&job_id)
        }))
        .expect("delete single job");
        assert_eq!(
            deleted,
            DeleteJobResult {
                job_id: first_id.clone()
            }
        );

        let repeat_err = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_delete_job(&first_id)
        }))
        .expect_err("repeating delete returns job_not_found");
        assert_eq!(repeat_err.code().as_str(), "job_not_found");

        let malformed_err = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_delete_job("bad-job-id")
        }))
        .expect_err("malformed job id returns validation_error");
        assert_eq!(malformed_err.code().as_str(), "validation_error");
        assert_eq!(malformed_err.details()["field"], "job_id");

        let remaining_count = core.desktop_list_jobs(None, 200).expect("remaining").len() as u64;
        let cleared = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_clear_jobs()
        }))
        .expect("clear remaining jobs");
        assert_eq!(
            cleared,
            ClearJobsResult {
                cleared_count: remaining_count
            }
        );
        assert!(core
            .desktop_list_jobs(None, 200)
            .expect("list after clear")
            .is_empty());
    }
}
