//! T3.2: password-vault core use cases (`capture_secret`, `update_secret`,
//! `reveal_secret`) over a real temporary database and the real platform vault.
//!
//! The description of a password is an ordinary item (documents, chunks, FTS,
//! vectors, pipeline); the secret itself only ever exists in the `secrets` row
//! and in the `reveal_secret` return value. Every fixture is built through the
//! public use cases, never by writing the database directly.
//!
//! T3.3 adds the two pieces of evidence T3.2 could not produce: a **recording
//! proxy** (the loopback OpenAI-compatible [`ScriptedServer`] answers both the
//! chat and the embedding provider, so every byte that would have left the
//! machine is inspected) and a **static scan** of the data directory's raw
//! bytes (database, WAL and `vault.key`), plus the tamper / AAD / delete
//! behaviour of the vault. The searches are ordered after the request-body
//! assertions on purpose: a secret pasted into `search` is only a query the user
//! typed, but it would legitimately appear in that query's embedding request.

mod common;

use std::path::{Path, PathBuf};

use inflow_core::dto::{CaptureSecretInput, CaptureTextInput, PipelineModelInput};
use inflow_core::{CloudPolicy, ErrorCode, IwCore, SearchFilters, SearchMode, SecurityLevel};
use inflow_domain::enums::ItemType;
use inflow_domain::ids::ItemId;
use inflow_storage::db::Db;
use inflow_storage::vault::{self, SealedSecret, Vault, MAX_SECRET_PLAINTEXT_BYTES};
use inflow_testkit::TempDataDir;
use serde_json::json;
use sha2::{Digest, Sha256};

use common::scripted_server::{
    RecordedRequest, ScriptedRoute, ScriptedServer, EMBEDDING_DIMENSIONS,
};

const DESCRIPTION: &str = "公司邮箱密码：用于登录邮件系统。\n\n账号：alice@example.com";
const DESCRIPTION_TOKEN: &str = "邮箱";
const SECRET: &str = "  Zx9Qv2Lm7T0p  ";
const SECRET_TOKEN: &str = "Zx9Qv2Lm7T0p";
const UPDATED_DESCRIPTION: &str = "新的邮箱密码：季度轮换后的登录口令。\n\n账号：alice@example.com";
const UPDATED_TOKEN: &str = "轮换";
const NEW_SECRET: &str = "Qw8Er7Ty6Ui5";

fn secret_input(description: &str, secret: &str) -> CaptureSecretInput {
    CaptureSecretInput {
        description: description.to_owned(),
        secret: secret.to_owned(),
        title: Some("邮箱密码".to_owned()),
        security_level: None,
        cloud_policy: None,
    }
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

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a storage handle")
}

fn count(db: &Db, sql: &str) -> i64 {
    db.read(|connection| {
        Ok(connection
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .expect("count rows"))
    })
    .expect("read a count")
}

fn count_param(db: &Db, sql: &str, value: &str) -> i64 {
    db.read(|connection| {
        Ok(connection
            .query_row(sql, [value], |row| row.get::<_, i64>(0))
            .expect("count rows"))
    })
    .expect("read a count")
}

fn strings(db: &Db, sql: &str, value: &str) -> Vec<String> {
    db.read(|connection| {
        let mut statement = connection.prepare(sql).expect("prepare a string read");
        let rows = statement
            .query_map([value], |row| row.get::<_, String>(0))
            .expect("query strings");
        Ok(rows.map(|row| row.expect("string row")).collect())
    })
    .expect("read strings")
}

fn scalar_string(db: &Db, sql: &str, value: &str) -> String {
    db.read(|connection| {
        Ok(connection
            .query_row(sql, [value], |row| row.get::<_, String>(0))
            .expect("read one string"))
    })
    .expect("read one string")
}

fn sha256_hex(value: &str) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(value.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[derive(Debug, PartialEq, Eq)]
struct TableCounts {
    items: i64,
    sources: i64,
    documents: i64,
    chunks: i64,
    revisions: i64,
    secrets: i64,
    jobs: i64,
}

fn table_counts(db: &Db) -> TableCounts {
    TableCounts {
        items: count(db, "SELECT COUNT(*) FROM items"),
        sources: count(db, "SELECT COUNT(*) FROM sources"),
        documents: count(db, "SELECT COUNT(*) FROM documents"),
        chunks: count(db, "SELECT COUNT(*) FROM chunks"),
        revisions: count(db, "SELECT COUNT(*) FROM revisions"),
        secrets: count(db, "SELECT COUNT(*) FROM secrets"),
        jobs: count(db, "SELECT COUNT(*) FROM jobs"),
    }
}

fn field(error: &inflow_core::IwError) -> &str {
    error.details()["field"].as_str().unwrap_or_default()
}

#[test]
fn capture_secret_stores_the_description_and_reveals_the_exact_secret() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);

    let captured = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    let item = &captured.item;

    // The description is ordinary searchable text that may use cloud pipeline
    // processing by default while the secret itself stays strictly local.
    assert_eq!(item.content, DESCRIPTION);
    assert_eq!(item.title, "邮箱密码");
    assert_eq!(item.primary_type, ItemType::Note);
    assert_eq!(item.security_level, SecurityLevel::Normal);
    assert_eq!(item.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(item.revision, 1);
    assert!(item.has_secret);

    // Callers can still explicitly keep a password description local-only.
    let local_only = core
        .capture_secret(CaptureSecretInput {
            description: "仅本地处理的密码描述".to_owned(),
            secret: "LocalOnly-9x2k".to_owned(),
            title: Some("本地密码".to_owned()),
            security_level: None,
            cloud_policy: Some(CloudPolicy::LocalOnly),
        })
        .expect("capture local-only password description")
        .item;
    assert_eq!(local_only.security_level, SecurityLevel::Normal);
    assert_eq!(local_only.cloud_policy, CloudPolicy::LocalOnly);
    assert!(captured.job_id.is_some(), "the embed job is enqueued");
    assert_eq!(
        core.reveal_secret(&item.id).expect("reveal the secret"),
        SECRET,
        "the secret must round-trip without trimming"
    );

    // The description is searchable; the secret is not.
    let described = core
        .search(DESCRIPTION_TOKEN, 10)
        .expect("search the description");
    assert!(
        described.iter().any(|hit| hit.id == item.id),
        "the description must be searchable"
    );
    let missing = core
        .search(SECRET_TOKEN, 10)
        .expect("search the secret token");
    assert!(
        missing.iter().all(|hit| hit.id != item.id),
        "the secret must never be searchable"
    );

    // Only the description reaches documents, chunks and the FTS mirror.
    assert_eq!(
        strings(
            &db,
            "SELECT canonical_text FROM documents WHERE item_id = ?1",
            &item.id
        ),
        vec![DESCRIPTION.to_owned()]
    );
    let chunks = strings(
        &db,
        "SELECT content FROM chunks WHERE item_id = ?1",
        &item.id,
    );
    assert!(!chunks.is_empty(), "the description must be chunked");
    assert_eq!(
        strings(
            &db,
            "SELECT body FROM documents_fts WHERE item_id = ?1",
            &item.id
        ),
        vec![DESCRIPTION.to_owned()]
    );
    for text in &chunks {
        assert!(
            !text.contains(SECRET_TOKEN) && !text.contains(SECRET.trim()),
            "an indexed chunk must never contain the secret: {text}"
        );
    }
    assert_eq!(
        count_param(
            &db,
            "SELECT COUNT(*) FROM secrets WHERE item_id = ?1",
            &item.id
        ),
        1,
        "the secret lives in exactly one vault row"
    );
}

#[test]
fn capture_secret_rejects_invalid_inputs_without_writing_anything() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let before = table_counts(&db);

    let blank_description = core
        .capture_secret(secret_input("   \n\t ", SECRET))
        .expect_err("a blank description must be rejected");
    assert_eq!(blank_description.code(), ErrorCode::ValidationError);
    assert_eq!(field(&blank_description), "text");

    let blank_secret = core
        .capture_secret(secret_input(DESCRIPTION, " \n\t "))
        .expect_err("a blank secret must be rejected");
    assert_eq!(blank_secret.code(), ErrorCode::ValidationError);
    assert_eq!(field(&blank_secret), "secret");

    let overlong_secret = "x".repeat(MAX_SECRET_PLAINTEXT_BYTES + 1);
    let overlong = core
        .capture_secret(secret_input(DESCRIPTION, &overlong_secret))
        .expect_err("an over-long secret must be rejected");
    assert_eq!(overlong.code(), ErrorCode::ValidationError);
    assert_eq!(field(&overlong), "secret");
    assert!(
        !overlong.message().contains(&overlong_secret),
        "the rejected value must not be echoed"
    );

    let mut secret_level = secret_input(DESCRIPTION, SECRET);
    secret_level.security_level = Some(SecurityLevel::Secret);
    let refused = core
        .capture_secret(secret_level)
        .expect_err("the secret security level stays unsupported");
    assert_eq!(refused.code(), ErrorCode::SecretNotSupported);
    assert_eq!(field(&refused), "security_level");

    assert_eq!(
        table_counts(&db),
        before,
        "a rejected capture must not write any row"
    );
    assert!(core.list(10, 0).expect("list").is_empty());
    let missing = core
        .search(DESCRIPTION_TOKEN, 10)
        .expect("search the rejected description");
    assert!(missing.is_empty());
}

#[test]
fn a_vault_failure_rolls_back_the_description_and_every_derived_row() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let before = table_counts(&db);

    // A directory at the master-key path makes `Vault::seal` fail after the
    // item/document/chunk/revision/job writes have already run in the
    // transaction.
    let blocked = dir.join("vault.key");
    std::fs::create_dir(&blocked).expect("block the vault key path");

    let error = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect_err("the vault must fail");
    assert_eq!(error.code(), ErrorCode::SecretStoreError);
    assert_eq!(
        error.details()["reason"].as_str(),
        Some("key_unavailable"),
        "the vault failure is reported without a path or plaintext"
    );
    assert!(!error.message().contains(SECRET_TOKEN));
    assert!(!format!("{error:?}").contains(SECRET_TOKEN));

    assert_eq!(
        table_counts(&db),
        before,
        "the description and the secret must both be absent"
    );
    assert!(core.list(10, 0).expect("list").is_empty());
    assert!(core
        .search(DESCRIPTION_TOKEN, 10)
        .expect("search the rolled-back description")
        .is_empty());

    std::fs::remove_dir(&blocked).expect("unblock the key path");
}

#[test]
fn update_secret_reindexes_a_new_description_and_keeps_the_secret_working() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let captured = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    let item_id = captured.item.id;

    let updated = core
        .update_secret(&item_id, 1, Some(UPDATED_DESCRIPTION), None)
        .expect("update the description");
    assert_eq!(updated.id, item_id);
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.content, UPDATED_DESCRIPTION);
    assert!(updated.has_secret);
    assert_eq!(
        core.reveal_secret(&item_id).expect("reveal"),
        SECRET,
        "a description update never touches the secret"
    );

    // The new revision wrote a new document with a fresh hash, rebuilt chunks
    // and enqueued both derived jobs.
    let patch = scalar_string(
        &db,
        "SELECT patch_json FROM revisions WHERE item_id = ?1 AND revision = 2",
        &item_id,
    );
    let patch: serde_json::Value = serde_json::from_str(&patch).expect("revision patch json");
    assert_eq!(patch["operation"], "update_secret");
    assert_eq!(patch["fields"]["description"], true);
    assert_eq!(
        scalar_string(
            &db,
            "SELECT canonical_text FROM documents WHERE item_id = ?1 AND revision = 2",
            &item_id
        ),
        UPDATED_DESCRIPTION
    );
    assert_eq!(
        scalar_string(
            &db,
            "SELECT content_hash FROM documents WHERE item_id = ?1 AND revision = 2",
            &item_id
        ),
        sha256_hex(UPDATED_DESCRIPTION),
        "the content hash is recomputed"
    );
    let current_chunks = strings(
        &db,
        "SELECT c.content FROM chunks c
         JOIN documents d ON d.id = c.document_id
         WHERE d.item_id = ?1 AND d.revision = 2",
        &item_id,
    );
    assert!(!current_chunks.is_empty());
    assert!(
        current_chunks
            .iter()
            .any(|chunk| chunk.contains(UPDATED_TOKEN)),
        "the new description must be re-chunked"
    );
    assert_eq!(
        count_param(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE item_id = ?1 AND type = 'embed_document'",
            &item_id
        ),
        2,
        "the capture and the description update each enqueue one embed job"
    );
    assert_eq!(
        count_param(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE item_id = ?1 AND type = 'process_pipeline'",
            &item_id
        ),
        2,
        "the capture and the description update each enqueue one pipeline job"
    );

    // Changing only the secret keeps the revision and the description.
    let updated = core
        .update_secret(&item_id, 2, None, Some(NEW_SECRET))
        .expect("rotate the secret");
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.content, UPDATED_DESCRIPTION);
    assert!(updated.has_secret);
    assert_eq!(
        core.reveal_secret(&item_id).expect("reveal the new secret"),
        NEW_SECRET
    );
    assert_eq!(
        count_param(
            &db,
            "SELECT COUNT(*) FROM documents WHERE item_id = ?1",
            &item_id
        ),
        2,
        "a secret-only update writes no document"
    );
    assert_eq!(
        count_param(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE item_id = ?1",
            &item_id
        ),
        4,
        "a secret-only update enqueues nothing"
    );

    // A stale revision is rejected before any write, description and secret
    // both unchanged.
    let before = core.get_item(&item_id).expect("get").expect("item");
    let stale = core
        .update_secret(&item_id, 1, Some("过期描述"), Some("stale-secret"))
        .expect_err("a stale revision must be rejected");
    assert_eq!(stale.code(), ErrorCode::RevisionConflict);
    assert_eq!(stale.details()["expected_revision"].as_u64(), Some(1));
    assert_eq!(stale.details()["actual_revision"].as_u64(), Some(2));
    let after = core.get_item(&item_id).expect("get").expect("item");
    assert_eq!(after.content, before.content);
    assert_eq!(after.revision, before.revision);
    assert_eq!(
        core.reveal_secret(&item_id).expect("reveal"),
        NEW_SECRET,
        "a rejected update must not rotate the secret"
    );

    // An empty patch and invalid values are rejected without a write.
    let empty = core
        .update_secret(&item_id, 2, None, None)
        .expect_err("an empty patch must be rejected");
    assert_eq!(empty.code(), ErrorCode::ValidationError);
    assert_eq!(field(&empty), "patch");

    let blank_description = core
        .update_secret(&item_id, 2, Some("   "), None)
        .expect_err("a blank description must be rejected");
    assert_eq!(blank_description.code(), ErrorCode::ValidationError);
    assert_eq!(field(&blank_description), "text");

    let blank_secret = core
        .update_secret(&item_id, 2, None, Some("  "))
        .expect_err("a blank secret must be rejected");
    assert_eq!(blank_secret.code(), ErrorCode::ValidationError);
    assert_eq!(field(&blank_secret), "secret");

    let overlong = "x".repeat(MAX_SECRET_PLAINTEXT_BYTES + 1);
    let too_long = core
        .update_secret(&item_id, 2, None, Some(&overlong))
        .expect_err("an over-long secret must be rejected");
    assert_eq!(too_long.code(), ErrorCode::ValidationError);
    assert_eq!(field(&too_long), "secret");

    let after_all = core.get_item(&item_id).expect("get").expect("item");
    assert_eq!(after_all.revision, 2);
    assert_eq!(after_all.content, UPDATED_DESCRIPTION);
    assert_eq!(core.reveal_secret(&item_id).expect("reveal"), NEW_SECRET);
}

#[test]
fn update_secret_can_add_a_secret_to_an_ordinary_item() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let plain = core
        .capture_text(text_input("这是一条后来才加上密码的普通笔记。"))
        .expect("capture the plain note");
    assert!(!plain.item.has_secret);

    let updated = core
        .update_secret(&plain.item.id, 1, None, Some(NEW_SECRET))
        .expect("attach a secret");
    assert_eq!(
        updated.revision, 1,
        "a secret-only update keeps the revision"
    );
    assert!(updated.has_secret);
    assert_eq!(updated.content, plain.item.content);
    assert_eq!(
        core.reveal_secret(&plain.item.id).expect("reveal"),
        NEW_SECRET
    );
}

#[test]
fn update_secret_rejects_missing_and_soft_deleted_items() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let missing = ItemId::new_v7().to_string();
    let error = core
        .update_secret(&missing, 1, None, Some(NEW_SECRET))
        .expect_err("an unknown item must be rejected");
    assert_eq!(error.code(), ErrorCode::ItemNotFound);

    let captured = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    core.desktop_delete_item(&captured.item.id)
        .expect("soft-delete the item");
    let deleted = core
        .update_secret(&captured.item.id, 1, Some("after delete"), None)
        .expect_err("a soft-deleted item must be rejected");
    assert_eq!(deleted.code(), ErrorCode::ItemNotFound);
}

#[test]
fn reveal_secret_reports_validation_missing_item_and_missing_secret() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let malformed = core
        .reveal_secret("not-a-uuid")
        .expect_err("a malformed id must be rejected");
    assert_eq!(malformed.code(), ErrorCode::ValidationError);
    assert_eq!(field(&malformed), "item_id");

    let unknown = ItemId::new_v7().to_string();
    let missing = core
        .reveal_secret(&unknown)
        .expect_err("an unknown item must be rejected");
    assert_eq!(missing.code(), ErrorCode::ItemNotFound);

    let plain = core
        .capture_text(text_input("这是一条没有密钥的普通笔记。"))
        .expect("capture the plain note");
    let no_secret = core
        .reveal_secret(&plain.item.id)
        .expect_err("an item without a secret must be rejected");
    assert_eq!(no_secret.code(), ErrorCode::SecretStoreError);
    assert_eq!(no_secret.details()["reason"].as_str(), Some("no_secret"));
    assert!(!no_secret.message().contains("普通笔记"));

    let captured = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    core.desktop_delete_item(&captured.item.id)
        .expect("soft-delete the item");
    let deleted = core
        .reveal_secret(&captured.item.id)
        .expect_err("a soft-deleted item must be rejected");
    assert_eq!(deleted.code(), ErrorCode::ItemNotFound);
}

#[test]
fn every_read_path_reports_has_secret() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let secret = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    let plain = core
        .capture_text(text_input("项目预算备注：普通文本。"))
        .expect("capture the plain note");

    let read_secret = core
        .get_item(&secret.item.id)
        .expect("get")
        .expect("secret item");
    assert!(read_secret.has_secret);
    let read_plain = core
        .get_item(&plain.item.id)
        .expect("get")
        .expect("plain item");
    assert!(!read_plain.has_secret);

    let listed = core.list(10, 0).expect("list");
    let flags: std::collections::HashMap<&str, bool> = listed
        .iter()
        .map(|item| (item.id.as_str(), item.has_secret))
        .collect();
    assert_eq!(flags.get(secret.item.id.as_str()), Some(&true));
    assert_eq!(flags.get(plain.item.id.as_str()), Some(&false));

    let found_secret = core
        .search(DESCRIPTION_TOKEN, 10)
        .expect("search the secret description");
    assert!(
        found_secret
            .iter()
            .any(|item| item.id == secret.item.id && item.has_secret),
        "the secret description is found with its lock flag"
    );
    let found_plain = core.search("项目预算", 10).expect("search the plain note");
    assert!(
        found_plain
            .iter()
            .any(|item| item.id == plain.item.id && !item.has_secret),
        "the plain note is found without the lock flag"
    );

    let secret_category = read_secret.category.clone().expect("secret category");
    let plain_category = read_plain.category.clone().expect("plain category");
    let secret_page = core
        .list_in_category(&secret_category, 10)
        .expect("list the secret category");
    assert!(secret_page
        .iter()
        .any(|item| item.id == secret.item.id && item.has_secret));
    let plain_page = core
        .list_in_category(&plain_category, 10)
        .expect("list the plain category");
    assert!(plain_page
        .iter()
        .any(|item| item.id == plain.item.id && !item.has_secret));
}

#[test]
fn the_secret_never_reaches_read_payloads_events_or_job_details() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);

    let captured = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    let item_id = captured.item.id;
    let job_id = captured.job_id.expect("the capture enqueued an embed job");
    core.process_jobs(10).expect("process the capture jobs");

    let item = core.get_item(&item_id).expect("get").expect("item");
    let item_json = serde_json::to_string(&item).expect("item json");
    assert!(!item_json.contains(SECRET_TOKEN));
    assert!(!item_json.contains(SECRET.trim()));

    let hybrid = core
        .search_hybrid("项目预算", 10, SearchMode::Hybrid, &SearchFilters::none())
        .expect("hybrid search");
    let hybrid_json = serde_json::to_string(&hybrid).expect("hybrid json");
    assert!(!hybrid_json.contains(SECRET_TOKEN));

    let details = core
        .desktop_job_details(&job_id)
        .expect("the embed job details");
    let details_json = serde_json::to_string(&details).expect("job details json");
    assert!(!details_json.contains(SECRET_TOKEN));

    let jobs = core.process_jobs(10).expect("a second worker pass");
    for job in &jobs {
        let details = core
            .desktop_job_details(&job.id().to_string())
            .expect("the remaining job details");
        let job_json = serde_json::to_string(&details).expect("job details json");
        assert!(!job_json.contains(SECRET_TOKEN));
    }

    // Behaviour events carry the item id, never the secret.
    let pattern = format!("%{SECRET_TOKEN}%");
    let leaked = db
        .read(|connection| {
            Ok(connection
                .query_row(
                    "SELECT COUNT(*) FROM memory_events
                     WHERE COALESCE(query_text, '') LIKE ?1 OR subject_json LIKE ?1",
                    [pattern],
                    |row| row.get::<_, i64>(0),
                )
                .expect("count behaviour events"))
        })
        .expect("read behaviour events");
    assert_eq!(leaked, 0, "no behaviour event may quote the secret");
}

// ---------------------------------------------------------------------------
// T3.3: zero-leak evidence (recording proxy + static byte scan + vault failures)
// ---------------------------------------------------------------------------

/// The description of the password that is allowed to reach the model.
///
/// The design rule is "if the user allows the description to leave the machine,
/// only the description leaves"; a `local_only` description would be withheld
/// from the remote classification stage, so there would be no request body to
/// inspect at all.
const REMOTE_DESCRIPTION: &str =
    "公司邮箱密码：用于登录会议系统，每周例会前需要重新登录。\n\n账号：alice@example.com";
const REMOTE_TITLE: &str = "会议系统邮箱密码";
/// The password itself: a distinctive ASCII needle, so a byte-level search for
/// it can never produce a false positive.
const REMOTE_SECRET: &str = "Zq7-secret-needle-9f3a";
/// Only the description contains this; it is the positive control that the
/// description really was sent to the provider.
const REMOTE_DESCRIPTION_MARKER: &str = "alice@example.com";
const SCRIPTED_PROVIDER_ID: &str = "scripted_secret_vault";
const SCRIPTED_CHAT_MODEL: &str = "scripted-eval-model";
const SCRIPTED_EMBEDDING_MODEL: &str = "scripted-embedding-model";
/// A realistic vector-similarity floor. The scripted embedder is a bag of
/// tokens, so text that shares a token scores far above this, while a password
/// whose tokens never occur in a description stays below it.
const SCRIPTED_VECTOR_FLOOR: f64 = 0.30;

/// Point the chat provider, the pipeline model and the embedding provider at the
/// loopback server, so every outbound request body is recorded.
fn configure_scripted_providers(core: &IwCore, server: &ScriptedServer) {
    core.save_model_providers(&json!({
        "providers": [{
            "id": SCRIPTED_PROVIDER_ID,
            "label": "scripted secret vault",
            "kind": "openai_compatible",
            "model": SCRIPTED_CHAT_MODEL,
            "base_url": server.base_url(),
            "api_key_env": "",
        }],
        "active_provider": SCRIPTED_PROVIDER_ID,
    }))
    .expect("point the chat provider at the scripted server");
    core.desktop_update_pipeline_model(&PipelineModelInput {
        provider_id: Some(SCRIPTED_PROVIDER_ID.to_owned()),
        model: Some(SCRIPTED_CHAT_MODEL.to_owned()),
    })
    .expect("select the pipeline model");
    core.update_rag_settings(&json!({
        "embedding": {
            "provider": "openai_compatible",
            "base_url": server.base_url(),
            "model": SCRIPTED_EMBEDDING_MODEL,
            "dimensions": EMBEDDING_DIMENSIONS,
            "api_key_env": "",
        },
        "vector_min_similarity": SCRIPTED_VECTOR_FLOOR,
    }))
    .expect("point the embedding provider at the scripted server");
}

/// One line per recorded request, for assertion messages.
fn request_summary(requests: &[RecordedRequest]) -> Vec<String> {
    requests
        .iter()
        .map(|request| {
            format!(
                "#{} {} {} ({} bytes, {})",
                request.index(),
                request.path(),
                request.route().as_str(),
                request.body().len(),
                if request.streaming() {
                    "stream"
                } else {
                    "buffered"
                }
            )
        })
        .collect()
}

/// Every regular file under `root`, recursively.
fn data_dir_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = std::fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("list {}: {error}", directory.display()));
        for entry in entries {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Whether `haystack` contains `needle` as one contiguous byte sequence.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// The file name of `path`, for failure messages.
fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[test]
fn the_secret_never_reaches_a_remote_request_body_or_any_read_path() {
    let dir = TempDataDir::new();
    let server = ScriptedServer::start().expect("start the scripted provider");
    let core = open_core(&dir);
    configure_scripted_providers(&core, &server);

    let captured = core
        .capture_secret(CaptureSecretInput {
            description: REMOTE_DESCRIPTION.to_owned(),
            secret: REMOTE_SECRET.to_owned(),
            title: Some(REMOTE_TITLE.to_owned()),
            // The description is explicitly allowed to be processed remotely;
            // `normal` keeps this independent of the `private => local_only`
            // rule (T3.4) and of the capture defaults.
            security_level: Some(SecurityLevel::Normal),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
        })
        .expect("capture the password");
    let item_id = captured.item.id;
    let canonical = item_id.to_string();

    core.process_jobs(usize::MAX).expect("run the pipeline");
    let counts = core.desktop_job_counts().expect("job counts");
    assert!(counts.failed == 0, "no job may fail: {counts:?}");
    assert!(
        counts.retry_wait == 0,
        "no job may wait for a retry: {counts:?}"
    );
    assert!(
        counts.succeeded >= 2,
        "the embed and the pipeline job must both have run: {counts:?}"
    );

    // --- 1. every recorded request body -----------------------------------
    let requests = server.requests();
    assert!(
        !requests.is_empty(),
        "the pipeline must have talked to the provider"
    );
    let leaked: Vec<String> = requests
        .iter()
        .filter(|request| request.mentions(REMOTE_SECRET))
        .map(|request| {
            format!(
                "#{} {} ({} bytes)",
                request.index(),
                request.path(),
                request.body().len()
            )
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "a remote request body carried the secret: {leaked:?}; recorded requests: {:?}",
        request_summary(&requests)
    );

    // Positive control: the description did reach the provider, so the check
    // above is not vacuous.
    let describing: Vec<String> = requests
        .iter()
        .filter(|request| request.mentions(REMOTE_DESCRIPTION_MARKER))
        .map(|request| format!("#{} {}", request.index(), request.path()))
        .collect();
    assert!(
        !describing.is_empty(),
        "the description must reach the provider ({REMOTE_DESCRIPTION_MARKER}); recorded requests: {:?}",
        request_summary(&requests)
    );

    // The classification prompt and the embedding endpoint were both exercised.
    assert_eq!(
        server.route_count(ScriptedRoute::Classification),
        1,
        "the description must go through exactly one classification prompt: {:?}",
        request_summary(&requests)
    );
    let chat_requests = requests
        .iter()
        .filter(|request| request.path().ends_with("/chat/completions"))
        .count();
    let embedding_requests = requests
        .iter()
        .filter(|request| request.path().ends_with("/embeddings"))
        .count();
    assert!(
        chat_requests >= 1,
        "a chat request is required: {:?}",
        request_summary(&requests)
    );
    assert!(
        embedding_requests >= 1,
        "an embedding request is required: {:?}",
        request_summary(&requests)
    );

    // --- 2. the secret text must not retrieve the item --------------------
    let described = core.search("邮箱密码", 10).expect("search the description");
    assert!(
        described.iter().any(|hit| hit.id == item_id),
        "the description must stay searchable, otherwise the next assertion proves nothing"
    );

    let keyword = core.search(REMOTE_SECRET, 10).expect("search the secret");
    assert!(
        keyword.iter().all(|hit| hit.id != item_id),
        "the secret must never be indexed: {:?}",
        keyword
            .iter()
            .map(|hit| hit.id.to_string())
            .collect::<Vec<_>>()
    );

    let hybrid = core
        .search_hybrid(
            REMOTE_SECRET,
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
        )
        .expect("search the secret with hybrid retrieval");
    assert_eq!(
        hybrid["count"].as_u64(),
        Some(0),
        "the secret query must return no hit: {}",
        hybrid["hits"]
    );
    assert_eq!(
        hybrid["degraded"].as_bool(),
        Some(false),
        "the vector channel must have been usable, otherwise an empty result proves nothing: {}",
        hybrid["degraded_reason"]
    );
    assert_eq!(
        hybrid["vector"]["usable"].as_bool(),
        Some(true),
        "the vector index must be usable: {}",
        hybrid["vector"]
    );
    assert!(
        hybrid["vector"]["chunk_count"].as_u64().unwrap_or_default() >= 1,
        "the description must really be embedded: {}",
        hybrid["vector"]
    );
    assert_eq!(
        hybrid["channels"]["fts"].as_u64(),
        Some(0),
        "the keyword channel found the secret: {}",
        hybrid["hits"]
    );
    assert_eq!(
        hybrid["channels"]["vector"].as_u64(),
        Some(0),
        "the vector channel found a candidate for the secret (floor {SCRIPTED_VECTOR_FLOOR}): {}",
        hybrid["hits"]
    );

    let entities = core
        .semantic_entity_search(REMOTE_SECRET, "tag", 10)
        .expect("search entities with the secret");
    // The call really ran against the scripted embedding provider, so the
    // secret was compared with the stored entity vectors and matched none of
    // them into an item.
    assert_eq!(entities["provider_id"].as_str(), Some("openai_compatible"));
    assert_eq!(entities["model"].as_str(), Some(SCRIPTED_EMBEDDING_MODEL));
    assert_eq!(
        entities["dimensions"].as_u64(),
        Some(EMBEDDING_DIMENSIONS as u64)
    );
    assert_eq!(entities["kind"].as_str(), Some("tag"));
    let entity_hits = entities["hits"].to_string();
    assert!(
        !entity_hits.contains(REMOTE_SECRET),
        "an entity label must never be the secret: {entity_hits}"
    );
    assert!(
        !entity_hits.contains(&canonical),
        "an entity hit must never reference the secret item: {entity_hits}"
    );

    // --- 3. item DTO, job list, job details and stage logs ----------------
    let item = core
        .get_item(&canonical)
        .expect("get the item")
        .expect("the item");
    // Invariant 2: the description (not the secret) drove the pipeline. The
    // scripted classifier derives "会议纪要" from the title/body, the stage
    // stores it on the item and the entity index embeds that label.
    assert_eq!(
        item.category.as_deref(),
        Some("会议纪要"),
        "the description must drive the stored category"
    );
    assert!(
        requests
            .iter()
            .any(|request| request.path().ends_with("/embeddings") && request.mentions("会议纪要")),
        "the category derived from the description must be the entity-index text: {:?}",
        request_summary(&requests)
    );
    let item_json = serde_json::to_string(&item).expect("item json");
    assert!(
        !item_json.contains(REMOTE_SECRET),
        "the item DTO leaked the secret: {item_json}"
    );

    let listed = core.list_jobs(None, None, 100, 0).expect("list the jobs");
    let listed_json = serde_json::to_string(&listed).expect("job list json");
    assert!(
        !listed_json.contains(REMOTE_SECRET),
        "the task-center job list leaked the secret: {listed_json}"
    );

    let job_ids: Vec<String> = listed["jobs"]
        .as_array()
        .expect("the job list carries a jobs array")
        .iter()
        .filter_map(|job| job["id"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(job_ids.len(), 2, "two jobs: {listed_json}");
    let mut details_json = String::new();
    for job_id in &job_ids {
        let details = core
            .desktop_job_details(job_id)
            .unwrap_or_else(|error| panic!("job {job_id} details: {error}"));
        let encoded = serde_json::to_string(&details).expect("job details json");
        assert!(
            !encoded.contains(REMOTE_SECRET),
            "job {job_id} details or logs leaked the secret: {encoded}"
        );
        details_json.push_str(&encoded);
    }
    assert!(
        details_json.contains("semantic_classification"),
        "the pipeline projection and its stage log must be present: {details_json}"
    );

    // The vault itself still returns the exact secret, so none of the
    // assertions above can pass by the secret having been lost.
    assert_eq!(
        core.reveal_secret(&canonical).expect("reveal locally"),
        REMOTE_SECRET
    );
}

#[test]
fn the_secret_never_reaches_the_database_wal_or_any_data_file_bytes() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_secret(secret_input(
            "备份仓库密码：用于 nightly 归档包的解压口令。\n\n账号：ops-archive@example.com",
            "Pl4-on-disk-needle-7c2e",
        ))
        .expect("capture the password");
    let canonical = captured.item.id.to_string();
    core.process_jobs(usize::MAX)
        .expect("index the description");

    // A second handle reads the live database and its WAL. An explicit
    // `PRAGMA wal_checkpoint(TRUNCATE)` cannot be issued through
    // `inflow_storage::Db` (every write runs inside a transaction and readers are
    // opened read-only), so phase 1 scans the WAL where the writes still live
    // and phase 2 repeats the scan after a clean close has checkpointed it.
    let db = storage_db(&dir);

    let files = data_dir_files(dir.path());
    let names: Vec<String> = files.iter().map(|path| file_label(path)).collect();
    for required in ["infoworld.db", "infoworld.db-wal", vault::VAULT_KEY_FILE] {
        assert!(
            files
                .iter()
                .any(|path| path.ends_with(required) && path.is_file()),
            "the byte scan must cover {required}; scanned: {names:?}"
        );
    }

    let secret_bytes = b"Pl4-on-disk-needle-7c2e";
    let marker_bytes = b"ops-archive@example.com";
    let mut described_in: Vec<String> = Vec::new();
    for path in &files {
        let bytes =
            std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let label = file_label(path);
        assert!(
            !contains_bytes(&bytes, secret_bytes),
            "{label} contains the secret ({} bytes scanned)",
            bytes.len()
        );
        if contains_bytes(&bytes, marker_bytes) {
            described_in.push(label);
        }
    }
    assert!(
        !described_in.is_empty(),
        "the description must be on disk, otherwise the scan proves nothing; scanned: {names:?}"
    );

    // The vault row exists and holds real AES-GCM output (nonce plus tag).
    assert_eq!(
        count_param(
            &db,
            "SELECT COUNT(*) FROM secrets WHERE item_id = ?1",
            &canonical
        ),
        1,
        "the password must have exactly one vault row"
    );
    let (ciphertext_len, nonce_len) = db
        .read(|connection| {
            Ok(connection
                .query_row(
                    "SELECT length(ciphertext), length(nonce) FROM secrets WHERE item_id = ?1",
                    [canonical.as_str()],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0).expect("the ciphertext length"),
                            row.get::<_, i64>(1).expect("the nonce length"),
                        ))
                    },
                )
                .expect("the vault row"))
        })
        .expect("read the vault row");
    assert!(
        ciphertext_len >= 16,
        "the ciphertext must include the 16-byte GCM tag: {ciphertext_len}"
    );
    assert_eq!(nonce_len, 12, "the nonce is the AES-GCM one: {nonce_len}");

    // The master-key file holds the platform-protected key only.
    let key_bytes = std::fs::read(dir.join(vault::VAULT_KEY_FILE)).expect("read the key file");
    assert!(!key_bytes.is_empty(), "the master key must be persisted");
    assert!(
        !contains_bytes(&key_bytes, secret_bytes),
        "the master-key file must never contain a secret"
    );

    // Phase 2: close every handle (SQLite checkpoints the WAL on the last
    // close) and scan the now self-contained database file as well.
    drop(db);
    drop(core);
    let reopened = Db::open(dir.join("infoworld.db")).expect("reopen the database");
    let checkpointed = std::fs::read(dir.join("infoworld.db")).expect("read the database");
    let wal = std::fs::read(dir.join("infoworld.db-wal")).unwrap_or_default();
    assert!(
        !contains_bytes(&checkpointed, secret_bytes),
        "the checkpointed database contains the secret ({} bytes scanned)",
        checkpointed.len()
    );
    assert!(
        !contains_bytes(&wal, secret_bytes),
        "the WAL left after the last close contains the secret ({} bytes scanned)",
        wal.len()
    );
    assert!(
        contains_bytes(&checkpointed, marker_bytes) || contains_bytes(&wal, marker_bytes),
        "the description must survive the checkpoint, otherwise phase 2 proves nothing"
    );
    assert_eq!(
        count_param(
            &reopened,
            "SELECT COUNT(*) FROM secrets WHERE item_id = ?1",
            &canonical
        ),
        1,
        "the sealed row must survive the checkpoint"
    );
}

#[test]
fn a_tampered_ciphertext_fails_closed_without_echoing_a_plaintext() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let captured = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    let canonical = captured.item.id.to_string();
    assert_eq!(
        core.reveal_secret(&canonical)
            .expect("reveal before tampering"),
        SECRET
    );

    let mut ciphertext = db
        .read(|connection| {
            Ok(connection
                .query_row(
                    "SELECT ciphertext FROM secrets WHERE item_id = ?1",
                    [canonical.as_str()],
                    |row| Ok(row.get::<_, Vec<u8>>(0).expect("the ciphertext")),
                )
                .expect("the vault row"))
        })
        .expect("read the ciphertext");
    assert!(!ciphertext.is_empty());
    ciphertext[0] ^= 0x01;
    db.write(|transaction| {
        let updated = transaction
            .execute(
                "UPDATE secrets SET ciphertext = ?1 WHERE item_id = ?2",
                (ciphertext.as_slice(), canonical.as_str()),
            )
            .expect("write the tampered ciphertext");
        assert_eq!(updated, 1, "the tampering must hit exactly one vault row");
        Ok(())
    })
    .expect("commit the tampering");

    let error = core
        .reveal_secret(&canonical)
        .expect_err("a tampered ciphertext must not decrypt");
    assert_eq!(error.code(), ErrorCode::SecretStoreError);
    assert_eq!(error.details()["reason"].as_str(), Some("decrypt_failed"));
    for rendered in [
        error.message().to_owned(),
        format!("{error:?}"),
        format!("{:?}", error.details()),
    ] {
        assert!(
            !rendered.contains(SECRET) && !rendered.contains(SECRET.trim()),
            "the failure must not echo a plaintext fragment: {rendered}"
        );
    }
}

#[test]
fn a_secret_sealed_for_another_item_id_never_decrypts() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let secret_item = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    let secret_id = secret_item.item.id.to_string();
    let other = core
        .capture_text(text_input("这是一条没有密钥的普通笔记。"))
        .expect("capture the plain note");
    let other_id = other.item.id.to_string();

    let stored = db
        .read(
            |connection| Ok(vault::secret_for_item(connection, &secret_id).expect("read the row")),
        )
        .expect("read the vault row")
        .expect("the vault row exists");
    let sealed = SealedSecret {
        key_id: stored.key_id,
        nonce: stored.nonce,
        ciphertext: stored.ciphertext,
    };
    let vault = Vault::new(dir.path());
    assert_eq!(
        vault
            .open(&secret_id, &sealed)
            .expect("the right AAD opens"),
        SECRET.as_bytes(),
        "positive control: the sealed secret opens under its own item id"
    );

    let wrong_aad = vault
        .open(&other_id, &sealed)
        .expect_err("another item id must not open the same ciphertext");
    assert_eq!(wrong_aad.code(), ErrorCode::SecretStoreError);
    assert_eq!(
        wrong_aad.details()["reason"].as_str(),
        Some("decrypt_failed")
    );
    assert!(
        !wrong_aad.message().contains(SECRET.trim()),
        "the AAD failure must not echo a plaintext fragment"
    );

    // Swapping the row onto the other item (the reason the item id is the AAD)
    // still fails, and the original item no longer owns a secret at all.
    db.write(|transaction| {
        let moved = transaction
            .execute(
                "UPDATE secrets SET item_id = ?1 WHERE item_id = ?2",
                [other_id.as_str(), secret_id.as_str()],
            )
            .expect("move the vault row");
        assert_eq!(moved, 1, "the swap must move exactly one vault row");
        Ok(())
    })
    .expect("commit the move");
    let moved = core
        .reveal_secret(&other_id)
        .expect_err("a moved row must not decrypt under the new item");
    assert_eq!(moved.code(), ErrorCode::SecretStoreError);
    assert_eq!(moved.details()["reason"].as_str(), Some("decrypt_failed"));
    let orphaned = core
        .reveal_secret(&secret_id)
        .expect_err("the original item lost its secret row");
    assert_eq!(orphaned.code(), ErrorCode::SecretStoreError);
    assert_eq!(orphaned.details()["reason"].as_str(), Some("no_secret"));
}

#[test]
fn a_soft_deleted_item_hides_its_secret() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let captured = core
        .capture_secret(secret_input(DESCRIPTION, SECRET))
        .expect("capture the password");
    let canonical = captured.item.id.to_string();
    assert_eq!(core.reveal_secret(&canonical).expect("reveal"), SECRET);

    core.desktop_delete_item(&canonical)
        .expect("soft-delete the item");
    let error = core
        .reveal_secret(&canonical)
        .expect_err("a soft-deleted item must not reveal its secret");
    assert_eq!(error.code(), ErrorCode::ItemNotFound);
    assert!(!error.message().contains(SECRET.trim()));

    // A soft delete never destroys the password: only the visible item is gone.
    assert_eq!(
        count_param(
            &db,
            "SELECT COUNT(*) FROM secrets WHERE item_id = ?1",
            &canonical
        ),
        1,
        "the sealed row stays for a possible restore"
    );
}

#[test]
fn password_description_classified_by_cloud_pipeline_becomes_searchable_without_hardcoding() {
    let dir = TempDataDir::new();
    let server = ScriptedServer::start().expect("start scripted provider");
    let core = open_core(&dir);
    configure_scripted_providers(&core, &server);

    // Capture a password whose description omits the word "密码" completely.
    // Default policy allows cloud processing of the description while keeping
    // the secret itself strictly inside the local vault.
    let captured = core
        .capture_secret(CaptureSecretInput {
            description: "npm 恢复code".to_owned(),
            secret: "K8mP4wQ2xR7v".to_owned(),
            title: Some("npm 恢复code".to_owned()),
            security_level: None,
            cloud_policy: None,
        })
        .expect("capture npm recovery code");
    let secret_id = captured.item.id.clone();

    // No hardcoded "密码" tag is injected at capture time.
    assert_eq!(captured.item.security_level, SecurityLevel::Normal);
    assert_eq!(captured.item.cloud_policy, CloudPolicy::CloudAllowed);
    assert!(
        !captured.item.tags.iter().any(|tag| tag == "密码"),
        "tags must come from the pipeline, not capture-time hardcoding: {:?}",
        captured.item.tags
    );
    assert_eq!(captured.item.content, "npm 恢复code");

    // Process jobs: cloud LLM classifies the description with `has_secret: true`
    // metadata (never receiving the secret), and semantic_index refreshes chunk
    // and entity vectors with the new classification metadata.
    core.process_jobs(usize::MAX)
        .expect("run cloud pipeline and embeddings");

    let requests = server.requests();
    assert!(
        requests
            .iter()
            .all(|request| !request.mentions("K8mP4wQ2xR7v")),
        "the secret plaintext must never leave the local vault"
    );
    assert!(
        requests.iter().any(|request| {
            request.route() == ScriptedRoute::Classification
                && request
                    .json()
                    .and_then(|body| body.get("messages").cloned())
                    .and_then(|messages| messages.as_array().cloned())
                    .is_some_and(|messages| {
                        messages.iter().any(|message| {
                            message
                                .get("content")
                                .and_then(|content| content.as_str())
                                .is_some_and(|text| text.contains("\"has_secret\":true"))
                        })
                    })
        }),
        "classification prompt must include factual has_secret metadata"
    );

    let classified = core
        .get_item(&secret_id)
        .expect("reload item")
        .expect("item exists");
    assert_eq!(classified.category.as_deref(), Some("安全凭证"));
    assert!(classified.tags.iter().any(|tag| tag == "密码"));

    let filters = SearchFilters::none();
    for query in ["密码", "npm 密码", "安全凭证"] {
        let hybrid = core
            .search_hybrid(query, 10, SearchMode::Hybrid, &filters)
            .expect("hybrid search");
        let hit_ids: Vec<&str> = hybrid["hits"]
            .as_array()
            .expect("hits array")
            .iter()
            .filter_map(|hit| hit["item_id"].as_str())
            .collect();
        assert!(
            hit_ids.contains(&secret_id.as_str()),
            "hybrid search for '{query}' must find the classified vault item; got {hit_ids:?}"
        );

        let fts_only = core
            .search_hybrid(query, 10, SearchMode::Fts, &filters)
            .expect("fts search");
        let fts_ids: Vec<&str> = fts_only["hits"]
            .as_array()
            .expect("fts hits")
            .iter()
            .filter_map(|hit| hit["item_id"].as_str())
            .collect();
        assert!(
            fts_ids.contains(&secret_id.as_str()),
            "fts search for '{query}' must find the classified vault item; got {fts_ids:?}"
        );

        let doc_hits = core.search(query, 10).expect("document search");
        assert!(
            doc_hits.iter().any(|item| item.id == secret_id),
            "document search for '{query}' must find the classified vault item"
        );
    }

    // Pure vector search also finds the item after post-classification chunk
    // vector refresh embedded the LLM-assigned category and tags.
    let vector_only = core
        .search_hybrid("密码", 10, SearchMode::Vector, &filters)
        .expect("vector search");
    let vector_ids: Vec<&str> = vector_only["hits"]
        .as_array()
        .expect("vector hits")
        .iter()
        .filter_map(|hit| hit["item_id"].as_str())
        .collect();
    assert!(
        vector_ids.contains(&secret_id.as_str()),
        "vector search for '密码' must find the classified vault item; got {vector_ids:?}"
    );

    // Unrelated service query and the secret plaintext itself do not match.
    let unrelated = core
        .search_hybrid("github 密码", 10, SearchMode::Fts, &filters)
        .expect("unrelated query");
    assert!(unrelated["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .all(|hit| hit["item_id"].as_str() != Some(secret_id.as_str())));

    let leaked = core
        .search_hybrid("K8mP4wQ2xR7v", 10, SearchMode::Hybrid, &filters)
        .expect("plaintext query");
    assert!(leaked["hits"]
        .as_array()
        .expect("hits")
        .iter()
        .all(|hit| hit["item_id"].as_str() != Some(secret_id.as_str())));
}

#[test]
fn secret_description_cloud_migration_promotes_legacy_vault_items_only() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let legacy_vault = core
        .capture_secret(CaptureSecretInput {
            description: "npm 恢复code".to_owned(),
            secret: "LegacyVault-9x7q".to_owned(),
            title: Some("npm 恢复code".to_owned()),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
        })
        .expect("capture legacy private vault item")
        .item;
    let plain_private = core
        .capture_text(CaptureTextInput {
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            ..text_input("纯私密日记，不应迁移为云端")
        })
        .expect("capture plain private note")
        .item;
    core.process_jobs(usize::MAX).expect("drain initial jobs");
    drop(core);

    // Clear the migration marker to simulate upgrading an existing database.
    let db = storage_db(&dir);
    db.write(|tx| {
        tx.execute(
            "DELETE FROM app_metadata WHERE key = 'secret_description_cloud_v1'",
            [],
        )
        .map(|_| ())
        .map_err(|error| inflow_storage::db::storage_error("clear migration marker", &error))
    })
    .expect("clear marker");
    drop(db);

    let reopened = open_core(&dir);
    let migrated_vault = reopened
        .get_item(&legacy_vault.id)
        .expect("read vault")
        .expect("vault exists");
    assert_eq!(migrated_vault.security_level, SecurityLevel::Normal);
    assert_eq!(migrated_vault.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(migrated_vault.revision, 1);

    let untouched_private = reopened
        .get_item(&plain_private.id)
        .expect("read plain private")
        .expect("plain private exists");
    assert_eq!(untouched_private.security_level, SecurityLevel::Private);
    assert_eq!(untouched_private.cloud_policy, CloudPolicy::LocalOnly);

    // A follow-up pipeline job was enqueued for the promoted vault item.
    let jobs = reopened
        .list_jobs(Some("queued"), None, 50, 0)
        .expect("queued jobs");
    let queued_items: Vec<&str> = jobs["jobs"]
        .as_array()
        .expect("jobs")
        .iter()
        .filter_map(|job| job["item_id"].as_str())
        .collect();
    assert!(queued_items.contains(&legacy_vault.id.as_str()));
    assert!(!queued_items.contains(&plain_private.id.as_str()));
    assert_eq!(
        reopened
            .reveal_secret(&legacy_vault.id)
            .expect("reveal still works"),
        "LegacyVault-9x7q"
    );
}
