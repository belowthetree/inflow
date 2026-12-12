//! Folder capture, snapshot inspection, lazy directory tree, rescan/relocate,
//! child-file promotion and authorized OS file-manager reveal commands.

use std::sync::Arc;

use inflow_core::dto::{
    CaptureFolderInput, CaptureFolderResult, CapturePathResult, FolderEntryPageDto,
    FolderSnapshotView, ListFolderEntriesInput, OpenItemLocationInput, PromoteFolderFileInput,
    PromoteFolderFileResult, RelocateFolderInput, RescanFolderResult,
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

#[cfg(windows)]
fn reveal_in_file_manager(location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    match location {
        ResolvedItemLocation::Directory(dir) => {
            let verb: Vec<u16> = "open\0".encode_utf16().collect();
            let path_w = wide(dir.as_os_str());
            let result = unsafe {
                ShellExecuteW(
                    None,
                    PCWSTR(verb.as_ptr()),
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (result.0 as isize) <= 32 {
                return Err(IwError::new(
                    inflow_core::ErrorCode::FilesystemError,
                    "无法在资源管理器中打开该目录。",
                ));
            }
            Ok(())
        }
        ResolvedItemLocation::SelectTarget(target) => {
            let path_w = wide(target.as_os_str());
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
                    ));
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
                })
            }
        }
    }
}

#[cfg(not(windows))]
fn reveal_in_file_manager(_location: &ResolvedItemLocation) -> inflow_core::Result<()> {
    Err(IwError::unsupported_operation(
        "当前平台暂不支持自动打开本机文件管理器。",
    ))
}
