//! Folder capture, snapshot inspection, lazy directory tree, rescan/relocate,
//! child-file promotion and authorized OS file-manager reveal commands.

use std::sync::Arc;

use inflow_core::dto::{
    CaptureFolderInput, CaptureFolderResult, CapturePathResult, FolderEntryPageDto,
    FolderSnapshotView, ListFolderEntriesInput, OpenItemLocationInput, OpenItemUrlInput,
    PromoteFolderFileInput, PromoteFolderFileResult, RelocateFolderInput, RescanFolderResult,
};
use inflow_core::folder::ResolvedItemLocation;
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

/// 统一路径收入：自动分流常规文件（`capture_file`）与本地文件夹（`capture_folder`）。
#[tauri::command]
pub async fn capture_path(
    path: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<CapturePathResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.capture_path(&path, Some("desktop_drop".to_owned()))).await
}

/// 显式收入单个本地文件夹（原址引用模式 + 默认允许云端解读 + 入队目录分析）。
#[tauri::command]
pub async fn capture_folder(
    path: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureFolderResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || {
        core.capture_folder(CaptureFolderInput {
            path,
            source_app: Some("desktop_picker".to_owned()),
            enqueue_analyze: true,
            ..CaptureFolderInput::default()
        })
    })
    .await
}

/// 读取文件夹条目的最新快照、结构统计、分析报告、代表性图片预览与本机路径健康态。
#[tauri::command]
pub async fn get_folder_snapshot(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<FolderSnapshotView, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.get_folder_snapshot(&item_id)).await
}

/// 懒加载文件夹目录树节点或按关键词/类型检索已索引目录项。
#[tauri::command]
pub async fn list_folder_entries(
    input: ListFolderEntriesInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<FolderEntryPageDto, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.list_folder_entries(&input)).await
}

/// 触发已有文件夹条目的增量指纹校验与重新分析。
#[tauri::command]
pub async fn rescan_folder(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<RescanFolderResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.rescan_folder(&item_id)).await
}

/// 原文件夹移动或改名后重新绑定路径，保留原 `itemId`、关联与叙事。
#[tauri::command]
pub async fn relocate_folder(
    input: RelocateFolderInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<RescanFolderResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.relocate_folder(&input)).await
}

/// 将文件夹内单个子文件单独收入信息库，并自动建立关联回链。
#[tauri::command]
pub async fn promote_folder_file(
    input: PromoteFolderFileInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<PromoteFolderFileResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.promote_folder_file(&input)).await
}

/// 在本机文件管理器中打开条目目录或高亮定位指定子文件。
///
/// 路径严格由 `IwCore::resolve_item_location` 按数据库内已持久化记录并校验边界后
/// 解析，绝不直接接受未校验路径，且在 Windows 下通过原生 Win32 Shell API 调用。
#[tauri::command]
pub async fn open_item_location(
    input: OpenItemLocationInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<(), IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || {
        let resolved = core.resolve_item_location(&input)?;
        reveal_in_file_manager(&resolved)
    })
    .await
}

/// 用系统默认程序打开条目对应的本机文件或目录。
///
/// 路径同样严格由 `IwCore::resolve_item_location` 按数据库内已持久化记录解析并校验边界：
/// 文件交给系统默认程序（ShellExecute `open`），目录在资源管理器中打开。
#[tauri::command]
pub async fn open_item_with_default_app(
    input: OpenItemLocationInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<(), IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || {
        let resolved = core.resolve_item_location(&input)?;
        open_with_default_app(&resolved)
    })
    .await
}

/// 在本机文件管理器中打开父目录并选中条目本身。
///
/// 与 `open_item_location` 的区别：文件夹条目不在它自己的窗口里打开，而是在其父目录中
/// 选中，让卡片上的「打开」与「定位」对文件夹也有不同语义。
#[tauri::command]
pub async fn reveal_item_in_file_manager(
    input: OpenItemLocationInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<(), IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || {
        let resolved = core.resolve_item_location(&input)?;
        select_in_file_manager(&resolved)
    })
    .await
}

/// 在系统默认浏览器中打开已收入网页条目的 HTTP(S) 原始链接。
#[tauri::command]
pub async fn open_item_url(
    input: OpenItemUrlInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<(), IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || {
        let url = core.resolve_item_url(&input.item_id)?;
        open_external_url(&url)
    })
    .await
}

#[cfg(any(windows, target_os = "macos"))]
fn reveal_in_file_manager(location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    match location {
        ResolvedItemLocation::Directory(dir) => shell_open(
            dir,
            "无法在文件管理器中打开该目录。",
            "shell_open_dir_failed",
        ),
        ResolvedItemLocation::SelectTarget(target) => shell_select(target),
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn open_with_default_app(location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    shell_open(
        target_path(location),
        "无法用系统默认程序打开该文件。",
        "shell_open_file_failed",
    )
}

#[cfg(any(windows, target_os = "macos"))]
fn select_in_file_manager(location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    shell_select(target_path(location))
}

/// 两种已解析位置各自指向的本机路径：目录根本身，或需要在父目录中选中的目标。
#[cfg(any(windows, target_os = "macos"))]
fn target_path(location: &ResolvedItemLocation) -> &std::path::Path {
    match location {
        ResolvedItemLocation::Directory(dir) => dir,
        ResolvedItemLocation::SelectTarget(target) => target,
    }
}

/// Open an existing local directory using the OS file manager (`ShellExecuteW` / `NSWorkspace`).
pub(crate) fn open_directory(path: &std::path::Path, failure: &str) -> inflow_core::Result<()> {
    if !path.is_dir() {
        return Err(
            IwError::new(inflow_core::ErrorCode::FilesystemError, failure)
                .with_detail("reason", "shell_open_dir_failed"),
        );
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        shell_open(path, failure, "shell_open_dir_failed")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = failure;
        Err(
            IwError::unsupported_operation("当前平台暂不支持自动打开本机文件管理器。")
                .with_detail("reason", "shell_unsupported"),
        )
    }
}

#[cfg(windows)]
fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    value.encode_wide().chain(std::iter::once(0)).collect()
}

/// 验证目标确为 `http://` / `https://` 后交由系统默认浏览器打开。
fn validate_external_http_url(url: &str) -> inflow_core::Result<()> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(
            IwError::security_violation("仅支持通过系统浏览器打开 HTTP(S) 网页链接。")
                .with_detail("reason", "url_scheme_not_http"),
        );
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn open_external_url(url: &str) -> inflow_core::Result<()> {
    validate_external_http_url(url)?;
    shell_open_os_str(
        std::ffi::OsStr::new(url),
        "无法在系统默认浏览器中打开该网页。",
        "shell_open_url_failed",
    )
}

#[cfg(target_os = "macos")]
pub(crate) fn open_external_url(url: &str) -> inflow_core::Result<()> {
    validate_external_http_url(url)?;
    objc2::rc::autoreleasepool(|_| {
        let raw = objc2_foundation::NSString::from_str(url);
        let ns_url = objc2_foundation::NSURL::URLWithString(&raw).ok_or_else(|| {
            IwError::new(
                inflow_core::ErrorCode::FilesystemError,
                "无法解析要打开的网页链接。",
            )
            .with_detail("reason", "url_invalid")
        })?;
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        if !workspace.openURL(&ns_url) {
            return Err(IwError::new(
                inflow_core::ErrorCode::FilesystemError,
                "无法在系统默认浏览器中打开该网页。",
            )
            .with_detail("reason", "shell_open_url_failed"));
        }
        Ok(())
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn open_external_url(url: &str) -> inflow_core::Result<()> {
    validate_external_http_url(url)?;
    Err(
        IwError::unsupported_operation("当前平台暂不支持自动打开外部链接。")
            .with_detail("reason", "shell_open_url_unsupported"),
    )
}

/// ShellExecute `open`：目录在资源管理器中打开，文件或网页交给系统默认程序。
#[cfg(windows)]
fn shell_open(
    path: &std::path::Path,
    failure: &str,
    reason: &'static str,
) -> inflow_core::Result<()> {
    shell_open_os_str(path.as_os_str(), failure, reason)
}

#[cfg(windows)]
fn shell_open_os_str(
    target: &std::ffi::OsStr,
    failure: &str,
    reason: &'static str,
) -> inflow_core::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target_w = wide(target);
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        return Err(
            IwError::new(inflow_core::ErrorCode::FilesystemError, failure)
                .with_detail("reason", reason),
        );
    }
    Ok(())
}

/// 打开目标所在父目录并选中目标本身（`SHOpenFolderAndSelectItems`）。
#[cfg(windows)]
fn shell_select(path: &std::path::Path) -> inflow_core::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};

    let path_w = wide(path.as_os_str());
    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let pidl = ILCreateFromPathW(PCWSTR(path_w.as_ptr()));
        if pidl.is_null() {
            if com_hr.is_ok() {
                CoUninitialize();
            }
            return Err(IwError::new(
                inflow_core::ErrorCode::FilesystemError,
                "无法在资源管理器中定位该文件。",
            )
            .with_detail("reason", "shell_reveal_failed"));
        }
        let open_res = SHOpenFolderAndSelectItems(pidl, None, 0);
        ILFree(Some(pidl));
        if com_hr.is_ok() {
            CoUninitialize();
        }
        open_res.map_err(|_| {
            IwError::new(
                inflow_core::ErrorCode::FilesystemError,
                "无法在资源管理器中定位该文件。",
            )
            .with_detail("reason", "shell_reveal_failed")
        })
    }
}

#[cfg(target_os = "macos")]
fn shell_open(
    path: &std::path::Path,
    failure: &str,
    reason: &'static str,
) -> inflow_core::Result<()> {
    objc2::rc::autoreleasepool(|_| {
        let ns_path = objc2_foundation::NSString::from_str(&path.to_string_lossy());
        let url = objc2_foundation::NSURL::fileURLWithPath_isDirectory(&ns_path, path.is_dir());
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        if !workspace.openURL(&url) {
            return Err(
                IwError::new(inflow_core::ErrorCode::FilesystemError, failure)
                    .with_detail("reason", reason),
            );
        }
        Ok(())
    })
}

#[cfg(target_os = "macos")]
fn shell_select(path: &std::path::Path) -> inflow_core::Result<()> {
    objc2::rc::autoreleasepool(|_| {
        let ns_path = objc2_foundation::NSString::from_str(&path.to_string_lossy());
        let url = objc2_foundation::NSURL::fileURLWithPath_isDirectory(&ns_path, path.is_dir());
        let urls = objc2_foundation::NSArray::from_slice(&[&*url]);
        let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
        workspace.activateFileViewerSelectingURLs(&urls);
        Ok(())
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn reveal_in_file_manager(_location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    Err(
        IwError::unsupported_operation("当前平台暂不支持自动打开本机文件管理器。")
            .with_detail("reason", "shell_unsupported"),
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
fn open_with_default_app(_location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    Err(
        IwError::unsupported_operation("当前平台暂不支持用系统默认程序打开文件。")
            .with_detail("reason", "shell_open_file_unsupported"),
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
fn select_in_file_manager(_location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    Err(
        IwError::unsupported_operation("当前平台暂不支持自动打开本机文件管理器。")
            .with_detail("reason", "shell_unsupported"),
    )
}
