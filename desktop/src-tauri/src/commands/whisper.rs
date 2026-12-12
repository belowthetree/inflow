//! Whisper model commands: status, download/import, cancel and progress.

use std::sync::Arc;

use inflow_core::dto::{WhisperDownloadCancelResult, WhisperDownloadProgress, WhisperModelStatus};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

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
