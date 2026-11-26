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

async fn run_blocking<T, F>(task: F) -> Result<T, CoreError>
where
    T: Send + 'static,
    F: FnOnce() -> CoreResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|_| CoreError::core_error("桌面后台任务异常终止。"))?
}
