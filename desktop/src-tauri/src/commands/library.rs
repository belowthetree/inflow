//! Library commands: capture, search, category reads, read one item,
//! soft-delete one item, hybrid/entity retrieval, metadata correction, the
//! password-vault captures/updates/reveals and the item-relation read of the
//! detail page.

use std::sync::Arc;

use inflow_core::dto::{
    CaptureFileResult, CaptureSecretInput, CaptureSecretResult, CaptureTextInput,
    CaptureTextResult, CaptureUrlInput, CaptureUrlResult, CategorySummary, DeleteItemResult,
    EntitySearchInput, EntitySearchResult, HybridSearchInput, HybridSearchResult,
    ItemRelationSummary, LibraryItem, ReanalyzeItemResult, RevealSecretResult, SearchItemsResult,
    UpdateItemInput, UpdateSecretInput,
};
use inflow_core::{IwCore, IwError};
use tauri::{Emitter, State};

use crate::support::{capture_file_input, run_core_blocking, search_page};

#[tauri::command]
pub async fn capture_text(
    input: CaptureTextInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureTextResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_capture_text(input)).await
}

/// 确认收入当前内存中的全局划词选区并立即消费清空暂存文本。
#[tauri::command]
pub async fn confirm_selection_capture(
    token: u64,
    cloud_policy: Option<inflow_core::CloudPolicy>,
    app: tauri::AppHandle,
    selection: State<'_, crate::selection::SelectionCaptureManager>,
    overlay: State<'_, crate::capture_overlay::CaptureOverlayManager>,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureTextResult, IwError> {
    let mut pending = selection.take_pending(token)?;
    let text = std::mem::take(&mut pending.text);
    let source_process = std::mem::take(&mut pending.source_process);
    drop(pending);

    let metadata = if source_process.is_empty() {
        None
    } else {
        let mut map = serde_json::Map::new();
        map.insert(
            "sourceProcess".to_owned(),
            serde_json::Value::String(source_process),
        );
        Some(map)
    };

    let input = CaptureTextInput {
        text,
        title: None,
        item_type: None,
        security_level: None,
        cloud_policy,
        source_app: Some("selection_popup".to_owned()),
        metadata,
    };
    let core = Arc::clone(core.inner());
    let result = run_core_blocking(move || core.desktop_capture_text(input)).await?;
    let _ = app.emit_to(
        crate::tray::MAIN_WINDOW_LABEL,
        crate::capture_overlay::EVENT_LIBRARY_MUTATED,
        (),
    );
    overlay.mark_selection_confirmed(&app, token, std::time::Duration::from_millis(1500));
    Ok(result)
}

/// 收入一个密码：可检索的描述 + 保险箱封存的密钥。
///
/// 描述走与 `capture_text` 完全相同的路径（documents / chunks / FTS / 向量 /
/// 流水线），密钥只落在 `secrets` 行；返回 DTO 只含描述条目与 embed 任务 id。
/// 缺省 `security_level=normal`、`cloud_policy=cloud_allowed`（仅作用于描述，
/// 密码本体绝不上传；显式 `private` 请求 `cloud_allowed` 由核心在写入前拒绝，
/// 错误对象原样透传）。
#[tauri::command]
pub async fn capture_secret(
    input: CaptureSecretInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureSecretResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_capture_secret(&input)).await
}

#[tauri::command]
pub async fn capture_file(
    path: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureFileResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.capture_file(capture_file_input(path))).await
}

/// 收入网页链接并入队后台网页抓取与正文/图片归档。
#[tauri::command]
pub async fn capture_url(
    input: CaptureUrlInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<CaptureUrlResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_capture_url(input)).await
}

/// 列表/搜索：空查询走列表（上限 200），非空走检索（上限 100）。
///
/// `category` 可选：由核心在存储查询/检索阶段精确过滤，空白取值 →
/// `validation_error(field=category)`。`tags` 可选：非空时按「全部包含」
/// （大小写不敏感）过滤，无 category 的关键词页改走混合检索并在桌面侧
/// 按 `item_id` 去重，`total` 为过滤后的条数；缺省或空数组保持旧的四条路径。
#[tauri::command]
pub async fn search_items(
    query: String,
    limit: Option<u32>,
    category: Option<String>,
    tags: Option<Vec<String>>,
    core: State<'_, Arc<IwCore>>,
) -> Result<SearchItemsResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || {
        search_page(&core, &query, limit, category.as_deref(), tags.as_deref())
    })
    .await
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

/// 手动触发单个已有条目的重新分析。
///
/// 按条目类型路由到对应入口任务：文件夹入队 `analyze_folder`（即使磁盘未变
/// 也会强制补跑嵌入与语义流水线），文件入队 `parse_document`（重解析并在提交
/// 时原子推进修订号，不丢失既有可见性），文本/URL/密码描述入队 `embed_document`
/// 与 `process_pipeline`；已有进行中的同类任务时直接复用并标记 `alreadyActive`。
#[tauri::command]
pub async fn reanalyze_item(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<ReanalyzeItemResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.reanalyze_item(&item_id)).await
}

/// 混合检索（关键词 + 向量）：`limit` 缺省 20、范围 1–100，`mode` 缺省 `hybrid`。
///
/// 参数校验、过滤构建与结果投影都在核心 facade 里；本 command 只把
/// `validation_error` / `invalid_query` 等稳定码原样透传。
#[tauri::command]
pub async fn search_hybrid(
    input: HybridSearchInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<HybridSearchResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_search_hybrid(&input)).await
}

/// 分类 / 标签 / 叙事的实体语义检索：`limit` 缺省 10、范围 1–100。
///
/// `kind` 由核心校验；没有可用嵌入时核心返回 `embedding_unavailable`，本层不改写。
#[tauri::command]
pub async fn semantic_entity_search(
    input: EntitySearchInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<EntitySearchResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_semantic_entity_search(&input)).await
}

/// 纠错：只写调用方给出的字段，返回读回后的 `LibraryItem`。
///
/// `expected_revision` 过期时核心在写入前返回 `revision_conflict`；空 patch 与
/// 非法 id 是 `validation_error`，错误对象原样透传。
#[tauri::command]
pub async fn update_item(
    input: UpdateItemInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<LibraryItem, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_item(&input)).await
}

/// 换掉一个密码条目的描述和/或密钥，返回写后读回的 `LibraryItem`。
///
/// 改描述 = 新 document revision（重建 chunks 并入队 embed + 流水线，revision
/// 前移）；只换密钥 = 覆盖同一 `itemId` 的 `secrets` 行且不 bump revision。
/// 两个字段都缺省是 `validation_error(field=patch)`，过期 `expectedRevision`
/// 在写入前返回 `revision_conflict`，缺失/已删条目是 `item_not_found`。
#[tauri::command]
pub async fn update_secret(
    input: UpdateSecretInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<LibraryItem, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_secret(&input)).await
}

/// 本地解密一个条目的密钥供用户查看；不写库、不记行为事件、不调用模型。
///
/// 这是唯一返回明文的 command：`secret_store_error` 的 `details.reason`
/// （`no_secret` / `decrypt_failed` / `key_unavailable`）与 `item_not_found` /
/// `validation_error` 都原样透传，桥接层不额外记录明文。
#[tauri::command]
pub async fn reveal_secret(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<RevealSecretResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_reveal_secret(&item_id)).await
}

/// 条目详情里的关联条目：两端任一命中的关系投影为 `ItemRelationSummary`。
///
/// 按 `score DESC, otherItemId ASC` 排序；对端缺失或已软删除时 `otherTitle`
/// 为 null。只读一次存储快照，不写库、不触发流水线、不调用模型；非法 id 是
/// `validation_error`，不存在的条目返回空数组。
#[tauri::command]
pub async fn relations_for_item(
    item_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<Vec<ItemRelationSummary>, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_relations_for_item(&item_id)).await
}

#[cfg(test)]
mod library_tests {
    use std::sync::Arc;

    use inflow_core::dto::{
        CaptureSecretInput, CaptureTextInput, EntitySearchInput, HybridSearchInput,
        UpdateItemInput, UpdateSecretInput,
    };
    use inflow_core::IwCore;
    use inflow_testkit::TempDataDir;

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

    /// A hybrid request with every optional field at its default.
    fn hybrid_input(query: &str) -> HybridSearchInput {
        HybridSearchInput {
            query: query.to_owned(),
            limit: None,
            mode: None,
            category: None,
            tags: None,
            updated_after: None,
            updated_before: None,
        }
    }

    /// Drain the runnable jobs so chunks, chunk vectors and entity vectors exist.
    fn process_all(core: &IwCore) {
        for _ in 0..8 {
            let processed = core.process_jobs(32).expect("process the queued jobs");
            if processed.is_empty() {
                return;
            }
        }
    }

    #[test]
    fn search_hybrid_command_returns_typed_hits_and_passes_validation_errors() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let captured = core
            .capture_text(input("采购预算终稿：总额 4800 元，财务周五确认。"))
            .expect("capture the note");
        process_all(&core);

        let result = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_search_hybrid(&hybrid_input("预算终稿"))
        }))
        .expect("hybrid search through the blocking pool");
        assert_eq!(result.query, "预算终稿");
        assert_eq!(result.mode, "hybrid", "the default mode is hybrid");
        assert!(
            !result.degraded,
            "the local index is usable in this fixture"
        );
        assert!(result.degraded_reason.is_none());
        assert_eq!(
            result.count,
            u32::try_from(result.hits.len()).expect("the hit count fits")
        );
        assert!(!result.hits.is_empty(), "the captured note is searchable");
        let hit = &result.hits[0];
        assert_eq!(hit.item_id, captured.item.id);
        assert_eq!(hit.primary_type, "note");
        assert_eq!(hit.cloud_policy, "cloud_allowed");
        assert_eq!(hit.security_level, "normal");
        assert!(!hit.snippet.is_empty());
        assert!(hit.score.is_finite());
        assert!(
            hit.updated_at.contains('T'),
            "RFC 3339 UTC: {}",
            hit.updated_at
        );

        let wire = serde_json::to_value(&result).expect("serialize the hybrid result");
        assert_eq!(wire["mode"], "hybrid");
        assert!(wire["degraded"].is_boolean());
        assert!(wire["hits"][0]["itemId"].is_string());
        assert!(wire["hits"][0]["score"].is_number());
        assert!(
            wire["hits"][0]["category"].is_null() || wire["hits"][0]["category"].is_string(),
            "category is nullable on the wire"
        );

        // An explicit `fts` mode keeps the request's channel selection.
        let fts = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_search_hybrid(&HybridSearchInput {
                    mode: Some("fts".to_owned()),
                    ..hybrid_input("预算终稿")
                })
            }
        }))
        .expect("full-text only search");
        assert_eq!(fts.mode, "fts");
        assert!(fts.hits.iter().all(|hit| hit.item_id == captured.item.id));

        // Out-of-range page sizes are validated by the facade, not clamped.
        for limit in [0_u32, 101] {
            let error = tauri::async_runtime::block_on(run_core_blocking({
                let core = Arc::clone(&core);
                move || {
                    core.desktop_search_hybrid(&HybridSearchInput {
                        limit: Some(limit),
                        ..hybrid_input("预算终稿")
                    })
                }
            }))
            .expect_err("an out-of-range limit is rejected");
            assert_eq!(error.code().as_str(), "validation_error");
            assert_eq!(error.details()["field"], "limit");
        }

        // Unknown mode and malformed timestamps keep their own field names.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_search_hybrid(&HybridSearchInput {
                    mode: Some("semantic".to_owned()),
                    ..hybrid_input("预算终稿")
                })
            }
        }))
        .expect_err("an unknown mode is rejected by the core");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "mode");

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_search_hybrid(&HybridSearchInput {
                    updated_after: Some("2026-13-01T00:00:00Z".to_owned()),
                    ..hybrid_input("预算终稿")
                })
            }
        }))
        .expect_err("a malformed timestamp is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "updated_after");

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_search_hybrid(&HybridSearchInput {
                    updated_after: Some("2026-12-01T00:00:00Z".to_owned()),
                    updated_before: Some("2026-11-01T00:00:00Z".to_owned()),
                    ..hybrid_input("预算终稿")
                })
            }
        }))
        .expect_err("an inverted window is rejected by the filter builder");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "updated_before");

        // The retrieval layer still owns the query validation.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_search_hybrid(&hybrid_input("   "))
        }))
        .expect_err("a blank query is invalid_query");
        assert_eq!(error.code().as_str(), "invalid_query");
    }

    #[test]
    fn semantic_entity_search_command_returns_the_typed_page_and_core_errors() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let captured = core
            .capture_text(input("实体检索正文：预算与成本控制。"))
            .expect("capture the note");
        let item_id = captured.item.id.clone();
        set_category(&core, &item_id, "预算复盘");
        process_all(&core);
        // The pipeline may re-classify the note; search the category the item
        // really has instead of the one the fixture asked for.
        let category = core
            .get_item(&item_id)
            .expect("read the processed item")
            .expect("the captured item")
            .category
            .expect("a processed note has a category");

        let page = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let category = category.clone();
            move || {
                core.desktop_semantic_entity_search(&EntitySearchInput {
                    query: category,
                    kind: "category".to_owned(),
                    limit: None,
                })
            }
        }))
        .expect("entity search through the blocking pool");
        assert_eq!(page.query, category);
        assert_eq!(page.kind, "category");
        assert_eq!(page.provider_id, "local_hashing");
        assert!(!page.model.is_empty());
        assert!(page.dimensions > 0);
        assert!(page.total >= 1, "the category is in use: {page:?}");
        let hit = page
            .hits
            .iter()
            .find(|hit| hit.key == category)
            .expect("the indexed category is returned");
        assert_eq!(hit.kind, "category");
        assert_eq!(hit.item_count, 1);
        assert!(hit.score.is_finite());
        assert_eq!(hit.title.as_deref(), Some(category.as_str()));
        assert!(hit.summary.is_none(), "a category hit has no summary");

        let wire = serde_json::to_value(&page).expect("serialize the entity page");
        assert!(wire["providerId"].is_string());
        assert!(wire["dimensions"].is_number());
        assert!(wire["total"].is_number());
        assert!(wire["hits"][0]["itemCount"].is_number());

        // `limit` is validated here; kind and query stay with the core.
        for limit in [0_u32, 101] {
            let error = tauri::async_runtime::block_on(run_core_blocking({
                let core = Arc::clone(&core);
                move || {
                    core.desktop_semantic_entity_search(&EntitySearchInput {
                        query: "预算".to_owned(),
                        kind: "category".to_owned(),
                        limit: Some(limit),
                    })
                }
            }))
            .expect_err("an out-of-range limit is rejected");
            assert_eq!(error.code().as_str(), "validation_error");
            assert_eq!(error.details()["field"], "limit");
        }

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_semantic_entity_search(&EntitySearchInput {
                    query: "预算".to_owned(),
                    kind: "topic".to_owned(),
                    limit: None,
                })
            }
        }))
        .expect_err("an unknown kind is rejected by the core");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "kind");

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_semantic_entity_search(&EntitySearchInput {
                    query: "  ".to_owned(),
                    kind: "category".to_owned(),
                    limit: None,
                })
            }
        }))
        .expect_err("a blank query is invalid_query");
        assert_eq!(error.code().as_str(), "invalid_query");
    }

    #[test]
    fn relations_for_item_command_returns_the_derived_relation_summaries() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let alpha = core
            .capture_text(input("关联命令正文甲。"))
            .expect("capture the first note");
        let beta = core
            .capture_text(input("关联命令正文乙。"))
            .expect("capture the second note");
        // Both notes share a category, so the rule-based relation stage links
        // them; setting it through update_item keeps the pipeline read honest.
        for item_id in [&alpha.item.id, &beta.item.id] {
            let revision = core
                .get_item(item_id)
                .expect("read the item")
                .expect("the captured item")
                .revision;
            let mut patch = serde_json::Map::new();
            patch.insert("category".to_owned(), serde_json::json!("关联分类"));
            core.update_item(item_id, revision, &patch)
                .expect("set the shared category");
        }
        process_all(&core);

        let relations = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = alpha.item.id.clone();
            move || core.desktop_relations_for_item(&item_id)
        }))
        .expect("relations through the blocking pool");
        assert_eq!(relations.len(), 1, "one shared category makes one edge");
        let relation = &relations[0];
        assert_eq!(relation.other_item_id, beta.item.id);
        assert_eq!(
            relation.other_title.as_deref(),
            Some(beta.item.title.as_str()),
            "the counter endpoint's current title is projected"
        );
        assert_eq!(relation.kind, "related_to");
        assert!(relation.score > 0.0 && relation.score <= 1.0);
        assert_eq!(relation.shared_category.as_deref(), Some("关联分类"));
        assert!(relation.shared_tags.is_empty());
        assert!(
            relation.semantic_similarity.is_none(),
            "the default rebuild has no semantic channel"
        );

        let wire = serde_json::to_value(&relations).expect("serialize the relations");
        assert!(wire[0]["relationId"].is_string());
        assert!(wire[0]["otherItemId"].is_string());
        assert!(wire[0]["otherTitle"].is_string());
        assert!(wire[0]["score"].is_number());
        assert!(wire[0]["sharedTags"].is_array());
        assert!(wire[0]["semanticSimilarity"].is_null());

        // The reverse read sees the same edge from the other endpoint.
        let reverse = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = beta.item.id.clone();
            move || core.desktop_relations_for_item(&item_id)
        }))
        .expect("reverse relations");
        assert_eq!(reverse.len(), 1);
        assert_eq!(reverse[0].other_item_id, alpha.item.id);

        // Errors and empty results follow the core contract.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_relations_for_item("not-an-id")
        }))
        .expect_err("a malformed id is validation_error");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "item_id");

        let unknown = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_relations_for_item("00000000-0000-4000-8000-000000000000")
        }))
        .expect("an unknown item has no relations");
        assert!(unknown.is_empty());
    }

    #[test]
    fn update_item_command_writes_only_present_fields_and_passes_conflicts_through() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let captured = core
            .capture_text(input("纠错命令正文：旧标题。"))
            .expect("capture the note");
        let item_id = captured.item.id.clone();
        assert_eq!(captured.item.revision, 1);
        let original_tags = captured.item.tags.clone();

        let updated = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = item_id.clone();
            move || {
                core.desktop_update_item(&UpdateItemInput {
                    item_id,
                    expected_revision: 1,
                    title: Some("新标题".to_owned()),
                    summary: None,
                    category: Some("项目".to_owned()),
                    tags: None,
                    cloud_policy: None,
                })
            }
        }))
        .expect("update through the blocking pool");
        assert_eq!(updated.id, item_id);
        assert_eq!(updated.title, "新标题");
        assert_eq!(updated.category.as_deref(), Some("项目"));
        assert_eq!(updated.revision, 2, "one correction is one revision");
        assert_eq!(
            updated.tags, original_tags,
            "an omitted field is not cleared"
        );
        assert_eq!(updated.cloud_policy.as_str(), "cloud_allowed");

        let wire = serde_json::to_value(&updated).expect("serialize the updated item");
        assert_eq!(wire["primaryType"], "note");
        assert_eq!(wire["revision"], 2);

        // A stale revision is rejected before any write.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = item_id.clone();
            move || {
                core.desktop_update_item(&UpdateItemInput {
                    item_id,
                    expected_revision: 1,
                    title: None,
                    summary: None,
                    category: Some("论文".to_owned()),
                    tags: None,
                    cloud_policy: None,
                })
            }
        }))
        .expect_err("a stale revision is revision_conflict");
        assert_eq!(error.code().as_str(), "revision_conflict");
        let current = core
            .get_item(&item_id)
            .expect("read the item after the conflict")
            .expect("the captured item");
        assert_eq!(
            current.category.as_deref(),
            Some("项目"),
            "the conflicting write changed nothing"
        );
        assert_eq!(current.revision, 2);

        // A patch with no field is a validation error, not a silent no-op.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = item_id.clone();
            move || {
                core.desktop_update_item(&UpdateItemInput {
                    item_id,
                    expected_revision: 2,
                    title: None,
                    summary: None,
                    category: None,
                    tags: None,
                    cloud_policy: None,
                })
            }
        }))
        .expect_err("an empty patch is validation_error");
        assert_eq!(error.code().as_str(), "validation_error");

        // Malformed and unknown ids keep the core's stable codes.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_update_item(&UpdateItemInput {
                    item_id: "not-an-id".to_owned(),
                    expected_revision: 1,
                    title: None,
                    summary: None,
                    category: Some("项目".to_owned()),
                    tags: None,
                    cloud_policy: None,
                })
            }
        }))
        .expect_err("a malformed id is validation_error");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "item_id");

        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || {
                core.desktop_update_item(&UpdateItemInput {
                    item_id: "00000000-0000-4000-8000-000000000000".to_owned(),
                    expected_revision: 1,
                    title: None,
                    summary: None,
                    category: Some("项目".to_owned()),
                    tags: None,
                    cloud_policy: None,
                })
            }
        }))
        .expect_err("an unknown item is item_not_found");
        assert_eq!(error.code().as_str(), "item_not_found");
    }

    #[test]
    fn secret_commands_round_trip_through_the_blocking_pool_and_keep_the_vault_codes() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));
        let description = "桌面密码描述：工作邮箱登录口令。";
        let secret = "Zx9Qv2Lm7T0p";

        let captured = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let description = description.to_owned();
            let secret = secret.to_owned();
            move || {
                core.desktop_capture_secret(&CaptureSecretInput {
                    description,
                    secret,
                    title: Some("邮箱密码".to_owned()),
                    security_level: None,
                    cloud_policy: None,
                })
            }
        }))
        .expect("capture a password through the blocking pool");
        let item_id = captured.item.id.clone();
        assert!(captured.item.has_secret);
        assert_eq!(captured.item.content, description);
        assert_eq!(captured.item.security_level.as_str(), "normal");
        assert_eq!(captured.item.cloud_policy.as_str(), "cloud_allowed");
        let wire = serde_json::to_string(&captured).expect("serialize the capture");
        assert!(
            !wire.contains(secret),
            "the command result never carries the plaintext: {wire}"
        );

        let updated = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = item_id.clone();
            move || {
                core.desktop_update_secret(&UpdateSecretInput {
                    item_id,
                    expected_revision: 1,
                    description: None,
                    secret: Some("Qw8Er7Ty6Ui5".to_owned()),
                })
            }
        }))
        .expect("rotate the secret through the blocking pool");
        assert_eq!(updated.id, item_id);
        assert_eq!(
            updated.revision, 1,
            "a secret-only change keeps the revision"
        );

        let revealed = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = item_id.clone();
            move || core.desktop_reveal_secret(&item_id)
        }))
        .expect("reveal through the blocking pool");
        assert_eq!(revealed.secret, "Qw8Er7Ty6Ui5");
        assert!(!format!("{revealed:?}").contains("Qw8Er7Ty6Ui5"));
        let wire = serde_json::to_string(&revealed).expect("serialize the reveal");
        assert_eq!(wire, "{\"secret\":\"Qw8Er7Ty6Ui5\"}");

        // A stale revision and an item without a secret keep the core's codes.
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = item_id.clone();
            move || {
                core.desktop_update_secret(&UpdateSecretInput {
                    item_id,
                    expected_revision: 9,
                    description: Some("过期描述".to_owned()),
                    secret: None,
                })
            }
        }))
        .expect_err("a stale revision is revision_conflict");
        assert_eq!(error.code().as_str(), "revision_conflict");

        let plain = core
            .capture_text(input("普通正文，没有密码。"))
            .expect("capture a plain note");
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = plain.item.id.clone();
            move || core.desktop_reveal_secret(&item_id)
        }))
        .expect_err("an item without a secret row is secret_store_error");
        assert_eq!(error.code().as_str(), "secret_store_error");
        assert_eq!(error.details()["reason"], "no_secret");
    }

    #[test]
    fn reanalyze_item_runs_through_the_blocking_pool_and_preserves_codes() {
        let dir = TempDataDir::new();
        let core = Arc::new(IwCore::open(Some(dir.path())).expect("open core"));
        let captured = core
            .capture_text(input("需要通过桌面命令重新分析的条目。"))
            .expect("capture text");
        let item_id = captured.item.id.clone();
        // Settle the initial capture jobs first so reanalyze creates a fresh run.
        while !core.process_jobs(16).expect("process jobs").is_empty() {}

        let result = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            let item_id = item_id.clone();
            move || core.reanalyze_item(&item_id)
        }))
        .expect("reanalyze through blocking pool");
        assert_eq!(result.item.id, item_id);
        assert_eq!(result.job_type, "process_pipeline");
        assert!(!result.already_active);

        let wire = serde_json::to_value(&result).expect("serialize reanalyze result");
        assert_eq!(wire["jobType"], "process_pipeline");
        assert_eq!(wire["alreadyActive"], false);

        let err = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.reanalyze_item("bad-id")
        }))
        .expect_err("invalid id must be validation_error");
        assert_eq!(err.code().as_str(), "validation_error");
    }
}
