//! Retrieval filter invariants: every channel must apply the same visibility and
//! metadata constraints, so the filter object is where the rules are pinned.

use chrono::Duration;
use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use inflow_domain::ids::{ChunkId, DocumentId, ItemId};
use inflow_domain::retrieval::{ChunkSearchHit, SearchFilters, VectorHit};
use inflow_domain::validate::utc_now;

#[test]
fn an_empty_filter_constrains_nothing() {
    let filters = SearchFilters::none();
    assert!(filters.is_empty());
    assert_eq!(filters.item_type(), None);
    assert_eq!(filters.category(), None);
    assert!(filters.tags().is_empty());
    assert_eq!(filters.updated_after(), None);
    assert_eq!(filters.updated_before(), None);
    assert_eq!(filters.security_level(), None);
}

#[test]
fn a_filter_with_one_constraint_is_not_empty() {
    let filters = SearchFilters::builder()
        .item_type(ItemType::Document)
        .build()
        .expect("filter");
    assert!(!filters.is_empty());
    assert_eq!(filters.item_type(), Some(ItemType::Document));
}

#[test]
fn secret_items_may_never_be_filtered_in() {
    let error = SearchFilters::builder()
        .security_level(SecurityLevel::Secret)
        .expect_err("reject");
    assert_eq!(error.code(), inflow_domain::ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "security_level");

    let filters = SearchFilters::builder()
        .security_level(SecurityLevel::Private)
        .expect("private is allowed")
        .build()
        .expect("filter");
    assert_eq!(filters.security_level(), Some(SecurityLevel::Private));
}

#[test]
fn an_inverted_time_window_is_rejected() {
    let now = utc_now();
    let error = SearchFilters::builder()
        .updated_after(now)
        .updated_before(now - Duration::seconds(1))
        .build()
        .expect_err("reject");
    assert_eq!(error.details()["field"], "updated_before");
}

#[test]
fn a_valid_time_window_is_kept() {
    let now = utc_now();
    let filters = SearchFilters::builder()
        .updated_after(now - Duration::seconds(60))
        .updated_before(now)
        .build()
        .expect("filter");
    assert_eq!(filters.updated_after(), Some(now - Duration::seconds(60)));
    assert_eq!(filters.updated_before(), Some(now));
}

#[test]
fn filter_tags_are_deduped_and_bounded() {
    let filters = SearchFilters::builder()
        .tags(&["Rust".to_owned(), "rust".to_owned(), " 中文 ".to_owned()])
        .expect("tags")
        .build()
        .expect("filter");
    assert_eq!(filters.tags(), ["Rust", "中文"]);

    let too_many: Vec<String> = (0..9).map(|index| format!("t{index}")).collect();
    let error = SearchFilters::builder()
        .tags(&too_many)
        .expect_err("reject");
    assert_eq!(error.details()["field"], "tags");

    let too_long = vec!["x".repeat(65)];
    let error = SearchFilters::builder()
        .tags(&too_long)
        .expect_err("reject");
    assert_eq!(error.details()["field"], "tags");
}

#[test]
fn filter_category_is_trimmed_and_bounded() {
    let filters = SearchFilters::builder()
        .category(Some("  文档  "))
        .expect("category")
        .build()
        .expect("filter");
    assert_eq!(filters.category(), Some("文档"));

    let filters = SearchFilters::builder()
        .category(Some("   "))
        .expect("blank")
        .build()
        .expect("filter");
    assert_eq!(filters.category(), None);

    let error = SearchFilters::builder()
        .category(Some(&"长".repeat(121)))
        .expect_err("reject");
    assert_eq!(error.details()["field"], "category");
}

#[test]
fn a_chunk_hit_exposes_every_field() {
    let now = utc_now();
    let hit = ChunkSearchHit::new(
        ChunkId::new_v7(),
        ItemId::new_v7(),
        DocumentId::new_v7(),
        "标题",
        ItemType::Document,
        Some("文档"),
        vec!["标签".to_owned()],
        "完整内容",
        "片段 [内容] …",
        now,
        Some("p.3"),
        CloudPolicy::LocalOnly,
        SecurityLevel::Private,
        -1.5,
    );
    assert_eq!(hit.title(), "标题");
    assert_eq!(hit.primary_type(), ItemType::Document);
    assert_eq!(hit.category(), Some("文档"));
    assert_eq!(hit.tags(), ["标签"]);
    assert_eq!(hit.content(), "完整内容");
    assert_eq!(hit.snippet(), "片段 [内容] …");
    assert_eq!(hit.updated_at(), now);
    assert_eq!(hit.source_locator(), Some("p.3"));
    assert_eq!(hit.cloud_policy(), CloudPolicy::LocalOnly);
    assert_eq!(hit.security_level(), SecurityLevel::Private);
    assert!((hit.bm25_rank() + 1.5).abs() < f64::EPSILON);
}

#[test]
fn a_vector_hit_exposes_similarity() {
    let now = utc_now();
    let hit = VectorHit::new(
        ChunkId::new_v7(),
        ItemId::new_v7(),
        DocumentId::new_v7(),
        "标题",
        ItemType::Note,
        None,
        Vec::new(),
        "内容",
        now,
        None,
        CloudPolicy::CloudAllowed,
        SecurityLevel::Normal,
        0.75,
    );
    assert_eq!(hit.category(), None);
    assert_eq!(hit.source_locator(), None);
    assert_eq!(hit.cloud_policy(), CloudPolicy::CloudAllowed);
    assert!((hit.similarity() - 0.75).abs() < f64::EPSILON);
}
