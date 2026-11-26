mod bridge;

/// 启动桌面壳。
///
/// 当前只注册窗口与 IPC 占位命令；业务逻辑必须由本地核心服务提供，
/// 桌面壳不直接访问数据库或文件。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            bridge::capture_text,
            bridge::search_items,
            bridge::get_item,
            bridge::open_main_window,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run InfoWorld desktop shell");
}
