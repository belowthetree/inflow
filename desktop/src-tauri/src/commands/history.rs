//! Search-First left-drawer search history commands (`list_search_history`,
//! `record_search_history`, `pin_search_history`, `delete_search_history`,
//! `clear_search_history`).

use std::sync::Arc;

use inflow_core::dto::{
    ClearSearchHistoryInput, ClearSearchHistoryResult, DeleteSearchHistoryResult,
    PinSearchHistoryInput, RecordSearchHistoryInput, SearchHistoryEntry, SearchHistoryPage,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

#[tauri::command]
pub async fn list_search_history(
    query: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<SearchHistoryPage, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_list_search_history(query.as_deref(), limit, offset))
        .await
}

#[tauri::command]
pub async fn record_search_history(
    input: RecordSearchHistoryInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<SearchHistoryEntry, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_record_search_history(&input)).await
}

#[tauri::command]
pub async fn pin_search_history(
    input: PinSearchHistoryInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<SearchHistoryEntry, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_pin_search_history(&input)).await
}

#[tauri::command]
pub async fn delete_search_history(
    id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<DeleteSearchHistoryResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_delete_search_history(&id)).await
}

#[tauri::command]
pub async fn clear_search_history(
    input: Option<ClearSearchHistoryInput>,
    core: State<'_, Arc<IwCore>>,
) -> Result<ClearSearchHistoryResult, IwError> {
    let core = Arc::clone(core.inner());
    let input = input.unwrap_or_default();
    run_core_blocking(move || core.desktop_clear_search_history(&input)).await
}
