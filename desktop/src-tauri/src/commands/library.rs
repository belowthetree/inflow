//! Library commands: capture, search, read and soft-delete one item.

use std::sync::Arc;

use iw_core::dto::{
    CaptureFileResult, CaptureTextInput, CaptureTextResult, DeleteItemResult, LibraryItem,
    SearchItemsResult,
};
use iw_core::{IwCore, IwError};
use tauri::State;

use crate::support::{capture_file_input, run_core_blocking, search_page};

#[tauri::command]
pub async fn capture_text(
    input: CaptureTextInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureTextResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.capture_text(input)).await
}

#[tauri::command]
pub async fn capture_file(
    path: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureFileResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.capture_file(capture_file_input(path))).await
}

#[tauri::command]
pub async fn search_items(
    query: String,
    limit: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<SearchItemsResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || search_page(&core, &query, limit)).await
}

#[tauri::command]
pub async fn get_item(
    id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<Option<LibraryItem>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.get_item(&id)).await
}

/// 软删除一个条目：条目从列表/搜索/详情隐藏，派生关联与 Agent 叙事成员同步清理。
///
/// 对象文件、文档与索引保留以便恢复；未知或已删除的条目保持核心的稳定错误码，
/// 非法 id 是 `validation_error`，两者的错误对象原样透传。
#[tauri::command]
pub async fn delete_item(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<DeleteItemResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_delete_item(&item_id)).await
}

#[cfg(test)]
mod library_tests {
    use std::sync::Arc;

    use iw_core::dto::CaptureTextInput;
    use iw_core::IwCore;
    use iw_testkit::TempDataDir;

    use crate::support::run_core_blocking;

    fn open_core(dir: &TempDataDir) -> IwCore {
        IwCore::open(Some(dir.path())).expect("open the embedded core")
    }

    fn input(text: &str) -> CaptureTextInput {
        CaptureTextInput {
            text: text.to_owned(),
            title: None,
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        }
    }

    #[test]
    fn delete_item_command_returns_the_camel_case_result_and_passes_errors_through() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let captured = core
            .capture_text(input("删除命令测试正文。"))
            .expect("capture the note");
        let item_id = captured.item.id.clone();

        let deleted = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let id = item_id.clone();
            move || core.desktop_delete_item(&id)
        }))
        .expect("delete through the blocking pool");
        assert_eq!(deleted.item_id, item_id);
        let wire = serde_json::to_value(&deleted).expect("serialize the delete result");
        assert_eq!(wire, serde_json::json!({ "itemId": item_id }));
        assert!(core
            .get_item(&item_id)
            .expect("get the deleted item")
            .is_none());

        // A second deletion and a malformed id keep the core's stable codes.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let id = item_id.clone();
            move || core.desktop_delete_item(&id)
        }))
        .expect_err("a second delete is item_not_found");
        assert_eq!(error.code().as_str(), "item_not_found");

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_delete_item("not-an-id")
        }))
        .expect_err("a malformed id is validation_error");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "item_id");
    }
}
