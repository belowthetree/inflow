//! Memory commands: settings, one-time confirmations, behaviour-history clear,
//! entry browsing and feedback.
//!
//! Every command is exactly one blocking `IwCore` facade call and returns the
//! generated `inflow-core` DTO. The two token-bearing inputs never echo their token:
//! the one-time token is only returned to the caller by
//! `memory_request_confirmation`, is bound to the operation it authorises, and
//! is never written to a log, an error detail or an audit row here.

use std::sync::Arc;

use inflow_core::dto::{
    MemoryClearBehaviorHistoryInput, MemoryClearBehaviorHistoryResult, MemoryConfirmationInput,
    MemoryConfirmationResult, MemoryEntryDetail, MemoryEntryPage, MemoryEntrySummary,
    MemoryFeedbackInput, MemorySettingsInput, MemorySettingsView,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

/// The non-sensitive memory settings plus the `defaults` marker.
///
/// Only the five fields the settings page edits are returned; the settings hash
/// and the permission epoch stay in the core.
#[tauri::command]
pub async fn get_memory_settings(
    core: State<'_, Arc<IwCore>>,
) -> Result<MemorySettingsView, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_memory_settings()).await
}

/// Merge a partial memory settings update and return the saved view.
///
/// Absent fields keep their stored value; a request with no field at all is
/// `validation_error(field=settings)` and writes nothing.
#[tauri::command]
pub async fn update_memory_settings(
    input: MemorySettingsInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<MemorySettingsView, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_memory_settings(&input)).await
}

/// Issue one target-bound one-time confirmation token for a high-risk memory
/// operation (`local` audience only).
///
/// The token is returned once and is the proof of intent for the matching
/// two-step operation; an unknown operation is `validation_error(field=operation)`.
#[tauri::command]
pub async fn memory_request_confirmation(
    input: MemoryConfirmationInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<MemoryConfirmationResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_memory_request_confirmation(&input)).await
}

/// Delete the retained behaviour history after consuming a one-time token.
///
/// One memory transaction: every event and every derived demand is removed,
/// user-authored entries are kept and no suppression is written. A consumed,
/// expired or unknown token is `memory_confirmation_required` and changes
/// nothing.
#[tauri::command]
pub async fn memory_clear_behavior_history(
    input: MemoryClearBehaviorHistoryInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<MemoryClearBehaviorHistoryResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_memory_clear_behavior_history(&input)).await
}

/// One page of memory entries for the local audience.
///
/// `limit` defaults to 20 and must be 1–100 (`validation_error(field=limit)`
/// otherwise); `cursor` is the opaque cursor a previous page returned. The list
/// never exposes entry bodies, subject filters or hashes.
#[tauri::command]
pub async fn memory_find(
    limit: Option<u32>,
    cursor: Option<String>,
    core: State<'_, Arc<IwCore>>,
) -> Result<MemoryEntryPage, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_memory_find(limit, cursor.as_deref())).await
}

/// Read the entry behind one revision-bound `iwmem1.` reference.
///
/// The detail carries the entry summary, one content page starting at `offset`
/// (default 0) and whether the reference still points at the current revision;
/// `nextOffset` is `null` once the body ended.
#[tauri::command]
pub async fn memory_read(
    reference: String,
    offset: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<MemoryEntryDetail, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_memory_read(&reference, offset)).await
}

/// Apply one trusted `confirm` / `reject` / `pin` / `unpin` action.
///
/// `expectedRevision` must be the revision the caller read; a stale value is
/// `memory_revision_conflict` and an unknown entry is `memory_not_found`.
#[tauri::command]
pub async fn memory_feedback(
    input: MemoryFeedbackInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<MemoryEntrySummary, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_memory_feedback(&input)).await
}
