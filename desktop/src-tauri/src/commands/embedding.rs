//! Built-in embedding model and vector-index settings commands.

use std::sync::Arc;

use inflow_core::dto::{
    EmbeddingDownloadCancelResult, EmbeddingDownloadProgress, EmbeddingModelsStatus, EmbeddingPage,
    EmbeddingRebuildProgress, EmbeddingSettingsInput, EmbeddingVectorStatus,
};
use inflow_core::{IwCore, IwError};
use serde_json::Value;
use tauri::State;

use crate::support::run_core_blocking;

/// The embedding settings section: settings, catalog/install state and vector
/// status in one read.
#[tauri::command]
pub async fn get_embedding_page(core: State<'_, Arc<IwCore>>) -> Result<EmbeddingPage, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.embedding_page()).await
}

/// Persist one partial `embedding` settings update (no rebuild).
#[tauri::command]
pub async fn save_embedding_settings(
    input: EmbeddingSettingsInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingPage, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.save_embedding_settings(&input)).await
}

/// Download one catalog model; the caller polls the progress command.
#[tauri::command]
pub async fn download_embedding_model(
    model_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingModelsStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.download_embedding_model(&model_id)).await
}

/// Ask the in-flight embedding download to stop.
#[tauri::command]
pub async fn cancel_embedding_model_download(
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingDownloadCancelResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || Ok(core.cancel_embedding_model_download())).await
}

/// Progress of the in-flight embedding download.
#[tauri::command]
pub async fn embedding_model_download_progress(
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingDownloadProgress, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || Ok(core.embedding_model_download_progress())).await
}

/// Delete one installed model directory (the active model is refused).
#[tauri::command]
pub async fn delete_embedding_model(
    model_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingModelsStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.delete_embedding_model(&model_id)).await
}

/// Recompute the SHA-256 of every installed file.
#[tauri::command]
pub async fn verify_embedding_model(
    model_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<bool, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.verify_embedding_model(&model_id)).await
}

/// Typed vector-index status for the settings page.
#[tauri::command]
pub async fn get_vector_status(
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingVectorStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || typed_vector_status(&core.vector_index_status()?)).await
}

/// Rebuild every active chunk into a new embedding generation.
#[tauri::command]
pub async fn rebuild_vector_index(
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingVectorStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || typed_vector_status(&core.rebuild_vector_index()?)).await
}

/// Chunk-level progress of the in-flight vector rebuild.
#[tauri::command]
pub async fn get_vector_rebuild_progress(
    core: State<'_, Arc<IwCore>>,
) -> Result<EmbeddingRebuildProgress, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || Ok(core.vector_rebuild_progress())).await
}

fn typed_vector_status(value: &Value) -> Result<EmbeddingVectorStatus, IwError> {
    serde_json::from_value(value.clone())
        .map_err(|_| IwError::internal("the vector status payload has an unexpected shape"))
}
