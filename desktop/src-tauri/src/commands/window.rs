//! Window capabilities: bring the main window forward, control the global
//! quick-search overlay, and pick local files/folders.
//!
//! These commands are pure window/shell capabilities: they never touch the
//! embedded core and never read or copy a file on the Rust side.

use inflow_core::{IwError, Locale};
use tauri::State;

use crate::autostart::{AutostartManager, AutostartSettingsInput, AutostartSettingsView};
use crate::browser_bridge::{
    BrowserBridgeManager, BrowserBridgeSettingsInput, BrowserBridgeSettingsView,
};
use crate::capture_overlay::CaptureOverlayManager;
use crate::context_menu::{ContextMenuManager, ContextMenuSettingsInput, ContextMenuSettingsView};
use crate::locale::LocaleManager;
use crate::quick_search::{
    QuickSearchHandoff, QuickSearchManager, QuickSearchSettingsInput, QuickSearchSettingsView,
};
use crate::selection::{
    SelectionCaptureManager, SelectionCaptureSettingsInput, SelectionCaptureSettingsView,
};

/// 悬浮球唤起主窗口。窗口存在性由 Tauri 管理，不涉及业务数据。
#[tauri::command]
pub fn open_main_window(app: tauri::AppHandle) -> Result<(), String> {
    crate::tray::show_main_window(&app)
}

/// 隐藏共享非激活采集浮窗（轻提示或划词胶囊）。
#[tauri::command]
pub fn dismiss_capture_overlay(
    app: tauri::AppHandle,
    manager: State<'_, CaptureOverlayManager>,
) -> Result<(), String> {
    manager.dismiss(&app)
}

/// 悬停采集浮窗时暂停自动隐藏计时，离开后恢复短时倒计时。
#[tauri::command]
pub fn set_capture_overlay_hover(
    hovered: bool,
    seq: Option<u64>,
    manager: State<'_, CaptureOverlayManager>,
) -> Result<(), String> {
    manager.set_hover(hovered, seq);
    Ok(())
}

/// 从外部采集轻提示点击「查看」：隐藏浮窗、唤起主窗口并定位到对应条目。
#[tauri::command]
pub fn open_captured_item_in_main(
    item_id: Option<String>,
    app: tauri::AppHandle,
    manager: State<'_, CaptureOverlayManager>,
) -> Result<(), String> {
    manager.open_item_in_main(&app, item_id)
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

/// 读取系统资源管理器右键菜单偏好与注册表状态。
#[tauri::command]
pub fn get_context_menu_settings(
    manager: State<'_, ContextMenuManager>,
) -> Result<ContextMenuSettingsView, IwError> {
    Ok(manager.settings_view())
}

/// 切换并持久化系统右键菜单设置，仅更新当前用户 `HKCU\Software\Classes` 键值。
#[tauri::command]
pub fn update_context_menu_settings(
    input: ContextMenuSettingsInput,
    manager: State<'_, ContextMenuManager>,
    locale: State<'_, LocaleManager>,
) -> Result<ContextMenuSettingsView, IwError> {
    manager.update_settings_for_locale(input, locale.resolved())
}

/// 读取浏览器扩展 Native Messaging 桥接偏好与宿主注册状态。
#[tauri::command]
pub fn get_browser_bridge_settings(
    manager: State<'_, BrowserBridgeManager>,
) -> Result<BrowserBridgeSettingsView, IwError> {
    Ok(manager.settings_view())
}

/// 校验自定义扩展 ID、持久化浏览器桥接设置并同步更新原生宿主清单与 HKCU 注册表。
#[tauri::command]
pub fn update_browser_bridge_settings(
    input: BrowserBridgeSettingsInput,
    manager: State<'_, BrowserBridgeManager>,
    locale: State<'_, LocaleManager>,
) -> Result<BrowserBridgeSettingsView, IwError> {
    manager.update_settings_for_locale(input, locale.resolved())
}

/// 在系统原生文件管理器中打开随应用分发的 `browser-clipper` 浏览器扩展目录。
#[tauri::command]
pub fn open_browser_extension_folder(
    app: tauri::AppHandle,
    manager: State<'_, BrowserBridgeManager>,
) -> Result<(), IwError> {
    manager.open_extension_folder(&app)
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

/// 将指定应用加入划词黑名单并立即隐藏浮窗。
#[tauri::command]
pub fn exclude_selection_app(
    process_name: String,
    app: tauri::AppHandle,
    selection: State<'_, SelectionCaptureManager>,
    overlay: State<'_, CaptureOverlayManager>,
) -> Result<SelectionCaptureSettingsView, IwError> {
    let view = selection.exclude_app(&app, &process_name)?;
    let _ = overlay.dismiss(&app);
    Ok(view)
}

/// 读取全局划词采集偏好、快捷键注册状态与平台权限状态。
#[tauri::command]
pub fn get_selection_capture_settings(
    app: tauri::AppHandle,
    selection: State<'_, SelectionCaptureManager>,
) -> Result<SelectionCaptureSettingsView, IwError> {
    Ok(selection.refresh_settings_view(&app))
}

/// 校验、热更新并持久化全局划词采集设置。
#[tauri::command]
pub fn update_selection_capture_settings(
    input: SelectionCaptureSettingsInput,
    app: tauri::AppHandle,
    selection: State<'_, SelectionCaptureManager>,
) -> Result<SelectionCaptureSettingsView, IwError> {
    selection.update_settings(&app, input)
}

/// 在 macOS 上打开「系统设置 → 隐私与安全性 → 辅助功能」（其他平台返回不支持）。
#[tauri::command]
pub fn open_selection_accessibility_settings() -> Result<(), IwError> {
    crate::selection::SelectionCaptureManager::open_accessibility_settings()
}

/// 打开系统原生多选文件对话框。
///
/// 对话框只返回用户显式选择的绝对路径；随后由前端逐个调用 `capture_file`，
/// 不在 Rust 侧读取或复制文件。取消选择返回空数组。
#[tauri::command]
pub async fn pick_files(
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
    locale: State<'_, LocaleManager>,
) -> Result<Vec<String>, IwError> {
    let _blur_guard = manager.suspend_blur_hide();
    pick_files_platform(&app, locale.resolved()).await
}

/// 打开系统原生文件夹选择对话框。
///
/// 纯窗口能力：只返回用户显式选择的单个目录绝对路径，取消返回 `None`。
#[tauri::command]
pub async fn pick_folder(
    app: tauri::AppHandle,
    manager: State<'_, QuickSearchManager>,
    locale: State<'_, LocaleManager>,
) -> Result<Option<String>, IwError> {
    let _blur_guard = manager.suspend_blur_hide();
    pick_folder_platform(&app, locale.resolved()).await
}

#[cfg(windows)]
async fn pick_files_platform(
    _app: &tauri::AppHandle,
    locale: Locale,
) -> Result<Vec<String>, IwError> {
    tauri::async_runtime::spawn_blocking(move || pick_files_blocking(locale))
        .await
        .map_err(|_| {
            IwError::internal("文件选择器异常终止。").with_detail("reason", "file_picker_aborted")
        })?
}

#[cfg(windows)]
async fn pick_folder_platform(
    _app: &tauri::AppHandle,
    locale: Locale,
) -> Result<Option<String>, IwError> {
    tauri::async_runtime::spawn_blocking(move || pick_folder_blocking(locale))
        .await
        .map_err(|_| {
            IwError::internal("文件夹选择器异常终止。")
                .with_detail("reason", "folder_picker_aborted")
        })?
}

#[cfg(windows)]
fn pick_files_blocking(locale: Locale) -> Result<Vec<String>, IwError> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
        OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    const BUFFER_LEN: usize = 64 * 1024;

    let mut file_buffer = vec![0u16; BUFFER_LEN];
    let mut filter: Vec<u16> = crate::locale::win_files_filter_utf16(locale);
    let mut title: Vec<u16> = crate::locale::picker_files_title(locale)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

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
fn pick_folder_blocking(locale: Locale) -> Result<Option<String>, IwError> {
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
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(|_| {
                    IwError::internal("无法打开系统文件夹选择器。")
                        .with_detail("reason", "folder_picker_open_failed")
                })?;
            let current_opts = dialog.GetOptions().map_err(|_| {
                IwError::internal("无法读取文件夹选择器选项。")
                    .with_detail("reason", "folder_picker_open_failed")
            })?;
            dialog
                .SetOptions(
                    current_opts
                        | FOS_PICKFOLDERS
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST
                        | FOS_NOCHANGEDIR,
                )
                .map_err(|_| {
                    IwError::internal("无法配置文件夹选择器。")
                        .with_detail("reason", "folder_picker_open_failed")
                })?;
            let title: Vec<u16> = crate::locale::picker_folder_title(locale)
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            match dialog.Show(None) {
                Ok(()) => {}
                Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(_) => return Ok(None),
            }
            let result = dialog.GetResult().map_err(|_| {
                IwError::internal("无法读取所选文件夹。")
                    .with_detail("reason", "folder_picker_read_failed")
            })?;
            let raw_path: PWSTR = result.GetDisplayName(SIGDN_FILESYSPATH).map_err(|_| {
                IwError::internal("无法解析所选文件夹路径。")
                    .with_detail("reason", "folder_picker_read_failed")
            })?;
            let selected = raw_path.to_string().map_err(|_| {
                IwError::internal("文件夹路径包含非法字符。")
                    .with_detail("reason", "folder_picker_invalid_path")
            })?;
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
    open_reason: &'static str,
    aborted_reason: &'static str,
    build: impl FnOnce(objc2::MainThreadMarker) -> T + Send + 'static,
) -> Result<T, IwError> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<T, IwError>>(1);
    app.run_on_main_thread(move || {
        let outcome = objc2::rc::autoreleasepool(|_| {
            objc2::MainThreadMarker::new()
                .ok_or_else(|| {
                    IwError::internal("选择器必须在主线程打开。").with_detail("reason", open_reason)
                })
                .map(|mtm| {
                    let ns_app = objc2_app_kit::NSApplication::sharedApplication(mtm);
                    #[allow(deprecated)]
                    ns_app.activateIgnoringOtherApps(true);
                    build(mtm)
                })
        });
        let _ = tx.send(outcome);
    })
    .map_err(|_| {
        IwError::internal(format!("无法在主线程打开{failure_label}。"))
            .with_detail("reason", open_reason)
    })?;

    tauri::async_runtime::spawn_blocking(move || {
        rx.recv().map_err(|_| {
            IwError::internal("选择器意外中断。").with_detail("reason", aborted_reason)
        })?
    })
    .await
    .map_err(|_| {
        IwError::internal(format!("{failure_label}异常终止。"))
            .with_detail("reason", aborted_reason)
    })?
}

#[cfg(target_os = "macos")]
async fn pick_files_platform(
    app: &tauri::AppHandle,
    locale: Locale,
) -> Result<Vec<String>, IwError> {
    run_macos_open_panel(
        app,
        "文件选择器",
        "file_picker_open_failed",
        "file_picker_aborted",
        move |mtm| {
            let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(true);
            let title =
                objc2_foundation::NSString::from_str(crate::locale::picker_files_title(locale));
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
        },
    )
    .await
}

#[cfg(target_os = "macos")]
async fn pick_folder_platform(
    app: &tauri::AppHandle,
    locale: Locale,
) -> Result<Option<String>, IwError> {
    run_macos_open_panel(
        app,
        "文件夹选择器",
        "folder_picker_open_failed",
        "folder_picker_aborted",
        move |mtm| {
            let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm);
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(false);
            let title =
                objc2_foundation::NSString::from_str(crate::locale::picker_folder_title(locale));
            panel.setTitle(Some(&title));

            if panel.runModal() != objc2_app_kit::NSModalResponseOK {
                return None;
            }

            panel
                .URL()
                .and_then(|url| url.path())
                .map(|path| path.to_string().trim().to_owned())
                .filter(|path| !path.is_empty())
        },
    )
    .await
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn pick_files_platform(
    _app: &tauri::AppHandle,
    _locale: Locale,
) -> Result<Vec<String>, IwError> {
    Err(
        IwError::unsupported_operation("当前平台不支持本机文件选择器。")
            .with_detail("reason", "file_picker_unsupported"),
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn pick_folder_platform(
    _app: &tauri::AppHandle,
    _locale: Locale,
) -> Result<Option<String>, IwError> {
    Err(
        IwError::unsupported_operation("当前平台不支持本机文件夹选择器。")
            .with_detail("reason", "folder_picker_unsupported"),
    )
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
