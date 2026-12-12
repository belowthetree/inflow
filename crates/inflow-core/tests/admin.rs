//! Integration coverage for the M7 administrative facades: URL capture (no
//! network), text capture options, list/detail filters with deleted-item
//! visibility, the durable-job list/retry/cancel surface and structured/vector
//! index administration.

use std::net::TcpListener;

use inflow_core::dto::{CaptureTextInput, CaptureUrlInput};
use inflow_core::IwCore;
use inflow_domain::enums::{ItemType, SecurityLevel, SourceKind};
use inflow_domain::models::JsonMap;
use inflow_domain::ErrorCode;
use inflow_storage::Db;
use inflow_testkit::TempDataDir;
use serde_json::json;

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn capture_text(core: &IwCore, text: &str, title: &str) -> String {
    core.capture_text(CaptureTextInput {
        text: text.to_owned(),
        title: Some(title.to_owned()),
        security_level: None,
        item_type: None,
        source_app: None,
        metadata: None,
        cloud_policy: None,
    })
    .expect("capture the text")
    .item
    .id
}

fn url_input(url: &str) -> CaptureUrlInput {
    CaptureUrlInput {
        url: url.to_owned(),
        ..CaptureUrlInput::default()
    }
}

#[test]
fn capture_url_persists_metadata_and_never_opens_a_network_connection() {
    let dir = TempDataDir::new();
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback listener");
    let address = listener.local_addr().expect("loopback address");
    let url = format!("http://{address}/docs/page?q=1#section");
    let core = open_core(&dir);

    let mut metadata = JsonMap::new();
    metadata.insert("note".to_owned(), json!("manual"));
    let result = core
        .capture_url(CaptureUrlInput {
            url: url.clone(),
            metadata: Some(metadata),
            source_app: Some("cli-test".to_owned()),
            ..CaptureUrlInput::default()
        })
        .expect("capture the URL");

    let item = result.item;
    assert_eq!(item.primary_type, ItemType::Webpage);
    assert_eq!(
        item.title,
        format!("{}/docs/page", address.ip()),
        "the default title is host/path without the port"
    );
    assert_eq!(item.source.kind, SourceKind::Url);
    assert_eq!(item.source.location.as_deref(), Some(url.as_str()));
    assert_eq!(item.content, "", "URL capture stores no canonical text");
    assert_eq!(item.save_mode, inflow_domain::enums::StorageMode::Inline);

    // If the capture had opened a connection, the kernel would have completed
    // the handshake and the non-blocking accept below would return a stream.
    listener
        .set_nonblocking(true)
        .expect("make the probe listener non-blocking");
    assert!(
        listener.accept().is_err(),
        "URL capture must never open a network connection"
    );

    // Metadata-only persistence: one source and one revision, no document, plus
    // the semantic pipeline job that lets the rule stages classify the URL.
    let db = Db::open(dir.join("infoworld.db")).expect("open a storage handle");
    let (sources, documents, revisions, jobs, stored_metadata): (i64, i64, i64, i64, String) = db
        .read(|connection| {
            let sources = connection
                .query_row("SELECT COUNT(*) FROM sources", [], |row| row.get(0))
                .expect("count sources");
            let documents = connection
                .query_row("SELECT COUNT(*) FROM documents", [], |row| row.get(0))
                .expect("count documents");
            let revisions = connection
                .query_row("SELECT COUNT(*) FROM revisions", [], |row| row.get(0))
                .expect("count revisions");
            let jobs = connection
                .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
                .expect("count jobs");
            let metadata = connection
                .query_row("SELECT metadata_json FROM sources", [], |row| row.get(0))
                .expect("read source metadata");
            Ok((sources, documents, revisions, jobs, metadata))
        })
        .expect("read the capture shape");
    assert_eq!((sources, documents, revisions, jobs), (1, 0, 1, 1));
    assert!(stored_metadata.contains("manual"), "{stored_metadata}");
    let operations: String = db
        .read(|connection| {
            Ok(connection
                .query_row("SELECT patch_json FROM revisions", [], |row| row.get(0))
                .expect("read the revision patch"))
        })
        .expect("read the patch");
    assert!(operations.contains("\"capture_url\""), "{operations}");

    // The URL survives a reopen and is visible through the aggregate read.
    drop(core);
    drop(db);
    let reopened = open_core(&dir);
    let loaded = reopened
        .get_item(&item.id)
        .expect("read the captured URL")
        .expect("the URL item exists after reopen");
    assert_eq!(loaded.title, item.title);
    assert_eq!(loaded.source.location.as_deref(), Some(url.as_str()));
}

#[test]
fn capture_url_rejects_invalid_and_secret_inputs_without_writing() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    for bad in [
        "",
        "example.com",
        "ftp://example.com/file",
        "javascript:alert(1)",
        "https://",
        "https://user:password@example.com",
        "https://example.com:99999",
    ] {
        let error = core
            .capture_url(url_input(bad))
            .expect_err("invalid URL must be refused");
        assert_eq!(error.code(), ErrorCode::InvalidUrl, "{bad}");
    }
    let error = core
        .capture_url(CaptureUrlInput {
            url: "https://example.com/private".to_owned(),
            security_level: Some(SecurityLevel::Secret),
            ..CaptureUrlInput::default()
        })
        .expect_err("secret URL must be refused");
    assert_eq!(error.code(), ErrorCode::SecretNotSupported);
    assert_eq!(error.details()["field"], "security_level");
    assert!(
        core.list(10, 0).expect("list items").is_empty(),
        "a rejected URL must not create an item"
    );
}

#[test]
fn capture_url_honours_explicit_title_and_private_security() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let result = core
        .capture_url(CaptureUrlInput {
            url: "http://localhost:8080/path".to_owned(),
            title: Some("Local service".to_owned()),
            security_level: Some(SecurityLevel::Private),
            source_app: Some("test-suite".to_owned()),
            ..CaptureUrlInput::default()
        })
        .expect("capture the URL");
    assert_eq!(result.item.title, "Local service");
    assert_eq!(result.item.security_level, SecurityLevel::Private);
}

#[test]
fn jobs_are_listed_enriched_and_retried_or_cancelled() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let item_id = capture_text(&core, "任务列表正文", "任务列表标题");

    let listed = core.list_jobs(None, None, 10, 0).expect("list the jobs");
    assert_eq!(listed["count"], 2);
    assert_eq!(listed["limit"], 10);
    assert_eq!(listed["offset"], 0);
    let job = listed["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .find(|job| job["type"] == "embed_document")
        .expect("the embed job is listed");
    let job_id = job["id"].as_str().expect("job id").to_owned();
    assert_eq!(job["type"], "embed_document");
    assert_eq!(job["status"], "queued");
    assert_eq!(job["item_id"], item_id);
    assert_eq!(job["item_title"], "任务列表标题");
    assert_eq!(job["item_type"], "note");
    assert!(listed["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .any(|job| job["type"] == "process_pipeline"));

    let filtered = core
        .list_jobs(None, Some(&item_id), 10, 0)
        .expect("filter jobs by item");
    assert_eq!(filtered["count"], 2);

    let cancelled = core.cancel_job(&job_id).expect("cancel the job");
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["id"], job_id);

    let retried = core.retry_job(&job_id).expect("retry the job");
    assert_eq!(retried["status"], "queued");
    assert_eq!(retried["attempts"], 0);

    let only_cancelled = core
        .list_jobs(Some("cancelled"), None, 10, 0)
        .expect("filter cancelled jobs");
    assert_eq!(only_cancelled["count"], 0);

    let bad_status = core
        .list_jobs(Some("not-a-status"), None, 10, 0)
        .expect_err("unknown status must be refused");
    assert_eq!(bad_status.code(), ErrorCode::ValidationError);
    assert_eq!(bad_status.details()["field"], "status");

    let bad_limit = core
        .list_jobs(None, None, 0, 0)
        .expect_err("limit zero must be refused");
    assert_eq!(bad_limit.code(), ErrorCode::ValidationError);
    assert_eq!(bad_limit.details()["field"], "limit");

    let bad_id = core
        .cancel_job("not-a-uuid")
        .expect_err("malformed job id must be refused");
    assert_eq!(bad_id.code(), ErrorCode::ValidationError);

    let missing = inflow_domain::ids::JobId::new_v7().to_string();
    let missing_error = core
        .retry_job(&missing)
        .expect_err("unknown job must be not found");
    assert_eq!(missing_error.code(), ErrorCode::JobNotFound);

    // A file capture enqueues a parse job and is enriched the same way.
    let source = dir.join("queued.txt");
    std::fs::write(&source, "queued body").expect("write the source file");
    let captured = core
        .capture_file(inflow_core::dto::CaptureFileInput {
            path: source.to_string_lossy().into_owned(),
            enqueue_parse: true,
            ..inflow_core::dto::CaptureFileInput::default()
        })
        .expect("capture the file");
    let parse_job = captured.job_id.expect("file capture enqueues a parse job");
    let jobs = core.list_jobs(None, None, 10, 0).expect("list jobs again");
    assert_eq!(jobs["count"], 3);
    let parse = jobs["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .find(|job| job["id"] == parse_job.as_str())
        .expect("the parse job is listed");
    assert_eq!(parse["type"], "parse_document");
    assert_eq!(parse["status"], "queued");
    assert_eq!(parse["item_title"], "queued.txt");
    assert_eq!(parse["item_type"], "document");
}

#[test]
fn index_rebuild_and_pending_vectors_are_administered_through_the_facade() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let item_id = capture_text(&core, "索引重建正文 uniqueindexword", "索引重建标题");

    let initial = core.index_status().expect("read the index status");
    assert_eq!(initial["active_generation"], 1);
    assert!(initial["chunk_count"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(initial["status"], "ready");
    assert_eq!(initial["chunker_version"], "1");
    assert_eq!(initial["document_count"], 1);

    let rebuilt = core.rebuild_index().expect("rebuild the index");
    assert_eq!(rebuilt["active_generation"], 2);
    assert_eq!(rebuilt["document_count"], 1);
    assert!(rebuilt["chunk_count"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(rebuilt["status"], "ready");

    let pending = core
        .index_pending_vectors(10)
        .expect("backfill pending vectors");
    assert_eq!(pending["embedded_chunks"], 0);
    assert_eq!(pending["pending_items"], json!([]));
    let vector = &pending["vector_index"];
    assert_eq!(vector["usable"], true);
    assert!(vector["chunk_count"].as_u64().unwrap_or(0) >= 1);
    assert!(vector["pending_chunks"].as_u64().unwrap_or(0) == 0);

    for bad_limit in [0_u32, 1001] {
        let error = core
            .index_pending_vectors(bad_limit)
            .expect_err("out-of-range limit must be refused");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "limit");
    }

    // The rebuilt generation is the readable one: search still finds the text
    // and the item identity is unchanged.
    let hits = core
        .search("uniqueindexword", 5)
        .expect("search after rebuild");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, item_id);
}

#[test]
fn capture_text_options_are_persisted_on_the_item_and_source() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let mut metadata = JsonMap::new();
    metadata.insert("project".to_owned(), json!("inflow"));
    let captured = core
        .capture_text(CaptureTextInput {
            text: "季度预算评审正文".to_owned(),
            title: Some("预算文档".to_owned()),
            item_type: Some(ItemType::Document),
            security_level: Some(SecurityLevel::Private),
            source_app: Some("cli-test".to_owned()),
            metadata: Some(metadata),
            cloud_policy: None,
        })
        .expect("capture text with source options");
    assert_eq!(captured.item.primary_type, ItemType::Document);
    assert_eq!(captured.item.security_level, SecurityLevel::Private);
    assert_eq!(captured.item.category.as_deref(), Some("文档"));
    assert!(captured.job_id.is_some());

    let db = Db::open(dir.join("infoworld.db")).expect("open a storage handle");
    let (source_app, metadata_json): (Option<String>, String) = db
        .read(|connection| {
            Ok(connection
                .query_row("SELECT source_app, metadata_json FROM sources", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .expect("read the source row"))
        })
        .expect("read the capture source");
    assert_eq!(source_app.as_deref(), Some("cli-test"));
    assert!(metadata_json.contains("\"project\":\"inflow\""));

    // The default capture is still a plain note with an empty source row.
    let default_item = core
        .capture_text(CaptureTextInput {
            text: "默认仍然是笔记".to_owned(),
            title: None,
            item_type: None,
            security_level: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("default capture");
    assert_eq!(default_item.item.primary_type, ItemType::Note);
    let default_source: (Option<String>, String) = db
        .read(|connection| {
            let sql = format!(
                "SELECT source_app, metadata_json FROM sources WHERE item_id = '{}'",
                default_item.item.id
            );
            Ok(connection
                .query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?)))
                .expect("read the default source row"))
        })
        .expect("read the default source");
    assert_eq!(default_source.0, None);
    assert_eq!(default_source.1, "{}");

    drop(db);
    drop(core);
    let reopened = open_core(&dir);
    let loaded = reopened
        .get_item(&captured.item.id)
        .expect("reopen the item")
        .expect("the item exists after reopen");
    assert_eq!(loaded.primary_type, ItemType::Document);
}

#[test]
fn list_filters_and_deleted_visibility_are_composed_by_the_facade() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let note_id = capture_text(&core, "普通笔记正文", "普通笔记");
    let document_id = core
        .capture_text(CaptureTextInput {
            text: "文档正文".to_owned(),
            title: Some("文档".to_owned()),
            item_type: Some(ItemType::Document),
            security_level: Some(SecurityLevel::Private),
            source_app: None,
            metadata: None,
            cloud_policy: None,
        })
        .expect("capture a document")
        .item
        .id;
    let doomed_id = capture_text(&core, "待删除正文", "待删除");

    let micros = chrono::Utc::now().timestamp_micros();
    let mark_deleted = format!(
        "UPDATE items SET deleted_at = {micros}, updated_at = {micros} WHERE id = '{doomed_id}'"
    );
    let db = Db::open(dir.join("infoworld.db")).expect("open a storage handle");
    db.write(|transaction| {
        transaction
            .execute(&mark_deleted, [])
            .expect("mark the item soft-deleted");
        Ok(())
    })
    .expect("write the deleted marker");
    drop(db);

    let visible = core.list(10, 0).expect("list visible items");
    assert_eq!(visible.len(), 2);
    assert!(visible.iter().all(|item| item.id != doomed_id));
    assert!(visible.iter().all(|item| item.deleted_at.is_none()));

    let documents = core
        .list_filtered(10, 0, Some(ItemType::Document), None, false)
        .expect("filter by type");
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].id, document_id);

    let private = core
        .list_filtered(10, 0, None, Some(SecurityLevel::Private), false)
        .expect("filter by security level");
    assert_eq!(private.len(), 1);
    assert_eq!(private[0].id, document_id);

    let all = core
        .list_filtered(10, 0, None, None, true)
        .expect("include deleted items");
    assert_eq!(all.len(), 3);
    let deleted_item = all
        .iter()
        .find(|item| item.id == doomed_id)
        .expect("the deleted item is listed");
    assert!(deleted_item.deleted_at.is_some());

    assert!(
        core.get_item(&doomed_id)
            .expect("default detail read")
            .is_none(),
        "the default detail read keeps hiding deleted items"
    );
    let included = core
        .get_item_including_deleted(&doomed_id, true)
        .expect("detail read with deleted items")
        .expect("the deleted item is returned");
    assert_eq!(included.id, doomed_id);
    assert!(included.deleted_at.is_some());
    let note = core
        .get_item(&note_id)
        .expect("live detail read")
        .expect("the live item is returned");
    assert!(note.deleted_at.is_none());
}
