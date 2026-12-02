//! Library commands: capture, search, category reads, read one item and
//! soft-delete one item.

use std::sync::Arc;

use iw_core::dto::{
    CaptureFileResult, CaptureTextInput, CaptureTextResult, CategorySummary, DeleteItemResult,
    LibraryItem, SearchItemsResult,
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
    category: Option<String>,
    core: State<'_, Arc<IwCore>>,
) -> Result<SearchItemsResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || search_page(&core, &query, limit, category.as_deref())).await
}

/// Every category that still has a visible item, with its real count.
///
/// The list comes from one core snapshot and is ordered `count DESC, name ASC`;
/// reading it never parses a document or calls a model.
#[tauri::command]
pub async fn list_categories(
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<CategorySummary>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_list_categories()).await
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

    fn set_category(core: &IwCore, item_id: &str, category: &str) {
        let revision = core
            .get_item(item_id)
            .expect("read the item")
            .expect("the captured item")
            .revision;
        let mut patch = serde_json::Map::new();
        patch.insert("category".to_owned(), serde_json::json!(category));
        core.update_item(item_id, revision, &patch)
            .expect("set the category");
    }

    #[test]
    fn list_categories_command_returns_real_counts_and_excludes_deleted_items() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));

        let empty = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_list_categories()
        }))
        .expect("the category list of an empty library");
        assert!(empty.is_empty(), "no items means no categories");

        let mut ids = Vec::new();
        for text in ["分类一", "分类二", "分类三", "分类四", "分类五"] {
            ids.push(core.capture_text(input(text)).expect("capture").item.id);
        }
        // Three items move to 项目, two keep the classifier's 笔记, and the first
        // one is soft-deleted afterwards: it must not be counted.
        for id in &ids[2..] {
            set_category(&core, id, "项目");
        }
        tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let id = ids[0].clone();
            move || core.desktop_delete_item(&id)
        }))
        .expect("soft-delete the first item");

        let categories = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_list_categories()
        }))
        .expect("the category list");
        let names: Vec<&str> = categories.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["项目", "笔记"], "count DESC, then name ASC");
        assert_eq!(categories[0].count, 3);
        assert_eq!(categories[1].count, 1, "the deleted item is not counted");
        let wire = serde_json::to_value(&categories).expect("serialize the categories");
        assert_eq!(
            wire,
            serde_json::json!([
                { "name": "项目", "count": 3 },
                { "name": "笔记", "count": 1 }
            ])
        );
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
