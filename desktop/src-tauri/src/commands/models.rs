//! Model provider commands: settings, API keys, model listing and a probe.

use std::sync::Arc;

use inflow_core::dto::{
    ModelList, ModelListInput, ModelProbe, ModelProbeInput, ModelProviderKeyInput,
    ModelProvidersPatch, ModelSettings,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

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
