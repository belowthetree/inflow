//! M3 file capture and explicit worker-pass integration tests.
//!
//! Every test opens a real `IwCore` over a throw-away data directory, captures
//! real files, runs the real `process_jobs` pass (real SQLite, real object store,
//! real parsers) and asserts on persisted rows through a second `Db` handle.
//! There is no mocked persistence and no pre-baked document.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;

use inflow_core::dto::{CaptureFileInput, CaptureTextInput};
use inflow_core::IwCore;
use inflow_domain::enums::{
    CloudPolicy, ItemFormat, ItemType, JobStatus, JobType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
#[cfg(windows)]
use inflow_parsing::{save_settings, ParsingSettings};
use inflow_storage::db::Db;
use inflow_storage::objects::ObjectStore;
use inflow_storage::repositories;
use inflow_testkit::TempDataDir;

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a second storage handle")
}

fn queue(dir: &TempDataDir) -> JobQueue {
    JobQueue::new(Arc::new(storage_db(dir)))
}

fn count(db: &Db, table: &str) -> i64 {
    count_sql(db, &format!("SELECT COUNT(*) FROM {table}"))
}

fn count_sql(db: &Db, sql: &str) -> i64 {
    db.read(|connection| {
        Ok(connection
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .expect("count rows"))
    })
    .expect("read a count")
}

fn sha256_hex(data: &[u8]) -> String {
    use std::fmt::Write as _;

    use sha2::{Digest, Sha256};

    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(data) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// The canonical path without a Windows verbatim prefix (mirrors the core).
fn recorded(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).expect("canonicalize the fixture path");
    let text = canonical.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    text.into_owned()
}

/// Every physical object file (temporary `*.tmp` staging files excluded).
fn object_files(dir: &TempDataDir) -> Vec<PathBuf> {
    fn walk(root: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("object store entry");
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().and_then(std::ffi::OsStr::to_str) != Some("tmp") {
                out.push(path);
            }
        }
    }

    let mut files = Vec::new();
    walk(&dir.join("objects"), &mut files);
    files.sort();
    files
}

fn write_file(dir: &TempDataDir, name: &str, data: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, data).expect("write the fixture file");
    path
}

fn string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A failed job must record a non-empty message that never leaks a local path.
fn assert_job_error_safe(dir: &TempDataDir, job: &Job) {
    let message = job.error_message().unwrap_or_default();
    assert!(!message.is_empty(), "a failed job must record an error");
    let data_root = dir.path().to_string_lossy().into_owned();
    assert!(
        !message.contains(&data_root),
        "job error leaked the data directory: {message}"
    );
    for forbidden in [
        "C:\\",
        "\\\\?\\",
        "/tmp/",
        "/home/",
        "secret-marker",
        "iw-should-never-appear",
    ] {
        assert!(
            !message.contains(forbidden),
            "job error leaked {forbidden:?}: {message}"
        );
    }
}

#[test]
fn managed_text_capture_parses_searches_and_survives_a_restart() {
    let dir = TempDataDir::new();
    let text = "managed needle 内容\n# 会议纪要\n\n第二段。";
    let source = write_file(&dir, "notes.txt", text.as_bytes());

    let (item_id, created_at, expected_location) = {
        let core = open_core(&dir);
        let result = core
            .capture_file(CaptureFileInput {
                path: string(&source),
                enqueue_parse: true,
                ..CaptureFileInput::default()
            })
            .expect("capture the managed file");

        assert!(result.job_id.is_some(), "enqueue_parse must create a job");
        assert_eq!(result.item.title, "notes.txt");
        assert_eq!(result.item.primary_type, ItemType::Document);
        assert_eq!(result.item.format, Some(ItemFormat::Text));
        assert_eq!(result.item.revision, 1);
        assert_eq!(result.item.save_mode, StorageMode::Managed);
        assert_eq!(result.item.source.kind, SourceKind::File);
        assert_eq!(result.item.source.label, "notes.txt");
        let expected_location = recorded(&source);
        assert_eq!(
            result.item.source.location.as_deref(),
            Some(expected_location.as_str())
        );
        assert_eq!(
            result.item.content, "",
            "a captured file has no canonical text until the parse job runs"
        );

        // A managed capture is a byte copy: mutating the original file after the
        // capture must not change what the parser sees.
        std::fs::write(&source, b"changed after capture").expect("mutate the source");
        let jobs = core.process_jobs(10).expect("explicit worker pass");
        assert_eq!(
            jobs.len(),
            3,
            "the parse job, the embedding it enqueues and the semantic pipeline all run"
        );
        let parse_job = jobs
            .iter()
            .find(|job| job.job_type() == JobType::ParseDocument)
            .expect("the parse job");
        assert_eq!(parse_job.status(), JobStatus::Succeeded);
        assert_eq!(parse_job.progress(), 100);
        assert_eq!(parse_job.error_code(), None);
        let embed_job = jobs
            .iter()
            .find(|job| job.job_type() == JobType::EmbedDocument)
            .expect("the derived embedding job");
        assert_eq!(embed_job.status(), JobStatus::Succeeded);
        assert_eq!(embed_job.error_code(), None);
        let pipeline_job = jobs
            .iter()
            .find(|job| job.job_type() == JobType::ProcessPipeline)
            .expect("the derived pipeline job");
        assert_eq!(pipeline_job.status(), JobStatus::Succeeded);
        assert_eq!(pipeline_job.error_code(), None);

        let loaded = core
            .get_item(&result.item.id)
            .expect("load the item")
            .expect("present");
        assert_eq!(loaded.content, text, "parsed text comes from stored bytes");
        assert_eq!(loaded.revision, 1, "derived parsing adds no revision");
        assert_eq!(loaded.created_at, result.item.created_at);
        assert_eq!(loaded.save_mode, StorageMode::Managed);
        assert_eq!(loaded.source.kind, SourceKind::File);
        assert_eq!(loaded.source.label, "notes.txt");
        assert_eq!(loaded.category.as_deref(), Some("文档"));
        assert_eq!(loaded.format, Some(ItemFormat::Text));

        let hits = core.search("managed needle", 10).expect("search the text");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, result.item.id);
        assert!(
            core.process_jobs(10).expect("idle pass").is_empty(),
            "a second pass has nothing ready"
        );

        // Persisted rows: one document/chunk and exactly one revision.
        let db = storage_db(&dir);
        let item_id = ItemId::parse(&result.item.id, "item_id").expect("item id");
        assert_eq!(
            db.read(|connection| repositories::documents_for_item(connection, item_id))
                .expect("documents")
                .len(),
            1
        );
        assert_eq!(
            db.read(|connection| repositories::revisions_for_item(connection, item_id))
                .expect("revisions")
                .len(),
            1
        );
        assert_eq!(count(&db, "jobs"), 3);
        assert_eq!(
            count_sql(
                &db,
                "SELECT COUNT(*) FROM jobs WHERE type = 'embed_document'"
            ),
            1
        );
        assert_eq!(
            count_sql(
                &db,
                "SELECT COUNT(*) FROM jobs WHERE type = 'process_pipeline'"
            ),
            1
        );
        (result.item.id, result.item.created_at, expected_location)
    };

    // Reopening the core keeps the item, its parsed text and its search hit.
    let reopened = open_core(&dir);
    let loaded = reopened
        .get_item(&item_id)
        .expect("load after restart")
        .expect("present after restart");
    assert_eq!(loaded.content, text);
    assert_eq!(loaded.created_at, created_at);
    assert_eq!(
        loaded.source.location.as_deref(),
        Some(expected_location.as_str())
    );
    assert_eq!(
        reopened.search("managed needle", 10).expect("search").len(),
        1
    );
    assert_eq!(reopened.list(10, 0).expect("list").len(), 1);
}

#[test]
fn capture_without_enqueue_leaves_a_pending_item_and_no_job() {
    let dir = TempDataDir::new();
    let source = write_file(&dir, "pending.md", b"# Pending\n\nnot parsed yet\n");
    let core = open_core(&dir);
    let result = core
        .capture_file(CaptureFileInput::new(string(&source)))
        .expect("capture without a job");
    assert_eq!(
        result.job_id, None,
        "no job is created without enqueue_parse"
    );
    assert_eq!(result.item.content, "");
    assert_eq!(result.item.revision, 1);
    assert_eq!(result.item.format, Some(ItemFormat::Markdown));

    assert!(core.process_jobs(10).expect("worker pass").is_empty());
    let db = storage_db(&dir);
    assert_eq!(count(&db, "jobs"), 0);
    assert_eq!(count(&db, "documents"), 0);
    let loaded = core
        .get_item(&result.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(loaded.content, "");
    assert_eq!(loaded.revision, 1);
    assert_eq!(core.list(10, 0).expect("list").len(), 1);
}

#[test]
fn reference_text_capture_reads_without_copying_or_modifying_the_file() {
    let dir = TempDataDir::new();
    let content = b"reference uniqueword content\n";
    let source = write_file(&dir, "linked.txt", content);
    let before = std::fs::metadata(&source).expect("source metadata");
    let before_modified = before.modified().expect("source mtime");

    let core = open_core(&dir);
    let result = core
        .capture_file(CaptureFileInput {
            path: string(&source),
            storage_mode: Some(StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the reference");
    assert_eq!(result.item.save_mode, StorageMode::Reference);
    assert_eq!(
        result.item.source.location.as_deref(),
        Some(recorded(&source).as_str())
    );
    assert!(
        object_files(&dir).is_empty(),
        "a reference capture must not copy bytes into the object store"
    );
    // The reference asset records the streamed hash and size, but no object key.
    let db = storage_db(&dir);
    let reference_id = ItemId::parse(&result.item.id, "item_id").expect("item");
    let asset = db
        .read(|connection| repositories::assets_for_item(connection, reference_id))
        .expect("assets")
        .remove(0);
    assert_eq!(asset.storage_mode(), StorageMode::Reference);
    assert_eq!(asset.object_key(), None);
    assert_eq!(asset.sha256(), sha256_hex(content));
    assert_eq!(asset.size_bytes(), content.len() as u64);

    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(
        jobs.len(),
        3,
        "parse, the embedding it enqueues and the semantic pipeline"
    );
    assert!(jobs.iter().all(|job| job.status() == JobStatus::Succeeded));
    let loaded = core
        .get_item(&result.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(loaded.content, String::from_utf8_lossy(content));
    assert_eq!(
        loaded.source.location.as_deref(),
        Some(recorded(&source).as_str())
    );
    assert_eq!(core.search("uniqueword", 10).expect("search").len(), 1);

    // The live file was only read: bytes and mtime are untouched.
    assert_eq!(std::fs::read(&source).expect("read source"), content);
    let after = std::fs::metadata(&source).expect("source metadata after");
    assert_eq!(
        after.modified().expect("mtime after"),
        before_modified,
        "reference parsing must not modify the source file"
    );

    // Each reference item is parsed only from its own recorded source.
    let other_source = write_file(&dir, "other.txt", b"other-only-token\n");
    let other = core
        .capture_file(CaptureFileInput {
            path: string(&other_source),
            storage_mode: Some(StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the second reference");
    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(jobs.len(), 3);
    assert!(jobs.iter().all(|job| job.status() == JobStatus::Succeeded));
    let other_loaded = core
        .get_item(&other.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(other_loaded.content, "other-only-token\n");
    assert_eq!(
        core.search("other-only-token", 10).expect("search").len(),
        1
    );
    assert_eq!(core.search("uniqueword", 10).expect("search").len(), 1);
}

#[test]
fn identical_managed_content_is_physically_deduplicated() {
    let dir = TempDataDir::new();
    let content = b"shared managed content\n";
    let first = write_file(&dir, "one.txt", content);
    let second = write_file(&dir, "two.txt", content);
    let core = open_core(&dir);
    let first_item = core
        .capture_file(CaptureFileInput::new(string(&first)))
        .expect("capture the first file");
    let second_item = core
        .capture_file(CaptureFileInput::new(string(&second)))
        .expect("capture the second file");

    let object_files = object_files(&dir);
    assert_eq!(object_files.len(), 1, "identical bytes must be stored once");
    assert_eq!(
        std::fs::read(&object_files[0]).expect("read the object"),
        content
    );

    let db = storage_db(&dir);
    let first_id = ItemId::parse(&first_item.item.id, "item_id").expect("item");
    let second_id = ItemId::parse(&second_item.item.id, "item_id").expect("item");
    let first_asset = db
        .read(|connection| repositories::assets_for_item(connection, first_id))
        .expect("assets")
        .remove(0);
    let second_asset = db
        .read(|connection| repositories::assets_for_item(connection, second_id))
        .expect("assets")
        .remove(0);
    assert_eq!(first_asset.object_key(), second_asset.object_key());
    assert_eq!(first_asset.sha256(), second_asset.sha256());
    assert_eq!(first_asset.sha256(), sha256_hex(content));
    assert_eq!(first_asset.size_bytes(), content.len() as u64);
}

#[test]
fn recapturing_the_same_file_folds_into_the_existing_item() {
    let dir = TempDataDir::new();
    let source = write_file(&dir, "note.txt", b"same file captured twice\n");
    let core = open_core(&dir);
    let first = core
        .capture_file(CaptureFileInput {
            enqueue_parse: true,
            ..CaptureFileInput::new(string(&source))
        })
        .expect("first capture");
    let second = core
        .capture_file(CaptureFileInput {
            enqueue_parse: true,
            ..CaptureFileInput::new(string(&source))
        })
        .expect("second capture of the same file");

    assert_eq!(
        first.item.id, second.item.id,
        "same path and bytes must reuse the existing item"
    );
    assert!(
        first.job_id.is_some(),
        "first capture enqueues the parse job"
    );
    assert!(
        second.job_id.is_none(),
        "repeat capture must not open a duplicate parse job"
    );
    let db = storage_db(&dir);
    assert_eq!(count(&db, "items"), 1, "only one item row");
    assert_eq!(count(&db, "sources"), 1, "only one source row");
    assert_eq!(count(&db, "jobs"), 1, "only one parse job row");

    // Same path with changed bytes is a genuinely new capture.
    std::fs::write(&source, b"same path, new bytes\n").expect("rewrite the file");
    let third = core
        .capture_file(CaptureFileInput::new(string(&source)))
        .expect("capture after content change");
    assert_ne!(
        third.item.id, first.item.id,
        "changed content starts a new item"
    );
    assert_eq!(count(&db, "items"), 2);

    // Same path under a different storage mode is also a distinct capture.
    let reference = core
        .capture_file(CaptureFileInput {
            storage_mode: Some(StorageMode::Reference),
            ..CaptureFileInput::new(string(&source))
        })
        .expect("reference capture of the same path");
    assert_ne!(
        reference.item.id, third.item.id,
        "a different storage mode starts a new item"
    );
    assert_eq!(count(&db, "items"), 3);
}

#[test]
fn capture_file_options_and_empty_files_are_recorded() {
    let dir = TempDataDir::new();
    let source = write_file(&dir, "picture.bin", b"not really an image");
    let mut metadata = JsonMap::new();
    metadata.insert("album".to_owned(), serde_json::json!("trip"));
    let core = open_core(&dir);
    let result = core
        .capture_file(CaptureFileInput {
            path: string(&source),
            title: Some("自定义图片".to_owned()),
            mime_type: Some("Image/PNG; charset=binary".to_owned()),
            item_type: Some(ItemType::Image),
            security_level: Some(SecurityLevel::Private),
            // Private content must stay local; an explicit cloud policy is
            // still accepted when it does not widen the item.
            cloud_policy: Some(CloudPolicy::LocalOnly),
            source_app: Some("Explorer".to_owned()),
            metadata: Some(metadata),
            enqueue_parse: false,
            ..CaptureFileInput::default()
        })
        .expect("capture with explicit options");
    let loaded = core
        .get_item(&result.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(loaded.title, "自定义图片");
    assert_eq!(loaded.primary_type, ItemType::Image);
    assert_eq!(loaded.security_level, SecurityLevel::Private);
    assert_eq!(loaded.save_mode, StorageMode::Managed);
    assert_eq!(loaded.source.kind, SourceKind::File);

    let db = storage_db(&dir);
    let item_id = ItemId::parse(&result.item.id, "item_id").expect("item");
    let assets = db
        .read(|connection| repositories::assets_for_item(connection, item_id))
        .expect("assets");
    assert_eq!(assets[0].mime_type(), "image/png");
    assert_eq!(assets[0].original_name(), "picture.bin");
    let sources = db
        .read(|connection| repositories::sources_for_item(connection, item_id))
        .expect("sources");
    assert_eq!(sources[0].source_app(), Some("Explorer"));
    assert_eq!(sources[0].metadata()["album"], "trip");

    // An empty regular file is a valid managed object.
    let empty = write_file(&dir, "empty.txt", b"");
    let empty_item = core
        .capture_file(CaptureFileInput::new(string(&empty)))
        .expect("capture an empty file");
    let loaded_empty = core
        .get_item(&empty_item.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(loaded_empty.save_mode, StorageMode::Managed);
    let empty_id = ItemId::parse(&empty_item.item.id, "item_id").expect("item");
    let empty_asset = db
        .read(|connection| repositories::assets_for_item(connection, empty_id))
        .expect("assets")
        .remove(0);
    assert_eq!(empty_asset.size_bytes(), 0);
    assert_eq!(empty_asset.sha256(), sha256_hex(b""));
    let object_path = ObjectStore::new(dir.join("objects"))
        .path_for(empty_asset.object_key().expect("managed key"))
        .expect("object path");
    assert_eq!(std::fs::read(object_path).expect("read object").len(), 0);
}

#[test]
fn invalid_file_captures_are_rejected_before_anything_is_written() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let valid = write_file(&dir, "valid.txt", b"valid content");

    let directory = dir.join("folder");
    std::fs::create_dir_all(&directory).expect("create the directory");
    let directory_error = core
        .capture_file(CaptureFileInput::new(string(&directory)))
        .expect_err("a directory must be refused");
    assert_eq!(
        directory_error.code(),
        ErrorCode::DirectoryCaptureUnsupported
    );

    let missing = dir.join("missing.txt");
    let missing_error = core
        .capture_file(CaptureFileInput::new(string(&missing)))
        .expect_err("a missing file must be refused");
    assert_eq!(missing_error.code(), ErrorCode::ValidationError);
    assert_eq!(missing_error.details()["field"], "path");

    let inline_error = core
        .capture_file(CaptureFileInput {
            path: string(&valid),
            storage_mode: Some(StorageMode::Inline),
            ..CaptureFileInput::default()
        })
        .expect_err("inline storage must be refused for files");
    assert_eq!(inline_error.code(), ErrorCode::ValidationError);
    assert_eq!(inline_error.details()["field"], "storage_mode");

    let secret_error = core
        .capture_file(CaptureFileInput {
            path: string(&valid),
            security_level: Some(SecurityLevel::Secret),
            ..CaptureFileInput::default()
        })
        .expect_err("secret content must be refused");
    assert_eq!(secret_error.code(), ErrorCode::SecretNotSupported);
    assert_eq!(secret_error.details()["field"], "security_level");

    let mime_error = core
        .capture_file(CaptureFileInput {
            path: string(&valid),
            mime_type: Some("not a mime type".to_owned()),
            ..CaptureFileInput::default()
        })
        .expect_err("an invalid MIME type must be refused");
    assert_eq!(mime_error.code(), ErrorCode::ValidationError);
    assert_eq!(mime_error.details()["field"], "mime_type");

    let title_error = core
        .capture_file(CaptureFileInput {
            path: string(&valid),
            title: Some("   ".to_owned()),
            ..CaptureFileInput::default()
        })
        .expect_err("a blank explicit title must be refused");
    assert_eq!(title_error.code(), ErrorCode::ValidationError);
    assert_eq!(title_error.details()["field"], "title");

    // Path errors never echo the absolute path back to the caller.
    let forbidden = dir.path().to_string_lossy().into_owned();
    for error in [
        &directory_error,
        &missing_error,
        &inline_error,
        &secret_error,
        &mime_error,
        &title_error,
    ] {
        let wire = serde_json::to_string(error).expect("serialise the error");
        assert!(
            !wire.contains(&forbidden),
            "error leaked the data directory: {wire}"
        );
        assert!(
            !wire.contains("missing.txt"),
            "error echoed the path: {wire}"
        );
    }

    // Nothing was captured and nothing was stored.
    assert!(core.list(10, 0).expect("list").is_empty());
    let db = storage_db(&dir);
    for table in [
        "items",
        "sources",
        "assets",
        "documents",
        "revisions",
        "jobs",
    ] {
        assert_eq!(count(&db, table), 0, "{table} must stay empty");
    }
    assert!(object_files(&dir).is_empty());
}

#[test]
fn capture_file_rolls_item_source_asset_revision_and_job_back_together() {
    let dir = TempDataDir::new();
    let source = write_file(&dir, "rolled-back.txt", b"must roll back");
    let core = open_core(&dir);
    let db = storage_db(&dir);

    // A real write failure injected at the very last capture step: the parse job.
    db.write(|transaction| {
        transaction
            .execute(
                "CREATE TRIGGER iw_test_fail_job BEFORE INSERT ON jobs \
                 BEGIN SELECT RAISE(ABORT, 'injected job failure'); END",
                [],
            )
            .map_err(|error| IwError::storage(format!("create trigger: {error}")))?;
        Ok(())
    })
    .expect("install the failure trigger");
    let error = core
        .capture_file(CaptureFileInput {
            path: string(&source),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect_err("the capture must fail with the job insert");
    assert_eq!(error.code(), ErrorCode::StorageError);
    for table in [
        "items",
        "sources",
        "assets",
        "revisions",
        "jobs",
        "documents",
    ] {
        assert_eq!(count(&db, table), 0, "{table} must be rolled back");
    }
    assert!(
        core.list(10, 0).expect("list").is_empty(),
        "no half item may survive"
    );

    // A failure at the asset step also rolls the item/source/revision back.
    db.write(|transaction| {
        transaction
            .execute("DROP TRIGGER iw_test_fail_job", [])
            .map_err(|error| IwError::storage(format!("drop trigger: {error}")))?;
        transaction
            .execute(
                "CREATE TRIGGER iw_test_fail_asset BEFORE INSERT ON assets \
                 BEGIN SELECT RAISE(ABORT, 'injected asset failure'); END",
                [],
            )
            .map_err(|error| IwError::storage(format!("create trigger: {error}")))?;
        Ok(())
    })
    .expect("swap the failure trigger");
    let error = core
        .capture_file(CaptureFileInput::new(string(&source)))
        .expect_err("the capture must fail with the asset insert");
    assert_eq!(error.code(), ErrorCode::StorageError);
    for table in ["items", "sources", "assets", "revisions", "jobs"] {
        assert_eq!(count(&db, table), 0, "{table} must be rolled back");
    }
    // A managed write happens before the transaction, so an orphan object is
    // explicitly allowed; the database must never reference it.
    assert!(core.list(10, 0).expect("list").is_empty());
}

#[test]
fn parse_failures_keep_original_bytes_and_revision_without_empty_documents() {
    let dir = TempDataDir::new();
    let binary = b"\x00\x01\x02binary-needle\xff".to_vec();
    let blob = write_file(&dir, "blob.bin", &binary);
    let broken_utf8 = b"valid prefix \xc3\x28 broken";
    let broken = write_file(&dir, "broken.txt", broken_utf8);
    let core = open_core(&dir);
    let blob_item = core
        .capture_file(CaptureFileInput {
            path: string(&blob),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the unknown format");
    let broken_item = core
        .capture_file(CaptureFileInput {
            path: string(&broken),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the invalid text");

    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(jobs.len(), 2);
    let blob_job = jobs
        .iter()
        .find(|job| job.id().to_string() == blob_item.job_id.clone().unwrap_or_default())
        .expect("the blob job");
    assert_eq!(blob_job.status(), JobStatus::Failed);
    assert_eq!(blob_job.error_code(), Some("unsupported_format"));
    assert_eq!(
        blob_job.attempts(),
        1,
        "unsupported format is deterministic"
    );
    let broken_job = jobs
        .iter()
        .find(|job| job.id().to_string() == broken_item.job_id.clone().unwrap_or_default())
        .expect("the broken text job");
    assert_eq!(broken_job.status(), JobStatus::Failed);
    assert_eq!(broken_job.error_code(), Some("text_encoding_error"));

    // Originals and their metadata survive; no empty document is fabricated.
    let db = storage_db(&dir);
    assert_eq!(
        count_sql(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE type = 'embed_document'"
        ),
        0,
        "a failed parse must not enqueue an embedding"
    );
    for (captured, expected) in [
        (&blob_item, binary.as_slice()),
        (&broken_item, broken_utf8.as_slice()),
    ] {
        let loaded = core
            .get_item(&captured.item.id)
            .expect("detail")
            .expect("present");
        assert_eq!(loaded.content, "", "a failed parse yields no document text");
        assert_eq!(loaded.revision, 1);
        let item_id = ItemId::parse(&captured.item.id, "item_id").expect("item");
        let assets = db
            .read(|connection| repositories::assets_for_item(connection, item_id))
            .expect("assets");
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].size_bytes(), expected.len() as u64);
        assert_eq!(assets[0].sha256(), sha256_hex(expected));
        let object_path = ObjectStore::new(dir.join("objects"))
            .path_for(assets[0].object_key().expect("managed key"))
            .expect("object path");
        assert_eq!(
            &std::fs::read(object_path).expect("read object"),
            expected,
            "the stored original bytes must be untouched"
        );
        assert_eq!(
            db.read(|connection| repositories::documents_for_item(connection, item_id))
                .expect("documents")
                .len(),
            0
        );
        assert_eq!(
            db.read(|connection| repositories::revisions_for_item(connection, item_id))
                .expect("revisions")
                .len(),
            1
        );
    }
    assert_eq!(count(&db, "documents_fts"), 0);
    assert_eq!(count(&db, "chunks"), 0);
    assert!(core.search("binary-needle", 10).expect("search").is_empty());
}

#[test]
fn corrupt_or_missing_objects_and_deleted_references_fail_stably() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let content = b"managed bytes that will be damaged\n";
    let damaged = core
        .capture_file(CaptureFileInput {
            path: string(&write_file(&dir, "damaged.txt", content)),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the damaged fixture");
    let db = storage_db(&dir);
    let damaged_id = ItemId::parse(&damaged.item.id, "item_id").expect("item");
    let damaged_asset = db
        .read(|connection| repositories::assets_for_item(connection, damaged_id))
        .expect("assets")
        .remove(0);
    let damaged_object = ObjectStore::new(dir.join("objects"))
        .path_for(damaged_asset.object_key().expect("managed key"))
        .expect("object path");
    std::fs::write(&damaged_object, b"tampered object bytes").expect("corrupt the object");
    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("object_store_error"));
    assert!(jobs[0]
        .error_message()
        .is_some_and(|message| message.contains("digest")));
    assert_job_error_safe(&dir, &jobs[0]);
    assert_eq!(
        core.get_item(&damaged.item.id)
            .expect("detail")
            .expect("present")
            .content,
        ""
    );

    // A missing object is also a stable failure, not an empty document.
    let missing = core
        .capture_file(CaptureFileInput {
            path: string(&write_file(&dir, "missing.txt", b"vanishing bytes")),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the missing fixture");
    let missing_id = ItemId::parse(&missing.item.id, "item_id").expect("item");
    let missing_asset = db
        .read(|connection| repositories::assets_for_item(connection, missing_id))
        .expect("assets")
        .remove(0);
    let missing_object = ObjectStore::new(dir.join("objects"))
        .path_for(missing_asset.object_key().expect("managed key"))
        .expect("object path");
    std::fs::remove_file(&missing_object).expect("remove the object");
    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("object_store_error"));
    assert_job_error_safe(&dir, &jobs[0]);
    assert_eq!(
        db.read(|connection| repositories::documents_for_item(connection, missing_id))
            .expect("documents")
            .len(),
        0
    );

    // A reference whose file disappears fails stably and keeps its rows.
    let reference_file = write_file(&dir, "gone.txt", b"reference bytes\n");
    let reference = core
        .capture_file(CaptureFileInput {
            path: string(&reference_file),
            storage_mode: Some(StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the reference fixture");
    std::fs::remove_file(&reference_file).expect("delete the reference file");
    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("filesystem_error"));
    assert_job_error_safe(&dir, &jobs[0]);
    let reference_id = ItemId::parse(&reference.item.id, "item_id").expect("item");
    let assets = db
        .read(|connection| repositories::assets_for_item(connection, reference_id))
        .expect("assets");
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].storage_mode(), StorageMode::Reference);
    let sources = db
        .read(|connection| repositories::sources_for_item(connection, reference_id))
        .expect("sources");
    assert_eq!(sources.len(), 1);
    assert!(sources[0].uri().ends_with("gone.txt"));

    // No failure produced derived rows; the next pass has nothing to do.
    assert!(core.process_jobs(10).expect("idle pass").is_empty());
    assert_eq!(count(&db, "chunks"), 0);
    assert_eq!(count(&db, "documents_fts"), 0);
}

#[test]
fn existing_text_document_makes_a_parse_job_idempotent() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_text(CaptureTextInput {
            text: "inline text already owns its document".to_owned(),
            title: None,
            security_level: None,
            item_type: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("capture the text");
    let item_id = ItemId::parse(&captured.item.id, "item_id").expect("item id");
    queue(&dir)
        .enqueue_item(item_id, 0, Utc::now())
        .expect("enqueue a manual parse job");

    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(
        jobs.len(),
        3,
        "the manual parse job, its deduplicated embedding and the pipeline"
    );
    assert!(jobs.iter().all(|job| job.status() == JobStatus::Succeeded));
    let loaded = core
        .get_item(&captured.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(loaded.content, "inline text already owns its document");
    assert_eq!(loaded.revision, 1);

    let db = storage_db(&dir);
    let documents = db
        .read(|connection| repositories::documents_for_item(connection, item_id))
        .expect("documents");
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].parser_id(), "core.text");
    assert_eq!(
        db.read(|connection| repositories::revisions_for_item(connection, item_id))
            .expect("revisions")
            .len(),
        1
    );
    assert_eq!(count(&db, "jobs"), 3);
    assert_eq!(
        count_sql(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE type = 'embed_document'"
        ),
        1,
        "the idempotent parse must reuse the capture's embedding job"
    );
    assert_eq!(
        count_sql(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE type = 'process_pipeline'"
        ),
        1,
        "the idempotent parse must reuse the capture's pipeline job"
    );
}

#[cfg(windows)]
#[test]
fn switching_ocr_settings_and_retrying_takes_effect_on_the_next_pass() {
    // Real Windows OCR is required: fail loudly instead of skipping.
    use inflow_parsing::OcrEngine;

    let tags = inflow_parsing::available_language_tags().unwrap_or_default();
    assert!(
        !tags.is_empty(),
        "real Windows OCR language pack is unavailable on this host"
    );
    let has_zh = tags.iter().any(|tag| {
        let lower = tag.to_ascii_lowercase();
        lower.starts_with("zh-hans") || lower.starts_with("zh-cn")
    });
    let ocr_lang = if has_zh {
        "zh-Hans-CN".to_owned()
    } else {
        tags.iter()
            .find(|tag| tag.to_ascii_lowercase().starts_with("en-"))
            .cloned()
            .unwrap_or_else(|| tags[0].clone())
    };
    let probe = inflow_parsing::WindowsOcrEngine::new(Some(&ocr_lang));
    assert!(
        probe.available(),
        "real Windows OCR {ocr_lang} is unavailable; installed tags = {tags:?}"
    );

    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let (file_name, fixture_bytes) = if has_zh {
        (
            "zh_text.png",
            include_bytes!("../../inflow-parsing/tests/fixtures/images/zh_text.png").as_slice(),
        )
    } else {
        (
            "en_text.png",
            include_bytes!("../../inflow-parsing/tests/fixtures/images/en_text.png").as_slice(),
        )
    };
    let image = write_file(&dir, file_name, fixture_bytes);
    let db = storage_db(&dir);

    let mut off_patch = JsonMap::new();
    off_patch.insert("ocr_engine".to_owned(), serde_json::json!("off"));
    let off = ParsingSettings::default()
        .merge(&off_patch)
        .expect("valid off settings");
    save_settings(&db, &off).expect("persist off settings");

    let captured = core
        .capture_file(CaptureFileInput {
            path: string(&image),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the image");
    let first_pass = core.process_jobs(10).expect("worker pass with OCR off");
    assert_eq!(first_pass.len(), 1);
    assert_eq!(first_pass[0].status(), JobStatus::Failed);
    assert_eq!(first_pass[0].error_code(), Some("image_ocr_unavailable"));
    assert_eq!(
        core.get_item(&captured.item.id)
            .expect("detail")
            .expect("present")
            .content,
        ""
    );

    // The next pass must build a fresh registry from the persisted settings.
    let mut on_patch = JsonMap::new();
    on_patch.insert("ocr_engine".to_owned(), serde_json::json!("windows"));
    on_patch.insert(
        "windows_ocr_language".to_owned(),
        serde_json::json!(ocr_lang),
    );
    let enabled = ParsingSettings::default()
        .merge(&on_patch)
        .expect("valid Windows OCR settings");
    save_settings(&db, &enabled).expect("persist Windows OCR settings");

    let job_id = inflow_domain::ids::JobId::parse(
        &captured.job_id.expect("the capture created a job"),
        "job_id",
    )
    .expect("job id");
    queue(&dir)
        .retry(job_id, false, Utc::now())
        .expect("retry the failed parse");

    let second_pass = core.process_jobs(10).expect("worker pass with OCR on");
    assert_eq!(
        second_pass.len(),
        3,
        "the retried parse, its embedding and the semantic pipeline"
    );
    let retried = second_pass
        .iter()
        .find(|job| job.id() == job_id)
        .expect("the retried parse");
    assert_eq!(retried.job_type(), JobType::ParseDocument);
    assert_eq!(retried.status(), JobStatus::Succeeded);
    assert!(second_pass.iter().any(
        |job| job.job_type() == JobType::EmbedDocument && job.status() == JobStatus::Succeeded
    ));
    assert!(second_pass
        .iter()
        .any(|job| job.job_type() == JobType::ProcessPipeline
            && job.status() == JobStatus::Succeeded));
    let loaded = core
        .get_item(&captured.item.id)
        .expect("detail")
        .expect("present");
    if has_zh {
        assert!(
            loaded.content.contains("信息管家"),
            "real Windows OCR text: {:?}",
            loaded.content
        );
        assert_eq!(loaded.revision, 1, "the retry must not add a revision");
        assert_eq!(loaded.primary_type, ItemType::Image);
        assert_eq!(loaded.format, Some(ItemFormat::Image));
        assert!(!core.search("信息管家", 10).expect("search").is_empty());
    } else {
        assert!(
            loaded.content.to_ascii_lowercase().contains("infowor")
                && loaded.content.contains("2026"),
            "real Windows OCR text: {:?}",
            loaded.content
        );
        assert_eq!(loaded.revision, 1, "the retry must not add a revision");
        assert_eq!(loaded.primary_type, ItemType::Image);
        assert_eq!(loaded.format, Some(ItemFormat::Image));
        assert!(!core.search("2026", 10).expect("search").is_empty());
    }
}
