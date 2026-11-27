mod bridge;
mod core;

use tauri::Manager;

/// 启动桌面壳。
///
/// 业务数据全部通过本地核心的命名管道 JSON-RPC 访问；桌面壳不直接读取
/// SQLite、不导入 Python Repository、不拼接 Shell 命令。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .setup(|app| {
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
                manager.shutdown_owned_core();
            }
        }
    });
}
