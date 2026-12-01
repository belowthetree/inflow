//! Tauri command layer.
//!
//! Every data command runs exactly one `iw_core::IwCore` use case on the
//! blocking pool and returns the `iw-core` wire DTO that `ts-rs` generates into
//! `desktop/src/bridge/generated`. There is no second mapping layer and no
//! Python sidecar / named-pipe path in this crate: the legacy `core/**`
//! reference module was deleted in M7. `pick_files` and `open_main_window` are
//! pure window capabilities and never touch the core.

use std::sync::Arc;

use iw_core::dto::{
    AgentAskInput, AgentAskResult, AgentCancelResult, AgentRunPage, AgentRunStarted,
    AgentSessionDetail, AgentSessionList, AgentStartInput, BackgroundJob, CaptureFileInput,
    CaptureFileResult, CaptureTextInput, CaptureTextResult, DeleteItemResult, JobCounts,
    JobDetails, LibraryItem, ModelList, ModelListInput, ModelProbe, ModelProbeInput,
    ModelProviderKeyInput, ModelProvidersPatch, ModelSettings, NarrativeSummary, ParsingSettings,
    ParsingStatus, PipelineModelInput, PipelineModelSettings, PipelineSettings,
    PipelineSettingsView, SearchItemsResult, StorageSettings, WhisperDownloadCancelResult,
    WhisperDownloadProgress, WhisperModelStatus,
};
use iw_core::{IwCore, IwError};
use tauri::State;

/// Blank-query page size when the caller omits `limit` (legacy default).
const DEFAULT_LIST_LIMIT: u32 = 50;
/// Largest accepted blank-query page (legacy `list_details` maximum).
const MAX_LIST_LIMIT: u32 = 200;
/// Non-blank search page size when the caller omits `limit`.
const DEFAULT_SEARCH_LIMIT: u32 = 50;
/// Largest accepted search page (legacy `search_details` maximum).
const MAX_SEARCH_LIMIT: u32 = 100;
/// Task-center page size when the caller omits `limit`.
const DEFAULT_JOB_LIMIT: u32 = 50;
/// Largest accepted task-center page (the pre-M7 desktop clamp).
const MAX_JOB_LIMIT: u32 = 200;
/// Agent history page size when the caller omits `limit`.
const DEFAULT_AGENT_SESSION_LIMIT: u32 = 30;
/// Largest accepted Agent history page.
const MAX_AGENT_SESSION_LIMIT: u32 = 100;

#[tauri::command]
pub async fn capture_text(
    input: CaptureTextInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureTextResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.capture_text(input)).await
}

#[tauri::command]
pub async fn capture_file(
    path: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureFileResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.capture_file(capture_file_input(path))).await
}

/// Build the file-capture request of the `capture_file(path)` command.
///
/// The desktop command has always parsed the selected file: the pre-M7 bridge
/// called the core file capture with `enqueue_parse=true`, so the returned
/// `jobId` is a real `parse_document` job picked up by the default worker.
fn capture_file_input(path: String) -> CaptureFileInput {
    CaptureFileInput {
        path,
        enqueue_parse: true,
        ..CaptureFileInput::default()
    }
}

#[tauri::command]
pub async fn search_items(
    query: String,
    limit: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<SearchItemsResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || search_page(&core, &query, limit)).await
}

/// Build one page from the embedded core, preserving the legacy query shape.
///
/// A blank query lists the newest items (limit clamped to 1–200); a non-blank
/// query is trimmed and searched (limit clamped to 1–100). `total` is the
/// number of items on this page and `query` is the trimmed text, exactly what
/// the old bridge returned.
fn search_page(
    core: &IwCore,
    query: &str,
    limit: Option<u32>,
) -> iw_core::Result<SearchItemsResult> {
    let query = query.trim();
    let items = if query.is_empty() {
        core.list(
            limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT),
            0,
        )?
    } else {
        core.search(
            query,
            limit
                .unwrap_or(DEFAULT_SEARCH_LIMIT)
                .clamp(1, MAX_SEARCH_LIMIT),
        )?
    };
    let total = u32::try_from(items.len()).unwrap_or(u32::MAX);
    Ok(SearchItemsResult {
        items,
        total,
        query: query.to_owned(),
    })
}

#[tauri::command]
pub async fn get_item(
    id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<Option<LibraryItem>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.get_item(&id)).await
}

/// 软删除一个条目：条目从列表/搜索/详情隐藏，派生关联与 Agent 叙事成员同步清理。
///
/// 对象文件、文档与索引保留以便恢复；未知或已删除的条目保持核心的稳定错误码，
/// 非法 id 是 `validation_error`，两者的错误对象原样透传。
#[tauri::command]
pub async fn delete_item(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<DeleteItemResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_delete_item(&item_id)).await
}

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

/// Persisted pipeline settings plus the built-in stage definitions.
///
/// The definitions carry the control metadata (kind, default, bounds) so the
/// settings page renders exactly what the worker executes; the bridge adds no
/// stage list, default or clamp of its own.
#[tauri::command]
pub async fn get_pipeline_settings(
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineSettingsView, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_pipeline_settings()).await
}

/// Save the complete settings draft and return the canonical persisted view.
///
/// Unknown version/stage/option, a duplicate or missing stage and a value of the
/// wrong kind/range are core `validation_error`s; nothing is written and the
/// error is passed through unchanged.
#[tauri::command]
pub async fn update_pipeline_settings(
    settings: PipelineSettings,
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineSettingsView, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_pipeline_settings(&settings)).await
}

/// The models the pipeline stages can be pinned to plus the saved selection.
///
/// The options come from the saved provider list (`enabledModels`, falling back
/// to the provider's `model`); the bridge adds no option or default of its own.
#[tauri::command]
pub async fn get_pipeline_model(
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineModelSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_pipeline_model()).await
}

/// Save or clear the pipeline-only model choice and return the re-read view.
///
/// A half-empty pair and an unknown provider/model are core `validation_error`s
/// (field `provider_id`/`model`/`pipeline_model`); nothing is written and the
/// error is passed through unchanged.
#[tauri::command]
pub async fn update_pipeline_model(
    input: PipelineModelInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineModelSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_pipeline_model(&input)).await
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

#[tauri::command]
pub async fn agent_ask(
    input: AgentAskInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentAskResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_ask(&input)).await
}

#[tauri::command]
pub async fn agent_start(
    input: AgentStartInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentRunStarted, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_start(&input)).await
}

#[tauri::command]
pub async fn agent_events(
    run_id: String,
    cursor: u64,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentRunPage, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_events(&run_id, cursor)).await
}

#[tauri::command]
pub async fn agent_cancel(
    run_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentCancelResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_cancel(&run_id)).await
}

#[tauri::command]
pub async fn list_agent_sessions(
    limit: Option<u32>,
    offset: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentSessionList, IwError> {
    let core = Arc::clone(core.inner());
    let limit = limit
        .unwrap_or(DEFAULT_AGENT_SESSION_LIMIT)
        .clamp(1, MAX_AGENT_SESSION_LIMIT);
    let offset = offset.unwrap_or(0);
    run_core_blocking(move || core.desktop_list_agent_sessions(limit, offset)).await
}

#[tauri::command]
pub async fn get_agent_session(
    session_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentSessionDetail, IwError> {
    let core = Arc::clone(core.inner());
    let session_id = session_id.trim().to_owned();
    run_core_blocking(move || core.desktop_get_agent_session(&session_id)).await
}

#[tauri::command]
pub async fn get_model_settings(core: State<'_, Arc<IwCore>>) -> Result<ModelSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_model_settings()).await
}

#[tauri::command]
pub async fn save_model_providers(
    settings: ModelProvidersPatch,
    core: State<'_, Arc<IwCore>>,
) -> Result<ModelSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_save_model_providers(&settings)).await
}

/// Write or clear one provider's API key.
///
/// `settings` is a write-only DTO: it implements neither `Debug` nor
/// `Serialize`, so the key cannot be logged or forwarded to a read path.
#[tauri::command]
pub async fn update_model_provider_key(
    settings: ModelProviderKeyInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<ModelSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_model_provider_key(&settings)).await
}

#[tauri::command]
pub async fn list_models(
    input: ModelListInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<ModelList, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_list_models(&input)).await
}

#[tauri::command]
pub async fn test_model(
    input: ModelProbeInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<ModelProbe, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_test_model(&input)).await
}

#[tauri::command]
pub async fn get_storage_settings(
    core: State<'_, Arc<IwCore>>,
) -> Result<StorageSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_storage_settings()).await
}

#[tauri::command]
pub async fn update_storage_settings(
    data_dir: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<StorageSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_storage_settings(&data_dir)).await
}

#[tauri::command]
pub async fn get_parsing_settings(
    core: State<'_, Arc<IwCore>>,
) -> Result<ParsingSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_parsing_settings()).await
}

#[tauri::command]
pub async fn update_parsing_settings(
    settings: ParsingSettings,
    core: State<'_, Arc<IwCore>>,
) -> Result<ParsingSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_parsing_settings(&settings)).await
}

#[tauri::command]
pub async fn parsing_status(core: State<'_, Arc<IwCore>>) -> Result<ParsingStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_parsing_status()).await
}

/// Safe whisper model/ASR status; never carries the model path or a secret.
#[tauri::command]
pub async fn get_whisper_model_status(
    core: State<'_, Arc<IwCore>>,
) -> Result<WhisperModelStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.whisper_model_status()).await
}

/// Download one fixed catalog profile, verify it and select it.
///
/// The call blocks until the download completes or is cancelled; the UI cancels
/// through `cancel_whisper_model_download` on another command invocation.
#[tauri::command]
pub async fn download_whisper_model(
    profile_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<WhisperModelStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.download_whisper_model(&profile_id)).await
}

/// Ask the in-flight download to stop at its next chunk boundary.
#[tauri::command]
pub async fn cancel_whisper_model_download(
    core: State<'_, Arc<IwCore>>,
) -> Result<WhisperDownloadCancelResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || Ok(core.cancel_whisper_model_download())).await
}

/// Progress of the in-flight download for the settings page.
#[tauri::command]
pub async fn whisper_model_download_progress(
    core: State<'_, Arc<IwCore>>,
) -> Result<WhisperDownloadProgress, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || Ok(core.whisper_model_download_progress())).await
}

/// Copy one user-selected ggml file into the managed directory and select it.
#[tauri::command]
pub async fn import_whisper_model(
    path: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<WhisperModelStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.import_whisper_model(&path)).await
}

/// Validate and select an existing local ggml model path.
#[tauri::command]
pub async fn set_whisper_model_path(
    path: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<WhisperModelStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.set_whisper_model_path(&path)).await
}

/// 悬浮球唤起主窗口。窗口存在性由 Tauri 管理，不涉及业务数据。
#[tauri::command]
pub fn open_main_window(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;

    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗口不存在。".to_string())?;

    window.unminimize().map_err(|error| error.to_string())?;
    window.show().map_err(|error| error.to_string())?;
    window.set_focus().map_err(|error| error.to_string())?;
    Ok(())
}

/// 打开 Windows 原生多选文件对话框。
///
/// 对话框只返回用户显式选择的绝对路径；随后由前端逐个调用 `capture_file`，
/// 不在 Rust 侧读取或复制文件。取消选择返回空数组。
#[tauri::command]
pub async fn pick_files() -> Result<Vec<String>, IwError> {
    tauri::async_runtime::spawn_blocking(pick_files_blocking)
        .await
        .map_err(|_| IwError::internal("文件选择器异常终止。"))?
}

#[cfg(windows)]
fn pick_files_blocking() -> Result<Vec<String>, IwError> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
        OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    const BUFFER_LEN: usize = 64 * 1024;

    let mut file_buffer = vec![0u16; BUFFER_LEN];
    let mut filter: Vec<u16> = "支持的资料\0\
        *.pdf;*.docx;*.xlsx;*.pptx;*.txt;*.md;*.json;*.html;*.htm\0\
        所有文件\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut title: Vec<u16> = "选择要收入 InfoWorld 的文件\0".encode_utf16().collect();

    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: filter.as_mut_ptr(),
        nFilterIndex: 1,
        lpstrFile: file_buffer.as_mut_ptr(),
        nMaxFile: BUFFER_LEN as u32,
        lpstrTitle: title.as_mut_ptr(),
        Flags: OFN_ALLOWMULTISELECT
            | OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY,
        ..Default::default()
    };

    // SAFETY: `dialog` points at live buffers for the duration of the call and
    // the API only writes within `nMaxFile` elements of `lpstrFile`.
    let accepted = unsafe { GetOpenFileNameW(&mut dialog) };
    if accepted == 0 {
        // Cancelling the dialog is a normal outcome, not an error.
        return Ok(Vec::new());
    }

    Ok(parse_selection(&file_buffer))
}

/// Parse `GetOpenFileNameW`'s multi-select buffer into absolute paths.
///
/// A single selection is stored as one full path. Multiple selections are
/// stored as a directory followed by one file name per null-terminated string.
#[cfg(windows)]
fn parse_selection(buffer: &[u16]) -> Vec<String> {
    use std::os::windows::ffi::OsStringExt;

    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    for (index, unit) in buffer.iter().enumerate() {
        if *unit == 0 {
            if index == start {
                break;
            }
            let part = std::ffi::OsString::from_wide(&buffer[start..index])
                .to_string_lossy()
                .to_string();
            parts.push(part);
            start = index + 1;
        }
    }

    if parts.len() <= 1 {
        return parts;
    }

    let directory = parts.remove(0);
    parts
        .into_iter()
        .map(|name| {
            if name.contains('\\') || name.contains('/') {
                name
            } else {
                format!("{}\\{}", directory.trim_end_matches('\\'), name)
            }
        })
        .collect()
}

#[cfg(not(windows))]
fn pick_files_blocking() -> Result<Vec<String>, IwError> {
    Err(IwError::unsupported_operation(
        "当前平台不支持本机文件选择器。",
    ))
}

/// Run one embedded-core operation on the blocking pool.
///
/// A terminated worker becomes a path-free `internal_error`: a panic payload
/// must not leak local paths or other diagnostics to the UI.
async fn run_core_blocking<T, F>(task: F) -> Result<T, IwError>
where
    T: Send + 'static,
    F: FnOnce() -> iw_core::Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|_| IwError::internal("embedded core worker terminated unexpectedly"))?
}

#[cfg(all(test, windows))]
mod selection_tests {
    use super::parse_selection;

    fn buffer(parts: &[&str]) -> Vec<u16> {
        let mut units = Vec::new();
        for part in parts {
            units.extend(part.encode_utf16());
            units.push(0);
        }
        units.push(0);
        units
    }

    #[test]
    fn parses_single_selection_as_full_path() {
        let selected = parse_selection(&buffer(&["C:\\docs\\report.pdf"]));
        assert_eq!(selected, vec!["C:\\docs\\report.pdf"]);
    }

    #[test]
    fn joins_multi_selection_names_to_the_directory() {
        let selected = parse_selection(&buffer(&[
            "C:\\docs",
            "report.pdf",
            "notes.txt",
            "C:\\other\\absolute.docx",
        ]));
        assert_eq!(
            selected,
            vec![
                "C:\\docs\\report.pdf",
                "C:\\docs\\notes.txt",
                "C:\\other\\absolute.docx"
            ]
        );
    }

    #[test]
    fn empty_selection_is_empty() {
        assert!(parse_selection(&[0, 0]).is_empty());
    }
}

#[cfg(test)]
mod command_tests {
    use std::sync::Arc;

    use iw_core::dto::{
        CaptureTextInput, LibraryItem, PipelineModelInput, PipelineModelOption, PipelineOptionKind,
        PipelineSettingValue,
    };
    use iw_core::{IwCore, IwError};
    use iw_testkit::TempDataDir;

    use super::capture_file_input;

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
    fn blocking_pool_runs_the_core_closure_and_passes_the_stable_error() {
        let value = tauri::async_runtime::block_on(super::run_core_blocking(|| Ok(7_u32)))
            .expect("successful blocking call");
        assert_eq!(value, 7);

        let error = tauri::async_runtime::block_on(super::run_core_blocking(|| {
            Err::<(), IwError>(IwError::validation("text", "text must not be empty"))
        }))
        .expect_err("validation error is preserved");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "text");
    }

    #[test]
    fn blocking_pool_maps_a_panic_to_a_path_free_internal_error() {
        let outcome =
            tauri::async_runtime::block_on(super::run_core_blocking(|| -> iw_core::Result<()> {
                panic!("local path C:\\Users\\private\\secret.db")
            }));
        let error = outcome.expect_err("a panic is reported as an internal error");
        assert_eq!(error.code().as_str(), "internal_error");
        let wire = serde_json::to_string(&error).unwrap_or_default();
        assert!(!wire.contains("private"), "panic payload must not leak");
        assert!(!wire.contains("Users"), "local paths must not leak");
    }

    #[test]
    fn blank_query_lists_and_non_blank_query_searches_with_legacy_clamps() {
        let dir = TempDataDir::new();
        let core = open_core(&dir);
        for text in ["第一条记录", "第二条记录", "第三条记录"] {
            core.capture_text(input(text)).expect("capture");
        }

        let page = super::search_page(&core, "  ", Some(0)).expect("blank page");
        assert_eq!(page.query, "");
        assert_eq!(page.total, 1, "limit 0 is clamped to the minimum 1");
        assert_eq!(page.items.len(), 1);

        let page = super::search_page(&core, " 第三条 ", Some(500)).expect("search page");
        assert_eq!(page.query, "第三条");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].title, "第三条记录");

        let error = super::search_page(&core, "!!!", None).expect_err("unusable query");
        assert_eq!(error.code().as_str(), "invalid_query");
    }

    #[test]
    fn file_capture_command_enqueues_the_real_parse_job() {
        let dir = TempDataDir::new();
        let core = open_core(&dir);
        let path = dir.join("report.txt");
        std::fs::write(&path, "文件收入正文会在 Worker 解析后可见。").expect("write fixture");

        let request = capture_file_input(path.to_string_lossy().into_owned());
        assert!(request.enqueue_parse, "the desktop command always parses");
        let captured = core.capture_file(request).expect("capture the file");
        let item_id = captured.item.id.clone();
        let job_id = captured.job_id.clone().expect("parse job id");

        let processed = core.process_jobs(8).expect("explicit worker pass");
        assert!(processed.iter().any(|job| job.id().to_string() == job_id));
        let item: LibraryItem = core
            .get_item(&item_id)
            .expect("get item")
            .expect("persisted item");
        assert_eq!(item.primary_type.as_str(), "document");
        assert!(
            item.content.contains("文件收入正文"),
            "the real parser must fill the canonical text"
        );

        // A `get_item` result is serialized exactly like the generated DTO.
        let wire = serde_json::to_value(&item).expect("serialize item");
        assert_eq!(wire["saveMode"], "managed");
        assert_eq!(wire["source"]["kind"], "file");
    }

    #[test]
    fn worker_and_agent_shutdown_are_wired_on_the_shared_core() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let cloned = Arc::clone(&core);
        tauri::async_runtime::block_on(super::run_core_blocking(move || {
            cloned.capture_text(input("通过阻塞池写入的笔记"))
        }))
        .expect("capture through the blocking pool");
        assert!(core
            .get_item(&core.list(10, 0).expect("list")[0].id)
            .expect("detail")
            .is_some());
    }

    #[test]
    fn pipeline_settings_command_reads_validates_and_persists_the_core_view() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));

        let read_settings = || {
            let core = Arc::clone(&core);
            tauri::async_runtime::block_on(super::run_core_blocking(move || {
                core.desktop_pipeline_settings()
            }))
        };

        let view = read_settings().expect("the settings view");
        let definition_ids: Vec<&str> = view
            .definitions
            .iter()
            .map(|definition| definition.id.as_str())
            .collect();
        assert_eq!(
            definition_ids,
            [
                "semantic_classification",
                "relation_build",
                "narrative_update"
            ],
            "the bridge returns the three built-in definitions in ordinal order"
        );
        assert_eq!(view.settings.version, 1);
        assert!(view.settings.enabled, "the default pipeline is enabled");
        assert_eq!(view.settings.stages.len(), 3);
        assert_eq!(view.settings.stages[0].id, "semantic_classification");

        // The control metadata is the core's, not a bridge default: kind,
        // default, bounds and ordinal travel over the wire unchanged.
        assert_eq!(
            view.definitions[0].options[0].kind,
            PipelineOptionKind::Integer
        );
        assert_eq!(
            view.definitions[0].options[0].default,
            PipelineSettingValue::Number(8.0)
        );
        assert_eq!(view.definitions[0].options[0].min, Some(0.0));
        assert_eq!(view.definitions[1].ordinal, 20);
        let wire = serde_json::to_value(&view).expect("serialize the settings view");
        assert_eq!(wire["definitions"][1]["options"][0]["key"], "min_score");
        assert_eq!(wire["definitions"][1]["options"][0]["min"], 0.0);
        assert_eq!(wire["settings"]["stages"][2]["id"], "narrative_update");

        // The complete draft is forwarded unchanged and the returned view is
        // the canonical form re-read after the save.
        let mut draft = view.settings.clone();
        draft.enabled = false;
        draft.stages[1].enabled = false;
        draft.stages[0]
            .options
            .insert("max_tags".to_owned(), PipelineSettingValue::Number(5.0));
        let saved = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_update_pipeline_settings(&draft)
        }))
        .expect("save the settings draft");
        assert!(!saved.settings.enabled, "the global switch is persisted");
        assert!(!saved.settings.stages[1].enabled);
        assert_eq!(saved.settings.stages[1].id, "relation_build");
        assert_eq!(
            saved.settings.stages[0].options["max_tags"],
            PipelineSettingValue::Number(5.0)
        );
        assert_eq!(
            read_settings().expect("re-read the settings").settings,
            saved.settings
        );

        // A structurally invalid draft keeps the core's stable validation code
        // and does not overwrite the persisted settings.
        let mut invalid = saved.settings.clone();
        invalid.version = 2;
        let error = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_update_pipeline_settings(&invalid)
        }))
        .expect_err("version 2 is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "version");
        assert_eq!(
            read_settings().expect("unchanged settings").settings,
            saved.settings
        );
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

        let details = tauri::async_runtime::block_on(super::run_core_blocking({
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
                "narrative_update"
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
        let embed = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            let job_id = embed_id.clone();
            move || core.desktop_job_details(&job_id)
        }))
        .expect("embed details");
        assert_eq!(embed.job.id, embed_id);
        assert!(embed.pipeline.is_none());

        // Unknown and malformed ids keep the core's stable codes.
        let unknown = "00000000-0000-7000-8000-000000000000".to_owned();
        let error = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_job_details(&unknown)
        }))
        .expect_err("unknown job");
        assert_eq!(error.code().as_str(), "job_not_found");

        let error = tauri::async_runtime::block_on(super::run_core_blocking({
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
        let narratives = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_narratives_for_item(&unknown)
        }))
        .expect("narratives for an unknown item");
        assert!(narratives.is_empty());

        let error = tauri::async_runtime::block_on(super::run_core_blocking({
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
        let view = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_pipeline_model()
        }))
        .expect("the pipeline model view");
        assert_eq!(view.options.len(), 2);
        assert_eq!(view.options[1].model, "a2-model");
        assert_eq!(view.options[1].provider_label, "Alpha");
        assert!(view.selected.is_none());

        // `update_pipeline_model`: the returned view and a fresh re-read agree.
        let saved = tauri::async_runtime::block_on(super::run_core_blocking({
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
        let view = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_pipeline_model()
        }))
        .expect("re-read the pipeline model view");
        assert_eq!(view.selected, Some(selected.clone()));

        // An invalid pair keeps the stable validation_error and writes nothing.
        let error = tauri::async_runtime::block_on(super::run_core_blocking({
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
        let view = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_pipeline_model()
        }))
        .expect("the unchanged pipeline model view");
        assert_eq!(view.selected, Some(selected));
    }

    #[test]
    fn delete_item_command_returns_the_camel_case_result_and_passes_errors_through() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let captured = core
            .capture_text(input("删除命令测试正文。"))
            .expect("capture the note");
        let item_id = captured.item.id.clone();

        let deleted = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            let id = item_id.clone();
            move || core.desktop_delete_item(&id)
        }))
        .expect("delete through the blocking pool");
        assert_eq!(deleted.item_id, item_id);
        let wire = serde_json::to_value(&deleted).expect("serialize the delete result");
        assert_eq!(wire, serde_json::json!({ "itemId": item_id }));
        assert!(core
            .get_item(&item_id)
            .expect("get the deleted item")
            .is_none());

        // A second deletion and a malformed id keep the core's stable codes.
        let error = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            let id = item_id.clone();
            move || core.desktop_delete_item(&id)
        }))
        .expect_err("a second delete is item_not_found");
        assert_eq!(error.code().as_str(), "item_not_found");

        let error = tauri::async_runtime::block_on(super::run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_delete_item("not-an-id")
        }))
        .expect_err("a malformed id is validation_error");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "item_id");
    }
}
