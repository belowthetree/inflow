//! T3.4: the `private => local_only` invariant and capture cloud defaults.
//!
//! Every test opens a real `IwCore` over a throw-away data directory and uses
//! the public use cases; the migration test seeds an "old library" through a
//! second storage handle exactly like `tests/cloud_migration.rs` does.
//!
//! What is covered:
//!
//! 1. the three captures (`text` / `url` / `file`) default to
//!    `normal + cloud_allowed`, explicit `local_only` still wins and survives
//!    read-back, and `private` captures default to `local_only`;
//! 2. a `private` capture that asks for `cloud_allowed` is refused at every
//!    entry point (`text` / `url` / `file` / `secret`) with the stable
//!    `validation_error(cloud_policy, private_requires_local_only)` **before**
//!    any write — no item, source, asset, document, revision, chunk, job or
//!    secret row and no object-store file;
//! 3. `update_item` may not widen a private item, and a normal item can still
//!    be widened explicitly;
//! 4. the one-time `private_local_only_v1` migration narrows existing private
//!    rows (soft-deleted ones included) without bumping the revision, rewriting
//!    timestamps or enqueueing a job, and is idempotent.

use std::path::Path;

use inflow_core::dto::{CaptureFileInput, CaptureSecretInput, CaptureTextInput, CaptureUrlInput};
use inflow_core::{CloudPolicy, ErrorCode, IwCore, IwError, SecurityLevel};
use inflow_domain::enums::ItemType;
use inflow_domain::ids::ItemId;
use inflow_domain::models::{Item, JsonMap};
use inflow_domain::validate::utc_now;
use inflow_storage::db::{read_metadata, Db};
use inflow_storage::paths::objects_dir;
use inflow_storage::repositories::{get_item, insert_item};
use inflow_testkit::TempDataDir;

/// `app_metadata` marker key of the private-policy migration.
const PRIVATE_MARKER_KEY: &str = "private_local_only_v1";
/// `app_metadata` marker key of the older widening migration.
const CLOUD_MARKER_KEY: &str = "cloud_policy_default_v1";
/// Tables a capture would write; all must stay empty for a rejected capture.
const CAPTURE_TABLES: [&str; 8] = [
    "items",
    "sources",
    "assets",
    "documents",
    "revisions",
    "chunks",
    "jobs",
    "secrets",
];

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a storage handle")
}

fn text_input(text: &str) -> CaptureTextInput {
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

fn private_cloud_allowed_text(text: &str) -> CaptureTextInput {
    CaptureTextInput {
        security_level: Some(SecurityLevel::Private),
        cloud_policy: Some(CloudPolicy::CloudAllowed),
        ..text_input(text)
    }
}

/// `(table, rows)` for every table a capture could touch.
fn table_counts(dir: &TempDataDir) -> Vec<(&'static str, i64)> {
    let db = storage_db(dir);
    CAPTURE_TABLES
        .iter()
        .map(|table| {
            let sql = format!("SELECT COUNT(*) FROM {table}");
            let rows = db
                .read(|connection| {
                    connection
                        .query_row(&sql, [], |row| row.get::<_, i64>(0))
                        .map_err(|error| {
                            IwError::storage(format!("count the {table} rows: {error}"))
                        })
                })
                .expect("count table rows");
            (*table, rows)
        })
        .collect()
}

fn job_count(dir: &TempDataDir) -> i64 {
    table_counts(dir)
        .into_iter()
        .find(|(table, _)| *table == "jobs")
        .map_or(0, |(_, rows)| rows)
}

/// Every regular file under the content-addressed object store.
fn object_files(dir: &TempDataDir) -> usize {
    fn walk(path: &Path, count: &mut usize) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("an object-store entry");
            let path = entry.path();
            if path.is_dir() {
                walk(&path, count);
            } else {
                *count += 1;
            }
        }
    }
    let mut count = 0;
    walk(&objects_dir(dir.path()), &mut count);
    count
}

fn marker(dir: &TempDataDir, key: &str) -> Option<String> {
    let db = storage_db(dir);
    db.read(|connection| read_metadata(connection, key))
        .expect("read the migration marker")
}

fn delete_marker(dir: &TempDataDir, key: &str) {
    let db = storage_db(dir);
    db.write(|transaction| {
        transaction
            .execute("DELETE FROM app_metadata WHERE key = ?1", [key])
            .map(|_| ())
            .map_err(|error| IwError::storage(format!("delete the migration marker: {error}")))
    })
    .expect("delete the migration marker");
}

/// The contract error of a refused private widening.
fn assert_private_requires_local_only(error: &IwError) {
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "cloud_policy");
    assert_eq!(error.details()["reason"], "private_requires_local_only");
}

/// The error (message + details) must not echo the content, path or secret.
fn assert_error_is_redacted(error: &IwError, needles: &[&str]) {
    let wire = serde_json::to_string(error).expect("serialize the error");
    for needle in needles {
        assert!(
            !needle.is_empty() && !wire.contains(needle),
            "the error leaked {needle:?}: {wire}"
        );
    }
}

fn read_item(dir: &TempDataDir, id: &str) -> Item {
    let db = storage_db(dir);
    let id = ItemId::parse(id, "item_id").expect("item id");
    db.read(|connection| get_item(connection, id, true))
        .expect("read the item")
        .expect("the item exists")
}

fn private_cloud_item(title: &str) -> Item {
    let now = utc_now();
    Item::from_parts(
        ItemId::new_v7(),
        title,
        ItemType::Note,
        SecurityLevel::Private,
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
    .expect("build the private cloud-allowed fixture")
}

fn normal_cloud_item(title: &str) -> Item {
    let now = utc_now();
    Item::from_parts(
        ItemId::new_v7(),
        title,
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
    .expect("build the normal cloud-allowed fixture")
}

// ---------------------------------------------------------------------------
// 1. Normal captures default to cloud_allowed; private captures stay local_only
// ---------------------------------------------------------------------------

#[test]
fn captures_default_to_cloud_allowed_for_normal_and_local_only_for_private() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    // Text without an explicit policy defaults to cloud_allowed for normal items.
    let text = core
        .capture_text(text_input("默认云策略的文本正文"))
        .expect("capture the default text")
        .item;
    assert_eq!(text.security_level, SecurityLevel::Normal);
    assert_eq!(text.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(
        core.get_item(&text.id)
            .expect("read the text back")
            .expect("the text exists")
            .cloud_policy,
        CloudPolicy::CloudAllowed
    );

    // URL without an explicit policy defaults to cloud_allowed for normal items.
    let url = core
        .capture_url(CaptureUrlInput {
            url: "https://example.com/cloud-default".to_owned(),
            ..CaptureUrlInput::default()
        })
        .expect("capture the default URL")
        .item;
    assert_eq!(url.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(
        core.get_item(&url.id)
            .expect("read the URL back")
            .expect("the URL exists")
            .cloud_policy,
        CloudPolicy::CloudAllowed
    );

    // File without an explicit policy defaults to cloud_allowed for normal items.
    let path = dir.join("default-policy.txt");
    std::fs::write(&path, b"default file policy").expect("write the fixture file");
    let file = core
        .capture_file(CaptureFileInput::new(path.to_string_lossy().into_owned()))
        .expect("capture the default file")
        .item;
    assert_eq!(file.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(
        core.get_item(&file.id)
            .expect("read the file back")
            .expect("the file exists")
            .cloud_policy,
        CloudPolicy::CloudAllowed
    );

    // An explicit local_only still opts every entry point out of cloud routing.
    let local_text = core
        .capture_text(CaptureTextInput {
            cloud_policy: Some(CloudPolicy::LocalOnly),
            ..text_input("显式本地文本正文")
        })
        .expect("capture the local-only text")
        .item;
    assert_eq!(local_text.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        core.get_item(&local_text.id)
            .expect("read the local text back")
            .expect("the local text exists")
            .cloud_policy,
        CloudPolicy::LocalOnly
    );

    let local_url = core
        .capture_url(CaptureUrlInput {
            url: "https://example.com/explicit-local".to_owned(),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            ..CaptureUrlInput::default()
        })
        .expect("capture the local-only URL")
        .item;
    assert_eq!(local_url.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        core.get_item(&local_url.id)
            .expect("read the local URL back")
            .expect("the local URL exists")
            .cloud_policy,
        CloudPolicy::LocalOnly
    );

    let local_path = dir.join("local-policy.txt");
    std::fs::write(&local_path, b"local file policy").expect("write the second fixture file");
    let local_file = core
        .capture_file(CaptureFileInput {
            cloud_policy: Some(CloudPolicy::LocalOnly),
            ..CaptureFileInput::new(local_path.to_string_lossy().into_owned())
        })
        .expect("capture the local-only file")
        .item;
    assert_eq!(local_file.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        core.get_item(&local_file.id)
            .expect("read the local file back")
            .expect("the local file exists")
            .cloud_policy,
        CloudPolicy::LocalOnly
    );

    // Private items with omitted cloud_policy always default to local_only.
    let private_text = core
        .capture_text(CaptureTextInput {
            security_level: Some(SecurityLevel::Private),
            ..text_input("私密文本默认本地")
        })
        .expect("capture private text")
        .item;
    assert_eq!(private_text.security_level, SecurityLevel::Private);
    assert_eq!(private_text.cloud_policy, CloudPolicy::LocalOnly);

    let private_url = core
        .capture_url(CaptureUrlInput {
            url: "https://example.com/private-default".to_owned(),
            security_level: Some(SecurityLevel::Private),
            ..CaptureUrlInput::default()
        })
        .expect("capture private URL")
        .item;
    assert_eq!(private_url.security_level, SecurityLevel::Private);
    assert_eq!(private_url.cloud_policy, CloudPolicy::LocalOnly);

    let private_path = dir.join("private-default.txt");
    std::fs::write(&private_path, b"private default bytes").expect("write private fixture file");
    let private_file = core
        .capture_file(CaptureFileInput {
            security_level: Some(SecurityLevel::Private),
            ..CaptureFileInput::new(private_path.to_string_lossy().into_owned())
        })
        .expect("capture private file")
        .item;
    assert_eq!(private_file.security_level, SecurityLevel::Private);
    assert_eq!(private_file.cloud_policy, CloudPolicy::LocalOnly);
}

// ---------------------------------------------------------------------------
// 2. private + cloud_allowed is refused before any write
// ---------------------------------------------------------------------------

#[test]
fn private_content_refuses_cloud_allowed_without_writing_anything() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let baseline = table_counts(&dir);
    assert!(
        baseline.iter().all(|(_, rows)| *rows == 0),
        "the fixture library starts empty: {baseline:?}"
    );
    let objects_before = object_files(&dir);
    let jobs_before = job_count(&dir);

    // Text.
    let text_body = "private 文本正文绝不能外发";
    let error = core
        .capture_text(private_cloud_allowed_text(text_body))
        .expect_err("private text may not request cloud_allowed");
    assert_private_requires_local_only(&error);
    assert_error_is_redacted(&error, &[text_body]);
    assert_eq!(
        table_counts(&dir),
        baseline,
        "a rejected text writes nothing"
    );
    assert_eq!(object_files(&dir), objects_before);
    assert_eq!(job_count(&dir), jobs_before);

    // URL.
    let url = "https://example.com/private-refused";
    let error = core
        .capture_url(CaptureUrlInput {
            url: url.to_owned(),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            ..CaptureUrlInput::default()
        })
        .expect_err("private URL may not request cloud_allowed");
    assert_private_requires_local_only(&error);
    assert_error_is_redacted(&error, &[url]);
    assert_eq!(
        table_counts(&dir),
        baseline,
        "a rejected URL writes nothing"
    );

    // File: the bytes must not reach the object store either.
    let path = dir.join("private-file.txt");
    std::fs::write(&path, b"private file bytes that must not be stored")
        .expect("write the fixture file");
    let absolute = path.to_string_lossy().into_owned();
    let error = core
        .capture_file(CaptureFileInput {
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            ..CaptureFileInput::new(absolute.clone())
        })
        .expect_err("private file may not request cloud_allowed");
    assert_private_requires_local_only(&error);
    assert_error_is_redacted(&error, &[&absolute, "private-file.txt"]);
    assert_eq!(
        table_counts(&dir),
        baseline,
        "a rejected file writes nothing"
    );
    assert_eq!(
        object_files(&dir),
        objects_before,
        "a rejected file leaves no orphan object"
    );

    // Secret: the description and the password must not be echoed by the error.
    let description = "private 密码描述";
    let secret = "Zq7-private-secret-needle";
    let error = core
        .capture_secret(CaptureSecretInput {
            description: description.to_owned(),
            secret: secret.to_owned(),
            title: Some("private 密码".to_owned()),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
        })
        .expect_err("private secret may not request cloud_allowed");
    assert_private_requires_local_only(&error);
    assert_error_is_redacted(&error, &[description, secret]);
    assert_eq!(
        table_counts(&dir),
        baseline,
        "a rejected secret writes nothing"
    );

    assert_eq!(job_count(&dir), 0, "no rejected capture enqueues a job");
}

// ---------------------------------------------------------------------------
// 3. update_item may not widen a private item
// ---------------------------------------------------------------------------

#[test]
fn update_item_refuses_widening_a_private_item_but_allows_a_normal_one() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    // A private item is captured under the only legal policy.
    let private = core
        .capture_text(CaptureTextInput {
            security_level: Some(SecurityLevel::Private),
            ..text_input("private 条目的正文")
        })
        .expect("capture the private item")
        .item;
    assert_eq!(private.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(private.revision, 1);
    let jobs_after_capture = job_count(&dir);

    // Widening it to cloud_allowed is refused before the revision bump.
    let mut widen = JsonMap::new();
    widen.insert(
        "cloud_policy".to_owned(),
        serde_json::json!("cloud_allowed"),
    );
    let error = core
        .update_item(&private.id, 1, &widen)
        .expect_err("a private item may not be widened");
    assert_private_requires_local_only(&error);
    assert_error_is_redacted(&error, &["private 条目的正文"]);
    let unchanged = core
        .get_item(&private.id)
        .expect("read the rejected item")
        .expect("the private item exists");
    assert_eq!(unchanged.revision, 1, "a rejected widening writes nothing");
    assert_eq!(unchanged.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(
        job_count(&dir),
        jobs_after_capture,
        "a rejected widening enqueues nothing"
    );

    // Other metadata edits on the same private item still work.
    let mut retitle = JsonMap::new();
    retitle.insert("title".to_owned(), serde_json::json!("private 新标题"));
    let retitled = core
        .update_item(&private.id, 1, &retitle)
        .expect("a non-policy edit on a private item is allowed");
    assert_eq!(retitled["current_revision"], 2);
    assert_eq!(retitled["cloud_policy"], "local_only");

    // A normal item captured as local_only can still be widened explicitly.
    let normal = core
        .capture_text(CaptureTextInput {
            cloud_policy: Some(CloudPolicy::LocalOnly),
            ..text_input("normal 条目的正文")
        })
        .expect("capture the normal item")
        .item;
    assert_eq!(normal.cloud_policy, CloudPolicy::LocalOnly);
    let widened = core
        .update_item(&normal.id, 1, &widen)
        .expect("a normal item may be widened");
    assert_eq!(widened["current_revision"], 2);
    assert_eq!(widened["cloud_policy"], "cloud_allowed");
    assert_eq!(
        core.get_item(&normal.id)
            .expect("read the widened item")
            .expect("the normal item exists")
            .cloud_policy,
        CloudPolicy::CloudAllowed
    );
}

// ---------------------------------------------------------------------------
// 4. The one-time private_local_only_v1 migration
// ---------------------------------------------------------------------------

#[test]
fn the_private_local_only_migration_narrows_existing_rows_once() {
    let dir = TempDataDir::new();
    drop(open_core(&dir));

    // An "old library": private rows the old permissive default left
    // `cloud_allowed` (one live, one soft-deleted) plus a normal row that must
    // keep its explicit policy.
    let active = private_cloud_item("旧库 private 活跃条目");
    let deleted = private_cloud_item("旧库 private 已删除条目").with_deleted_at(Some(utc_now()));
    let normal = normal_cloud_item("旧库 normal 云端条目");
    let expected = [
        (
            active.id(),
            "旧库 private 活跃条目",
            active.created_at(),
            active.updated_at(),
        ),
        (
            deleted.id(),
            "旧库 private 已删除条目",
            deleted.created_at(),
            deleted.updated_at(),
        ),
    ];
    let db = storage_db(&dir);
    db.write(|transaction| {
        insert_item(transaction, &active)?;
        insert_item(transaction, &deleted)?;
        insert_item(transaction, &normal)?;
        Ok(())
    })
    .expect("seed the old library");
    drop(db);
    let jobs_before = job_count(&dir);
    assert_eq!(jobs_before, 0, "the seeded library has no job");

    // Simulate a library that predates both migrations.
    delete_marker(&dir, CLOUD_MARKER_KEY);
    delete_marker(&dir, PRIVATE_MARKER_KEY);

    let core = open_core(&dir);
    assert_eq!(
        marker(&dir, PRIVATE_MARKER_KEY).as_deref(),
        Some("done"),
        "the marker commits with the rewrite"
    );

    for (id, title, created_at, updated_at) in expected {
        let after = read_item(&dir, &id.to_string());
        assert_eq!(
            after.cloud_policy(),
            CloudPolicy::LocalOnly,
            "{title} must be narrowed to local_only"
        );
        assert_eq!(after.current_revision(), 1, "{title}: no revision bump");
        assert_eq!(
            after.created_at(),
            created_at,
            "{title}: no created_at rewrite"
        );
        assert_eq!(
            after.updated_at(),
            updated_at,
            "{title}: no timestamp rewrite"
        );
    }
    let deleted_after = read_item(&dir, &deleted.id().to_string());
    assert_eq!(
        deleted_after.deleted_at(),
        deleted.deleted_at(),
        "a soft-deleted row stays soft-deleted"
    );

    assert_eq!(
        read_item(&dir, &normal.id().to_string()).cloud_policy(),
        CloudPolicy::CloudAllowed,
        "a normal cloud_allowed row keeps its explicit policy"
    );
    assert_eq!(
        job_count(&dir),
        jobs_before,
        "the migration enqueues no job"
    );

    // Reopening with the marker present must not rewrite anything again.
    let active_after_first_open = read_item(&dir, &active.id().to_string());
    let jobs_after_first_open = job_count(&dir);
    drop(core);
    let _core = open_core(&dir);
    assert_eq!(marker(&dir, PRIVATE_MARKER_KEY).as_deref(), Some("done"));
    let active_after_second_open = read_item(&dir, &active.id().to_string());
    assert_eq!(
        active_after_second_open.cloud_policy(),
        active_after_first_open.cloud_policy()
    );
    assert_eq!(
        active_after_second_open.current_revision(),
        active_after_first_open.current_revision()
    );
    assert_eq!(
        active_after_second_open.updated_at(),
        active_after_first_open.updated_at(),
        "a repeated open does not touch the row again"
    );
    assert_eq!(
        read_item(&dir, &normal.id().to_string()).cloud_policy(),
        CloudPolicy::CloudAllowed
    );
    assert_eq!(
        read_item(&dir, &deleted.id().to_string()).deleted_at(),
        deleted.deleted_at()
    );
    assert_eq!(
        job_count(&dir),
        jobs_after_first_open,
        "a second open adds no job"
    );
}
