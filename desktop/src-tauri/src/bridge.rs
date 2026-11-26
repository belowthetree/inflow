//! Tauri IPC 桥接占位。
//!
//! 这些命令固定了前端 `TauriDesktopBridge` 的调用形状，但数据命令一律返回
//! 明确错误，不伪造持久化成功。接入 Python 核心时的实现位置：
//!
//! 1. 在 `capture_text` 中将 `input` 转为核心 `add-text` 请求；
//! 2. 在 `search_items` / `get_item` 中转发只读查询；
//! 3. 通过 Windows 命名管道 JSON-RPC 与单实例核心通信；
//! 4. 保持返回结构与 `desktop/src/bridge/types.ts` 一致。
//!
//! 不允许在此处直接写 SQLite、读取任意文件或执行 Shell。

use tauri::Manager;

const CORE_PENDING: &str =
    "本地核心服务尚未接入（当前仅完成桌面壳与 IPC 占位，未保存任何数据）。";

#[tauri::command]
pub fn capture_text(_input: serde_json::Value) -> Result<serde_json::Value, String> {
    Err(CORE_PENDING.to_string())
}

#[tauri::command]
pub fn search_items(
    _query: String,
    _limit: Option<u32>,
) -> Result<serde_json::Value, String> {
    Err(CORE_PENDING.to_string())
}

#[tauri::command]
pub fn get_item(_id: String) -> Result<serde_json::Value, String> {
    Err(CORE_PENDING.to_string())
}

/// 悬浮球唤起主窗口。窗口存在性由 Tauri 管理，不涉及业务数据。
#[tauri::command]
pub fn open_main_window(app: tauri::AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "主窗口不存在。".to_string())?;

    window.unminimize().map_err(|error| error.to_string())?;
    window.show().map_err(|error| error.to_string())?;
    window.set_focus().map_err(|error| error.to_string())?;
    Ok(())
}
