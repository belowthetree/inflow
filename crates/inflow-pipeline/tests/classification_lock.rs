//! The manual classification lock, read straight from the `revisions` table.
//!
//! The lock is derived data: `IwCore::update_item` writes one revision per
//! correction, and a correction that touches `category` or `tags` locks the
//! classification against the model. These tests pin the derivation itself; the
//! stage behaviour lives in `classification.rs`.

use chrono::Utc;

use inflow_domain::enums::{ActorKind, CloudPolicy, ItemType, SecurityLevel};
use inflow_domain::ids::{ItemId, RevisionId};
use inflow_domain::models::{Item, JsonMap, Revision};
use inflow_domain::{ErrorCode, IwError};
use inflow_pipeline::store;
use inflow_storage::db::Db;
use inflow_storage::repositories;
use inflow_testkit::TempDataDir;
use serde_json::Value;

fn fixture() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open fresh database");
    (dir, db)
}

fn insert_item(db: &Db) -> Item {
    let now = Utc::now();
    let item = Item::from_parts(
        ItemId::new_v7(),
        "锁判定条目",
        ItemType::Note,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        1,
        now,
        now,
        None,
        None,
        Some("规则分类"),
        &["规则标签".to_owned()],
        Some("text"),
    )
    .expect("valid item");
    db.write(|transaction| repositories::insert_item(transaction, &item))
        .expect("insert item");
    item
}

/// One `update_item` revision carrying `fields`.
fn update_revision(item: &Item, revision: u32, fields: Value) -> Revision {
    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("update_item".to_owned()),
    );
    patch.insert("fields".to_owned(), fields);
    Revision::from_parts(
        RevisionId::new_v7(),
        item.id(),
        revision,
        patch,
        ActorKind::User,
        Utc::now(),
    )
    .expect("valid update_item revision")
}

fn add_revision(db: &Db, revision: &Revision) {
    db.write(|transaction| repositories::add_revision(transaction, revision))
        .expect("insert revision");
}

fn locked(db: &Db, item: &Item) -> bool {
    db.read(|connection| store::classification_locked(connection, item.id()))
        .expect("read the lock")
}

#[test]
fn an_item_without_revisions_is_not_locked() {
    let (_dir, db) = fixture();
    let item = insert_item(&db);
    assert!(!locked(&db, &item), "nothing was edited, nothing is locked");
}

#[test]
fn a_capture_revision_does_not_lock() {
    let (_dir, db) = fixture();
    let item = insert_item(&db);
    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("capture_text".to_owned()),
    );
    patch.insert("details".to_owned(), serde_json::json!({ "title": "x" }));
    add_revision(
        &db,
        &Revision::from_parts(
            RevisionId::new_v7(),
            item.id(),
            1,
            patch,
            ActorKind::User,
            Utc::now(),
        )
        .expect("valid capture revision"),
    );
    assert!(!locked(&db, &item));
}

#[test]
fn a_title_only_correction_does_not_lock() {
    let (_dir, db) = fixture();
    let item = insert_item(&db);
    add_revision(
        &db,
        &update_revision(&item, 2, serde_json::json!({ "title": "新标题" })),
    );
    assert!(!locked(&db, &item));
}

#[test]
fn a_category_or_tag_correction_locks() {
    for fields in [
        serde_json::json!({ "category": "人工分类" }),
        serde_json::json!({ "tags": ["人工标签"] }),
        serde_json::json!({ "title": "新标题", "tags": [] }),
    ] {
        let (_dir, db) = fixture();
        let item = insert_item(&db);
        add_revision(&db, &update_revision(&item, 2, fields.clone()));
        assert!(locked(&db, &item), "{fields} must lock the classification");
    }
}

#[test]
fn a_later_title_only_correction_does_not_unlock() {
    let (_dir, db) = fixture();
    let item = insert_item(&db);
    add_revision(
        &db,
        &update_revision(&item, 2, serde_json::json!({ "category": "人工分类" })),
    );
    add_revision(
        &db,
        &update_revision(&item, 3, serde_json::json!({ "title": "之后只改了标题" })),
    );
    assert!(
        locked(&db, &item),
        "the lock is sticky: a later unrelated edit must not hand the classification back to the model"
    );
}

#[test]
fn a_corrupt_patch_is_fail_open() {
    let (_dir, db) = fixture();
    let item = insert_item(&db);
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO revisions (id, item_id, revision, patch_json, actor, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    RevisionId::new_v7().to_string(),
                    item.id().to_string(),
                    2_i64,
                    "not json",
                    "user",
                    1_i64
                ],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("insert a corrupt revision");
    assert!(
        !locked(&db, &item),
        "an unreadable patch must not lock an item forever"
    );
}

#[test]
fn a_storage_failure_is_reported_instead_of_unlocking() {
    let (_dir, db) = fixture();
    let item = insert_item(&db);
    add_revision(
        &db,
        &update_revision(&item, 2, serde_json::json!({ "category": "人工分类" })),
    );
    db.write(|transaction| {
        transaction
            .execute_batch("DROP TABLE revisions")
            .map_err(|error| IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("drop the revisions table");

    let error = db
        .read(|connection| store::classification_locked(connection, item.id()))
        .expect_err("a missing table is a storage failure");
    assert_eq!(error.code(), ErrorCode::StorageError);
}
