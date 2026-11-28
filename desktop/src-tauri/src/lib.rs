mod bridge;
// Kept public until M7 deletes the legacy crate-internal module: the old
// command `State`/DTO types and the frozen `core/**` reference API must remain
// compiled, and an externally reachable module is what keeps their
// intentionally-unused entry points from failing `dead_code` after the M1.5
// switch.  Nothing in `run()` calls into it from a data command.
pub mod core;

use std::sync::Arc;

use iw_core::IwCore;
use tauri::Manager;

/// 启动桌面壳。
///
/// M1.5 只装配一个嵌入式 Rust 核心：`setup` 打开 `IwCore` 并以
/// `Arc<IwCore>` 管理，文本收入、列表/搜索与条目详情直接走 `iw-core`；
/// 数据不再经命名管道访问 Python sidecar。旧 `core` 模块只为 M7 删除前
/// 保留，任何数据命令都不会启动或连接 Python 核心，未移植的命令统一
/// 返回 `unsupported_operation`。桌面壳不直接读取 SQLite、不导入 Python
/// Repository、不拼接 Shell 命令。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
            // The embedded core is the only data owner.  A failed open aborts
            // setup on purpose: there is no Python sidecar fallback.
            let embedded = IwCore::open(None)?;
            app.manage(Arc::new(embedded));

            // The legacy manager is kept managed only so the old command
            // signatures still have their `State` type.  No data command may
            // reach it: `bridge::run_blocking` rejects them before their
            // closures run, so the Python sidecar is never started.
            let data_dir = crate::core::connection::default_data_dir();
            let resource_dir = app.path().resource_dir().ok();
            let executable_dir = std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(std::path::Path::to_path_buf));
            let candidates = crate::core::manager::sidecar_candidates(
                resource_dir.as_deref(),
                executable_dir.as_deref(),
            );

            app.manage(crate::core::CoreManager::new(data_dir, candidates));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bridge::capture_text,
            bridge::capture_file,
            bridge::search_items,
            bridge::get_item,
            bridge::list_jobs,
            bridge::job_counts,
            bridge::cancel_job,
            bridge::retry_job,
            bridge::agent_ask,
            bridge::agent_start,
            bridge::agent_events,
            bridge::agent_cancel,
            bridge::list_agent_sessions,
            bridge::get_agent_session,
            bridge::get_model_settings,
            bridge::save_model_providers,
            bridge::update_model_provider_key,
            bridge::list_models,
            bridge::test_model,
            bridge::get_storage_settings,
            bridge::update_storage_settings,
            bridge::get_parsing_settings,
            bridge::update_parsing_settings,
            bridge::parsing_status,
            bridge::pick_files,
            bridge::open_main_window,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build InfoWorld desktop shell");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            if let Some(manager) = app_handle.try_state::<crate::core::CoreManager>() {
                // Only a child spawned by this desktop process is terminated.
                // M1.5 never spawns one from a data command, so this cleanup is
                // a no-op kept for the legacy module until M7.
                manager.shutdown_owned_core();
            }
        }
    });
}
