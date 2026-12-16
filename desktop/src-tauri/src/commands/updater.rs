//! Desktop shell auto-updater commands: GitHub update check, download, install, and settings.
//!
//! Pure desktop-shell capability: never touches the embedded `IwCore` database or library items.

use inflow_core::IwError;
use tauri::{AppHandle, Manager, State};

use crate::updater::{UpdateManager, UpdateSettingsInput, UpdateSettingsView, UpdateStatusView};

/// Read persisted auto-updater preferences (`channel`, `autoCheck`, `skippedVersion`, `mirrorPrefix`).
#[tauri::command]
pub fn get_update_settings(
    manager: State<'_, UpdateManager>,
) -> Result<UpdateSettingsView, IwError> {
    Ok(manager.settings_view())
}

/// Update and persist auto-updater preferences atomically in `<app_config_dir>/updater.json`.
#[tauri::command]
pub fn update_update_settings(
    input: UpdateSettingsInput,
    manager: State<'_, UpdateManager>,
) -> Result<UpdateSettingsView, IwError> {
    manager.update_settings(input)
}

/// Read the current updater runtime status snapshot and download byte progress.
#[tauri::command]
pub fn get_update_status(manager: State<'_, UpdateManager>) -> Result<UpdateStatusView, IwError> {
    Ok(manager.status_view())
}

/// Check GitHub (`stable` or `prerelease` channel) for a newer signed release.
#[tauri::command]
pub async fn check_for_updates(
    force: Option<bool>,
    app: AppHandle,
) -> Result<UpdateStatusView, IwError> {
    let force_flag = force.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || {
        let manager = app.state::<UpdateManager>();
        manager.check_for_updates(force_flag)
    })
    .await
    .map_err(|_| {
        IwError::internal("检查更新任务异常终止。").with_detail("reason", "update_check_aborted")
    })?
}

/// Begin downloading and verifying the available release payload for the current install kind.
#[tauri::command]
pub fn download_update(manager: State<'_, UpdateManager>) -> Result<UpdateStatusView, IwError> {
    manager.start_download()
}

/// Cancel an in-flight update download cleanly.
#[tauri::command]
pub fn cancel_update_download(
    manager: State<'_, UpdateManager>,
) -> Result<UpdateStatusView, IwError> {
    manager.cancel_download()
}

/// Launch the detached apply helper and trigger a graceful app exit to release `jobs.worker`.
#[tauri::command]
pub fn install_update_and_restart(
    app: AppHandle,
    manager: State<'_, UpdateManager>,
) -> Result<(), IwError> {
    manager.install_and_restart(&app)
}

/// Open the verified GitHub Release page for the update in the system default browser.
#[tauri::command]
pub fn open_update_release_page(
    url: String,
    manager: State<'_, UpdateManager>,
) -> Result<(), IwError> {
    manager.open_release_page(&url)
}
