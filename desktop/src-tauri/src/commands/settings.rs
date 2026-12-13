//! Settings commands: storage directory, parsing options, parser status, and DeepSeek Web Tools.

use std::sync::Arc;

use inflow_core::dto::{
    ParsingSettings, ParsingStatus, StorageSettings, TestWebToolsInput, TestWebToolsResult,
    UpdateWebToolsSettingsInput, WebToolsSettings,
};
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

#[tauri::command]
pub async fn get_web_tools_settings(
    core: State<'_, Arc<IwCore>>,
) -> Result<WebToolsSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_web_tools_settings()).await
}

#[tauri::command]
pub async fn update_web_tools_settings(
    input: UpdateWebToolsSettingsInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<WebToolsSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_web_tools_settings(&input)).await
}

#[tauri::command]
pub async fn test_web_tools(
    input: TestWebToolsInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<TestWebToolsResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_test_web_tools(&input)).await
}
