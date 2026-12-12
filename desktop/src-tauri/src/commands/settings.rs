//! Settings commands: storage directory, parsing options and parser status.

use std::sync::Arc;

use inflow_core::dto::{ParsingSettings, ParsingStatus, StorageSettings};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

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
