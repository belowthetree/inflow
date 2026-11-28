//! Tauri command layer.
//!
//! M1.5 wires `capture_text`, `search_items` and `get_item` directly to the
//! embedded `iw_core::IwCore`, each on the blocking pool so the UI thread is
//! not blocked.  Their DTOs and the stable `iw_core::IwError` are defined by
//! `iw-core`; there is no second mapping layer.
//!
//! The remaining data commands are not ported yet.  They all funnel through
//! [`run_blocking`], which rejects the call with `unsupported_operation`
//! before the legacy `CoreManager` closure can run, so no data command can ever
//! start or connect the Python sidecar.  `pick_files` and `open_main_window`
//! are pure window capabilities and keep their previous behaviour.

use std::sync::Arc;

use iw_core::dto::SearchItemsResult;
use iw_core::{IwCore, IwError};
use tauri::State;

use crate::core::error::{CoreError, CoreResult};
use crate::core::{api, dto, CoreManager};

#[tauri::command]
pub async fn capture_text(
    input: iw_core::dto::CaptureTextInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<iw_core::dto::CaptureTextResult, iw_core::IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.capture_text(input)).await
}

#[tauri::command]
pub async fn capture_file(
    path: String,
    manager: State<'_, CoreManager>,
) -> Result<dto::CaptureFileResult, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::capture_file(connection, &path))).await
}

#[tauri::command]
pub async fn search_items(
    query: String,
    limit: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<iw_core::dto::SearchItemsResult, iw_core::IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || search_page(&core, &query, limit)).await
}

/// Build one page from the embedded core, preserving the legacy query shape.
///
/// A blank query lists the newest items (limit clamped to 1–200); a non-blank
/// query is trimmed and searched (limit clamped to 1–100).  `total` is the
/// number of items on this page and `query` is the trimmed text, exactly what
/// the old bridge returned.
fn search_page(
    core: &IwCore,
    query: &str,
    limit: Option<u32>,
) -> iw_core::Result<SearchItemsResult> {
    let query = query.trim();
    let items = if query.is_empty() {
        core.list(limit.unwrap_or(50).clamp(1, 200), 0)?
    } else {
        core.search(query, limit.unwrap_or(50).clamp(1, 100))?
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
) -> Result<Option<iw_core::dto::LibraryItem>, iw_core::IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.get_item(&id)).await
}

#[tauri::command]
pub async fn list_jobs(
    status: Option<String>,
    limit: Option<u32>,
    manager: State<'_, CoreManager>,
) -> Result<Vec<dto::BackgroundJob>, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::list_jobs(connection, status.as_deref(), limit))
    })
    .await
}

#[tauri::command]
pub async fn job_counts(manager: State<'_, CoreManager>) -> Result<dto::JobCounts, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(api::job_counts)).await
}

#[tauri::command]
pub async fn cancel_job(
    job_id: String,
    manager: State<'_, CoreManager>,
) -> Result<dto::BackgroundJob, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::cancel_job(connection, &job_id))).await
}

#[tauri::command]
pub async fn retry_job(
    job_id: String,
    manager: State<'_, CoreManager>,
) -> Result<dto::BackgroundJob, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::retry_job(connection, &job_id))).await
}

#[tauri::command]
pub async fn agent_ask(
    input: dto::AgentAskInput,
    manager: State<'_, CoreManager>,
) -> Result<dto::AgentAskResult, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| {
            api::agent_ask(connection, &input.question, input.session_id.as_deref())
        })
    })
    .await
}

/// 启动一次流式 Agent 运行，立即返回 `runId` 供前端轮询。
#[tauri::command]
pub async fn agent_start(
    input: dto::AgentStartInput,
    manager: State<'_, CoreManager>,
) -> Result<dto::AgentRunStarted, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::agent_start(connection, &input))).await
}

/// 读取 `runId` 在 `cursor` 之后的增量事件与最终结果。
#[tauri::command]
pub async fn agent_events(
    run_id: String,
    cursor: u64,
    manager: State<'_, CoreManager>,
) -> Result<dto::AgentRunPage, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::agent_events(connection, &run_id, cursor))
    })
    .await
}

/// 取消一次流式运行；已结束时核心返回 `cancelled: false`。
#[tauri::command]
pub async fn agent_cancel(
    run_id: String,
    manager: State<'_, CoreManager>,
) -> Result<dto::AgentCancelResult, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::agent_cancel(connection, &run_id)))
        .await
}

/// 列出最近的历史 Agent 会话（按更新时间倒序）；`limit` 默认 30，`offset` 默认 0。
#[tauri::command]
pub async fn list_agent_sessions(
    limit: Option<u32>,
    offset: Option<u32>,
    manager: State<'_, CoreManager>,
) -> Result<dto::AgentSessionList, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::list_agent_sessions(connection, limit, offset))
    })
    .await
}

/// 读取一个历史 Agent 会话及其全部消息（M1.5 未移植，统一返回
/// `unsupported_operation`，不连接核心）。
#[tauri::command]
pub async fn get_agent_session(
    session_id: String,
    manager: State<'_, CoreManager>,
) -> Result<dto::AgentSessionDetail, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::get_agent_session(connection, &session_id))
    })
    .await
}

#[tauri::command]
pub async fn get_model_settings(
    manager: State<'_, CoreManager>,
) -> Result<dto::ModelSettings, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(api::get_model_settings)).await
}

#[tauri::command]
pub async fn save_model_providers(
    settings: dto::ModelProvidersPatch,
    manager: State<'_, CoreManager>,
) -> Result<dto::ModelSettings, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::save_model_providers(connection, &settings))
    })
    .await
}

/// 写入或清除单个提供商的 API Key。
///
/// `settings` 只写不读：命令不派生 `Debug` 输出，也不把密钥转发给任何读取路径。
#[tauri::command]
pub async fn update_model_provider_key(
    settings: dto::ModelProviderKeyInput,
    manager: State<'_, CoreManager>,
) -> Result<dto::ModelSettings, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::update_model_provider_key(connection, &settings))
    })
    .await
}

#[tauri::command]
pub async fn list_models(
    input: dto::ModelListInput,
    manager: State<'_, CoreManager>,
) -> Result<dto::ModelList, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::list_models(connection, &input))).await
}

#[tauri::command]
pub async fn test_model(
    input: dto::ModelProbeInput,
    manager: State<'_, CoreManager>,
) -> Result<dto::ModelProbe, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::test_model(connection, &input))).await
}

#[tauri::command]
pub async fn get_storage_settings(
    manager: State<'_, CoreManager>,
) -> Result<dto::StorageSettings, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(api::get_storage_settings)).await
}

#[tauri::command]
pub async fn update_storage_settings(
    data_dir: String,
    manager: State<'_, CoreManager>,
) -> Result<dto::StorageSettings, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::update_storage_settings(connection, &data_dir))
    })
    .await
}

#[tauri::command]
pub async fn get_parsing_settings(
    manager: State<'_, CoreManager>,
) -> Result<dto::ParsingSettings, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(api::get_parsing_settings)).await
}

#[tauri::command]
pub async fn update_parsing_settings(
    settings: dto::ParsingSettings,
    manager: State<'_, CoreManager>,
) -> Result<dto::ParsingSettings, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::update_parsing_settings(connection, &settings))
    })
    .await
}

#[tauri::command]
pub async fn parsing_status(
    manager: State<'_, CoreManager>,
) -> Result<dto::ParsingStatus, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(api::parsing_status)).await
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
pub async fn pick_files() -> Result<Vec<String>, CoreError> {
    tauri::async_runtime::spawn_blocking(pick_files_blocking)
        .await
        .map_err(|_| CoreError::failure("文件选择器异常终止。"))?
}

#[cfg(windows)]
fn pick_files_blocking() -> Result<Vec<String>, CoreError> {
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
fn pick_files_blocking() -> Result<Vec<String>, CoreError> {
    Err(CoreError::failure("当前平台不支持本机文件选择器。"))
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

/// Reject a pre-M1.5 data command without touching the Python core.
///
/// All unported data commands call this helper, so this single guard decides
/// their outcome.  The closure is accepted (and then dropped) to keep the old
/// command bodies unchanged, but it is deliberately never invoked: the legacy
/// `CoreManager` connection and sidecar startup stay unreachable from every
/// data command.  Each capability returns in M2–M7 as it is ported to
/// `iw-core`.
async fn run_blocking<T, F>(_task: F) -> Result<T, CoreError>
where
    T: Send + 'static,
    F: FnOnce() -> CoreResult<T> + Send + 'static,
{
    Err(CoreError::new(
        "unsupported_operation",
        "M1.5 尚未移植该数据能力：桌面目前只支持嵌入式核心的文本收入、列表/搜索与条目详情。",
    ))
}

#[cfg(all(test, windows))]
mod tests {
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
mod guard_tests {
    use super::run_blocking;
    use std::future::Future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};

    struct NoopWaker;

    impl Wake for NoopWaker {
        fn wake(self: Arc<Self>) {}
    }

    #[test]
    fn legacy_run_blocking_rejects_before_the_closure_runs() {
        let executed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&executed);
        let mut future = Box::pin(run_blocking(move || {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }));
        let waker = Waker::from(Arc::new(NoopWaker));
        let mut context = Context::from_waker(&waker);

        match future.as_mut().poll(&mut context) {
            Poll::Ready(Err(error)) => {
                assert_eq!(error.code, "unsupported_operation");
                assert!(error.message.contains("M1.5"));
                assert!(error.details.is_none());
            }
            Poll::Ready(Ok(())) => panic!("legacy data commands must not succeed in M1.5"),
            Poll::Pending => panic!("the guard must reject without scheduling a worker"),
        }
        assert!(!executed.load(Ordering::SeqCst));
    }
}
