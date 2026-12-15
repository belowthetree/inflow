//! Window capabilities: bring the main window forward, control the global
//! quick-search overlay, and pick local files/folders.
//!
//! These commands are pure window/shell capabilities: they never touch the
//! embedded core and never read or copy a file on the Rust side.

use inflow_core::IwError;
use tauri::State;

use crate::autostart::{AutostartManager, AutostartSettingsInput, AutostartSettingsView};
use crate::quick_search::{
    QuickSearchHandoff, QuickSearchManager, QuickSearchSettingsInput, QuickSearchSettingsView,
};

/// 悬浮球唤起主窗口。窗口存在性由 Tauri 管理，不涉及业务数据。
#[tauri::command]
pub fn open_main_window(app: tauri::AppHandle) -> Result<(), String> {
    crate::tray::show_main_window(&app)
}

/// 隐藏全局快速搜索浮窗（如用户按 ESC 或点关闭），并通知前端清空敏感状态。
#[tauri::command]
pub fn hide_quick_search(
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
) -> Result<(), String> {
    manager.hide(&app)
}

/// 按前端内容实测高度动态调整快速搜索浮窗高度，同时锁定顶部锚点不偏移。
#[tauri::command]
pub fn resize_quick_search(
    height: f64,
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
) -> Result<(), String> {
    manager.resize(&app, height)
}

/// 将快速搜索浮窗中的查询、Agent 会话或条目移交至主窗口打开（用户显式操作）。
#[tauri::command]
pub fn handoff_quick_search_to_main(
    input: QuickSearchHandoff,
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
) -> Result<(), String> {
    manager.handoff_to_main(&app, input)
}

/// 读取开机自动启动偏好与系统注册表注册状态。
#[tauri::command]
pub fn get_autostart_settings(
    manager: State<'_, AutostartManager>,
) -> Result<AutostartSettingsView, IwError> {
    Ok(manager.settings_view())
}

/// 切换并持久化开机自动启动设置，同步更新 Windows 当前用户的 Run 启动项。
#[tauri::command]
pub fn update_autostart_settings(
    input: AutostartSettingsInput,
    manager: State<'_, AutostartManager>,
) -> Result<AutostartSettingsView, IwError> {
    manager.update_settings(input)
}

/// 读取快速搜索快捷键设置与操作系统当前热键注册状态。
#[tauri::command]
pub fn get_quick_search_settings(
    manager: State<'_, QuickSearchManager>,
) -> Result<QuickSearchSettingsView, IwError> {
    Ok(manager.settings_view())
}

/// 校验、热重绑并持久化全局快捷键与失焦隐藏设置。
#[tauri::command]
pub fn update_quick_search_settings(
    input: QuickSearchSettingsInput,
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
) -> Result<QuickSearchSettingsView, IwError> {
    manager.update_settings(&app, input)
}

/// 打开系统原生多选文件对话框。
///
/// 对话框只返回用户显式选择的绝对路径；随后由前端逐个调用 `capture_file`，
/// 不在 Rust 侧读取或复制文件。取消选择返回空数组。
#[tauri::command]
pub async fn pick_files(
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
) -> Result<Vec<String>, IwError> {
    let _blur_guard = manager.suspend_blur_hide();
    pick_files_platform(&app).await
}

/// 打开系统原生文件夹选择对话框。
///
/// 纯窗口能力：只返回用户显式选择的单个目录绝对路径，取消返回 `None`。
#[tauri::command]
pub async fn pick_folder(
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
) -> Result<Option<String>, IwError> {
    let _blur_guard = manager.suspend_blur_hide();
    pick_folder_platform(&app).await
}

#[cfg(windows)]
async fn pick_files_platform(_app: &tauri::AppHandle) -> Result<Vec<String>, IwError> {
    tauri::async_runtime::spawn_blocking(pick_files_blocking)
        .await
        .map_err(|_| IwError::internal("文件选择器异常终止。"))?
}

#[cfg(windows)]
async fn pick_folder_platform(_app: &tauri::AppHandle) -> Result<Option<String>, IwError> {
    tauri::async_runtime::spawn_blocking(pick_folder_blocking)
        .await
        .map_err(|_| IwError::internal("文件夹选择器异常终止。"))?
}

#[cfg(windows)]
fn pick_files_blocking() -> Result<Vec<String>, IwError> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
        OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    const BUFFER_LEN: usize = 64 * 1024;

    let mut file_buffer = vec![0u16; BUFFER_LEN];
    let mut filter: Vec<u16> = "支持的资料\0\
        *.pdf;*.docx;*.xlsx;*.pptx;*.txt;*.md;*.json;*.html;*.htm\0\
        所有文件\0*.*\0\0"
        .encode_utf16()
        .collect();
    let mut title: Vec<u16> = "选择要收入信息流的文件\0".encode_utf16().collect();

    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: filter.as_mut_ptr(),
        nFilterIndex: 1,
        lpstrFile: file_buffer.as_mut_ptr(),
        nMaxFile: BUFFER_LEN as u32,
        lpstrTitle: title.as_mut_ptr(),
        Flags: OFN_ALLOWMULTISELECT
            | OFN_EXPLORER
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY,
        ..Default::default()
    };

    // SAFETY: `dialog` points at live buffers for the duration of the call and
    // the API only writes within `nMaxFile` elements of `lpstrFile`.
    let accepted = unsafe { GetOpenFileNameW(&mut dialog) };
    if accepted == 0 {
        // Cancelling the dialog is a normal outcome, not an error.
        return Ok(Vec::new());
    }

    Ok(parse_selection(&file_buffer))
}

/// Parse `GetOpenFileNameW`'s multi-select buffer into absolute paths.
///
/// A single selection is stored as one full path. Multiple selections are
/// stored as a directory followed by one file name per null-terminated string.
#[cfg(windows)]
fn parse_selection(buffer: &[u16]) -> Vec<String> {
    use std::os::windows::ffi::OsStringExt;

    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    for (index, unit) in buffer.iter().enumerate() {
        if *unit == 0 {
            if index == start {
                break;
            }
            let part = std::ffi::OsString::from_wide(&buffer[start..index])
                .to_string_lossy()
                .to_string();
            parts.push(part);
            start = index + 1;
        }
    }

    if parts.len() <= 1 {
        return parts;
    }

    let directory = parts.remove(0);
    parts
        .into_iter()
        .map(|name| {
            if name.contains('\\') || name.contains('/') {
                name
            } else {
                format!("{}\\{}", directory.trim_end_matches('\\'), name)
            }
        })
        .collect()
}

#[cfg(windows)]
fn pick_folder_blocking() -> Result<Option<String>, IwError> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST,
        FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let outcome = (|| -> Result<Option<String>, IwError> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .map_err(|_| IwError::internal("无法打开系统文件夹选择器。"))?;
            let current_opts = dialog
                .GetOptions()
                .map_err(|_| IwError::internal("无法读取文件夹选择器选项。"))?;
            dialog
                .SetOptions(
                    current_opts
                        | FOS_PICKFOLDERS
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST
                        | FOS_NOCHANGEDIR,
                )
                .map_err(|_| IwError::internal("无法配置文件夹选择器。"))?;
            let title: Vec<u16> = "选择要收入信息流的文件夹\0".encode_utf16().collect();
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            match dialog.Show(None) {
                Ok(()) => {}
                Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(_) => return Ok(None),
            }
            let result = dialog
                .GetResult()
                .map_err(|_| IwError::internal("无法读取所选文件夹。"))?;
            let raw_path: PWSTR = result
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|_| IwError::internal("无法解析所选文件夹路径。"))?;
            let selected = raw_path
                .to_string()
                .map_err(|_| IwError::internal("文件夹路径包含非法字符。"))?;
            CoTaskMemFree(Some(raw_path.0.cast()));
            let trimmed = selected.trim().to_owned();
            Ok((!trimmed.is_empty()).then_some(trimmed))
        })();
        if com_hr.is_ok() {
            CoUninitialize();
        }
        outcome
    }
}

#[cfg(target_os = "macos")]
async fn run_macos_open_panel<T: Send + 'static>(
    app: &tauri::AppHandle,
    failure_label: &str,
    build: impl FnOnce(objc2::MainThreadMarker) -> T + Send + 'static,
) -> Result<T, IwError> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<T, IwError>>(1);
    app.run_on_main_thread(move || {
        let outcome = objc2::rc::autoreleasepool(|_| {
            objc2::MainThreadMarker::new()
                .ok_or_else(|| IwError::internal("选择器必须在主线程打开。"))
                .map(|mtm| {
                    let ns_app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                    #[allow(deprecated)]
                    ns_app.activateIgnoringOtherApps(true);
                    build(mtm)
                })
        });
        let _ = tx.send(outcome);
    })
    .map_err(|_| IwError::internal(format!("无法在主线程打开{failure_label}。")))?;

    tauri::async_runtime::spawn_blocking(move || {
        rx.recv()
            .map_err(|_| IwError::internal("选择器意外中断。"))?
    })
    .await
    .map_err(|_| IwError::internal(format!("{failure_label}异常终止。")))?
}

#[cfg(target_os = "macos")]
async fn pick_files_platform(app: &tauri::AppHandle) -> Result<Vec<String>, IwError> {
    run_macos_open_panel(app, "文件选择器", |mtm| {
        let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(true);
        let title = objc2_foundation::NSString::from_str("选择要收入信息流的文件");
        panel.setTitle(Some(&title));

        if panel.runModal() != objc2_app_kit::NSModalResponseOK {
            return Vec::new();
        }

        panel
            .URLs()
            .iter()
            .filter_map(|url| url.path())
            .map(|path| path.to_string().trim().to_owned())
            .filter(|path| !path.is_empty())
            .collect()
    })
    .await
}

#[cfg(target_os = "macos")]
async fn pick_folder_platform(app: &tauri::AppHandle) -> Result<Option<String>, IwError> {
    run_macos_open_panel(app, "文件夹选择器", |mtm| {
        let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(false);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(false);
        let title = objc2_foundation::NSString::from_str("选择要收入信息流的文件夹");
        panel.setTitle(Some(&title));

        if panel.runModal() != objc2_app_kit::NSModalResponseOK {
            return None;
        }

        panel
            .URL()
            .and_then(|url| url.path())
            .map(|path| path.to_string().trim().to_owned())
            .filter(|path| !path.is_empty())
    })
    .await
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn pick_files_platform(_app: &tauri::AppHandle) -> Result<Vec<String>, IwError> {
    Err(IwError::unsupported_operation(
        "当前平台不支持本机文件选择器。",
    ))
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn pick_folder_platform(_app: &tauri::AppHandle) -> Result<Option<String>, IwError> {
    Err(IwError::unsupported_operation(
        "当前平台不支持本机文件夹选择器。",
    ))
}

#[cfg(all(test, windows))]
mod selection_tests {
    use super::parse_selection;

    fn buffer(parts: &[&str]) -> Vec<u16> {
        let mut units = Vec::new();
        for part in parts {
            units.extend(part.encode_utf16());
            units.push(0);
        }
        units.push(0);
        units
    }

    #[test]
    fn parses_single_selection_as_full_path() {
        let selected = parse_selection(&buffer(&["C:\\docs\\report.pdf"]));
        assert_eq!(selected, vec!["C:\\docs\\report.pdf"]);
    }

    #[test]
    fn joins_multi_selection_names_to_the_directory() {
        let selected = parse_selection(&buffer(&[
            "C:\\docs",
            "report.pdf",
            "notes.txt",
            "C:\\other\\absolute.docx",
        ]));
        assert_eq!(
            selected,
            vec![
                "C:\\docs\\report.pdf",
                "C:\\docs\\notes.txt",
                "C:\\other\\absolute.docx"
            ]
        );
    }

    #[test]
    fn empty_selection_is_empty() {
        assert!(parse_selection(&[0, 0]).is_empty());
    }
}
