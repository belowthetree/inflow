//! External RSS/Atom/JSON Feed and OPML subscription commands:
//! scheduler settings, live power telemetry, feed discovery, probing,
//! CRUD, manual sync, run history, and OPML import/export.

use std::sync::Arc;

use inflow_core::dto::{
    CreateSubscriptionInput, DeleteSubscriptionInput, DeleteSubscriptionResult, DiscoverFeedsInput,
    DiscoveredFeedDto, ExportOpmlResult, ImportOpmlInput, ImportOpmlResult,
    ListSubscriptionRunsInput, SubscriptionDto, SubscriptionRunDto, SubscriptionRuntimeStatus,
    SubscriptionSettings, SubscriptionSyncResult, SyncAllSubscriptionsResult,
    TestSubscriptionInput, TestSubscriptionResult, UpdateSubscriptionInput,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

#[tauri::command]
pub async fn get_subscription_settings(
    core: State<'_, Arc<IwCore>>,
) -> Result<SubscriptionSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.get_subscription_settings()).await
}

#[tauri::command]
pub async fn update_subscription_settings(
    settings: SubscriptionSettings,
    core: State<'_, Arc<IwCore>>,
) -> Result<SubscriptionSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.update_subscription_settings(settings)).await
}

#[tauri::command]
pub async fn get_subscription_runtime_status(
    core: State<'_, Arc<IwCore>>,
) -> Result<SubscriptionRuntimeStatus, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.get_subscription_runtime_status()).await
}

#[tauri::command]
pub async fn list_subscriptions(
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<SubscriptionDto>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.list_subscriptions()).await
}

#[tauri::command]
pub async fn discover_feeds(
    input: DiscoverFeedsInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<DiscoveredFeedDto>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.discover_feeds(input)).await
}

#[tauri::command]
pub async fn test_subscription_connection(
    input: TestSubscriptionInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<TestSubscriptionResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.test_subscription_connection(input)).await
}

#[tauri::command]
pub async fn create_subscription(
    input: CreateSubscriptionInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<SubscriptionDto, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.create_subscription(input)).await
}

#[tauri::command]
pub async fn update_subscription(
    input: UpdateSubscriptionInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<SubscriptionDto, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.update_subscription(input)).await
}

#[tauri::command]
pub async fn delete_subscription(
    input: DeleteSubscriptionInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<DeleteSubscriptionResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.delete_subscription(input)).await
}

#[tauri::command]
pub async fn sync_subscription_now(
    id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<SubscriptionSyncResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.sync_subscription_now(&id)).await
}

#[tauri::command]
pub async fn sync_all_subscriptions(
    core: State<'_, Arc<IwCore>>,
) -> Result<SyncAllSubscriptionsResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.sync_all_subscriptions()).await
}

#[tauri::command]
pub async fn list_subscription_runs(
    input: ListSubscriptionRunsInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<SubscriptionRunDto>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.list_subscription_runs(input)).await
}

#[tauri::command]
pub async fn import_opml(
    input: ImportOpmlInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<ImportOpmlResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.import_opml(input)).await
}

#[tauri::command]
pub async fn export_opml(core: State<'_, Arc<IwCore>>) -> Result<ExportOpmlResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.export_opml()).await
}
