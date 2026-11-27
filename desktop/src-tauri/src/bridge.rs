//! Tauri command layer.
//!
//! Data commands forward to the local core over the Windows named pipe and map
//! the core's snake_case payloads to the camelCase desktop DTOs.  They never
//! write SQLite, read arbitrary files, or execute shell strings.  The commands
//! are async and run the blocking pipe request on a worker thread so the main
//! UI thread is not blocked.

use crate::core::error::{CoreError, CoreResult};
use crate::core::{api, dto, CoreManager};
use serde::Deserialize;
use tauri::State;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTextInput {
    pub text: String,
    pub title: Option<String>,
    pub security_level: Option<String>,
}

#[tauri::command]
pub async fn capture_text(
    input: CaptureTextInput,
    manager: State<'_, CoreManager>,
) -> Result<dto::CaptureTextResult, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| {
            api::capture_text(
                connection,
                &input.text,
                input.title.as_deref(),
                input.security_level.as_deref(),
            )
        })
    })
    .await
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
    manager: State<'_, CoreManager>,
) -> Result<dto::SearchItemsResult, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || {
        manager.with_core(|connection| api::search_items(connection, &query, limit))
    })
    .await
}

#[tauri::command]
pub async fn get_item(
    id: String,
    manager: State<'_, CoreManager>,
) -> Result<Option<dto::LibraryItem>, CoreError> {
    let manager = manager.inner().clone();
    run_blocking(move || manager.with_core(|connection| api::get_item(connection, &id))).await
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

/// 读取一个历史 Agent 会话及其全部消息；空白会话 ID 由本地拒绝，不连接核心。
#[tauri::command]
pub async fn get_agent_session(
    session_id: String,
    manager: State<'_, CoreManager>,
) -> Result<dto::AgentSessionDetail, CoreError> {
    let session_id = session_id.trim().to_string();
    if session_id.is_empty() {
        return Err(CoreError::invalid_input("会话 ID 不能为空。"));
    }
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
        .map_err(|_| CoreError::core_error("文件选择器异常终止。"))?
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
    Err(CoreError::core_error("当前平台不支持本机文件选择器。"))
}

async fn run_blocking<T, F>(task: F) -> Result<T, CoreError>
where
    T: Send + 'static,
    F: FnOnce() -> CoreResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|_| CoreError::core_error("桌面后台任务异常终止。"))?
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
