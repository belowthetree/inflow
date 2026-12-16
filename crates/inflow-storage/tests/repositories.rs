//! Behavioural tests for the repository layer (`inflow_storage::repositories`).
//!
//! Every test runs against a fresh database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the real `%USERPROFILE%\.infoworld` directory. The tests are
//! grouped by the acceptance checklist of the M1/A1 work package: round trips and
//! ordering, batch reads, classification vs. metadata updates, optimistic
//! concurrency (including two writer connections racing), transaction rollback,
//! foreign-key cascades and FTS non-cascade, aggregates, the chunk lifecycle,
//! corrupt-row handling and crash safety.

use std::sync::Barrier;
use std::thread;

use chrono::{DateTime, TimeZone, Utc};
use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::ids::{AssetId, ChunkId, DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::models::{Asset, Document, DocumentChunk, Item, JsonMap, Revision, Source};
use inflow_domain::{ErrorCode, IwError};
use inflow_storage::db::Db;
use inflow_storage::repositories::{
    add_asset, add_chunks, add_document, add_revision, add_source, asset_by_id, assets_for_item,
    assets_for_items, chunks_for_document, count_chunks_for_generation, count_items,
    delete_chunks_for_document, delete_chunks_for_generation, document_by_content_hash,
    document_by_id, documents_for_item, documents_for_items, get_item, insert_item, item_detail,
    item_details, items_by_ids, latest_document, list_category_counts, list_items,
    migrate_local_items_to_cloud, migrate_private_items_to_local_only, revisions_for_item,
    revisions_for_items, sources_for_item, sources_for_items, update_item,
    update_item_classification, update_item_classification_with_guard,
    update_item_with_revision_guard, ListQuery, MAX_LIST_LIMIT,
};
use inflow_testkit::TempDataDir;
use serde_json::{json, Map};

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

/// Fixed base timestamp (2023-11-14T22:13:20Z), in UTC microseconds.
const T0: i64 = 1_700_000_000_000_000;
const ONE_SECOND: i64 = 1_000_000;

const ITEM_A: &str = "00000000-0000-4000-8000-000000000001";
const ITEM_B: &str = "00000000-0000-4000-8000-000000000002";
const ITEM_C: &str = "00000000-0000-4000-8000-000000000003";
const ITEM_D: &str = "00000000-0000-4000-8000-000000000004";
const ITEM_E: &str = "00000000-0000-4000-8000-000000000005";
const ITEM_F: &str = "00000000-0000-4000-8000-000000000006";
const ITEM_G: &str = "00000000-0000-4000-8000-000000000007";
const ITEM_MISSING: &str = "00000000-0000-4000-8000-0000000000ff";

const SOURCE_1: &str = "10000000-0000-4000-8000-000000000001";
const SOURCE_2: &str = "10000000-0000-4000-8000-000000000002";
const SOURCE_3: &str = "10000000-0000-4000-8000-000000000003";

const ASSET_1: &str = "20000000-0000-4000-8000-000000000001";
const ASSET_2: &str = "20000000-0000-4000-8000-000000000002";

const DOCUMENT_1: &str = "30000000-0000-4000-8000-000000000001";
const DOCUMENT_2: &str = "30000000-0000-4000-8000-000000000002";

const REVISION_1: &str = "40000000-0000-4000-8000-000000000001";
const REVISION_2: &str = "40000000-0000-4000-8000-000000000002";

const CHUNK_1: &str = "50000000-0000-4000-8000-000000000001";
const CHUNK_2: &str = "50000000-0000-4000-8000-000000000002";
const CHUNK_3: &str = "50000000-0000-4000-8000-000000000003";
const CHUNK_DUPLICATE: &str = "50000000-0000-4000-8000-0000000000ff";

fn ts(micros: i64) -> DateTime<Utc> {
    Utc.timestamp_micros(micros)
        .single()
        .expect("valid timestamp")
}

fn item_id(value: &str) -> ItemId {
    ItemId::parse(value, "item_id").expect("valid item id")
}

fn source_id(value: &str) -> SourceId {
    SourceId::parse(value, "source_id").expect("valid source id")
}

fn asset_id(value: &str) -> AssetId {
    AssetId::parse(value, "asset_id").expect("valid asset id")
}

fn document_id(value: &str) -> DocumentId {
    DocumentId::parse(value, "document_id").expect("valid document id")
}

fn revision_id(value: &str) -> RevisionId {
    RevisionId::parse(value, "revision_id").expect("valid revision id")
}

fn chunk_id(value: &str) -> ChunkId {
    ChunkId::parse(value, "chunk_id").expect("valid chunk id")
}

fn open_temp_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let db = Db::open(&path).expect("open fresh database");
    (dir, db)
}

fn sql_error(error: rusqlite::Error) -> IwError {
    IwError::storage(format!("test SQL failed: {error}"))
}

fn count_rows(db: &Db, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    db.read(|connection| {
        connection
            .query_row(&sql, [], |row| row.get(0))
            .map_err(sql_error)
    })
    .expect("count rows")
}

fn item_ids(items: &[Item]) -> Vec<ItemId> {
    items.iter().map(Item::id).collect()
}

fn scalar(db: &Db, sql: &str) -> i64 {
    db.read(|connection| {
        connection
            .query_row(sql, [], |row| row.get(0))
            .map_err(sql_error)
    })
    .expect("scalar query")
}

/// A plain item at `created_at`.
fn item_at(id: ItemId, title: &str, created_at: DateTime<Utc>) -> Item {
    Item::from_parts(
        id,
        title,
        ItemType::Note,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        1,
        created_at,
        created_at,
        None,
        None,
        None,
        &[],
        None,
    )
    .expect("build item")
}

/// Rebuild `base` with a new title/revision/updated_at, keeping everything else.
fn changed_item(base: &Item, title: &str, revision: u32, updated_at: DateTime<Utc>) -> Item {
    Item::from_parts(
        base.id(),
        title,
        base.primary_type(),
        base.security_level(),
        base.cloud_policy(),
        revision,
        base.created_at(),
        updated_at,
        base.summary(),
        base.deleted_at(),
        base.category(),
        base.tags(),
        base.format().map(|format| format.as_str()),
    )
    .expect("build changed item")
}

fn text_metadata(value: &str) -> JsonMap {
    let mut metadata = Map::new();
    metadata.insert("captured_from".to_owned(), json!(value));
    metadata.insert("page".to_owned(), json!(3));
    metadata
}

fn source(
    id: &str,
    item: ItemId,
    uri: &str,
    captured_at: DateTime<Utc>,
    app: Option<&str>,
    metadata: JsonMap,
) -> Source {
    Source::from_parts(
        source_id(id),
        item,
        SourceKind::File,
        uri,
        captured_at,
        app,
        metadata,
    )
    .expect("build source")
}

fn sha(seed: u8) -> String {
    format!("{seed:064x}")
}

fn managed_asset(id: &str, item: ItemId, seed: u8, created_at: DateTime<Utc>) -> Asset {
    let digest = sha(seed);
    let object_key = format!("aa/bb/{digest}");
    Asset::from_parts(
        asset_id(id),
        item,
        StorageMode::Managed,
        "report.pdf",
        "application/pdf",
        42,
        &digest,
        created_at,
        Some(&object_key),
    )
    .expect("build managed asset")
}

fn reference_asset(id: &str, item: ItemId, seed: u8) -> Asset {
    Asset::from_parts(
        asset_id(id),
        item,
        StorageMode::Reference,
        "notes.txt",
        "text/plain",
        7,
        &sha(seed),
        ts(T0),
        None,
    )
    .expect("build reference asset")
}

fn document(id: &str, item: ItemId, revision: u32, text: &str, seed: u8) -> Document {
    Document::from_parts(
        document_id(id),
        item,
        revision,
        text,
        "core.text",
        "1",
        &sha(seed),
        ts(T0 + i64::from(revision) * 1000),
        None,
    )
    .expect("build document")
}

fn revision(id: &str, item: ItemId, number: u32, patch: JsonMap) -> Revision {
    Revision::from_parts(
        revision_id(id),
        item,
        number,
        patch,
        ActorKind::User,
        ts(T0 + i64::from(number) * 1000),
    )
    .expect("build revision")
}

fn chunk(
    id: &str,
    document: &Document,
    generation: i64,
    ordinal: u32,
    content: &str,
) -> DocumentChunk {
    DocumentChunk::from_parts(
        chunk_id(id),
        document.id(),
        document.item_id(),
        document.revision(),
        generation,
        ordinal,
        content,
        &sha(ordinal as u8),
        ordinal * 10,
        ordinal * 10 + 5,
        "1",
        ts(T0),
        (ordinal == 1).then_some("标题"),
    )
    .expect("build chunk")
}

fn seed_generation(db: &Db, generation: i64) {
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO index_generations (generation, chunker_version, status, created_at)
                 VALUES (?1, '1', 'building', ?2)",
                rusqlite::params![generation, T0],
            )
            .map_err(sql_error)?;
        Ok(())
    })
    .expect("seed index generation");
}

// ---------------------------------------------------------------------------
// 1. insert / get / list round trip, filters, ordering, limit cap
// ---------------------------------------------------------------------------

#[test]
fn insert_get_list_round_trip_and_deleted_semantics() {
    let (_dir, db) = open_temp_db();
    let tags = vec!["工作".to_owned(), "重要".to_owned()];
    let item = Item::from_parts(
        item_id(ITEM_A),
        "  会议   纪要  ",
        ItemType::Document,
        SecurityLevel::Private,
        CloudPolicy::CloudAllowed,
        1,
        ts(T0),
        ts(T0 + ONE_SECOND),
        Some("  季度总结  "),
        None,
        Some("文档"),
        &tags,
        Some("Markdown"),
    )
    .expect("build rich item");

    db.write(|transaction| insert_item(transaction, &item))
        .expect("insert item");

    let loaded = db
        .read(|connection| get_item(connection, item.id(), false))
        .expect("get item")
        .expect("item exists");
    assert_eq!(loaded, item);
    assert_eq!(loaded.title(), "会议 纪要");
    assert_eq!(loaded.summary(), Some("季度总结"));
    assert_eq!(loaded.tags(), ["工作", "重要"]);
    assert_eq!(loaded.category(), Some("文档"));
    assert_eq!(
        loaded.format(),
        Some(inflow_domain::enums::ItemFormat::Markdown)
    );

    let missing = db
        .read(|connection| get_item(connection, item_id(ITEM_MISSING), false))
        .expect("get missing");
    assert!(missing.is_none());

    let listed = db
        .read(|connection| list_items(connection, &ListQuery::new(10)))
        .expect("list items");
    assert_eq!(listed, vec![item.clone()]);
    assert_eq!(count_items_of(&db), 1);

    // A soft-deleted row is invisible unless explicitly requested.
    let deleted = item_at(item_id(ITEM_B), "已删除", ts(T0 + 2 * ONE_SECOND))
        .with_deleted_at(Some(ts(T0 + 3 * ONE_SECOND)));
    db.write(|transaction| insert_item(transaction, &deleted))
        .expect("insert deleted item");

    let hidden = db
        .read(|connection| get_item(connection, deleted.id(), false))
        .expect("get hidden");
    assert!(hidden.is_none());
    let visible = db
        .read(|connection| get_item(connection, deleted.id(), true))
        .expect("get deleted")
        .expect("deleted row is readable with the flag");
    assert_eq!(visible.deleted_at(), Some(ts(T0 + 3 * ONE_SECOND)));

    let default_list = db
        .read(|connection| list_items(connection, &ListQuery::new(10)))
        .expect("default list");
    assert_eq!(default_list.len(), 1);
    assert_eq!(default_list[0].id(), item.id());

    let with_deleted = db
        .read(|connection| list_items(connection, &ListQuery::new(10).with_include_deleted(true)))
        .expect("list with deleted");
    assert_eq!(with_deleted.len(), 2);
    assert_eq!(with_deleted[0].id(), deleted.id(), "newest first");
    assert_eq!(
        count_items_of(&db),
        2,
        "count_items includes soft-deleted rows"
    );
}

fn count_items_of(db: &Db) -> u64 {
    db.read(count_items).expect("count items")
}

#[test]
fn list_items_orders_and_filters() {
    let (_dir, db) = open_temp_db();
    let a = item_at(item_id(ITEM_A), "A", ts(T0))
        .with_category(Some("工作"))
        .expect("category");
    let b = item_at(item_id(ITEM_B), "B", ts(T0 + ONE_SECOND));
    let c = item_at(item_id(ITEM_C), "C", ts(T0))
        .with_security_level(SecurityLevel::Private)
        .with_category(Some("工作"))
        .expect("category");
    let d = item_at(item_id(ITEM_D), "D", ts(T0 + 2 * ONE_SECOND))
        .with_primary_type(ItemType::Document);
    let e = item_at(item_id(ITEM_E), "E", ts(T0 + 3 * ONE_SECOND))
        .with_deleted_at(Some(ts(T0 + 4 * ONE_SECOND)));
    db.write(|transaction| {
        for item in [&a, &b, &c, &d, &e] {
            insert_item(transaction, item)?;
        }
        Ok(())
    })
    .expect("seed items");

    let all = db
        .read(|connection| list_items(connection, &ListQuery::new(10)))
        .expect("list all");
    assert_eq!(item_ids(&all), vec![d.id(), b.id(), c.id(), a.id()]);

    let notes = db
        .read(|connection| {
            list_items(
                connection,
                &ListQuery::new(10).with_item_type(ItemType::Note),
            )
        })
        .expect("filter type");
    assert_eq!(item_ids(&notes), vec![b.id(), c.id(), a.id()]);

    let private = db
        .read(|connection| {
            list_items(
                connection,
                &ListQuery::new(10).with_security_level(SecurityLevel::Private),
            )
        })
        .expect("filter security");
    assert_eq!(item_ids(&private), vec![c.id()]);

    let category = db
        .read(|connection| list_items(connection, &ListQuery::new(10).with_category("工作")))
        .expect("filter category");
    assert_eq!(item_ids(&category), vec![c.id(), a.id()]);

    let page = db
        .read(|connection| list_items(connection, &ListQuery::new(2).with_offset(1)))
        .expect("paginate");
    assert_eq!(item_ids(&page), vec![b.id(), c.id()]);

    let empty = db
        .read(|connection| list_items(connection, &ListQuery::new(0)))
        .expect("zero limit");
    assert!(empty.is_empty(), "limit 0 must return an empty page");

    let beyond = db
        .read(|connection| list_items(connection, &ListQuery::new(2).with_offset(50)))
        .expect("past the end");
    assert!(beyond.is_empty());
}

#[test]
fn category_counts_exclude_deleted_and_blank_and_sort_by_count_then_name() {
    let (_dir, db) = open_temp_db();
    assert!(
        db.read(list_category_counts)
            .expect("empty library")
            .is_empty(),
        "an empty library has no category at all"
    );

    let a = item_at(item_id(ITEM_A), "A", ts(T0))
        .with_category(Some("笔记"))
        .expect("category");
    let b = item_at(item_id(ITEM_B), "B", ts(T0 + ONE_SECOND))
        .with_category(Some("笔记"))
        .expect("deleted category")
        .with_deleted_at(Some(ts(T0 + 4 * ONE_SECOND)));
    let c = item_at(item_id(ITEM_C), "C", ts(T0))
        .with_category(Some("项目"))
        .expect("category");
    let d = item_at(item_id(ITEM_D), "D", ts(T0 + 2 * ONE_SECOND))
        .with_category(Some("项目"))
        .expect("category");
    let e = item_at(item_id(ITEM_E), "E", ts(T0 + 3 * ONE_SECOND))
        .with_category(Some("论文"))
        .expect("category");
    // No category at all, and a stored value that is only whitespace: neither is
    // a real category, so neither may appear in the list. The domain normaliser
    // folds a blank category to `None`, so the whitespace row is written directly
    // to exercise the storage-side guard.
    let f = item_at(item_id(ITEM_F), "F", ts(T0));
    let g = item_at(item_id(ITEM_G), "G", ts(T0))
        .with_category(Some("暂存"))
        .expect("category");

    db.write(|transaction| {
        for item in [&a, &b, &c, &d, &e, &f, &g] {
            insert_item(transaction, item)?;
        }
        Ok(())
    })
    .expect("seed items");
    db.write(|transaction| {
        transaction
            .execute(
                "UPDATE items SET category = '   ' WHERE id = ?1",
                [item_id(ITEM_G).to_string()],
            )
            .map_err(sql_error)?;
        Ok(())
    })
    .expect("blank out one category");
    assert_eq!(
        count_items_of(&db),
        7,
        "all seven rows exist, so the exclusions below are real"
    );

    let counts = db.read(list_category_counts).expect("category counts");
    assert_eq!(
        counts,
        vec![
            ("项目".to_owned(), 2),
            ("笔记".to_owned(), 1),
            ("论文".to_owned(), 1),
        ],
        "count DESC, then name ASC; failed/deleted/blank rows are excluded"
    );
    assert!(
        counts
            .iter()
            .all(|(name, count)| !name.trim().is_empty() && *count > 0),
        "no empty category and no zero count is ever reported"
    );

    // Soft-deleting one row lowers its count, and deleting the last visible row
    // of a category removes the group entirely.
    let deleted =
        changed_item(&c, "C", 1, c.updated_at()).with_deleted_at(Some(ts(T0 + 5 * ONE_SECOND)));
    db.write(|transaction| update_item(transaction, &deleted).map(|_| ()))
        .expect("soft-delete one 项目 item");
    let counts = db.read(list_category_counts).expect("category counts");
    assert_eq!(counts.len(), 3, "the other groups are unchanged");
    let projects = counts
        .iter()
        .find(|(name, _)| name == "项目")
        .expect("the remaining 项目 item");
    assert_eq!(projects.1, 1, "the deleted item stops counting");

    let deleted =
        changed_item(&d, "D", 1, d.updated_at()).with_deleted_at(Some(ts(T0 + 6 * ONE_SECOND)));
    db.write(|transaction| update_item(transaction, &deleted).map(|_| ()))
        .expect("soft-delete the last 项目 item");
    let counts = db.read(list_category_counts).expect("category counts");
    assert_eq!(
        counts.len(),
        2,
        "a category with no visible item disappears"
    );
    assert!(
        counts.iter().all(|(name, _)| name != "项目"),
        "项目 must not be reported with a zero count: {counts:?}"
    );
}

#[test]
fn list_limit_is_clamped_to_the_documented_maximum() {
    assert_eq!(MAX_LIST_LIMIT, 1000);
    let (_dir, db) = open_temp_db();
    db.write(|transaction| {
        for index in 0..=MAX_LIST_LIMIT {
            let id = ItemId::from_uuid(uuid::Uuid::from_u128(u128::from(index) + 1));
            let item = item_at(id, &format!("item {index}"), ts(T0 + i64::from(index)));
            insert_item(transaction, &item)?;
        }
        Ok(())
    })
    .expect("seed beyond the cap");

    let all = db
        .read(|connection| list_items(connection, &ListQuery::new(u32::MAX)))
        .expect("clamped list");
    assert_eq!(all.len(), MAX_LIST_LIMIT as usize);
    assert_eq!(
        all[0].created_at(),
        ts(T0 + i64::from(MAX_LIST_LIMIT)),
        "newest first"
    );
    assert_eq!(all[0].title(), "item 1000");
}

// ---------------------------------------------------------------------------
// 2. batch reads
// ---------------------------------------------------------------------------

#[test]
fn items_by_ids_skips_missing_and_orders_deterministically() {
    let (_dir, db) = open_temp_db();
    let a = item_at(item_id(ITEM_A), "A", ts(T0));
    let b = item_at(item_id(ITEM_B), "B", ts(T0 + ONE_SECOND));
    let c = item_at(item_id(ITEM_C), "C", ts(T0 + 2 * ONE_SECOND));
    let hidden = item_at(item_id(ITEM_D), "hidden", ts(T0 + 3 * ONE_SECOND))
        .with_deleted_at(Some(ts(T0 + 3 * ONE_SECOND)));
    db.write(|transaction| {
        for item in [&a, &b, &c, &hidden] {
            insert_item(transaction, item)?;
        }
        Ok(())
    })
    .expect("seed");

    let empty = db
        .read(|connection| items_by_ids(connection, &[], true))
        .expect("empty batch");
    assert!(empty.is_empty());

    let found = db
        .read(|connection| {
            items_by_ids(
                connection,
                &[c.id(), a.id(), item_id(ITEM_MISSING), b.id(), a.id()],
                false,
            )
        })
        .expect("batch");
    assert_eq!(
        found.iter().map(Item::id).collect::<Vec<_>>(),
        vec![c.id(), b.id(), a.id()],
        "created_at DESC, id DESC and no duplicates"
    );

    let without_hidden = db
        .read(|connection| items_by_ids(connection, &[hidden.id()], false))
        .expect("hidden batch");
    assert!(without_hidden.is_empty());
    let with_hidden = db
        .read(|connection| items_by_ids(connection, &[hidden.id()], true))
        .expect("hidden batch with flag");
    assert_eq!(with_hidden.len(), 1);
    assert_eq!(with_hidden[0].id(), hidden.id());
}

#[test]
fn sources_and_assets_batch_reads_group_by_item() {
    let (_dir, db) = open_temp_db();
    let a = item_at(item_id(ITEM_A), "A", ts(T0));
    let b = item_at(item_id(ITEM_B), "B", ts(T0));
    db.write(|transaction| {
        insert_item(transaction, &a)?;
        insert_item(transaction, &b)?;
        add_source(
            transaction,
            &source(
                SOURCE_1,
                a.id(),
                "C:/a-1.txt",
                ts(T0),
                Some("notepad"),
                text_metadata("a1"),
            ),
        )?;
        add_source(
            transaction,
            &source(
                SOURCE_2,
                a.id(),
                "C:/a-2.txt",
                ts(T0 + ONE_SECOND),
                None,
                JsonMap::new(),
            ),
        )?;
        add_source(
            transaction,
            &source(SOURCE_3, b.id(), "C:/b-1.txt", ts(T0), None, JsonMap::new()),
        )?;
        add_asset(transaction, &managed_asset(ASSET_1, a.id(), 1, ts(T0)))?;
        add_asset(transaction, &reference_asset(ASSET_2, b.id(), 2))?;
        Ok(())
    })
    .expect("seed children");

    let a_sources = db
        .read(|connection| sources_for_item(connection, a.id()))
        .expect("sources for a");
    assert_eq!(a_sources.len(), 2);
    assert_eq!(a_sources[0].id(), source_id(SOURCE_1));
    assert_eq!(a_sources[1].id(), source_id(SOURCE_2), "captured_at ASC");
    assert_eq!(a_sources[0].metadata()["page"], json!(3));
    assert_eq!(a_sources[0].source_app(), Some("notepad"));

    let grouped = db
        .read(|connection| {
            sources_for_items(connection, &[b.id(), item_id(ITEM_MISSING), a.id(), b.id()])
        })
        .expect("batch sources");
    assert_eq!(grouped.len(), 2, "missing ids are skipped, no empty entry");
    assert_eq!(grouped[&a.id()].len(), 2);
    assert_eq!(grouped[&b.id()].len(), 1);
    assert_eq!(grouped[&a.id()][1].id(), source_id(SOURCE_2));

    let empty = db
        .read(|connection| sources_for_items(connection, &[]))
        .expect("empty sources batch");
    assert!(empty.is_empty());

    let a_assets = db
        .read(|connection| assets_for_item(connection, a.id()))
        .expect("assets for a");
    assert_eq!(a_assets.len(), 1);
    assert_eq!(a_assets[0].storage_mode(), StorageMode::Managed);
    assert_eq!(
        a_assets[0].object_key(),
        Some(&*format!("aa/bb/{}", sha(1)))
    );
    assert_eq!(a_assets[0].size_bytes(), 42);

    let assets = db
        .read(|connection| assets_for_items(connection, &[b.id(), a.id()]))
        .expect("batch assets");
    assert_eq!(assets.len(), 2);
    assert_eq!(assets[&b.id()][0].storage_mode(), StorageMode::Reference);
    let asset = db
        .read(|connection| asset_by_id(connection, asset_id(ASSET_2)))
        .expect("asset by its own id")
        .expect("asset exists");
    assert_eq!(asset.item_id(), b.id());
    let missing_asset = db
        .read(|connection| {
            asset_by_id(connection, asset_id("20000000-0000-4000-8000-0000000000ff"))
        })
        .expect("missing asset");
    assert!(missing_asset.is_none());

    // A source referencing a missing item must be rejected by the foreign key.
    let orphan = source(
        SOURCE_3,
        item_id(ITEM_MISSING),
        "C:/orphan.txt",
        ts(T0),
        None,
        JsonMap::new(),
    );
    let error = db
        .write(|transaction| add_source(transaction, &orphan))
        .expect_err("foreign key must reject an orphan source");
    assert_eq!(error.code(), ErrorCode::StorageError);
}

// ---------------------------------------------------------------------------
// 3. classification update vs. metadata update
// ---------------------------------------------------------------------------

#[test]
fn classification_update_keeps_revision_and_updated_at() {
    let (_dir, db) = open_temp_db();
    let original = item_at(item_id(ITEM_A), "原文", ts(T0));
    db.write(|transaction| insert_item(transaction, &original))
        .expect("insert");

    let changed = db
        .write(|transaction| {
            update_item_classification(
                transaction,
                original.id(),
                Some(" 文档 "),
                &["会议".to_owned(), "重要".to_owned()],
                Some("Markdown"),
            )
        })
        .expect("update classification");
    assert!(changed);

    let loaded = db
        .read(|connection| get_item(connection, original.id(), false))
        .expect("reload")
        .expect("exists");
    assert_eq!(loaded.category(), Some("文档"));
    assert_eq!(loaded.tags(), ["会议", "重要"]);
    assert_eq!(
        loaded.format(),
        Some(inflow_domain::enums::ItemFormat::Markdown)
    );
    assert_eq!(
        loaded.title(),
        original.title(),
        "classification must not touch title"
    );
    assert_eq!(loaded.current_revision(), original.current_revision());
    assert_eq!(loaded.updated_at(), original.updated_at());
    assert_eq!(loaded.created_at(), original.created_at());

    let missing = db
        .write(|transaction| {
            update_item_classification(transaction, item_id(ITEM_MISSING), None, &[], None)
        })
        .expect("update missing classification");
    assert!(!missing, "no row must report false");

    let error = db
        .write(|transaction| {
            update_item_classification(transaction, original.id(), None, &[], Some("not-a-format"))
        })
        .expect_err("unknown format must be rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "format");
}

#[test]
fn guarded_classification_requires_the_exact_revision_and_baseline() {
    let (_dir, db) = open_temp_db();
    let original = item_at(item_id(ITEM_A), "原文", ts(T0));
    db.write(|transaction| {
        insert_item(transaction, &original)?;
        update_item_classification(
            transaction,
            original.id(),
            Some("旧分类"),
            &["旧标签".to_owned()],
            Some("pdf"),
        )
    })
    .expect("seed classification");

    let applied = db
        .write(|transaction| {
            update_item_classification_with_guard(
                transaction,
                original.id(),
                1,
                Some("旧分类"),
                &["旧标签".to_owned()],
                Some("技术/数据库"),
                &["SQLite".to_owned(), "索引".to_owned()],
            )
        })
        .expect("apply current classification");
    assert!(applied);
    let current = db
        .read(|connection| get_item(connection, original.id(), false))
        .expect("read current")
        .expect("current item");
    assert_eq!(current.category(), Some("技术/数据库"));
    assert_eq!(current.tags(), ["SQLite", "索引"]);
    assert_eq!(
        current.format(),
        Some(inflow_domain::enums::ItemFormat::Pdf)
    );
    assert_eq!(current.current_revision(), 1);
    assert_eq!(current.updated_at(), original.updated_at());

    for stale_revision in [1, 2] {
        let changed = db
            .write(|transaction| {
                update_item_classification_with_guard(
                    transaction,
                    original.id(),
                    stale_revision,
                    Some("旧分类"),
                    &["旧标签".to_owned()],
                    Some("不应写入"),
                    &[],
                )
            })
            .expect("stale baseline must be a clean no-op");
        assert!(!changed, "stale revision {stale_revision} must not write");
    }
    let unchanged = db
        .read(|connection| get_item(connection, original.id(), false))
        .expect("reread")
        .expect("item");
    assert_eq!(unchanged.category(), Some("技术/数据库"));
    assert_eq!(unchanged.tags(), ["SQLite", "索引"]);
}

#[test]
fn metadata_update_changes_revision_and_updated_at() {
    let (_dir, db) = open_temp_db();
    let original = item_at(item_id(ITEM_A), "原标题", ts(T0));
    db.write(|transaction| insert_item(transaction, &original))
        .expect("insert");

    // Seed a format so the test proves update_item leaves it alone.
    db.write(|transaction| {
        update_item_classification(transaction, original.id(), None, &[], Some("pdf"))
    })
    .expect("seed format");

    let next = Item::from_parts(
        original.id(),
        "新标题",
        original.primary_type(),
        original.security_level(),
        original.cloud_policy(),
        2,
        original.created_at(),
        ts(T0 + 5 * ONE_SECOND),
        Some("新的摘要"),
        None,
        Some("新分类"),
        &["新标签".to_owned()],
        Some("pdf"),
    )
    .expect("build update");

    let changed = db
        .write(|transaction| update_item(transaction, &next))
        .expect("update item");
    assert!(changed);

    let loaded = db
        .read(|connection| get_item(connection, original.id(), false))
        .expect("reload")
        .expect("exists");
    assert_eq!(loaded.title(), "新标题");
    assert_eq!(loaded.summary(), Some("新的摘要"));
    assert_eq!(loaded.category(), Some("新分类"));
    assert_eq!(loaded.tags(), ["新标签"]);
    assert_eq!(loaded.current_revision(), 2);
    assert_eq!(loaded.updated_at(), ts(T0 + 5 * ONE_SECOND));
    assert_eq!(loaded.created_at(), original.created_at());
    // update_item does not write primary_type/security/cloud/created_at/format.
    assert_eq!(loaded.format(), Some(inflow_domain::enums::ItemFormat::Pdf));

    let missing = db
        .write(|transaction| update_item(transaction, &item_at(item_id(ITEM_MISSING), "x", ts(T0))))
        .expect("update missing");
    assert!(!missing);
}

// ---------------------------------------------------------------------------
// 4. optimistic concurrency
// ---------------------------------------------------------------------------

#[test]
fn revision_guard_writes_once_and_rejects_stale_callers() {
    let (_dir, db) = open_temp_db();
    let original = item_at(item_id(ITEM_A), "第一版", ts(T0));
    db.write(|transaction| insert_item(transaction, &original))
        .expect("insert");

    let updated = db
        .write(|transaction| {
            update_item_with_revision_guard(transaction, original.id(), 1, |current| {
                Ok(changed_item(current, "第二版", 2, ts(T0 + ONE_SECOND)))
            })
        })
        .expect("first guarded write");
    assert_eq!(updated.current_revision(), 2);
    assert_eq!(updated.title(), "第二版");

    let conflict = db
        .write(|transaction| {
            update_item_with_revision_guard(transaction, original.id(), 1, |current| {
                Ok(changed_item(
                    current,
                    "过期写入",
                    2,
                    ts(T0 + 2 * ONE_SECOND),
                ))
            })
        })
        .expect_err("stale revision must conflict");
    assert_eq!(conflict.code(), ErrorCode::RevisionConflict);
    assert_eq!(conflict.details()["expected_revision"], json!(1));
    assert_eq!(conflict.details()["actual_revision"], json!(2));
    assert_eq!(conflict.details()["item_id"], json!(ITEM_A));

    let unchanged = db
        .read(|connection| get_item(connection, original.id(), false))
        .expect("reload")
        .expect("exists");
    assert_eq!(unchanged.current_revision(), 2);
    assert_eq!(
        unchanged.title(),
        "第二版",
        "a conflict must not write anything"
    );
    assert_eq!(unchanged.updated_at(), ts(T0 + ONE_SECOND));

    let missing = db
        .write(|transaction| {
            update_item_with_revision_guard(transaction, item_id(ITEM_MISSING), 1, |current| {
                Ok(changed_item(current, "x", 2, ts(T0)))
            })
        })
        .expect_err("missing item");
    assert_eq!(missing.code(), ErrorCode::ItemNotFound);

    let not_bumped = db
        .write(|transaction| {
            update_item_with_revision_guard(transaction, original.id(), 2, |current| {
                Ok(changed_item(
                    current,
                    "没有递增",
                    2,
                    ts(T0 + 2 * ONE_SECOND),
                ))
            })
        })
        .expect_err("a guard patch must bump the revision");
    assert_eq!(not_bumped.code(), ErrorCode::ValidationError);
    assert_eq!(not_bumped.details()["field"], "current_revision");

    let wrong_id = db
        .write(|transaction| {
            update_item_with_revision_guard(transaction, original.id(), 2, |_current| {
                Ok(changed_item(
                    &item_at(item_id(ITEM_B), "别的条目", ts(T0)),
                    "x",
                    3,
                    ts(T0),
                ))
            })
        })
        .expect_err("a guard patch must keep the item id");
    assert_eq!(wrong_id.code(), ErrorCode::InternalError);

    let still_same = db
        .read(|connection| get_item(connection, original.id(), false))
        .expect("reload")
        .expect("exists");
    assert_eq!(still_same.current_revision(), 2);
    assert_eq!(still_same.title(), "第二版");
}

#[test]
fn concurrent_guarded_writes_let_exactly_one_win() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let db_left = Db::open(&path).expect("open left writer");
    let db_right = Db::open(&path).expect("open right writer");
    let item = item_at(item_id(ITEM_A), "并发前", ts(T0));
    db_left
        .write(|transaction| insert_item(transaction, &item))
        .expect("insert");

    let barrier = Barrier::new(2);
    let attempt = |db: &Db, title: &str| -> inflow_domain::Result<Item> {
        barrier.wait();
        db.write(|transaction| {
            update_item_with_revision_guard(transaction, item.id(), 1, |current| {
                Ok(changed_item(current, title, 2, ts(T0 + ONE_SECOND)))
            })
        })
    };

    let (left, right) = thread::scope(|scope| {
        let left = scope.spawn(|| attempt(&db_left, "左"));
        let right = scope.spawn(|| attempt(&db_right, "右"));
        (
            left.join().expect("left thread"),
            right.join().expect("right thread"),
        )
    });

    let mut winners = Vec::new();
    let mut conflicts = Vec::new();
    for outcome in [left, right] {
        match outcome {
            Ok(item) => winners.push(item),
            Err(error) => conflicts.push(error),
        }
    }
    assert_eq!(winners.len(), 1, "exactly one writer must commit");
    assert_eq!(conflicts.len(), 1, "exactly one writer must conflict");
    assert_eq!(conflicts[0].code(), ErrorCode::RevisionConflict);
    assert_eq!(conflicts[0].details()["actual_revision"], json!(2));

    let winner = winners.remove(0);
    let winner_title = winner.title().to_owned();
    assert_eq!(winner.current_revision(), 2);
    let stored = db_left
        .read(|connection| get_item(connection, item.id(), false))
        .expect("reload")
        .expect("exists");
    assert_eq!(stored.current_revision(), 2, "only one increment, not two");
    assert_eq!(stored.title(), winner_title);
}

// ---------------------------------------------------------------------------
// 5. transaction rollback
// ---------------------------------------------------------------------------

#[test]
fn a_failed_write_rolls_back_every_row() {
    let (_dir, db) = open_temp_db();
    let item = item_at(item_id(ITEM_A), "会回滚", ts(T0));
    let source = source(
        SOURCE_1,
        item.id(),
        "C:/rollback.txt",
        ts(T0),
        None,
        JsonMap::new(),
    );

    let error = db
        .write(|transaction| {
            insert_item(transaction, &item)?;
            add_source(transaction, &source)?;
            Err::<(), _>(IwError::validation("title", "simulated failure"))
        })
        .expect_err("the write must report the injected error");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(count_items_of(&db), 0, "no half-committed item");
    assert_eq!(count_rows(&db, "sources"), 0);

    db.write(|transaction| insert_item(transaction, &item))
        .expect("a later write still commits");
    assert_eq!(count_items_of(&db), 1);
}

// ---------------------------------------------------------------------------
// 6. foreign keys, cascades and FTS non-cascade
// ---------------------------------------------------------------------------

#[test]
fn deleting_an_item_cascades_children_but_not_fts_rows() {
    let (_dir, db) = open_temp_db();
    let item = item_at(item_id(ITEM_A), "知识库笔记", ts(T0));
    let document = document(
        DOCUMENT_1,
        item.id(),
        1,
        "本地面向个人的知识库支持中文全文检索",
        1,
    );
    db.write(|transaction| {
        insert_item(transaction, &item)?;
        add_source(
            transaction,
            &source(
                SOURCE_1,
                item.id(),
                "C:/note.txt",
                ts(T0),
                None,
                JsonMap::new(),
            ),
        )?;
        add_asset(transaction, &managed_asset(ASSET_1, item.id(), 1, ts(T0)))?;
        add_document(transaction, &document, item.title())?;
        add_revision(
            transaction,
            &revision(REVISION_1, item.id(), 1, JsonMap::new()),
        )?;
        Ok(())
    })
    .expect("seed item graph");
    seed_generation(&db, 1);
    db.write(|transaction| {
        add_chunks(
            transaction,
            &[chunk(CHUNK_1, &document, 1, 0, "知识库分块")],
        )?;
        Ok(())
    })
    .expect("seed chunk");

    assert_eq!(count_rows(&db, "sources"), 1);
    assert_eq!(count_rows(&db, "assets"), 1);
    assert_eq!(count_rows(&db, "documents"), 1);
    assert_eq!(count_rows(&db, "revisions"), 1);
    assert_eq!(count_rows(&db, "chunks"), 1);
    assert_eq!(
        scalar(
            &db,
            "SELECT COUNT(*) FROM documents_fts WHERE documents_fts MATCH '知识库'"
        ),
        1,
        "add_document must index the canonical text"
    );

    db.write(|transaction| {
        transaction
            .execute("DELETE FROM items WHERE id = ?1", [item.id().to_string()])
            .map_err(sql_error)?;
        Ok(())
    })
    .expect("hard delete item");

    assert_eq!(count_rows(&db, "sources"), 0);
    assert_eq!(count_rows(&db, "assets"), 0);
    assert_eq!(count_rows(&db, "documents"), 0);
    assert_eq!(count_rows(&db, "revisions"), 0);
    assert_eq!(count_rows(&db, "chunks"), 0);
    assert_eq!(
        count_rows(&db, "documents_fts"),
        1,
        "FTS5 tables do not participate in foreign-key cascades"
    );
    assert_eq!(
        scalar(
            &db,
            "SELECT COUNT(*) FROM documents_fts
             JOIN documents d ON d.id = documents_fts.document_id
             WHERE documents_fts MATCH '知识库'"
        ),
        0,
        "the retrieval join hides the stale FTS row"
    );

    // The hard-delete path must clean the FTS mirror explicitly.
    db.write(|transaction| {
        transaction
            .execute(
                "DELETE FROM documents_fts WHERE item_id = ?1",
                [item.id().to_string()],
            )
            .map_err(sql_error)?;
        Ok(())
    })
    .expect("clean fts");
    assert_eq!(count_rows(&db, "documents_fts"), 0);
}

// ---------------------------------------------------------------------------
// 7. aggregates
// ---------------------------------------------------------------------------

#[test]
fn item_detail_loads_every_child_collection() {
    let (_dir, db) = open_temp_db();
    let item = item_at(item_id(ITEM_A), "聚合", ts(T0));
    let document_1 = document(DOCUMENT_1, item.id(), 1, "第一版正文", 1);
    let document_2 = document(DOCUMENT_2, item.id(), 2, "第二版正文", 2);
    db.write(|transaction| {
        insert_item(transaction, &item)?;
        add_source(
            transaction,
            &source(
                SOURCE_1,
                item.id(),
                "C:/one.txt",
                ts(T0),
                None,
                JsonMap::new(),
            ),
        )?;
        add_source(
            transaction,
            &source(
                SOURCE_2,
                item.id(),
                "C:/two.txt",
                ts(T0 + ONE_SECOND),
                Some("editor"),
                JsonMap::new(),
            ),
        )?;
        add_asset(transaction, &managed_asset(ASSET_1, item.id(), 1, ts(T0)))?;
        add_document(transaction, &document_1, item.title())?;
        add_document(transaction, &document_2, item.title())?;
        add_revision(
            transaction,
            &revision(REVISION_1, item.id(), 1, JsonMap::new()),
        )?;
        add_revision(
            transaction,
            &revision(REVISION_2, item.id(), 2, JsonMap::new()),
        )?;
        Ok(())
    })
    .expect("seed aggregate");

    let detail = db
        .read(|connection| item_detail(connection, item.id(), false))
        .expect("detail")
        .expect("exists");
    assert_eq!(detail.item(), &item);
    assert_eq!(detail.sources().len(), 2);
    assert_eq!(detail.sources()[1].id(), source_id(SOURCE_2));
    assert_eq!(detail.assets().len(), 1);
    assert_eq!(detail.documents().len(), 2);
    assert_eq!(
        detail
            .documents()
            .iter()
            .map(Document::revision)
            .collect::<Vec<_>>(),
        vec![2, 1],
        "documents are newest revision first"
    );
    assert_eq!(detail.latest_document().map(Document::revision), Some(2));
    assert_eq!(
        detail
            .revisions()
            .iter()
            .map(Revision::revision)
            .collect::<Vec<_>>(),
        vec![2, 1]
    );

    let missing = db
        .read(|connection| item_detail(connection, item_id(ITEM_MISSING), true))
        .expect("missing detail");
    assert!(missing.is_none());

    let deleted = item_at(item_id(ITEM_B), "已删除聚合", ts(T0 + 3 * ONE_SECOND))
        .with_deleted_at(Some(ts(T0 + 4 * ONE_SECOND)));
    db.write(|transaction| insert_item(transaction, &deleted))
        .expect("insert deleted");
    assert!(db
        .read(|connection| item_detail(connection, deleted.id(), false))
        .expect("hidden detail")
        .is_none());
    assert!(db
        .read(|connection| item_detail(connection, deleted.id(), true))
        .expect("included detail")
        .is_some());
}

#[test]
fn item_details_batches_children_by_item() {
    let (_dir, db) = open_temp_db();
    let first = item_at(item_id(ITEM_A), "较早", ts(T0));
    let second = item_at(item_id(ITEM_B), "较新", ts(T0 + ONE_SECOND));
    db.write(|transaction| {
        insert_item(transaction, &first)?;
        insert_item(transaction, &second)?;
        add_source(
            transaction,
            &source(
                SOURCE_1,
                first.id(),
                "C:/first.txt",
                ts(T0),
                None,
                JsonMap::new(),
            ),
        )?;
        add_source(
            transaction,
            &source(
                SOURCE_2,
                second.id(),
                "C:/second.txt",
                ts(T0),
                None,
                JsonMap::new(),
            ),
        )?;
        add_document(
            transaction,
            &document(DOCUMENT_1, first.id(), 1, "first body", 1),
            first.title(),
        )?;
        add_revision(
            transaction,
            &revision(REVISION_1, second.id(), 1, JsonMap::new()),
        )?;
        Ok(())
    })
    .expect("seed");

    let empty = db
        .read(|connection| item_details(connection, &[], true))
        .expect("empty details");
    assert!(empty.is_empty());

    let details = db
        .read(|connection| {
            item_details(
                connection,
                &[first.id(), item_id(ITEM_MISSING), second.id()],
                false,
            )
        })
        .expect("batch details");
    assert_eq!(details.len(), 2);
    assert_eq!(details[0].item().id(), second.id(), "created_at DESC");
    assert_eq!(details[1].item().id(), first.id());
    assert_eq!(details[0].sources().len(), 1);
    assert_eq!(details[0].sources()[0].item_id(), second.id());
    assert_eq!(details[0].revisions().len(), 1);
    assert!(details[0].documents().is_empty());
    assert_eq!(details[1].documents().len(), 1);
    assert_eq!(details[1].documents()[0].id(), document_id(DOCUMENT_1));
    assert!(details[1].revisions().is_empty());

    let direct = db
        .read(|connection| revisions_for_item(connection, second.id()))
        .expect("direct revisions");
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].revision(), 1);

    let grouped_revisions = db
        .read(|connection| revisions_for_items(connection, &[second.id(), first.id()]))
        .expect("batch revisions");
    assert_eq!(
        grouped_revisions.len(),
        1,
        "items without revisions are skipped"
    );
    assert_eq!(grouped_revisions[&second.id()].len(), 1);
    assert_eq!(grouped_revisions[&second.id()][0].item_id(), second.id());
}

// ---------------------------------------------------------------------------
// 7b. document lookups and FTS insertion
// ---------------------------------------------------------------------------

#[test]
fn document_lookups_and_full_text_indexing() {
    let (_dir, db) = open_temp_db();
    let item = item_at(item_id(ITEM_A), "知识库", ts(T0));
    let document_1 = document(DOCUMENT_1, item.id(), 1, "本地面向个人的知识库", 1);
    let document_2 = document(DOCUMENT_2, item.id(), 2, "更新后的知识库正文", 2);
    db.write(|transaction| {
        insert_item(transaction, &item)?;
        add_document(transaction, &document_1, item.title())?;
        add_document(transaction, &document_2, item.title())?;
        Ok(())
    })
    .expect("seed documents");

    let documents = db
        .read(|connection| documents_for_item(connection, item.id()))
        .expect("documents");
    assert_eq!(
        documents.iter().map(Document::id).collect::<Vec<_>>(),
        vec![document_id(DOCUMENT_2), document_id(DOCUMENT_1)],
        "revision DESC"
    );

    let latest = db
        .read(|connection| latest_document(connection, item.id()))
        .expect("latest")
        .expect("exists");
    assert_eq!(latest.revision(), 2);

    let by_id = db
        .read(|connection| document_by_id(connection, document_id(DOCUMENT_1)))
        .expect("by id")
        .expect("exists");
    assert_eq!(by_id.canonical_text(), "本地面向个人的知识库");

    let by_hash = db
        .read(|connection| document_by_content_hash(connection, item.id(), &sha(1).to_uppercase()))
        .expect("by hash")
        .expect("exists");
    assert_eq!(
        by_hash.id(),
        document_id(DOCUMENT_1),
        "hash lookup lowercases"
    );

    let unknown = db
        .read(|connection| document_by_content_hash(connection, item.id(), &sha(9)))
        .expect("unknown hash");
    assert!(unknown.is_none());

    let invalid = db
        .read(|connection| document_by_content_hash(connection, item.id(), "not-a-hash"))
        .expect_err("invalid content hash");
    assert_eq!(invalid.code(), ErrorCode::ValidationError);
    assert_eq!(invalid.details()["field"], "content_hash");

    let grouped = db
        .read(|connection| documents_for_items(connection, &[item.id()]))
        .expect("batch documents");
    assert_eq!(grouped[&item.id()].len(), 2);
    assert_eq!(grouped[&item.id()][0].revision(), 2);

    assert_eq!(
        scalar(
            &db,
            "SELECT COUNT(*) FROM documents_fts WHERE documents_fts MATCH '知识库'"
        ),
        2,
        "add_document must insert one FTS row per document"
    );
}

// ---------------------------------------------------------------------------
// 8. chunk lifecycle
// ---------------------------------------------------------------------------

#[test]
fn chunk_insert_delete_count_and_uniqueness() {
    let (_dir, db) = open_temp_db();
    let item = item_at(item_id(ITEM_A), "分块", ts(T0));
    let document = document(DOCUMENT_1, item.id(), 1, "用于分块的正文内容", 1);
    db.write(|transaction| {
        insert_item(transaction, &item)?;
        add_document(transaction, &document, item.title())?;
        Ok(())
    })
    .expect("seed document");
    seed_generation(&db, 1);
    seed_generation(&db, 2);

    assert_eq!(
        db.write(|transaction| add_chunks(transaction, &[]))
            .expect("empty chunk batch"),
        0
    );

    let chunks = [
        chunk(CHUNK_1, &document, 1, 0, "第一块"),
        chunk(CHUNK_2, &document, 1, 1, "第二块"),
        chunk(CHUNK_3, &document, 1, 2, "第三块"),
    ];
    let inserted = db
        .write(|transaction| add_chunks(transaction, &chunks))
        .expect("insert chunks");
    assert_eq!(inserted, 3);

    let stored = db
        .read(|connection| chunks_for_document(connection, document.id(), 1))
        .expect("chunks");
    assert_eq!(
        stored
            .iter()
            .map(DocumentChunk::ordinal)
            .collect::<Vec<_>>(),
        vec![0, 1, 2],
        "ordinal ASC"
    );
    assert_eq!(stored[1].heading(), Some("标题"));
    assert_eq!(stored[1].content(), "第二块");
    assert_eq!(stored[2].heading(), None);
    assert_eq!(
        db.read(|connection| count_chunks_for_generation(connection, 1))
            .expect("count generation"),
        3
    );

    // (document_id, generation, ordinal) is UNIQUE.
    let duplicate = chunk(CHUNK_DUPLICATE, &document, 1, 0, "重复块");
    let error = db
        .write(|transaction| add_chunks(transaction, &[duplicate]))
        .expect_err("duplicate ordinal must fail");
    assert_eq!(error.code(), ErrorCode::StorageError);
    assert_eq!(
        db.read(|connection| count_chunks_for_generation(connection, 1))
            .expect("count after duplicate"),
        3,
        "the failed batch must not have inserted anything"
    );

    let deleted = db
        .write(|transaction| delete_chunks_for_document(transaction, document.id(), 1))
        .expect("delete document chunks");
    assert_eq!(deleted, 3);
    assert_eq!(
        db.read(|connection| count_chunks_for_generation(connection, 1))
            .expect("count after delete"),
        0
    );
    let no_op = db
        .write(|transaction| delete_chunks_for_document(transaction, document.id(), 1))
        .expect("delete again");
    assert_eq!(no_op, 0);

    db.write(|transaction| {
        add_chunks(transaction, &[chunk(CHUNK_1, &document, 1, 0, "一代")])?;
        add_chunks(transaction, &[chunk(CHUNK_2, &document, 2, 0, "二代")])?;
        Ok(())
    })
    .expect("seed two generations");
    let removed = db
        .write(|transaction| delete_chunks_for_generation(transaction, 2))
        .expect("delete generation");
    assert_eq!(removed, 1);
    assert_eq!(
        db.read(|connection| count_chunks_for_generation(connection, 2))
            .expect("count generation 2"),
        0
    );
    assert_eq!(
        db.read(|connection| count_chunks_for_generation(connection, 1))
            .expect("count generation 1"),
        1,
        "only the requested generation is deleted"
    );
}

// ---------------------------------------------------------------------------
// 8b. row mapping of NULL / empty / corrupt values
// ---------------------------------------------------------------------------

#[test]
fn row_mapping_handles_nulls_and_rejects_corrupt_json_and_format() {
    let (_dir, db) = open_temp_db();
    let item = item_at(item_id(ITEM_A), "映射", ts(T0));
    db.write(|transaction| insert_item(transaction, &item))
        .expect("insert");

    let clear = |db: &Db, sql: &str| {
        db.write(|transaction| {
            transaction.execute(sql, []).map_err(sql_error)?;
            Ok(())
        })
        .expect("raw update");
    };

    clear(
        &db,
        "UPDATE items SET summary = NULL, category = NULL, deleted_at = NULL, \
         tags_json = '[]', format = NULL",
    );
    let plain = db
        .read(|connection| get_item(connection, item.id(), false))
        .expect("read plain")
        .expect("exists");
    assert_eq!(plain.summary(), None);
    assert_eq!(plain.category(), None);
    assert_eq!(plain.deleted_at(), None);
    assert!(plain.tags().is_empty());
    assert_eq!(plain.format(), None);

    clear(&db, "UPDATE items SET tags_json = 'not json'");
    let corrupt_tags = db
        .read(|connection| get_item(connection, item.id(), false))
        .expect_err("malformed tags JSON must fail");
    assert_eq!(corrupt_tags.code(), ErrorCode::StorageError);
    assert_eq!(corrupt_tags.details()["field"], "items.tags_json");

    clear(&db, "UPDATE items SET tags_json = '{\"not\":\"an array\"}'");
    let wrong_shape = db
        .read(|connection| get_item(connection, item.id(), false))
        .expect_err("a JSON object is not a tags array");
    assert_eq!(wrong_shape.code(), ErrorCode::StorageError);

    clear(
        &db,
        "UPDATE items SET tags_json = '[]', format = 'not-a-format'",
    );
    let bad_format = db
        .read(|connection| get_item(connection, item.id(), false))
        .expect_err("unknown format must not be dropped");
    assert_eq!(bad_format.code(), ErrorCode::ValidationError);
    assert_eq!(bad_format.details()["field"], "format");

    clear(&db, "UPDATE items SET format = NULL");
    db.write(|transaction| {
        add_source(
            transaction,
            &source(
                SOURCE_1,
                item.id(),
                "C:/meta.txt",
                ts(T0),
                None,
                JsonMap::new(),
            ),
        )?;
        Ok(())
    })
    .expect("seed source");
    db.write(|transaction| {
        transaction
            .execute("UPDATE sources SET metadata_json = '[]'", [])
            .map_err(sql_error)?;
        Ok(())
    })
    .expect("corrupt metadata");
    let corrupt_metadata = db
        .read(|connection| sources_for_item(connection, item.id()))
        .expect_err("non-object metadata must fail");
    assert_eq!(corrupt_metadata.code(), ErrorCode::StorageError);
}

// ---------------------------------------------------------------------------
// 9. crash safety
// ---------------------------------------------------------------------------

const CRASH_ENV: &str = "IW_CRASH_CHILD";
const COMMITTED_ITEM: &str = "60000000-0000-4000-8000-000000000001";
const UNCOMMITTED_ITEM: &str = "60000000-0000-4000-8000-000000000002";

#[test]
fn crash_recovery_keeps_only_committed_rows() {
    if let Ok(database_path) = std::env::var(CRASH_ENV) {
        crash_child(&database_path);
    }

    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let committed = item_at(item_id(COMMITTED_ITEM), "已提交", ts(T0));
    {
        let db = Db::open(&path).expect("open before crash");
        db.write(|transaction| insert_item(transaction, &committed))
            .expect("commit one row");
    }

    let executable = std::env::current_exe().expect("test executable path");
    let status = std::process::Command::new(executable)
        .args([
            "--exact",
            "crash_recovery_keeps_only_committed_rows",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CRASH_ENV, path.to_str().expect("temporary path is UTF-8"))
        .status()
        .expect("spawn the crashing child");
    assert_eq!(
        status.code(),
        Some(9),
        "the child must terminate through std::process::exit(9)"
    );

    let db = Db::open(&path).expect("reopen after the crash");
    assert!(
        db.integrity_check().expect("integrity check").is_empty(),
        "SQLite must report a consistent database after the crash"
    );
    assert!(
        db.foreign_key_violations()
            .expect("foreign key check")
            .is_empty(),
        "the crash must not leave dangling child rows"
    );
    db.read(|connection| {
        let committed_row = get_item(connection, committed.id(), true)?;
        assert!(committed_row.is_some(), "the committed row must survive");
        let uncommitted_row = get_item(connection, item_id(UNCOMMITTED_ITEM), true)?;
        assert!(
            uncommitted_row.is_none(),
            "the transaction that was open when the process died must be rolled back"
        );
        assert_eq!(count_items(connection)?, 1);
        Ok(())
    })
    .expect("inspect the recovered database");
}

/// Child-process half of [`crash_recovery_keeps_only_committed_rows`].
///
/// Opens the database, inserts one row inside `Db::write` and exits the process
/// while the transaction is still open. SQLite's WAL recovery must discard it.
fn crash_child(database_path: &str) -> ! {
    let db = Db::open(database_path).unwrap_or_else(|error| {
        eprintln!("crash child: cannot open database: {error}");
        std::process::exit(8);
    });
    let pending = item_at(item_id(UNCOMMITTED_ITEM), "未提交", ts(T0 + ONE_SECOND));
    let _: inflow_domain::Result<()> = db.write(|transaction| -> inflow_domain::Result<()> {
        insert_item(transaction, &pending)?;
        // Exit without committing: this is the simulated process kill.
        std::process::exit(9);
    });
    eprintln!("crash child: the guarded write returned instead of exiting");
    std::process::exit(8);
}

#[test]
fn migrate_local_items_to_cloud_moves_only_eligible_rows() {
    let (_dir, db) = open_temp_db();
    let now = ts(T0);
    let local = item_at(item_id(ITEM_A), "本地条目", now);
    let allowed = Item::from_parts(
        item_id(ITEM_B),
        "已允许云端",
        ItemType::Note,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        None,
    )
    .expect("build the cloud-allowed item");
    let secret = Item::from_parts(
        item_id(ITEM_C),
        "secret 条目",
        ItemType::Note,
        SecurityLevel::Secret,
        CloudPolicy::LocalOnly,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        None,
    )
    .expect("build the secret item");
    let deleted = item_at(item_id(ITEM_D), "已删除的本地条目", now).with_deleted_at(Some(now));

    let migrated = db
        .write(|transaction| {
            insert_item(transaction, &local)?;
            insert_item(transaction, &allowed)?;
            insert_item(transaction, &secret)?;
            insert_item(transaction, &deleted)?;
            let migrated = migrate_local_items_to_cloud(transaction)?;
            assert_eq!(
                migrated,
                vec![local.id()],
                "only the non-secret, live local_only row is migrated"
            );
            assert!(
                migrate_local_items_to_cloud(transaction)?.is_empty(),
                "a second pass has nothing left to migrate"
            );
            Ok(migrated)
        })
        .expect("run the migration");

    assert_eq!(migrated, vec![local.id()]);
    db.read(|connection| {
        let migrated_item = get_item(connection, local.id(), true)?.expect("the local item");
        assert_eq!(migrated_item.cloud_policy(), CloudPolicy::CloudAllowed);
        assert_eq!(migrated_item.current_revision(), 1, "no revision bump");
        assert_eq!(migrated_item.updated_at(), now, "no timestamp rewrite");
        assert_eq!(
            get_item(connection, allowed.id(), true)?
                .expect("the allowed item")
                .cloud_policy(),
            CloudPolicy::CloudAllowed
        );
        assert_eq!(
            get_item(connection, secret.id(), true)?
                .expect("the secret item")
                .cloud_policy(),
            CloudPolicy::LocalOnly,
            "secret content is never widened"
        );
        assert_eq!(
            get_item(connection, deleted.id(), true)?
                .expect("the deleted item")
                .cloud_policy(),
            CloudPolicy::LocalOnly,
            "a soft-deleted item stays untouched"
        );
        Ok(())
    })
    .expect("read the migrated rows");
}

#[test]
fn migrate_private_items_to_local_only_narrows_only_private_cloud_allowed_rows() {
    let (_dir, db) = open_temp_db();
    let now = ts(T0);
    let active = item_at(item_id(ITEM_A), "private 活跃条目", now)
        .with_security_level(SecurityLevel::Private)
        .with_cloud_policy(CloudPolicy::CloudAllowed);
    let deleted = item_at(item_id(ITEM_B), "private 已删除条目", now)
        .with_security_level(SecurityLevel::Private)
        .with_cloud_policy(CloudPolicy::CloudAllowed)
        .with_deleted_at(Some(now));
    let already_local = item_at(item_id(ITEM_C), "private 本地条目", now)
        .with_security_level(SecurityLevel::Private);
    let normal_allowed = item_at(item_id(ITEM_D), "normal 云端条目", now)
        .with_cloud_policy(CloudPolicy::CloudAllowed);
    let normal_local = item_at(item_id(ITEM_E), "normal 本地条目", now);

    let rewritten = db
        .write(|transaction| {
            insert_item(transaction, &active)?;
            insert_item(transaction, &deleted)?;
            insert_item(transaction, &already_local)?;
            insert_item(transaction, &normal_allowed)?;
            insert_item(transaction, &normal_local)?;
            let rewritten = migrate_private_items_to_local_only(transaction)?;
            assert_eq!(
                rewritten, 2,
                "the live and the soft-deleted private cloud_allowed rows match"
            );
            assert_eq!(
                migrate_private_items_to_local_only(transaction)?,
                0,
                "a second pass has nothing left to narrow"
            );
            Ok(rewritten)
        })
        .expect("run the private migration");

    assert_eq!(rewritten, 2);
    db.read(|connection| {
        let active = get_item(connection, active.id(), true)?.expect("the active item");
        assert_eq!(active.cloud_policy(), CloudPolicy::LocalOnly);
        assert_eq!(active.current_revision(), 1, "no revision bump");
        assert_eq!(active.created_at(), now, "no created_at rewrite");
        assert_eq!(active.updated_at(), now, "no timestamp rewrite");

        let deleted = get_item(connection, deleted.id(), true)?.expect("the deleted item");
        assert_eq!(deleted.cloud_policy(), CloudPolicy::LocalOnly);
        assert_eq!(
            deleted.deleted_at(),
            Some(now),
            "the row stays soft-deleted"
        );
        assert_eq!(deleted.current_revision(), 1);
        assert_eq!(deleted.updated_at(), now);

        assert_eq!(
            get_item(connection, already_local.id(), true)?
                .expect("the already-local item")
                .cloud_policy(),
            CloudPolicy::LocalOnly,
            "a private row that is already local is not rewritten"
        );
        assert_eq!(
            get_item(connection, normal_allowed.id(), true)?
                .expect("the normal cloud-allowed item")
                .cloud_policy(),
            CloudPolicy::CloudAllowed,
            "normal content keeps its explicit policy"
        );
        assert_eq!(
            get_item(connection, normal_local.id(), true)?
                .expect("the normal local item")
                .cloud_policy(),
            CloudPolicy::LocalOnly
        );
        Ok(())
    })
    .expect("read the migrated rows");
}

#[test]
fn migrate_secret_descriptions_to_cloud_promotes_only_active_vault_rows() {
    let (_dir, db) = open_temp_db();
    let now = ts(T0);
    let active_vault =
        item_at(item_id(ITEM_A), "npm 恢复code", now).with_security_level(SecurityLevel::Private);
    let deleted_vault = item_at(item_id(ITEM_B), "已删密码", now)
        .with_security_level(SecurityLevel::Private)
        .with_deleted_at(Some(now));
    let plain_private =
        item_at(item_id(ITEM_C), "私密日记", now).with_security_level(SecurityLevel::Private);
    let sealed = inflow_storage::vault::SealedSecret {
        key_id: inflow_storage::vault::VAULT_KEY_ID.to_owned(),
        nonce: vec![1u8; 12],
        ciphertext: vec![2u8; 24],
    };

    let migrated = db
        .write(|transaction| {
            insert_item(transaction, &active_vault)?;
            insert_item(transaction, &deleted_vault)?;
            insert_item(transaction, &plain_private)?;
            inflow_storage::vault::upsert_secret(
                transaction,
                "123e4567-e89b-42d3-a456-426614174091",
                &active_vault.id().to_string(),
                &sealed,
            )?;
            inflow_storage::vault::upsert_secret(
                transaction,
                "123e4567-e89b-42d3-a456-426614174092",
                &deleted_vault.id().to_string(),
                &sealed,
            )?;
            let first =
                inflow_storage::repositories::migrate_secret_descriptions_to_cloud(transaction)?;
            let second =
                inflow_storage::repositories::migrate_secret_descriptions_to_cloud(transaction)?;
            assert!(second.is_empty(), "a second pass is idempotent");
            Ok(first)
        })
        .expect("migrate secret descriptions");

    assert_eq!(migrated, vec![active_vault.id()]);
    db.read(|connection| {
        let vault = get_item(connection, active_vault.id(), true)?.expect("vault");
        assert_eq!(vault.security_level(), SecurityLevel::Normal);
        assert_eq!(vault.cloud_policy(), CloudPolicy::CloudAllowed);
        assert_eq!(vault.current_revision(), 1);
        assert_eq!(vault.updated_at(), now);

        let deleted = get_item(connection, deleted_vault.id(), true)?.expect("deleted vault");
        assert_eq!(deleted.security_level(), SecurityLevel::Private);
        assert_eq!(deleted.cloud_policy(), CloudPolicy::LocalOnly);

        let private = get_item(connection, plain_private.id(), true)?.expect("plain private");
        assert_eq!(private.security_level(), SecurityLevel::Private);
        assert_eq!(private.cloud_policy(), CloudPolicy::LocalOnly);
        Ok(())
    })
    .expect("verify migrated secret descriptions");
}

#[test]
fn find_active_managed_image_by_sha256_matches_by_source_and_ignores_deleted_or_disk_files() {
    let (_dir, db) = open_temp_db();
    let now = ts(T0);
    let sha = "a".repeat(64);
    let url_item = Item::from_parts(
        item_id(ITEM_A),
        "web img",
        ItemType::Image,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        Some("image"),
    )
    .expect("url item");
    let inline_item = Item::from_parts(
        item_id(ITEM_B),
        "inline img",
        ItemType::Image,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        Some("image"),
    )
    .expect("inline item");
    let deleted_url_item = Item::from_parts(
        item_id(ITEM_C),
        "deleted web img",
        ItemType::Image,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        Some("image"),
    )
    .expect("deleted item")
    .with_deleted_at(Some(now));
    let disk_file_item = Item::from_parts(
        ItemId::new_v7(),
        "disk img",
        ItemType::Image,
        SecurityLevel::Normal,
        CloudPolicy::CloudAllowed,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        Some("image"),
    )
    .expect("disk item");

    db.write(|tx| {
        for (item, kind, uri) in [
            (
                &url_item,
                SourceKind::Url,
                "https://example.com/a".to_owned(),
            ),
            (
                &inline_item,
                SourceKind::File,
                format!("inline-image:{}", inline_item.id()),
            ),
            (
                &deleted_url_item,
                SourceKind::Url,
                "https://example.com/deleted".to_owned(),
            ),
            (
                &disk_file_item,
                SourceKind::File,
                r"C:\Users\demo\pic.png".to_owned(),
            ),
        ] {
            insert_item(tx, item)?;
            let source = Source::from_parts(
                SourceId::new_v7(),
                item.id(),
                kind,
                &uri,
                now,
                None,
                Map::new(),
            )?;
            add_source(tx, &source)?;
            let object_key = format!("aa/aa/{sha}");
            let asset = Asset::from_parts(
                AssetId::new_v7(),
                item.id(),
                StorageMode::Managed,
                "pic.png",
                "image/png",
                128,
                &sha,
                now,
                Some(&object_key),
            )?;
            add_asset(tx, &asset)?;
        }
        Ok(())
    })
    .expect("seed managed images");

    db.read(|conn| {
        assert_eq!(
            inflow_storage::repositories::find_active_managed_image_by_sha256(
                conn,
                &sha,
                Some("https://example.com/a"),
                SecurityLevel::Normal,
            )?,
            Some(url_item.id())
        );
        assert_eq!(
            inflow_storage::repositories::find_active_managed_image_by_sha256(
                conn,
                &sha,
                Some("https://example.com/a"),
                SecurityLevel::Private,
            )?,
            None
        );
        assert_eq!(
            inflow_storage::repositories::find_active_managed_image_by_sha256(
                conn,
                &sha,
                Some("https://example.com/other"),
                SecurityLevel::Normal,
            )?,
            None
        );
        assert_eq!(
            inflow_storage::repositories::find_active_managed_image_by_sha256(
                conn,
                &sha,
                Some("https://example.com/deleted"),
                SecurityLevel::Normal,
            )?,
            None
        );
        // None only matches `inline-image:...` items, never disk files or URL items.
        assert_eq!(
            inflow_storage::repositories::find_active_managed_image_by_sha256(
                conn,
                &sha,
                None,
                SecurityLevel::Normal,
            )?,
            Some(inline_item.id())
        );
        assert_eq!(
            inflow_storage::repositories::find_active_managed_image_by_sha256(
                conn,
                &sha,
                None,
                SecurityLevel::Private,
            )?,
            None
        );
        Ok(())
    })
    .expect("query managed images");
}
