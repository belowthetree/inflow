//! Domain-model invariants: the constructors are the only way in, so these tests
//! pin the validation and normalisation rules the repositories rely on.

use chrono::Duration;
use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemFormat, ItemType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::ids::{AssetId, ChunkId, DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::models::{
    Asset, Document, DocumentChunk, Item, ItemDetail, Revision, SearchResult, Source,
};
use inflow_domain::validate::utc_now;
use serde_json::{json, Map, Value};

fn item_id() -> ItemId {
    ItemId::new_v7()
}

fn sha256(seed: char) -> String {
    seed.to_string().repeat(64)
}

fn object_key(sha: &str) -> String {
    format!("{}/{}/{}", &sha[0..2], &sha[2..4], sha)
}

// -- Item -------------------------------------------------------------------

#[test]
fn a_new_item_uses_the_legacy_defaults() {
    let item = Item::new(item_id(), "标题").expect("item");
    assert_eq!(item.title(), "标题");
    assert_eq!(item.primary_type(), ItemType::Note);
    assert_eq!(item.security_level(), SecurityLevel::Normal);
    assert_eq!(item.cloud_policy(), CloudPolicy::LocalOnly);
    assert_eq!(item.current_revision(), 1);
    assert_eq!(item.deleted_at(), None);
    assert!(item.tags().is_empty());
    assert_eq!(item.format(), None);
}

#[test]
fn item_normalises_the_title() {
    let item = Item::new(item_id(), "  两个   空格 ").expect("item");
    assert_eq!(item.title(), "两个 空格");
}

#[test]
fn item_rejects_a_blank_title() {
    let error = Item::new(item_id(), "   ").expect_err("reject");
    assert_eq!(error.code(), inflow_domain::ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "title");
}

#[test]
fn item_rejects_a_revision_below_one() {
    let item = Item::new(item_id(), "t").expect("item");
    let error = item.with_current_revision(0).expect_err("reject");
    assert_eq!(error.details()["field"], "current_revision");
}

#[test]
fn item_rejects_updated_before_created() {
    let item = Item::new(item_id(), "t").expect("item");
    let created = utc_now();
    let updated = created - Duration::seconds(5);
    let error = item.with_timestamps(created, updated).expect_err("reject");
    assert_eq!(error.details()["field"], "updated_at");
}

#[test]
fn item_tags_are_deduped_case_insensitively_and_bounded() {
    let item = Item::new(item_id(), "t")
        .expect("item")
        .with_tags(&["Rust".to_owned(), "rust".to_owned(), " 中文 ".to_owned()])
        .expect("tags");
    assert_eq!(item.tags(), ["Rust", "中文"]);

    let too_many: Vec<String> = (0..13).map(|index| format!("t{index}")).collect();
    let error = Item::new(item_id(), "t")
        .expect("item")
        .with_tags(&too_many)
        .expect_err("reject");
    assert_eq!(error.details()["field"], "tags");
}

#[test]
fn item_format_and_category_normalise_blank_values_to_none() {
    let item = Item::new(item_id(), "t")
        .expect("item")
        .with_format(Some("  "))
        .expect("format")
        .with_category(Some("   "))
        .expect("category");
    assert_eq!(item.format(), None);
    assert_eq!(item.category(), None);

    let item = item.with_format(Some("PDF")).expect("format");
    assert_eq!(item.format(), Some(ItemFormat::Pdf));
}

#[test]
fn item_from_parts_keeps_every_field() {
    let id = item_id();
    let created = utc_now();
    let updated = created + Duration::seconds(10);
    let item = Item::from_parts(
        id,
        "标题",
        ItemType::Document,
        SecurityLevel::Private,
        CloudPolicy::CloudAllowed,
        3,
        created,
        updated,
        Some("摘要"),
        None,
        Some("文档"),
        &["a".to_owned()],
        Some("pdf"),
    )
    .expect("item");
    assert_eq!(item.id(), id);
    assert_eq!(item.current_revision(), 3);
    assert_eq!(item.summary(), Some("摘要"));
    assert_eq!(item.category(), Some("文档"));
    assert_eq!(item.format(), Some(ItemFormat::Pdf));
    assert_eq!(item.updated_at(), updated);
}

// -- Source -----------------------------------------------------------------

#[test]
fn source_requires_a_non_empty_uri() {
    let error =
        Source::new(SourceId::new_v7(), item_id(), SourceKind::File, "  ").expect_err("reject");
    assert_eq!(error.details()["field"], "uri");
}

#[test]
fn source_normalises_uri_and_optional_fields() {
    let source = Source::new(
        SourceId::new_v7(),
        item_id(),
        SourceKind::Url,
        " https://e.x ",
    )
    .expect("source");
    assert_eq!(source.uri(), "https://e.x");

    let mut metadata = Map::new();
    metadata.insert("app".to_owned(), json!("explorer"));
    let source = source
        .with_metadata(metadata.clone())
        .with_source_app(Some("  "));
    assert_eq!(source.source_app(), None);
    assert_eq!(source.metadata(), &metadata);
}

// -- Asset ------------------------------------------------------------------

fn asset_parts(mode: StorageMode, key: Option<&str>, sha: &str) -> Asset {
    Asset::from_parts(
        AssetId::new_v7(),
        item_id(),
        mode,
        "report.pdf",
        "application/pdf",
        10,
        sha,
        utc_now(),
        key,
    )
    .expect("asset")
}

#[test]
fn managed_assets_require_an_object_key() {
    let error = Asset::from_parts(
        AssetId::new_v7(),
        item_id(),
        StorageMode::Managed,
        "a.pdf",
        "application/pdf",
        1,
        &sha256('a'),
        utc_now(),
        None,
    )
    .expect_err("reject");
    assert_eq!(error.details()["field"], "object_key");
}

#[test]
fn reference_assets_must_not_have_an_object_key() {
    let sha = sha256('b');
    let key = object_key(&sha);
    let error = Asset::from_parts(
        AssetId::new_v7(),
        item_id(),
        StorageMode::Reference,
        "a.pdf",
        "application/pdf",
        1,
        &sha,
        utc_now(),
        Some(&key),
    )
    .expect_err("reject");
    assert_eq!(error.details()["field"], "object_key");
}

#[test]
fn an_object_key_must_end_with_the_asset_sha256() {
    let sha = sha256('c');
    let other = object_key(&sha256('d'));
    let error = Asset::from_parts(
        AssetId::new_v7(),
        item_id(),
        StorageMode::Managed,
        "a.pdf",
        "application/pdf",
        1,
        &sha,
        utc_now(),
        Some(&other),
    )
    .expect_err("reject");
    assert_eq!(error.details()["field"], "object_key");
}

#[test]
fn asset_normalises_the_mime_type() {
    let sha = sha256('e');
    let key = object_key(&sha);
    let asset = asset_parts(StorageMode::Managed, Some(&key), &sha);
    assert_eq!(asset.mime_type(), "application/pdf");
    assert_eq!(asset.sha256(), sha);
    assert_eq!(asset.object_key(), Some(key.as_str()));
}

// -- Document / Revision ----------------------------------------------------

#[test]
fn document_requires_a_64_character_content_hash() {
    let error = Document::from_parts(
        DocumentId::new_v7(),
        item_id(),
        1,
        "text",
        "text",
        "1",
        "deadbeef",
        utc_now(),
        None,
    )
    .expect_err("reject");
    assert_eq!(error.details()["field"], "content_hash");
}

#[test]
fn document_keeps_an_empty_but_valid_text() {
    let document = Document::from_parts(
        DocumentId::new_v7(),
        item_id(),
        1,
        "",
        "text",
        "1",
        &sha256('f'),
        utc_now(),
        Some("line 1"),
    )
    .expect("document");
    assert_eq!(document.canonical_text(), "");
    assert_eq!(document.source_locator(), Some("line 1"));
}

#[test]
fn revision_carries_a_json_patch() {
    let mut patch = Map::new();
    patch.insert("title".to_owned(), Value::String("新标题".to_owned()));
    let revision = Revision::from_parts(
        RevisionId::new_v7(),
        item_id(),
        2,
        patch.clone(),
        ActorKind::User,
        utc_now(),
    )
    .expect("revision");
    assert_eq!(revision.patch(), &patch);
    assert_eq!(revision.actor(), ActorKind::User);
}

// -- DocumentChunk ----------------------------------------------------------

fn chunk_parts(content: &str, start: u32, end: u32) -> inflow_domain::Result<DocumentChunk> {
    DocumentChunk::from_parts(
        ChunkId::new_v7(),
        DocumentId::new_v7(),
        item_id(),
        1,
        1,
        0,
        content,
        &sha256('0'),
        start,
        end,
        "1",
        utc_now(),
        Some("标题"),
    )
}

#[test]
fn chunk_rejects_an_empty_content() {
    let error = chunk_parts("   ", 0, 3).expect_err("reject");
    assert_eq!(error.details()["field"], "content");
}

#[test]
fn chunk_rejects_an_inverted_span() {
    let error = chunk_parts("内容", 5, 4).expect_err("reject");
    assert_eq!(error.details()["field"], "char_end");
}

#[test]
fn chunk_rejects_a_zero_generation() {
    let error = DocumentChunk::from_parts(
        ChunkId::new_v7(),
        DocumentId::new_v7(),
        item_id(),
        1,
        0,
        0,
        "内容",
        &sha256('1'),
        0,
        2,
        "1",
        utc_now(),
        None,
    )
    .expect_err("reject");
    assert_eq!(error.details()["field"], "generation");
}

// -- ItemDetail / SearchResult ---------------------------------------------

#[test]
fn item_detail_exposes_the_latest_document() {
    let item = Item::new(item_id(), "t").expect("item");
    let first = Document::from_parts(
        DocumentId::new_v7(),
        item.id(),
        1,
        "old",
        "text",
        "1",
        &sha256('2'),
        utc_now(),
        None,
    )
    .expect("document");
    let second = Document::from_parts(
        DocumentId::new_v7(),
        item.id(),
        2,
        "new",
        "text",
        "1",
        &sha256('3'),
        utc_now(),
        None,
    )
    .expect("document");
    let detail = ItemDetail::new(
        item.clone(),
        vec![],
        vec![],
        vec![first, second.clone()],
        vec![],
    );
    assert_eq!(detail.item(), &item);
    assert_eq!(detail.latest_document(), Some(&second));
}

#[test]
fn an_empty_detail_has_no_latest_document() {
    let item = Item::new(item_id(), "t").expect("item");
    let detail = ItemDetail::new(item, vec![], vec![], vec![], vec![]);
    assert_eq!(detail.latest_document(), None);
}

#[test]
fn search_result_rejects_a_non_finite_score() {
    let error = SearchResult::new(
        item_id(),
        DocumentId::new_v7(),
        "t",
        "s",
        f64::NAN,
        ItemType::Note,
        utc_now(),
    )
    .expect_err("reject");
    assert_eq!(error.details()["field"], "score");
}

#[test]
fn search_result_keeps_a_finite_score() {
    let hit = SearchResult::new(
        item_id(),
        DocumentId::new_v7(),
        "t",
        "s",
        0.25,
        ItemType::Note,
        utc_now(),
    )
    .expect("hit");
    assert!((hit.score() - 0.25).abs() < f64::EPSILON);
}
