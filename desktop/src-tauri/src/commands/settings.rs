//! Settings commands: storage directory, parsing options, parser status, and DeepSeek Web Tools.

use std::sync::Arc;

use inflow_core::dto::{
    LocaleSettingsInput, LocaleSettingsView, ParsingSettings, ParsingStatus, StorageSettings,
    TestWebToolsInput, TestWebToolsResult, UpdateWebToolsSettingsInput, WebToolsSettings,
};
use inflow_core::{IwCore, IwError};
use tauri::{Emitter, Manager, State};

use crate::browser_bridge::BrowserBridgeManager;
use crate::context_menu::ContextMenuManager;
use crate::locale::{apply_shell_locale, LocaleManager, EVENT_LOCALE_CHANGED};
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

#[tauri::command]
pub async fn get_locale_settings(
    core: State<'_, Arc<IwCore>>,
    locale_manager: State<'_, LocaleManager>,
) -> Result<LocaleSettingsView, IwError> {
    let core = Arc::clone(core.inner());
    let snapshot = locale_manager.snapshot();
    run_core_blocking(move || {
        let ai_output_language = core.desktop_language_settings()?;
        Ok(LocaleSettingsView {
            preference: snapshot.preference,
            resolved: snapshot.resolved,
            system_locale: snapshot.system_locale,
            ai_output_language,
        })
    })
    .await
}

#[tauri::command]
pub async fn update_locale_settings(
    input: LocaleSettingsInput,
    app: tauri::AppHandle,
    core: State<'_, Arc<IwCore>>,
    locale_manager: State<'_, LocaleManager>,
) -> Result<LocaleSettingsView, IwError> {
    if input.preference.is_none() && input.ai_output_language.is_none() {
        return Err(IwError::validation("locale", "至少需要修改一项语言设置。")
            .with_detail("reason", "empty_locale_patch"));
    }
    let core = Arc::clone(core.inner());
    let previous_resolved = locale_manager.resolved();
    let locale_manager = locale_manager.inner().clone();
    let preference_changed = input.preference.is_some();
    let view = run_core_blocking(move || {
        let mut updated_snapshot = None;
        let ai_output_language =
            core.desktop_apply_language_settings(input.ai_output_language, || {
                if let Some(preference) = input.preference {
                    updated_snapshot = Some(locale_manager.set_preference(preference)?);
                }
                Ok(())
            })?;
        let snapshot = updated_snapshot.unwrap_or_else(|| locale_manager.snapshot());
        core.set_runtime_locale(snapshot.resolved);
        Ok(LocaleSettingsView {
            preference: snapshot.preference,
            resolved: snapshot.resolved,
            system_locale: snapshot.system_locale,
            ai_output_language,
        })
    })
    .await?;

    if preference_changed {
        let resolved = view.resolved;
        if resolved != previous_resolved {
            let app_for_os = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                if let Some(manager) = app_for_os.try_state::<ContextMenuManager>() {
                    manager.sync_locale(resolved);
                }
                if let Some(manager) = app_for_os.try_state::<BrowserBridgeManager>() {
                    manager.sync_locale(resolved);
                }
            })
            .await;
        }
        let app_for_shell = app.clone();
        let _ = app.run_on_main_thread(move || apply_shell_locale(&app_for_shell, resolved));
    }
    let _ = app.emit(EVENT_LOCALE_CHANGED, &view);
    Ok(view)
}
