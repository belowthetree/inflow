//! External file & folder watch commands: settings, live power/handle telemetry,
//! per-item watch mode override, and explicit immediate reconciliation.

use std::sync::Arc;

use inflow_core::dto::{
    LibraryItem, SetItemWatchModeInput, WatchReconcileResult, WatchRuntimeStatus, WatchSettings,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

#[tauri::command]
pub async fn get_watch_settings(core: State<'_, Arc<IwCore>>) -> Result<WatchSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.watch_settings()).await
}

#[tauri::command]
pub async fn update_watch_settings(
    settings: WatchSettings,
    core: State<'_, Arc<IwCore>>,
) -> Result<WatchSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.update_watch_settings(&settings)).await
}

#[tauri::command]
pub async fn get_watch_status(core: State<'_, Arc<IwCore>>) -> Result<WatchRuntimeStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.watch_status()).await
}

#[tauri::command]
pub async fn set_item_watch_mode(
    input: SetItemWatchModeInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<LibraryItem, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.set_item_watch_mode(&input)).await
}

#[tauri::command]
pub async fn reconcile_watched_now(
    core: State<'_, Arc<IwCore>>,
) -> Result<WatchReconcileResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.reconcile_watched_now()).await
}
