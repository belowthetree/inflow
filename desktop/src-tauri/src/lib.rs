mod asset_protocol;
mod autostart;
mod browser_bridge;
mod capture_ingress;
mod capture_overlay;
mod commands;
mod context_menu;
mod floating;
mod hotkey;
mod locale;
mod macos_services;
mod quick_search;
mod selection;
mod support;
mod tray;
mod updater;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use inflow_core::{ErrorCode, IwCore, Locale};
use tauri::{Emitter, Manager};

/// Environment variable `inflow-parsing` reads for the pdfium dynamic library.
const PDFIUM_DLL_ENV: &str = "IW_PDFIUM_DLL";
/// Bundled pdfium dynamic library file name (plan §16.2/§16.4).
#[cfg(windows)]
const PDFIUM_DLL_NAME: &str = "pdfium.dll";
#[cfg(target_os = "macos")]
const PDFIUM_DLL_NAME: &str = "libpdfium.dylib";
#[cfg(not(any(windows, target_os = "macos")))]
const PDFIUM_DLL_NAME: &str = "libpdfium.so";
/// Environment variable `inflow-parsing` reads for the whisper.cpp CLI.
const WHISPER_CLI_ENV: &str = "INFOWORLD_WHISPER_CLI";
/// Sidecar file name Tauri installs for the `whisper-cli` external binary.
#[cfg(windows)]
const WHISPER_CLI_NAME: &str = "whisper-cli.exe";
#[cfg(not(windows))]
const WHISPER_CLI_NAME: &str = "whisper-cli";

/// 启动桌面壳。
///
/// 装配一个进程内嵌入式 Rust 核心：`setup` 打开 `IwCore`、启动默认后台
/// Worker，并以 `Arc<IwCore>` 管理。全部 63 个数据 command 按领域拆在
/// `commands` 模块（`support` 提供阻塞池与分页辅助），直接调用 `inflow-core`
/// 用例，不再启动或连接 Python sidecar，也不读取命名管道。
///
/// 生命周期顺序固定：核心打开失败、Worker 启动失败或系统托盘初始化失败都会让
/// setup 失败（不伪装成功）；关闭主窗口默认隐藏到系统托盘而不退出，只有通过托盘
/// 右键菜单触发退出才会进入真正的关闭流程（先停止 Agent 运行，再停止 Worker 并释
/// 放 `jobs.worker` 锁）。`pick_files`/`open_main_window` 与主窗口/悬浮球窗口
/// 是纯窗口能力，不涉及业务数据。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let launch_args = capture_ingress::parse_launch_args(std::env::args_os().skip(1));
    let mut startup_lock = match capture_ingress::try_handoff_or_lock(&launch_args) {
        capture_ingress::SingleInstanceOutcome::HandedOff => std::process::exit(0),
        capture_ingress::SingleInstanceOutcome::Proceed(lock) => lock,
    };

    let initial_capture_paths = launch_args.capture_paths.clone();
    let launched_silently = launch_args.autostart || !launch_args.capture_paths.is_empty();
    let retry_launch_args = launch_args;
    let startup_locale = Arc::new(AtomicU8::new(locale::resolve_startup_locale().to_u8()));
    let startup_locale_setup = Arc::clone(&startup_locale);

    let app = match tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol("inflow-asset", asset_protocol::handle_asset_protocol)
        .setup(move |app| {
            // Resolve the packaged native resources before the embedded core
            // opens. `inflow-parsing` reads these variables when it builds the
            // parser registry, so an installed app must point at the bundled
            // files instead of the development fallbacks (plan §16.4); an
            // explicit user/developer value always wins.
            let resource_dir = app.path().resource_dir().ok();
            let executable_dir = std::env::current_exe()
                .ok()
                .and_then(|executable| executable.parent().map(Path::to_path_buf));
            configure_bundled_resources(resource_dir.as_deref(), executable_dir.as_deref());
            // Load the per-machine UI locale preference before opening the core so
            // startup diagnostics, runtime locale fallback, and native window titles
            // reflect the active language immediately.
            let locale_manager = locale::LocaleManager::start(app.handle());
            let initial_locale = locale_manager.resolved();
            startup_locale_setup.store(initial_locale.to_u8(), Ordering::Release);
            // The embedded core is the only data owner. A failed open aborts
            // setup on purpose: there is no Python sidecar fallback.
            let embedded = Arc::new(IwCore::open(None)?);
            embedded.set_runtime_locale(initial_locale);
            let app_for_library = app.handle().clone();
            embedded.set_library_mutated_hook(Arc::new(move || {
                let _ = app_for_library.emit_to(
                    crate::tray::MAIN_WINDOW_LABEL,
                    crate::capture_overlay::EVENT_LIBRARY_MUTATED,
                    (),
                );
            }));
            // A failed worker start (for example another instance holds the
            // `jobs.worker` lock) is surfaced cleanly instead of running without
            // a worker or unwinding a panic out of Tauri setup.
            if let Err(error) = embedded.start_worker() {
                if error.code() == ErrorCode::JobStateError {
                    embedded.shutdown();
                    drop(startup_lock.take());
                    if capture_ingress::try_handoff_only(&retry_launch_args) {
                        std::process::exit(0);
                    }
                    eprintln!(
                        "{}",
                        locale::startup_already_running_message(initial_locale)
                    );
                    std::process::exit(2);
                }
                return Err(error.into());
            }
            app.manage(Arc::clone(&embedded));
            app.manage(locale_manager);
            locale::apply_window_titles(app.handle(), initial_locale);
            app.manage(tray::ExitState::default());

            let app_for_main = app.handle().clone();
            let run_main = move |task: Box<dyn FnOnce() + Send>| -> Result<(), String> {
                app_for_main
                    .run_on_main_thread(task)
                    .map_err(|error| error.to_string())
            };
            let app_for_hotkey = app.handle().clone();
            let (hotkey_arc, hotkey_spawn_err) =
                match hotkey::HotkeyService::spawn(run_main, move |slot| match slot {
                    hotkey::HotkeySlot::QuickSearch => {
                        let handle = app_for_hotkey.clone();
                        let handle_for_main = handle.clone();
                        let _ = handle.run_on_main_thread(move || {
                            if let Some(manager) =
                                handle_for_main.try_state::<quick_search::QuickSearchManager>()
                            {
                                manager.toggle(&handle_for_main);
                            }
                        });
                    }
                    hotkey::HotkeySlot::SelectionCapture => {
                        if let Some(manager) =
                            app_for_hotkey.try_state::<selection::SelectionCaptureManager>()
                        {
                            manager.trigger_hotkey_capture();
                        }
                    }
                }) {
                    Ok(svc) => (Some(Arc::new(svc)), None),
                    Err(error) => (None, Some(error)),
                };
            app.manage(hotkey::SharedHotkeyService(hotkey_arc.clone()));

            let quick_search_manager = quick_search::QuickSearchManager::start(
                app.handle(),
                hotkey_arc.clone(),
                hotkey_spawn_err,
            );
            let initial_qs = quick_search_manager.settings_view();
            app.manage(quick_search_manager);
            if let Err(error) = tray::setup_tray(
                app.handle(),
                initial_locale,
                &initial_qs.shortcut,
                initial_qs.enabled,
                true,
            ) {
                if let Some(manager) = app.try_state::<quick_search::QuickSearchManager>() {
                    manager.shutdown();
                }
                if let Some(shared_hotkey) = app.try_state::<hotkey::SharedHotkeyService>() {
                    shared_hotkey.shutdown();
                }
                embedded.shutdown();
                return Err(error.into());
            }
            #[cfg(target_os = "macos")]
            if let Err(error) = setup_macos_app_menu(app.handle(), initial_locale) {
                if let Some(manager) = app.try_state::<quick_search::QuickSearchManager>() {
                    manager.shutdown();
                }
                if let Some(shared_hotkey) = app.try_state::<hotkey::SharedHotkeyService>() {
                    shared_hotkey.shutdown();
                }
                embedded.shutdown();
                return Err(error.into());
            }
            let overlay_manager = capture_overlay::CaptureOverlayManager::start(app.handle());
            app.manage(overlay_manager);
            let ingress_manager = capture_ingress::CaptureIngressManager::start(
                app.handle(),
                Arc::clone(&embedded),
                initial_capture_paths,
            );
            app.manage(ingress_manager);
            let macos_services_handle = macos_services::install(app.handle(), Arc::clone(&embedded));
            app.manage(macos_services_handle);
            drop(startup_lock.take());

            if autostart::should_show_main_window_on_startup(launched_silently) {
                let _ = tray::show_main_window(app.handle());
            }
            let floating_manager = floating::FloatingWindowManager::start(app.handle());
            app.manage(floating_manager);
            let autostart_manager = autostart::AutostartManager::start(app.handle());
            app.manage(autostart_manager);
            let context_menu_manager = context_menu::ContextMenuManager::start(app.handle());
            app.manage(context_menu_manager);
            let browser_bridge_manager = browser_bridge::BrowserBridgeManager::start(app.handle());
            app.manage(browser_bridge_manager);
            let selection_manager =
                selection::SelectionCaptureManager::start(app.handle(), hotkey_arc);
            let initial_selection = selection_manager.settings_view();
            tray::sync_selection_capture_menu_checked(app.handle(), initial_selection.enabled);
            tray::sync_selection_capture_menu_label(
                app.handle(),
                initial_selection.enabled
                    && initial_selection.accessibility_required
                    && !initial_selection.accessibility_granted,
            );
            app.manage(selection_manager);
            let updater_manager = updater::UpdateManager::start(app.handle());
            app.manage(updater_manager);
            Ok(())
        })
        // The invoke name is derived from the function name, so the module
        // path never changes the string the frontend sends.
        .invoke_handler(tauri::generate_handler![
            commands::library::capture_text,
            commands::library::confirm_selection_capture,
            commands::library::capture_url,
            commands::library::capture_file,
            commands::library::capture_secret,
            commands::library::search_items,
            commands::library::get_item,
            commands::library::list_categories,
            commands::library::delete_item,
            commands::library::reanalyze_item,
            commands::library::search_hybrid,
            commands::library::semantic_entity_search,
            commands::library::update_item,
            commands::library::update_secret,
            commands::library::reveal_secret,
            commands::library::relations_for_item,
            commands::jobs::list_jobs,
            commands::jobs::job_counts,
            commands::jobs::cancel_job,
            commands::jobs::retry_job,
            commands::jobs::delete_job,
            commands::jobs::clear_jobs,
            commands::pipeline::get_pipeline_settings,
            commands::pipeline::update_pipeline_settings,
            commands::pipeline::get_pipeline_model,
            commands::pipeline::update_pipeline_model,
            commands::jobs::get_job_details,
            commands::jobs::narratives_for_item,
            commands::jobs::list_narratives,
            commands::agent::agent_ask,
            commands::agent::agent_start,
            commands::agent::agent_events,
            commands::agent::agent_cancel,
            commands::agent::list_agent_sessions,
            commands::agent::get_agent_session,
            commands::models::get_model_settings,
            commands::models::save_model_providers,
            commands::models::update_model_provider_key,
            commands::models::list_models,
            commands::models::test_model,
            commands::settings::get_storage_settings,
            commands::settings::update_storage_settings,
            commands::settings::get_parsing_settings,
            commands::settings::update_parsing_settings,
            commands::settings::parsing_status,
            commands::settings::get_web_tools_settings,
            commands::settings::update_web_tools_settings,
            commands::settings::test_web_tools,
            commands::settings::get_locale_settings,
            commands::settings::update_locale_settings,
            commands::whisper::get_whisper_model_status,
            commands::whisper::download_whisper_model,
            commands::whisper::cancel_whisper_model_download,
            commands::whisper::whisper_model_download_progress,
            commands::whisper::import_whisper_model,
            commands::whisper::set_whisper_model_path,
            commands::embedding::get_embedding_page,
            commands::embedding::save_embedding_settings,
            commands::embedding::download_embedding_model,
            commands::embedding::cancel_embedding_model_download,
            commands::embedding::embedding_model_download_progress,
            commands::embedding::delete_embedding_model,
            commands::embedding::verify_embedding_model,
            commands::embedding::get_vector_status,
            commands::embedding::rebuild_vector_index,
            commands::embedding::get_vector_rebuild_progress,
            commands::memory::get_memory_settings,
            commands::memory::update_memory_settings,
            commands::memory::memory_request_confirmation,
            commands::memory::memory_clear_behavior_history,
            commands::memory::memory_find,
            commands::memory::memory_read,
            commands::memory::memory_feedback,
            commands::history::list_search_history,
            commands::history::record_search_history,
            commands::history::pin_search_history,
            commands::history::delete_search_history,
            commands::history::clear_search_history,
            commands::folder::capture_path,
            commands::folder::capture_folder,
            commands::folder::get_folder_snapshot,
            commands::folder::list_folder_entries,
            commands::folder::rescan_folder,
            commands::folder::relocate_folder,
            commands::folder::promote_folder_file,
            commands::folder::open_item_location,
            commands::folder::open_item_url,
            commands::folder::open_item_with_default_app,
            commands::folder::reveal_item_in_file_manager,
            commands::watch::get_watch_settings,
            commands::watch::update_watch_settings,
            commands::watch::get_watch_status,
            commands::watch::set_item_watch_mode,
            commands::watch::reconcile_watched_now,
            commands::subscriptions::get_subscription_settings,
            commands::subscriptions::update_subscription_settings,
            commands::subscriptions::get_subscription_runtime_status,
            commands::subscriptions::list_subscriptions,
            commands::subscriptions::discover_feeds,
            commands::subscriptions::test_subscription_connection,
            commands::subscriptions::create_subscription,
            commands::subscriptions::update_subscription,
            commands::subscriptions::delete_subscription,
            commands::subscriptions::sync_subscription_now,
            commands::subscriptions::sync_all_subscriptions,
            commands::subscriptions::list_subscription_runs,
            commands::subscriptions::import_opml,
            commands::subscriptions::export_opml,
            commands::subscriptions::list_subscription_digests,
            commands::subscriptions::create_subscription_digest,
            commands::subscriptions::update_subscription_digest,
            commands::subscriptions::delete_subscription_digest,
            commands::subscriptions::run_subscription_digest_now,
            commands::subscriptions::list_subscription_digest_runs,
            commands::window::pick_files,
            commands::window::pick_folder,
            commands::window::open_main_window,
            commands::window::dismiss_capture_overlay,
            commands::window::set_capture_overlay_hover,
            commands::window::open_captured_item_in_main,
            commands::window::hide_quick_search,
            commands::window::resize_quick_search,
            commands::window::handoff_quick_search_to_main,
            commands::window::get_autostart_settings,
            commands::window::update_autostart_settings,
            commands::window::get_context_menu_settings,
            commands::window::update_context_menu_settings,
            commands::window::get_browser_bridge_settings,
            commands::window::update_browser_bridge_settings,
            commands::window::open_browser_extension_folder,
            commands::window::get_quick_search_settings,
            commands::window::update_quick_search_settings,
            commands::window::exclude_selection_app,
            commands::window::get_selection_capture_settings,
            commands::window::update_selection_capture_settings,
            commands::window::open_selection_accessibility_settings,
            commands::updater::get_update_settings,
            commands::updater::update_update_settings,
            commands::updater::get_update_status,
            commands::updater::check_for_updates,
            commands::updater::download_update,
            commands::updater::cancel_update_download,
            commands::updater::install_update_and_restart,
            commands::updater::open_update_release_page,
        ])
        .build(tauri::generate_context!())
    {
        Ok(app) => app,
        Err(error) => {
            let active_locale = Locale::from_u8(startup_locale.load(Ordering::Acquire));
            eprintln!("{}{error}", locale::startup_failed_prefix(active_locale));
            std::process::exit(1);
        }
    };

    app.run(|app_handle, event| match event {
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } => {
            tray::handle_close_requested(app_handle, &label, &api);
        }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Focused(focused),
            ..
        } => {
            if label == quick_search::QUICK_SEARCH_WINDOW_LABEL {
                if let Some(manager) = app_handle.try_state::<quick_search::QuickSearchManager>() {
                    manager.handle_focus_change(app_handle, focused);
                }
            }
        }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Moved(position),
            ..
        } => {
            if label == tray::FLOATING_WINDOW_LABEL {
                if let Some(manager) = app_handle.try_state::<floating::FloatingWindowManager>() {
                    manager.handle_moved(app_handle, position);
                }
            }
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => {
            let quitting = app_handle
                .try_state::<tray::ExitState>()
                .is_some_and(|state| state.is_quitting());
            if !quitting {
                let _ = tray::show_main_window(app_handle);
            }
        }
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            let quitting = app_handle
                .try_state::<tray::ExitState>()
                .is_some_and(|state| state.is_quitting());
            if tray::should_prevent_app_exit(code, quitting) {
                api.prevent_exit();
            }
        }
        tauri::RunEvent::Exit => {
            if let Some(handle) = app_handle.try_state::<macos_services::MacosServicesHandle>() {
                handle.shutdown();
            }
            if let Some(manager) = app_handle.try_state::<capture_ingress::CaptureIngressManager>()
            {
                manager.shutdown();
            }
            if let Some(manager) = app_handle.try_state::<selection::SelectionCaptureManager>() {
                manager.shutdown();
            }
            if let Some(manager) = app_handle.try_state::<capture_overlay::CaptureOverlayManager>()
            {
                manager.shutdown();
            }
            if let Some(manager) = app_handle.try_state::<floating::FloatingWindowManager>() {
                manager.shutdown();
            }
            if let Some(manager) = app_handle.try_state::<quick_search::QuickSearchManager>() {
                manager.shutdown();
            }
            if let Some(shared_hotkey) = app_handle.try_state::<hotkey::SharedHotkeyService>() {
                shared_hotkey.shutdown();
            }
            if let Some(core) = app_handle.try_state::<Arc<IwCore>>() {
                // Agent runs first (cancel + wait + keep partial text), then the
                // worker pool is joined and the process lock released.
                core.inner().shutdown();
            }
        }
        _ => {}
    });
}

#[cfg(target_os = "macos")]
const APP_QUIT_MENU_ID: &str = "app_quit";

/// Rebuild standard macOS menu bar items (`Edit` Cmd+C/V/X/A/Z, `Window`, and
/// `Cmd+Q` routing to explicit tray-style clean shutdown) for `locale`.
#[cfg(target_os = "macos")]
pub(crate) fn apply_macos_app_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    locale: Locale,
) -> tauri::Result<()> {
    use tauri::menu::{MenuBuilder, MenuItem, SubmenuBuilder};

    let quit_item = MenuItem::with_id(
        app,
        APP_QUIT_MENU_ID,
        locale::macos_menu_quit(locale),
        true,
        Some("CmdOrCtrl+Q"),
    )?;
    let app_submenu = SubmenuBuilder::new(app, locale::macos_menu_app(locale))
        .about(None)
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .item(&quit_item)
        .build()?;
    let edit_submenu = SubmenuBuilder::new(app, locale::macos_menu_edit(locale))
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let window_submenu = SubmenuBuilder::new(app, locale::macos_menu_window(locale))
        .minimize()
        .close_window()
        .build()?;

    let menu = MenuBuilder::new(app)
        .item(&app_submenu)
        .item(&edit_submenu)
        .item(&window_submenu)
        .build()?;
    app.set_menu(menu)?;
    Ok(())
}

/// Install the macOS menu bar once during startup and bind `Cmd+Q` to clean exit.
#[cfg(target_os = "macos")]
fn setup_macos_app_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    locale: Locale,
) -> tauri::Result<()> {
    apply_macos_app_menu(app, locale)?;
    app.on_menu_event(|app_handle, event| {
        if event.id().as_ref() == APP_QUIT_MENU_ID {
            tray::request_app_exit(app_handle);
        }
    });
    Ok(())
}

/// Point the embedded core at the native files shipped by the installer.
///
/// The Tauri bundle installs the `inflow`/`whisper-cli` sidecars next to
/// the executable and maps `binaries/pdfium.dll` to the resource directory
/// (plan §16.2/§16.4). `inflow-parsing` resolves both through environment
/// variables, so the shell exports them only when the packaged file exists and
/// only when the caller did not already set them. A missing optional resource
/// (for example whisper-cli on a build without ASR) leaves the variable unset:
/// the parser then reports the dependency as unavailable instead of failing to
/// start the whole app.
fn configure_bundled_resources(resource_dir: Option<&Path>, executable_dir: Option<&Path>) {
    for (key, file_name) in [
        (PDFIUM_DLL_ENV, PDFIUM_DLL_NAME),
        (WHISPER_CLI_ENV, WHISPER_CLI_NAME),
    ] {
        if let Some(path) = resolve_bundled_resource(resource_dir, executable_dir, file_name) {
            if std::env::var_os(key).is_none() {
                // Setup runs on the main thread before the core opens and
                // before any worker resolves the parsers; the value is only a
                // path to a real bundled file, never a fallback to development
                // directories.
                std::env::set_var(key, path);
            }
        }
    }
}

/// Resource directory first, executable directory second; only real files.
pub(crate) fn resolve_bundled_resource(
    resource_dir: Option<&Path>,
    executable_dir: Option<&Path>,
    file_name: &str,
) -> Option<PathBuf> {
    [resource_dir, executable_dir]
        .into_iter()
        .flatten()
        .map(|directory| directory.join(file_name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod resource_tests {
    use std::fs;

    use super::*;

    /// A unique directory below `target/`; bundle tests never touch the real
    /// data directory or the repository sources.
    fn scratch_dir() -> PathBuf {
        std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"))
            .join(format!(
                "desktop-bundle-resource-test-{}",
                std::process::id()
            ))
    }

    #[test]
    fn bundled_resource_prefers_the_resource_directory_and_skips_missing_files() {
        let scratch = scratch_dir();
        let resource_dir = scratch.join("resource");
        let executable_dir = scratch.join("executable");
        fs::create_dir_all(&resource_dir).expect("create the resource scratch directory");
        fs::create_dir_all(&executable_dir).expect("create the executable scratch directory");
        let bundled = resource_dir.join(PDFIUM_DLL_NAME);
        let next_to_exe = executable_dir.join(PDFIUM_DLL_NAME);
        fs::write(&bundled, b"resource").expect("write the resource candidate");
        fs::write(&next_to_exe, b"executable").expect("write the executable candidate");

        assert_eq!(
            resolve_bundled_resource(Some(&resource_dir), Some(&executable_dir), PDFIUM_DLL_NAME),
            Some(bundled.clone())
        );

        fs::remove_file(&bundled).expect("remove the resource candidate");
        assert_eq!(
            resolve_bundled_resource(Some(&resource_dir), Some(&executable_dir), PDFIUM_DLL_NAME),
            Some(next_to_exe.clone())
        );

        fs::remove_file(&next_to_exe).expect("remove the executable candidate");
        assert_eq!(
            resolve_bundled_resource(Some(&resource_dir), Some(&executable_dir), PDFIUM_DLL_NAME),
            None
        );
        assert_eq!(
            resolve_bundled_resource(None, None, WHISPER_CLI_NAME),
            None,
            "no directory means no bundled resource"
        );

        fs::remove_dir_all(&scratch).expect("remove the bundle scratch directory");
    }
}
