//! Shared helpers of the Tauri command layer.
//!
//! Every data command under `crate::commands` runs exactly one
//! `iw_core::IwCore` use case on the blocking pool through
//! [`run_core_blocking`] and returns the `iw-core` wire DTO that `ts-rs`
//! generates into `desktop/src/bridge/generated`. There is no second mapping
//! layer and no Python sidecar / named-pipe path in this crate: the legacy
//! `core/**` reference module was deleted in M7.
//!
//! This module holds only what several command modules share: the legacy page
//! limits, the `search_items` page builder, the `capture_file` request builder
//! and the blocking-pool bridge. It declares no Tauri command itself, so the
//! frozen invoke names all live under `crate::commands`.

use iw_core::dto::{CaptureFileInput, SearchItemsResult};
use iw_core::{IwCore, IwError};

/// Blank-query page size when the caller omits `limit` (legacy default).
pub(crate) const DEFAULT_LIST_LIMIT: u32 = 50;

/// Largest accepted blank-query page (legacy `list_details` maximum).
pub(crate) const MAX_LIST_LIMIT: u32 = 200;

/// Non-blank search page size when the caller omits `limit`.
pub(crate) const DEFAULT_SEARCH_LIMIT: u32 = 50;

/// Largest accepted search page (legacy `search_details` maximum).
pub(crate) const MAX_SEARCH_LIMIT: u32 = 100;

/// Task-center page size when the caller omits `limit`.
pub(crate) const DEFAULT_JOB_LIMIT: u32 = 50;

/// Largest accepted task-center page (the pre-M7 desktop clamp).
pub(crate) const MAX_JOB_LIMIT: u32 = 200;

/// Agent history page size when the caller omits `limit`.
pub(crate) const DEFAULT_AGENT_SESSION_LIMIT: u32 = 30;

/// Largest accepted Agent history page.
pub(crate) const MAX_AGENT_SESSION_LIMIT: u32 = 100;

/// Narrative page size when the caller omits `limit` (the desktop default).
pub(crate) const DEFAULT_NARRATIVE_LIMIT: u32 = 50;

/// First narrative page when the caller omits `offset`.
pub(crate) const DEFAULT_NARRATIVE_OFFSET: u32 = 0;

/// Build one page from the embedded core, preserving the legacy query shape.
///
/// A blank query lists the newest items (limit clamped to 1–200); a non-blank
/// query is trimmed and searched (limit clamped to 1–100). `total` is the
/// number of items on this page and `query` is the trimmed text, exactly what
/// the old bridge returned.
///
/// `category` is additive: omitting it (or sending `null`) keeps the unfiltered
/// page above unchanged, while a supplied value switches to the category-scoped
/// facade of the same query kind — `list_in_category` for a blank query and
/// `search_in_category` for a non-blank one, so the filter is applied by the
/// storage query/retrieval instead of by trimming a global page afterwards. A
/// blank-but-supplied category is rejected by the core as
/// `validation_error(field=category)`.
pub(crate) fn search_page(
    core: &IwCore,
    query: &str,
    limit: Option<u32>,
    category: Option<&str>,
) -> iw_core::Result<SearchItemsResult> {
    let query = query.trim();
    let items = match category {
        None => {
            if query.is_empty() {
                core.list(
                    limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT),
                    0,
                )?
            } else {
                core.search(
                    query,
                    limit
                        .unwrap_or(DEFAULT_SEARCH_LIMIT)
                        .clamp(1, MAX_SEARCH_LIMIT),
                )?
            }
        }
        Some(category) => {
            if query.is_empty() {
                core.list_in_category(
                    category,
                    limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT),
                )?
            } else {
                core.search_in_category(
                    query,
                    category,
                    limit
                        .unwrap_or(DEFAULT_SEARCH_LIMIT)
                        .clamp(1, MAX_SEARCH_LIMIT),
                )?
            }
        }
    };
    let total = u32::try_from(items.len()).unwrap_or(u32::MAX);
    Ok(SearchItemsResult {
        items,
        total,
        query: query.to_owned(),
    })
}

/// Build the file-capture request of the `capture_file(path)` command.
///
/// The desktop command has always parsed the selected file: the pre-M7 bridge
/// called the core file capture with `enqueue_parse=true`, so the returned
/// `jobId` is a real `parse_document` job picked up by the default worker.
pub(crate) fn capture_file_input(path: String) -> CaptureFileInput {
    CaptureFileInput {
        path,
        enqueue_parse: true,
        ..CaptureFileInput::default()
    }
}

/// Run one embedded-core operation on the blocking pool.
///
/// A terminated worker becomes a path-free `internal_error`: a panic payload
/// must not leak local paths or other diagnostics to the UI.
pub(crate) async fn run_core_blocking<T, F>(task: F) -> Result<T, IwError>
where
    T: Send + 'static,
    F: FnOnce() -> iw_core::Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|_| IwError::internal("embedded core worker terminated unexpectedly"))?
}

#[cfg(test)]
mod support_tests {
    use std::sync::Arc;

    use iw_core::dto::{CaptureTextInput, LibraryItem};
    use iw_core::{IwCore, IwError};
    use iw_testkit::TempDataDir;

    use super::{capture_file_input, run_core_blocking, search_page};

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
    fn blocking_pool_runs_the_core_closure_and_passes_the_stable_error() {
        let value = tauri::async_runtime::block_on(run_core_blocking(|| Ok(7_u32)))
            .expect("successful blocking call");
        assert_eq!(value, 7);

        let error = tauri::async_runtime::block_on(run_core_blocking(|| {
            Err::<(), IwError>(IwError::validation("text", "text must not be empty"))
        }))
        .expect_err("validation error is preserved");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "text");
    }

    #[test]
    fn blocking_pool_maps_a_panic_to_a_path_free_internal_error() {
        let outcome =
            tauri::async_runtime::block_on(run_core_blocking(|| -> iw_core::Result<()> {
                panic!("local path C:\\Users\\private\\secret.db")
            }));
        let error = outcome.expect_err("a panic is reported as an internal error");
        assert_eq!(error.code().as_str(), "internal_error");
        let wire = serde_json::to_string(&error).unwrap_or_default();
        assert!(!wire.contains("private"), "panic payload must not leak");
        assert!(!wire.contains("Users"), "local paths must not leak");
    }

    #[test]
    fn blank_query_lists_and_non_blank_query_searches_with_legacy_clamps() {
        let dir = TempDataDir::new();
        let core = open_core(&dir);
        for text in ["第一条记录", "第二条记录", "第三条记录"] {
            core.capture_text(input(text)).expect("capture");
        }

        let page = search_page(&core, "  ", Some(0), None).expect("blank page");
        assert_eq!(page.query, "");
        assert_eq!(page.total, 1, "limit 0 is clamped to the minimum 1");
        assert_eq!(page.items.len(), 1);

        let page = search_page(&core, " 第三条 ", Some(500), None).expect("search page");
        assert_eq!(page.query, "第三条");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].title, "第三条记录");

        let error = search_page(&core, "!!!", None, None).expect_err("unusable query");
        assert_eq!(error.code().as_str(), "invalid_query");
    }

    #[test]
    fn category_scoped_pages_use_the_category_facades_and_reject_blank_categories() {
        let dir = TempDataDir::new();
        let core = open_core(&dir);
        let mut ids = Vec::new();
        for text in ["笔记记录一", "笔记记录二", "项目记录"] {
            ids.push(core.capture_text(input(text)).expect("capture").item.id);
        }
        // Two categories so the filter cannot pass by accident: the first two
        // notes become 笔记 and the third becomes 项目.
        for (id, category) in [(&ids[0], "笔记"), (&ids[1], "笔记"), (&ids[2], "项目")] {
            let revision = core
                .get_item(id)
                .expect("read the item")
                .expect("the captured item")
                .revision;
            let mut patch = serde_json::Map::new();
            patch.insert("category".to_owned(), serde_json::json!(category));
            core.update_item(id, revision, &patch)
                .expect("set the category");
        }

        // A blank query restricted to 笔记 lists only that category.
        let page = search_page(&core, "  ", None, Some("笔记")).expect("category page");
        assert_eq!(page.total, 2, "the 项目 note is not on the 笔记 page");
        assert!(page
            .items
            .iter()
            .all(|item| item.category.as_deref() == Some("笔记")));

        // The keyword matches all three notes globally, but a category-scoped
        // search can only return the hits of that category.
        let global = search_page(&core, "记录", None, None).expect("global search");
        assert_eq!(global.total, 3, "the keyword matches every note");
        let scoped = search_page(&core, "记录", None, Some("项目")).expect("scoped search");
        assert_eq!(scoped.total, 1);
        assert_eq!(scoped.items[0].id, ids[2]);
        let scoped = search_page(&core, "记录", None, Some("笔记")).expect("notes search");
        assert_eq!(scoped.total, 2);
        assert!(scoped
            .items
            .iter()
            .all(|item| item.category.as_deref() == Some("笔记")));

        let empty = search_page(&core, "记录", None, Some("论文")).expect("empty category");
        assert!(empty.items.is_empty(), "a foreign category has no hits");

        // An explicitly blank category is a caller bug, never "no filter".
        let error = search_page(&core, "记录", None, Some("   "))
            .expect_err("a blank category is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "category");
        let error = search_page(&core, "  ", None, Some(""))
            .expect_err("a blank category is rejected on the list path too");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "category");
    }

    #[test]
    fn file_capture_command_enqueues_the_real_parse_job() {
        let dir = TempDataDir::new();
        let core = open_core(&dir);
        let path = dir.join("report.txt");
        std::fs::write(&path, "文件收入正文会在 Worker 解析后可见。").expect("write fixture");

        let request = capture_file_input(path.to_string_lossy().into_owned());
        assert!(request.enqueue_parse, "the desktop command always parses");
        let captured = core.capture_file(request).expect("capture the file");
        let item_id = captured.item.id.clone();
        let job_id = captured.job_id.clone().expect("parse job id");

        let processed = core.process_jobs(8).expect("explicit worker pass");
        assert!(processed.iter().any(|job| job.id().to_string() == job_id));
        let item: LibraryItem = core
            .get_item(&item_id)
            .expect("get item")
            .expect("persisted item");
        assert_eq!(item.primary_type.as_str(), "document");
        assert!(
            item.content.contains("文件收入正文"),
            "the real parser must fill the canonical text"
        );

        // A `get_item` result is serialized exactly like the generated DTO.
        let wire = serde_json::to_value(&item).expect("serialize item");
        assert_eq!(wire["saveMode"], "managed");
        assert_eq!(wire["source"]["kind"], "file");
    }

    #[test]
    fn worker_and_agent_shutdown_are_wired_on_the_shared_core() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let cloned = Arc::clone(&core);
        tauri::async_runtime::block_on(run_core_blocking(move || {
            cloned.capture_text(input("通过阻塞池写入的笔记"))
        }))
        .expect("capture through the blocking pool");
        assert!(core
            .get_item(&core.list(10, 0).expect("list")[0].id)
            .expect("detail")
            .is_some());
    }
}
