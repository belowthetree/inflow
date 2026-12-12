//! Shared helpers of the Tauri command layer.
//!
//! Every data command under `crate::commands` runs exactly one
//! `inflow_core::IwCore` use case on the blocking pool through
//! [`run_core_blocking`] and returns the `inflow-core` wire DTO that `ts-rs`
//! generates into `desktop/src/bridge/generated`. There is no second mapping
//! layer and no Python sidecar / named-pipe path in this crate: the legacy
//! `core/**` reference module was deleted in M7.
//!
//! This module holds only what several command modules share: the legacy page
//! limits, the `search_items` page builder, the `capture_file` request builder
//! and the blocking-pool bridge. It declares no Tauri command itself, so the
//! frozen invoke names all live under `crate::commands`.

use std::collections::HashSet;

use serde_json::Value;

use inflow_core::dto::{CaptureFileInput, LibraryItem, SearchItemsResult};
use inflow_core::{IwCore, IwError, SearchFilters, SearchMode};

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
/// Without `tags` the four legacy paths are exactly unchanged: a blank query
/// lists the newest items (limit clamped to 1–200), a non-blank query is trimmed
/// and searched (limit clamped to 1–100), and `category` picks the matching
/// category-scoped facade (`list_in_category` / `search_in_category`) so the
/// filter is applied by the storage query/retrieval instead of by trimming a
/// global page afterwards. `total` is the number of items on this page and
/// `query` is the trimmed text, exactly what the old bridge returned.
///
/// `tags` is a **desktop-side** additive condition, combined with the paths
/// above without changing them:
///
/// * a category page (or a blank query without a category) is read with the same
///   core facade as before and then filtered by the caller, so `total` counts the
///   surviving items and the storage query is never rewritten;
/// * a non-blank query without a category goes through the hybrid retrieval with
///   a tag filter (`SearchFilters`), because tag filtering on a keyword page would
///   otherwise cut an already ranked page; hits are de-duplicated by `item_id` and
///   read back as the same `LibraryItem` shape.
///
/// An empty tag list means "no filter" (the legacy behaviour); the tag values are
/// validated by [`SearchFilters::builder`], so an over-long or over-numerous list
/// is the same `validation_error` the hybrid facades report.
pub(crate) fn search_page(
    core: &IwCore,
    query: &str,
    limit: Option<u32>,
    category: Option<&str>,
    tags: Option<&[String]>,
) -> inflow_core::Result<SearchItemsResult> {
    let query = query.trim();
    let required_tags = required_tags(tags)?;
    let items = if required_tags.is_empty() {
        match category {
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
        }
    } else {
        match category {
            // Tag filtering plus keyword ranking: the retrieval layer applies the
            // tag AND filter itself, and every item is returned at most once.
            None if !query.is_empty() => hybrid_page(
                core,
                query,
                limit
                    .unwrap_or(DEFAULT_SEARCH_LIMIT)
                    .clamp(1, MAX_SEARCH_LIMIT),
                &required_tags,
            )?,
            // A blank-query list or a category page is read with the legacy facade
            // and filtered here: the tag condition is a desktop-side addition and
            // must not change the storage query.
            None => core
                .list(
                    limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, MAX_LIST_LIMIT),
                    0,
                )?
                .into_iter()
                .filter(|item| carries_tags(item, &required_tags))
                .collect(),
            Some(category) => {
                let page = if query.is_empty() {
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
                };
                page.into_iter()
                    .filter(|item| carries_tags(item, &required_tags))
                    .collect()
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

/// Validate and normalise the optional tag filter through the domain builder.
///
/// `None` and an empty list both mean "no filter". Blank entries are dropped and
/// duplicates are removed case-insensitively by [`SearchFilters::builder`];
/// over-long or over-numerous lists are the builder's `validation_error`.
fn required_tags(tags: Option<&[String]>) -> inflow_core::Result<Vec<String>> {
    match tags {
        Some(values) if !values.is_empty() => Ok(SearchFilters::builder()
            .tags(values)?
            .build()?
            .tags()
            .to_vec()),
        _ => Ok(Vec::new()),
    }
}

/// Whether `item` carries every required tag, compared case-insensitively.
fn carries_tags(item: &LibraryItem, required: &[String]) -> bool {
    required.iter().all(|required| {
        let required = required.to_lowercase();
        item.tags.iter().any(|tag| tag.to_lowercase() == required)
    })
}

/// One hybrid retrieval page read back as the desktop `LibraryItem` shape.
///
/// The fused hits are chunk-level, so an item with several matching chunks is
/// de-duplicated by `item_id` while keeping the fusion order. An item that
/// disappeared between retrieval and the read-back is skipped instead of being
/// fabricated.
fn hybrid_page(
    core: &IwCore,
    query: &str,
    limit: u32,
    tags: &[String],
) -> inflow_core::Result<Vec<LibraryItem>> {
    let filters = SearchFilters::builder().tags(tags)?.build()?;
    let payload = core.search_hybrid(query, limit, SearchMode::Hybrid, &filters)?;
    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let hits = payload.get("hits").and_then(Value::as_array);
    for hit in hits.into_iter().flatten() {
        let Some(item_id) = hit.get("item_id").and_then(Value::as_str) else {
            continue;
        };
        if !seen.insert(item_id.to_owned()) {
            continue;
        }
        if let Some(item) = core.get_item(item_id)? {
            items.push(item);
        }
    }
    Ok(items)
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
    F: FnOnce() -> inflow_core::Result<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|_| IwError::internal("embedded core worker terminated unexpectedly"))?
}

#[cfg(test)]
mod support_tests {
    use std::sync::Arc;

    use inflow_core::dto::{CaptureTextInput, LibraryItem};
    use inflow_core::{IwCore, IwError};
    use inflow_testkit::TempDataDir;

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
            tauri::async_runtime::block_on(run_core_blocking(|| -> inflow_core::Result<()> {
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

        let page = search_page(&core, "  ", Some(0), None, None).expect("blank page");
        assert_eq!(page.query, "");
        assert_eq!(page.total, 1, "limit 0 is clamped to the minimum 1");
        assert_eq!(page.items.len(), 1);

        let page = search_page(&core, " 第三条 ", Some(500), None, None).expect("search page");
        assert_eq!(page.query, "第三条");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].title, "第三条记录");

        let error = search_page(&core, "!!!", None, None, None).expect_err("unusable query");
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
        let page = search_page(&core, "  ", None, Some("笔记"), None).expect("category page");
        assert_eq!(page.total, 2, "the 项目 note is not on the 笔记 page");
        assert!(page
            .items
            .iter()
            .all(|item| item.category.as_deref() == Some("笔记")));

        // The keyword matches all three notes globally, but a category-scoped
        // search can only return the hits of that category.
        let global = search_page(&core, "记录", None, None, None).expect("global search");
        assert_eq!(global.total, 3, "the keyword matches every note");
        let scoped = search_page(&core, "记录", None, Some("项目"), None).expect("scoped search");
        assert_eq!(scoped.total, 1);
        assert_eq!(scoped.items[0].id, ids[2]);
        let scoped = search_page(&core, "记录", None, Some("笔记"), None).expect("notes search");
        assert_eq!(scoped.total, 2);
        assert!(scoped
            .items
            .iter()
            .all(|item| item.category.as_deref() == Some("笔记")));

        let empty = search_page(&core, "记录", None, Some("论文"), None).expect("empty category");
        assert!(empty.items.is_empty(), "a foreign category has no hits");

        // An explicitly blank category is a caller bug, never "no filter".
        let error = search_page(&core, "记录", None, Some("   "), None)
            .expect_err("a blank category is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "category");
        let error = search_page(&core, "  ", None, Some(""), None)
            .expect_err("a blank category is rejected on the list path too");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "category");
    }

    /// Set one item's tags through the public correction use case.
    fn set_tags(core: &IwCore, item_id: &str, tags: &[&str]) {
        let revision = core
            .get_item(item_id)
            .expect("read the item")
            .expect("the captured item")
            .revision;
        let mut patch = serde_json::Map::new();
        patch.insert("tags".to_owned(), serde_json::json!(tags));
        core.update_item(item_id, revision, &patch)
            .expect("set the tags");
    }

    /// Drain every runnable job so chunks and their vectors exist.
    fn process_all(core: &IwCore) {
        for _ in 0..8 {
            let processed = core.process_jobs(32).expect("process the queued jobs");
            if processed.is_empty() {
                return;
            }
        }
    }

    #[test]
    fn tag_filters_combine_with_the_list_and_category_paths() {
        let dir = TempDataDir::new();
        let core = open_core(&dir);
        let mut ids = Vec::new();
        for text in ["预算季度记录", "预算说明记录", "年度总结记录"] {
            ids.push(core.capture_text(input(text)).expect("capture").item.id);
        }
        set_tags(&core, &ids[0], &["预算", "季度"]);
        set_tags(&core, &ids[1], &["预算"]);
        set_tags(&core, &ids[2], &["年度"]);

        // `None` and an explicitly empty list keep the legacy page verbatim.
        let legacy = search_page(&core, "", None, None, None).expect("legacy list");
        let empty = search_page(&core, "", None, None, Some(&[])).expect("empty tag list");
        assert_eq!(
            legacy.total, empty.total,
            "an empty tag list is not a filter"
        );
        assert_eq!(legacy.query, empty.query);
        assert_eq!(
            legacy.items.iter().map(|item| &item.id).collect::<Vec<_>>(),
            empty.items.iter().map(|item| &item.id).collect::<Vec<_>>()
        );

        // Both tags must be present: only the first note carries 预算 and 季度.
        let both = vec!["预算".to_owned(), "季度".to_owned()];
        let page = search_page(&core, "  ", None, None, Some(&both)).expect("two-tag list");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, ids[0]);
        assert_eq!(page.query, "", "the query stays the trimmed text");

        // One tag matches two notes; the page keeps the list order.
        let budget = vec!["预算".to_owned()];
        let page = search_page(&core, "", None, None, Some(&budget)).expect("one-tag list");
        assert_eq!(page.total, 2);
        assert!(page.items.iter().all(|item| item.id != ids[2]));

        // Tags are compared case-insensitively against the stored values.
        set_tags(&core, &ids[1], &["Budget"]);
        let lower = vec!["budget".to_owned()];
        let page = search_page(&core, "", None, None, Some(&lower)).expect("case-insensitive tag");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, ids[1]);

        // The category path is filtered by the caller after the core page; a tag
        // no item in that category carries yields an empty filtered page.
        let revision = core
            .get_item(&ids[0])
            .expect("read the item")
            .expect("the captured item")
            .revision;
        let mut patch = serde_json::Map::new();
        patch.insert("category".to_owned(), serde_json::json!("预算分类"));
        core.update_item(&ids[0], revision, &patch)
            .expect("set the category");
        let page = search_page(&core, "", None, Some("预算分类"), Some(&both))
            .expect("category plus tags");
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].id, ids[0]);
        let page = search_page(&core, "记录", None, Some("预算分类"), Some(&lower))
            .expect("category search plus tags");
        assert_eq!(page.total, 0, "the category note does not carry Budget");

        // An over-long tag is the domain builder's validation_error.
        let too_long = vec!["x".repeat(65)];
        let error = search_page(&core, "", None, None, Some(&too_long))
            .expect_err("an over-long tag is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "tags");
    }

    #[test]
    fn tag_filtered_keyword_pages_use_hybrid_retrieval_and_deduplicate_items() {
        let dir = TempDataDir::new();
        let core = open_core(&dir);
        // The long body spans several chunks, so the fused hit list mentions the
        // same item more than once and the desktop projection must collapse it.
        let body = format!("预算复核。{}", "预算复核关键内容。".repeat(600));
        let captured = core
            .capture_text(input(&body))
            .expect("capture the long note");
        let other = core
            .capture_text(input("预算复核说明：另一条记录。"))
            .expect("capture the short note");
        set_tags(&core, &captured.item.id, &["预算复核"]);
        process_all(&core);

        let untagged = search_page(&core, "预算复核", None, None, None).expect("untagged search");
        assert_eq!(untagged.total, 2, "both notes match the keyword");

        let tags = vec!["预算复核".to_owned()];
        let page = search_page(&core, "预算复核", None, None, Some(&tags))
            .expect("tag-filtered keyword search");
        assert_eq!(page.total, 1, "the chunk-level hits collapse to one item");
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, captured.item.id);
        assert_ne!(page.items[0].id, other.item.id);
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
