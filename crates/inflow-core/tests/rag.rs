//! M4 T7 integration tests: RAG facade, parse+embed worker pass, model
//! settings and independent credentials.
//!
//! Every test opens a real `IwCore` over a throw-away data directory and uses a
//! real SQLite database, the real object store, the real local hashing embedder
//! and the real worker pass. Draft model discovery/probing uses a scripted
//! loopback server; no test reaches a remote endpoint or the real user profile.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;

use inflow_core::dto::{CaptureFileInput, CaptureTextInput, EmbeddingSettingsInput};
use inflow_core::{AnswerMode, IwCore, SearchFilters, SearchMode};
use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::ErrorCode;
use inflow_jobs::queue::JobQueue;
use inflow_storage::db::Db;
#[cfg(windows)]
use inflow_storage::secrets::{provider_secret_name, SecretFile};
use inflow_testkit::{EnvVarGuard, TempDataDir};
use serde_json::{json, Map, Value};

use support::{MockResponse, MockServer};

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_db(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a second storage handle")
}

fn queue(dir: &TempDataDir) -> JobQueue {
    JobQueue::new(Arc::new(storage_db(dir)))
}

fn count_sql(db: &Db, sql: &str) -> i64 {
    db.read(|connection| {
        Ok(connection
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .expect("count rows"))
    })
    .expect("read a count")
}

fn input(text: &str) -> CaptureTextInput {
    CaptureTextInput {
        text: text.to_owned(),
        title: None,
        security_level: None,
        item_type: None,
        source_app: None,
        metadata: None,
        cloud_policy: None,
    }
}

fn write_file(dir: &TempDataDir, name: &str, data: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, data).expect("write the fixture file");
    path
}

fn string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn none_filters() -> SearchFilters {
    SearchFilters::none()
}

/// A loopback URL nothing listens on (bind, read the port, release it).
fn dead_loopback_url() -> String {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind a probe listener");
    let address = listener.local_addr().expect("probe address");
    drop(listener);
    format!("http://{address}/v1")
}

/// Build a `save_model_providers` patch from a provider list and active id.
fn providers_patch(providers: &Value, active_provider: &str) -> Value {
    let mut patch = Map::new();
    patch.insert("providers".to_owned(), providers.clone());
    patch.insert(
        "active_provider".to_owned(),
        Value::String(active_provider.to_owned()),
    );
    Value::Object(patch)
}

fn model_settings(core: &IwCore) -> Value {
    core.model_settings().expect("read model settings")
}

fn provider_entry<'a>(settings: &'a Value, provider_id: &str) -> &'a Value {
    settings["providers"]
        .as_array()
        .expect("providers array")
        .iter()
        .find(|entry| entry["id"] == provider_id)
        .unwrap_or_else(|| panic!("provider {provider_id} is missing: {settings}"))
}

fn assert_no_secret(value: &Value, secret: &str) {
    let rendered = serde_json::to_string(value).expect("serialise the payload");
    assert!(
        !rendered.contains(secret),
        "the payload leaked a credential: {rendered}"
    );
}

// ---------------------------------------------------------------------------
// Offline RAG vertical slice
// ---------------------------------------------------------------------------

#[test]
fn offline_capture_embeds_hybrid_searches_answers_and_survives_restart() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let text = "离线检索验证：本地哈希向量把笔记写入混合索引。问答引用来自原文。";
    let captured = core.capture_text(input(text)).expect("capture the text");
    let item_id = captured.item.id.clone();
    let job_id = captured
        .job_id
        .clone()
        .expect("text capture returns its embed job id");
    assert_eq!(captured.item.content, text);
    assert_eq!(captured.item.revision, 1);

    // Before the worker pass the text is already searchable through FTS, but the
    // vector channel honestly reports the incomplete generation.
    let before = core
        .search_hybrid("离线检索验证", 10, SearchMode::Hybrid, &none_filters())
        .expect("pre-pass hybrid search");
    assert_eq!(before["degraded"], true);
    assert_eq!(before["degraded_reason"], "vector_index_incomplete");
    assert_eq!(before["count"], 1);
    assert_eq!(before["hits"][0]["item_id"], item_id.as_str());

    // The explicit pass runs the queued embedding and the semantic pipeline.
    let jobs = core.process_jobs(10).expect("explicit worker pass");
    assert_eq!(jobs.len(), 2);
    let embed = jobs
        .iter()
        .find(|job| job.job_type() == JobType::EmbedDocument)
        .expect("the embedding job");
    assert_eq!(embed.id().to_string(), job_id);
    assert_eq!(embed.status(), JobStatus::Succeeded);
    assert!(jobs
        .iter()
        .any(|job| job.job_type() == JobType::ProcessPipeline
            && job.status() == JobStatus::Succeeded));
    assert!(core.process_jobs(10).expect("idle pass").is_empty());

    let db = storage_db(&dir);
    assert_eq!(count_sql(&db, "SELECT COUNT(*) FROM jobs"), 2);
    assert_eq!(
        count_sql(&db, "SELECT COUNT(*) FROM chunk_embeddings"),
        1,
        "the pass must persist one vector for the one current chunk"
    );

    let after = core
        .search_hybrid("离线检索验证", 10, SearchMode::Hybrid, &none_filters())
        .expect("hybrid search after the pass");
    assert_eq!(after["degraded"], false);
    assert_eq!(after["degraded_reason"], Value::Null);
    assert_eq!(after["count"], 1);
    assert_eq!(after["vector"]["usable"], true);
    assert_eq!(after["vector"]["status"], "ready");
    assert_eq!(after["vector"]["provider_id"], "local_hashing");
    assert_eq!(after["vector"]["dimensions"], 384);
    assert_eq!(after["vector"]["expected_chunk_count"], 1);
    assert_eq!(after["vector"]["pending_chunks"], 0);
    assert_eq!(after["vector"]["provider_available"], true);
    assert!(after["channels"]["fts"].as_u64().unwrap_or_default() >= 1);
    assert!(after["channels"]["vector"].as_u64().unwrap_or_default() >= 1);
    let hit = &after["hits"][0];
    assert_eq!(hit["content"], text);
    assert!(!hit["title"].as_str().unwrap_or_default().is_empty());
    assert!(!hit["document_id"].as_str().unwrap_or_default().is_empty());
    assert!(!hit["chunk_id"].as_str().unwrap_or_default().is_empty());
    assert!(
        chrono::DateTime::parse_from_rfc3339(hit["updated_at"].as_str().expect("updated_at"))
            .is_ok(),
        "updated_at must be RFC3339: {hit}"
    );

    // The vector-only channel is independent of FTS; requesting FTS reports the
    // stable `mode_fts` degradation.
    let vector_only = core
        .search_hybrid("离线检索验证", 10, SearchMode::Vector, &none_filters())
        .expect("vector-only search");
    assert_eq!(vector_only["count"], 1);
    assert_eq!(vector_only["degraded"], false);
    assert_eq!(vector_only["channels"]["fts"], 0);
    assert!(
        vector_only["channels"]["vector"]
            .as_u64()
            .unwrap_or_default()
            >= 1
    );
    let fts_only = core
        .search_hybrid("离线检索验证", 10, SearchMode::Fts, &none_filters())
        .expect("fts-only search");
    assert_eq!(fts_only["count"], 1);
    assert_eq!(fts_only["degraded"], true);
    assert_eq!(fts_only["degraded_reason"], "mode_fts");
    assert_eq!(fts_only["channels"]["vector"], 0);

    // Extractive answers are grounded in real citations; `auto` falls back to
    // extractive because no provider is configured.
    let answer = core
        .ask("离线检索验证", 8, AnswerMode::Auto, &none_filters())
        .expect("ask");
    assert_eq!(answer["status"], "answered");
    assert_eq!(answer["mode"], "extractive");
    assert_eq!(answer["grounded"], true);
    assert_eq!(answer["degraded"], false);
    assert_eq!(answer["truncated"], false);
    assert!(answer["answer"]
        .as_str()
        .unwrap_or_default()
        .contains("离线检索验证"));
    let citations = answer["citations"].as_array().expect("citations");
    assert!(!citations.is_empty());
    assert_eq!(citations[0]["index"], 1);
    assert_eq!(citations[0]["item_id"], item_id.as_str());
    assert!(!citations[0]["snippet"]
        .as_str()
        .unwrap_or_default()
        .is_empty());
    assert!(!answer["evidence"].as_array().expect("evidence").is_empty());
    assert!(answer["context_chars"].as_u64().unwrap_or_default() > 0);
    let explicit = core
        .ask("离线检索验证", 8, AnswerMode::Extractive, &none_filters())
        .expect("explicit extractive answer");
    assert_eq!(explicit["mode"], "extractive");
    assert_eq!(explicit["status"], "answered");

    // No evidence is an honest `no_answer`, never an error.
    let no_answer = core
        .ask("zzqxvbnm", 8, AnswerMode::Auto, &none_filters())
        .expect("no-evidence question");
    assert_eq!(no_answer["status"], "no_answer");
    assert_eq!(no_answer["grounded"], false);
    assert!(no_answer["citations"]
        .as_array()
        .expect("citations")
        .is_empty());

    // Stable argument errors.
    let error = core
        .search_hybrid("离线检索验证", 0, SearchMode::Hybrid, &none_filters())
        .expect_err("zero limit");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "limit");
    let error = core
        .search_hybrid("", 10, SearchMode::Hybrid, &none_filters())
        .expect_err("empty query");
    assert_eq!(error.code(), ErrorCode::InvalidQuery);
    assert_eq!(error.details()["field"], "query");
    let error = core
        .ask("", 8, AnswerMode::Auto, &none_filters())
        .expect_err("empty question");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "question");
    let error = core
        .ask("离线检索验证", 21, AnswerMode::Auto, &none_filters())
        .expect_err("out-of-range answer limit");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "limit");

    // Restart: the vectors and the answer evidence are persisted.
    drop(core);
    let reopened = open_core(&dir);
    let after_restart = reopened
        .search_hybrid("离线检索验证", 10, SearchMode::Hybrid, &none_filters())
        .expect("hybrid search after restart");
    assert_eq!(after_restart["count"], 1);
    assert_eq!(after_restart["degraded"], false);
    assert_eq!(after_restart["vector"]["usable"], true);
    let answer = reopened
        .ask("离线检索验证", 8, AnswerMode::Auto, &none_filters())
        .expect("answer after restart");
    assert_eq!(answer["status"], "answered");
    assert_eq!(answer["citations"][0]["item_id"], item_id.as_str());
}

#[test]
fn file_capture_enqueues_parse_then_embed_and_becomes_hybrid_searchable() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let path = write_file(
        &dir,
        "note.txt",
        "文件解析与向量 filetoken 内容。".as_bytes(),
    );
    let captured = core
        .capture_file(CaptureFileInput {
            path: string(&path),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the file");
    let parse_job_id = captured.job_id.clone().expect("parse job id");
    assert_eq!(captured.item.content, "", "no document before the pass");

    let jobs = core.process_jobs(10).expect("worker pass");
    assert_eq!(
        jobs.len(),
        3,
        "parse, the embedding it enqueues and the semantic pipeline"
    );
    let parse = jobs
        .iter()
        .find(|job| job.job_type() == JobType::ParseDocument)
        .expect("the parse job");
    assert_eq!(parse.id().to_string(), parse_job_id);
    assert_eq!(parse.status(), JobStatus::Succeeded);
    let embed = jobs
        .iter()
        .find(|job| job.job_type() == JobType::EmbedDocument)
        .expect("the derived embedding job");
    let pipeline = jobs
        .iter()
        .find(|job| job.job_type() == JobType::ProcessPipeline)
        .expect("the derived pipeline job");
    assert_eq!(embed.status(), JobStatus::Succeeded);
    assert_eq!(pipeline.status(), JobStatus::Succeeded);
    assert!(
        parse.priority() > embed.priority() && embed.priority() > pipeline.priority(),
        "derived embedding and pipeline must yield to source parsing"
    );
    assert_eq!(
        embed.priority(),
        inflow_domain::limits::DERIVED_JOB_PRIORITY
    );
    assert_eq!(
        pipeline.priority(),
        inflow_domain::limits::PIPELINE_JOB_PRIORITY
    );

    let loaded = core
        .get_item(&captured.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(loaded.content, "文件解析与向量 filetoken 内容。");
    let hits = core
        .search_hybrid("filetoken", 10, SearchMode::Hybrid, &none_filters())
        .expect("hybrid search");
    assert_eq!(hits["count"], 1);
    assert_eq!(hits["degraded"], false);
    assert_eq!(hits["vector"]["usable"], true);
    assert!(hits["channels"]["vector"].as_u64().unwrap_or_default() >= 1);
    let answer = core
        .ask("filetoken", 8, AnswerMode::Auto, &none_filters())
        .expect("answer");
    assert_eq!(answer["status"], "answered");
    assert!(!answer["citations"]
        .as_array()
        .expect("citations")
        .is_empty());

    // `enqueue_parse=false` creates no job and no derived content.
    let pending_path = write_file(&dir, "pending.txt", b"pendingtoken only after parse");
    let pending = core
        .capture_file(CaptureFileInput::new(string(&pending_path)))
        .expect("capture without parse");
    assert_eq!(pending.job_id, None);
    assert!(core.process_jobs(10).expect("idle pass").is_empty());
    assert_eq!(
        core.get_item(&pending.item.id)
            .expect("detail")
            .expect("present")
            .content,
        ""
    );
    assert!(core.search("pendingtoken", 10).expect("search").is_empty());
}

#[test]
fn a_failed_parse_never_embeds_and_a_fixed_reference_can_be_retried() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let path = write_file(&dir, "retry.txt", b"broken \xc3\x28 utf8");
    let captured = core
        .capture_file(CaptureFileInput {
            path: string(&path),
            storage_mode: Some(inflow_domain::enums::StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the reference");
    let parse_job_id = captured.job_id.clone().expect("parse job id");

    let jobs = core.process_jobs(10).expect("first pass");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Failed);
    assert_eq!(jobs[0].error_code(), Some("text_encoding_error"));
    let db = storage_db(&dir);
    assert_eq!(
        count_sql(
            &db,
            "SELECT COUNT(*) FROM jobs WHERE type = 'embed_document'"
        ),
        0,
        "a failed parse must not enqueue an embedding"
    );
    assert!(core.process_jobs(10).expect("no ready retry").is_empty());
    assert_eq!(
        core.get_item(&captured.item.id)
            .expect("detail")
            .expect("present")
            .content,
        ""
    );

    // Fix the referenced bytes and retry the same parse job.
    std::fs::write(&path, "修复之后的唯一词 retryfixed。").expect("fix the source file");
    let job_id =
        inflow_domain::ids::JobId::parse(&parse_job_id, "job_id").expect("parse the job id");
    queue(&dir)
        .retry(job_id, false, Utc::now())
        .expect("retry the failed parse");
    let jobs = core.process_jobs(10).expect("retry pass");
    assert_eq!(jobs.len(), 3);
    let parse = jobs
        .iter()
        .find(|job| job.job_type() == JobType::ParseDocument)
        .expect("the retried parse job");
    assert_eq!(parse.status(), JobStatus::Succeeded);
    assert!(jobs.iter().any(
        |job| job.job_type() == JobType::EmbedDocument && job.status() == JobStatus::Succeeded
    ));
    assert!(jobs
        .iter()
        .any(|job| job.job_type() == JobType::ProcessPipeline
            && job.status() == JobStatus::Succeeded));
    let loaded = core
        .get_item(&captured.item.id)
        .expect("detail")
        .expect("present");
    assert_eq!(loaded.content, "修复之后的唯一词 retryfixed。");
    let hits = core
        .search_hybrid("retryfixed", 10, SearchMode::Hybrid, &none_filters())
        .expect("hybrid search");
    assert_eq!(hits["count"], 1);
    assert_eq!(hits["degraded"], false);
}

#[test]
fn failed_remote_embedding_keeps_the_document_and_reports_the_index_error() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let first = core
        .capture_text(input("远程嵌入失败前的笔记 embsafe"))
        .expect("capture the first text");
    assert!(
        first.job_id.is_some(),
        "the first capture enqueues its embedding"
    );
    let jobs = core.process_jobs(10).expect("embed the first text");
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.status() == JobStatus::Succeeded));
    assert!(jobs
        .iter()
        .any(|job| job.job_type() == JobType::EmbedDocument));

    // Switch to a remote embedder that cannot be reached (no real network).
    let switched = core
        .update_rag_settings(&json!({
            "embedding": {
                "provider": "openai_compatible",
                "model": "remote-embed",
                "dimensions": 384,
                "base_url": dead_loopback_url(),
                "api_key_env": "",
                "timeout_seconds": 1.0,
            }
        }))
        .expect("switch the embedding provider");
    assert_eq!(switched["embedding"]["provider"], "openai_compatible");
    assert_eq!(switched["embedding"]["available"], true);
    assert_eq!(switched["vector_index"]["usable"], false);
    assert!(switched["vector_index"]["last_error"]
        .as_str()
        .expect("recorded error")
        .contains("embedding_provider_error"));

    let second = core
        .capture_text(input("远程嵌入失败的第二个条目 embedfail"))
        .expect("capture the second text");
    let embed_job_id = second.job_id.clone().expect("embed job id");
    let jobs = core.process_jobs(10).expect("failing embed pass");
    assert_eq!(jobs.len(), 2, "the failing embed and the semantic pipeline");
    let failed_embed = jobs
        .iter()
        .find(|job| job.job_type() == JobType::EmbedDocument)
        .expect("the failed embedding");
    assert_eq!(failed_embed.id().to_string(), embed_job_id);
    assert_eq!(failed_embed.status(), JobStatus::RetryWait);
    assert_eq!(failed_embed.error_code(), Some("embedding_provider_error"));
    assert!(jobs
        .iter()
        .any(|job| job.job_type() == JobType::ProcessPipeline
            && job.status() == JobStatus::Succeeded));

    // The original document/chunks survive and full-text search still works.
    assert_eq!(
        core.get_item(&second.item.id)
            .expect("detail")
            .expect("present")
            .content,
        "远程嵌入失败的第二个条目 embedfail"
    );
    assert_eq!(core.search("embedfail", 10).expect("fts search").len(), 1);
    let hybrid = core
        .search_hybrid("embedfail", 10, SearchMode::Hybrid, &none_filters())
        .expect("degraded hybrid search");
    assert_eq!(hybrid["degraded"], true);
    assert_eq!(hybrid["degraded_reason"], "vector_index_unavailable");
    assert_eq!(hybrid["hits"][0]["item_id"], second.item.id.as_str());
    let status = core.vector_index_status().expect("vector status");
    assert_eq!(status["usable"], false);
    assert_eq!(status["provider_available"], true);
    assert_eq!(status["provider_id"], "local_hashing");
    assert!(status["last_error"]
        .as_str()
        .expect("recorded error")
        .contains("embedding_provider_error"));

    // Switching back to the local embedder makes the channel usable again; the
    // retried job writes the missing vector incrementally.
    let reverted = core
        .update_rag_settings(&json!({"embedding": {"provider": "local_hashing"}}))
        .expect("revert to local hashing");
    assert_eq!(reverted["embedding"]["provider"], "local_hashing");
    assert_eq!(reverted["embedding"]["dimensions"], 384);
    let job_id = inflow_domain::ids::JobId::parse(&embed_job_id, "job_id").expect("job id");
    queue(&dir)
        .retry(job_id, false, Utc::now())
        .expect("retry the failed embedding");
    let jobs = core.process_jobs(10).expect("recovered pass");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status(), JobStatus::Succeeded);
    let recovered = core
        .search_hybrid("embedfail", 10, SearchMode::Hybrid, &none_filters())
        .expect("hybrid search after recovery");
    assert_eq!(recovered["degraded"], false);
    assert_eq!(recovered["vector"]["pending_chunks"], 0);
    assert_eq!(recovered["count"], 1);
    assert_eq!(core.search("embsafe", 10).expect("first item").len(), 1);
}

#[test]
fn secret_content_is_never_retrievable_through_the_rag_facade() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let captured = core
        .capture_text(input("机密标记内容 hiddenneon 正文"))
        .expect("capture");
    let jobs = core.process_jobs(10).expect("embed");
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.status() == JobStatus::Succeeded));
    assert!(jobs
        .iter()
        .any(|job| job.job_type() == JobType::EmbedDocument));
    assert_eq!(
        core.search_hybrid("hiddenneon", 10, SearchMode::Hybrid, &none_filters())
            .expect("visible search")["count"],
        1
    );

    // The capture API refuses secret input, so flip the persisted classification
    // directly (the same fixture technique the storage tests use).
    let db = storage_db(&dir);
    let item_id = inflow_domain::ids::ItemId::parse(&captured.item.id, "item_id").expect("item id");
    db.write(|transaction| {
        transaction
            .execute(
                "UPDATE items SET security_level = 'secret' WHERE id = ?1",
                [item_id.to_string()],
            )
            .map(|_| ())
            .map_err(|error| inflow_domain::IwError::storage(format!("mark secret: {error}")))
    })
    .expect("mark the item secret");

    let hybrid = core
        .search_hybrid("hiddenneon", 10, SearchMode::Hybrid, &none_filters())
        .expect("secret search");
    assert_eq!(hybrid["count"], 0);
    assert!(hybrid["hits"].as_array().expect("hits").is_empty());
    let vector_only = core
        .search_hybrid("hiddenneon", 10, SearchMode::Vector, &none_filters())
        .expect("secret vector search");
    assert_eq!(vector_only["count"], 0);
    let answer = core
        .ask("hiddenneon", 8, AnswerMode::Auto, &none_filters())
        .expect("secret answer");
    assert_eq!(answer["status"], "no_answer");
    let status = core.vector_index_status().expect("vector status");
    assert_eq!(
        status["expected_chunk_count"], 0,
        "secret chunks are excluded from the index coverage"
    );
}

#[test]
fn repeated_worker_passes_never_duplicate_jobs_chunks_or_vectors() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    core.capture_text(input("第一条幂等笔记 idemone"))
        .expect("capture the first");
    core.capture_text(input("第二条幂等笔记 idemtwo"))
        .expect("capture the second");
    let first_pass = core.process_jobs(10).expect("first pass");
    assert_eq!(first_pass.len(), 4);
    for expected in [JobType::EmbedDocument, JobType::ProcessPipeline] {
        assert_eq!(
            first_pass
                .iter()
                .filter(|job| job.job_type() == expected)
                .count(),
            2,
            "{expected}"
        );
    }
    assert!(first_pass
        .iter()
        .all(|job| job.status() == JobStatus::Succeeded));
    assert!(core.process_jobs(10).expect("idle pass").is_empty());

    let db = storage_db(&dir);
    assert_eq!(count_sql(&db, "SELECT COUNT(*) FROM jobs"), 4);
    let embedding_rows = count_sql(&db, "SELECT COUNT(*) FROM chunk_embeddings");
    assert!(embedding_rows >= 2);
    let chunk_rows = count_sql(&db, "SELECT COUNT(*) FROM chunks");
    let second_pass = core.process_jobs(10).expect("second idle pass");
    assert!(second_pass.is_empty());
    assert_eq!(count_sql(&db, "SELECT COUNT(*) FROM jobs"), 4);
    assert_eq!(
        count_sql(&db, "SELECT COUNT(*) FROM chunk_embeddings"),
        embedding_rows
    );
    assert_eq!(count_sql(&db, "SELECT COUNT(*) FROM chunks"), chunk_rows);

    // A later capture only adds its own job and vector.
    core.capture_text(input("第三条幂等笔记 idemthree"))
        .expect("capture the third");
    let third_pass = core.process_jobs(10).expect("third pass");
    assert_eq!(third_pass.len(), 2);
    assert_eq!(count_sql(&db, "SELECT COUNT(*) FROM jobs"), 6);
    assert_eq!(
        count_sql(&db, "SELECT COUNT(*) FROM chunk_embeddings"),
        embedding_rows + 1
    );
    for query in ["idemone", "idemtwo", "idemthree"] {
        assert_eq!(core.search(query, 10).expect("search").len(), 1, "{query}");
    }
}

#[test]
fn vector_index_administration_rebuilds_and_persists_dimension_changes() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    core.capture_text(input("向量索引管理 verify-vector"))
        .expect("capture");
    let jobs = core.process_jobs(10).expect("embed");
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|job| job.status() == JobStatus::Succeeded));

    let before = core.vector_index_status().expect("vector status");
    assert_eq!(before["usable"], true);
    assert_eq!(before["provider_id"], "local_hashing");
    assert_eq!(before["dimensions"], 384);
    assert_eq!(before["chunk_count"], 1);
    assert_eq!(before["expected_chunk_count"], 1);
    assert_eq!(before["pending_chunks"], 0);
    assert_eq!(before["last_error"], Value::Null);
    let generation_before = before["generation"].as_i64().expect("generation");
    assert!(generation_before >= 1);

    let rebuilt = core.rebuild_vector_index().expect("rebuild the index");
    assert_eq!(rebuilt["usable"], true);
    assert!(rebuilt["generation"].as_i64().expect("generation") > generation_before);
    assert_eq!(rebuilt["pending_chunks"], 0);
    let progress = core.vector_rebuild_progress();
    assert!(!progress.active);
    assert!(progress.total_chunks > 0);
    assert_eq!(progress.completed_chunks, progress.total_chunks);

    let changed = core
        .update_rag_settings(&json!({"embedding": {"dimensions": 512}}))
        .expect("change the embedding dimensions");
    assert_eq!(changed["settings"]["embedding"]["dimensions"], 512);
    assert_eq!(changed["embedding"]["dimensions"], 512);
    assert_eq!(changed["vector_index"]["dimensions"], 512);
    assert_eq!(changed["vector_index"]["usable"], true);
    assert_eq!(
        changed["settings"]["embedding"]["provider"],
        "local_hashing"
    );
    let vector_hits = core
        .search_hybrid("verify-vector", 10, SearchMode::Vector, &none_filters())
        .expect("vector search after the dimension change");
    assert_eq!(vector_hits["count"], 1);
    assert_eq!(vector_hits["degraded"], false);

    let status = core.rag_status().expect("rag status");
    assert!(status["settings"].is_object());
    assert_eq!(status["embedding"]["provider"], "local_hashing");
    assert_eq!(status["embedding"]["dimensions"], 512);
    assert_eq!(status["chat"]["provider"], "none");
    assert_eq!(status["chat"]["available"], false);
    assert_eq!(status["index"]["chunk_count"], 1);
    assert!(
        status["index"]["active_generation"]
            .as_i64()
            .expect("active generation")
            >= 1
    );
    assert_eq!(status["vector_index"]["chunk_count"], 1);
    assert_eq!(status["vector_index"]["usable"], true);

    // Invalid updates never replace the persisted settings.
    let persisted = core.rag_settings().expect("read settings");
    for (patch, field) in [
        (json!({"providers": []}), "settings"),
        (
            json!({"embedding": {"dimensions": 8}}),
            "embedding.dimensions",
        ),
        (json!({"unknown_key": 1}), "settings"),
    ] {
        let error = core
            .update_rag_settings(&patch)
            .expect_err("invalid settings patch");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{patch}");
        assert_eq!(error.details()["field"], field, "{patch}");
    }
    assert_eq!(core.rag_settings().expect("read settings"), persisted);

    // The 512-dimensional generation is durable across a restart.
    drop(core);
    let reopened = open_core(&dir);
    let status = reopened.vector_index_status().expect("vector status");
    assert_eq!(status["dimensions"], 512);
    assert_eq!(status["usable"], true);
    assert_eq!(
        reopened
            .search_hybrid("verify-vector", 10, SearchMode::Hybrid, &none_filters())
            .expect("hybrid search after restart")["count"],
        1
    );
}

#[test]
fn update_rag_settings_persists_the_post_fusion_rerank_knobs() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    // Default: every rerank step is off, so retrieval keeps the plain RRF order.
    let defaults = core.rag_settings().expect("default settings");
    assert_eq!(defaults["recency_half_life_days"], json!(0.0));
    assert_eq!(defaults["label_boost"], json!(0.0));
    assert_eq!(defaults["vector_min_similarity"], json!(0.0));

    let status = core
        .update_rag_settings(&json!({"recency_half_life_days": 30}))
        .expect("enable the recency decay");
    assert_eq!(status["settings"]["recency_half_life_days"], json!(30.0));
    assert_eq!(status["settings"]["label_boost"], json!(0.0));

    // The setting is durable and reads back through the settings payload.
    let stored = core.rag_settings().expect("read settings");
    assert_eq!(stored["recency_half_life_days"], json!(30.0));
    assert_eq!(stored["label_boost"], json!(0.0));
    assert_eq!(stored["vector_min_similarity"], json!(0.0));

    // Out-of-range values are rejected and never replace the stored document.
    for (patch, field) in [
        (
            json!({"recency_half_life_days": 0.5}),
            "recency_half_life_days",
        ),
        (json!({"label_boost": 2.5}), "label_boost"),
        (
            json!({"vector_min_similarity": 1.5}),
            "vector_min_similarity",
        ),
    ] {
        let error = core
            .update_rag_settings(&patch)
            .expect_err("invalid rerank setting");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{patch}");
        assert_eq!(error.details()["field"], field, "{patch}");
    }
    assert_eq!(core.rag_settings().expect("settings unchanged"), stored);

    drop(core);
    let reopened = open_core(&dir);
    assert_eq!(
        reopened.rag_settings().expect("settings after restart")["recency_half_life_days"],
        json!(30.0)
    );
}

#[test]
fn update_rag_settings_persists_the_memory_demand_knobs() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    // Defaults: the boost is off and the demand read budget is five.
    let defaults = core.rag_settings().expect("default settings");
    assert_eq!(defaults["memory_demand_boost"], json!(0.0));
    assert_eq!(defaults["memory_demand_limit"], json!(5));

    let status = core
        .update_rag_settings(&json!({
            "memory_demand_boost": 0.5,
            "memory_demand_limit": 8
        }))
        .expect("enable the demand boost");
    assert_eq!(status["settings"]["memory_demand_boost"], json!(0.5));
    assert_eq!(status["settings"]["memory_demand_limit"], json!(8));

    // The settings are durable and read back through the same payload.
    let stored = core.rag_settings().expect("read settings");
    assert_eq!(stored["memory_demand_boost"], json!(0.5));
    assert_eq!(stored["memory_demand_limit"], json!(8));

    // Out-of-range values are rejected and never replace the stored document.
    for (patch, field) in [
        (json!({"memory_demand_boost": 1.5}), "memory_demand_boost"),
        (json!({"memory_demand_boost": -0.1}), "memory_demand_boost"),
        (json!({"memory_demand_limit": 0}), "memory_demand_limit"),
        (json!({"memory_demand_limit": 21}), "memory_demand_limit"),
        (json!({"memory_demand_limit": "8"}), "memory_demand_limit"),
    ] {
        let error = core
            .update_rag_settings(&patch)
            .expect_err("invalid memory demand setting");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{patch}");
        assert_eq!(error.details()["field"], field, "{patch}");
    }
    assert_eq!(core.rag_settings().expect("settings unchanged"), stored);

    drop(core);
    let reopened = open_core(&dir);
    let stored = reopened.rag_settings().expect("settings after restart");
    assert_eq!(stored["memory_demand_boost"], json!(0.5));
    assert_eq!(stored["memory_demand_limit"], json!(8));
}

// ---------------------------------------------------------------------------
// Model settings, provider list atomicity and credentials
// ---------------------------------------------------------------------------

#[test]
fn model_settings_defaults_to_offline_without_provider_or_secret_fields() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let settings = model_settings(&core);
    assert_eq!(settings["active_provider"], "");
    assert_eq!(settings["available"], false);
    assert!(settings["providers"]
        .as_array()
        .expect("providers array")
        .is_empty());

    let rag = core.rag_settings().expect("rag settings");
    assert_eq!(rag["providers"], json!([]));
    assert_eq!(rag["active_provider"], "");
    assert_eq!(rag["embedding"]["provider"], "local_hashing");
    assert_eq!(rag["embedding"]["model"], "hashing-v2");

    let status = core.rag_status().expect("rag status");
    assert_eq!(status["chat"]["provider"], "none");
    assert_eq!(status["chat"]["model"], Value::Null);
    assert_eq!(status["chat"]["available"], false);
    assert_eq!(status["chat"]["tools"], false);
    assert_eq!(status["embedding"]["available"], true);

    // Offline mode has no model to discover or probe; both fail honestly.
    let error = core.list_models(None).expect_err("offline discovery");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(error.details()["field"], "provider");
    let error = core
        .test_model(Some(&json!({"provider": "none"})))
        .expect_err("offline probe");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(error.details()["field"], "provider");
    let error = core
        .test_model(None)
        .expect_err("offline probe without options");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    let error = core
        .ask("离线问题", 8, AnswerMode::Llm, &none_filters())
        .expect_err("offline explicit LLM answer");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(error.details()["provider"], "none");
}

#[test]
fn save_model_providers_validates_atomically_and_serves_the_nested_dto() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let env_name = "IW_CORE_TEST_PROVIDER_KEY";
    let providers = json!([
        {
            "id": "ollama_main",
            "label": "本地 Ollama",
            "kind": "ollama",
            "model": "bge-m3"
        },
        {
            "id": "remote_main",
            "label": "远程模型",
            "kind": "openai_compatible",
            "model": "test-model",
            "base_url": "http://127.0.0.1:18999/v1",
            "api_key_env": env_name
        }
    ]);
    let saved = core
        .save_model_providers(&providers_patch(&providers, "ollama_main"))
        .expect("save the providers");
    assert_eq!(saved["active_provider"], "ollama_main");
    assert_eq!(saved["available"], true, "Ollama is a local provider");
    let local = provider_entry(&saved, "ollama_main");
    let mut keys: Vec<&str> = local
        .as_object()
        .expect("provider object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "api_key_configured",
            "api_key_env",
            "api_key_source",
            "available",
            "base_url",
            "enabled_models",
            "id",
            "kind",
            "label",
            "model",
            "reasoning_effort",
            "vision_enabled",
        ],
        "the model DTO exposes exactly the non-secret contract fields"
    );
    assert_eq!(local["api_key_configured"], false);
    assert_eq!(local["api_key_source"], "none");
    assert_eq!(local["base_url"], "http://127.0.0.1:11434");
    assert_eq!(local["model"], "bge-m3");
    assert_eq!(
        local["reasoning_effort"], "auto",
        "an old payload without the field reads as auto"
    );
    assert_eq!(
        local["vision_enabled"], true,
        "an old payload without vision_enabled reads as true"
    );

    // The non-secret sampling knobs stay in the settings payload, not the DTO.
    let rag = core.rag_settings().expect("rag settings");
    assert!(rag["providers"][0]["temperature"].is_number());
    assert_eq!(rag["llm"]["provider"], "ollama");
    assert_eq!(rag["llm"]["model"], "bge-m3");

    // Sampling knobs absent from the UI payload are inherited by provider id.
    let tuned = json!([
        {
            "id": "ollama_main",
            "label": "本地 Ollama",
            "kind": "ollama",
            "model": "bge-m3",
            "temperature": 0.7,
            "max_tokens": 512,
            "timeout_seconds": 12.5,
            "reasoning_effort": "high"
        }
    ]);
    core.save_model_providers(&providers_patch(&tuned, "ollama_main"))
        .expect("save tuned providers");
    let inherited = core
        .save_model_providers(&providers_patch(
            &json!([{"id": "ollama_main", "kind": "ollama", "model": "bge-m3"}]),
            "ollama_main",
        ))
        .expect("save without the hidden knobs");
    assert_eq!(
        inherited["providers"].as_array().expect("providers").len(),
        1
    );
    let rag = core.rag_settings().expect("rag settings");
    assert_eq!(rag["providers"][0]["temperature"], 0.7);
    assert_eq!(rag["providers"][0]["max_tokens"], 512);
    assert_eq!(rag["providers"][0]["timeout_seconds"], 12.5);
    assert_eq!(
        rag["providers"][0]["reasoning_effort"], "high",
        "an older client save must not reset the reasoning level"
    );
    assert_eq!(rag["llm"]["reasoning_effort"], "high");
    // Restore the two-provider list the remaining assertions expect.
    core.save_model_providers(&providers_patch(&providers, "ollama_main"))
        .expect("restore the providers");

    // Switching the active provider only through the full-list save.
    let saved = core
        .save_model_providers(&providers_patch(&providers, "remote_main"))
        .expect("switch the active provider");
    assert_eq!(saved["active_provider"], "remote_main");
    assert_eq!(saved["available"], false, "no credential yet");
    assert_eq!(
        provider_entry(&saved, "remote_main")["api_key_source"],
        "none"
    );

    // The environment variable is the documented fallback and is only reported
    // as a source, never as a value.
    let env_secret = "env-provider-key-123";
    {
        let _guard = EnvVarGuard::set(env_name, env_secret);
        let with_env = model_settings(&core);
        assert_eq!(with_env["available"], true);
        let remote = provider_entry(&with_env, "remote_main");
        assert_eq!(remote["api_key_configured"], true);
        assert_eq!(remote["api_key_source"], "environment");
        assert_no_secret(&with_env, env_secret);
        assert_no_secret(&core.rag_status().expect("rag status"), env_secret);
    }
    let without_env = model_settings(&core);
    assert_eq!(without_env["available"], false);
    assert_eq!(
        provider_entry(&without_env, "remote_main")["api_key_source"],
        "none"
    );

    // Invalid lists are rejected before the write and leave no partial state.
    let persisted = core.rag_settings().expect("read settings");
    let invalid = [
        json!({
            "providers": [
                {"id": "dup", "kind": "ollama", "model": "m1"},
                {"id": "dup", "kind": "ollama", "model": "m2"}
            ],
            "active_provider": "dup"
        }),
        json!({
            "providers": [{"id": "only", "kind": "ollama", "model": "m1"}],
            "active_provider": "missing"
        }),
        json!({
            "providers": [{"id": "only", "kind": "unsupported_kind", "model": "m1"}],
            "active_provider": "only"
        }),
        json!({
            "providers": [{"id": "only", "kind": "ollama", "model": "m1", "api_key": "secret"}],
            "active_provider": "only"
        }),
        json!({
            "providers": [{"id": "only", "kind": "ollama", "model": "m1", "unknown": 1}],
            "active_provider": "only"
        }),
    ];
    for patch in invalid {
        let error = core
            .save_model_providers(&patch)
            .expect_err("invalid provider list");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{patch}");
        assert!(
            !serde_json::to_string(&error)
                .expect("serialise error")
                .contains("secret"),
            "{error}"
        );
    }
    let error = core
        .save_model_providers(&json!({"active_provider": ""}))
        .expect_err("providers is required");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "providers");
    let error = core
        .save_model_providers(&json!({"providers": "x", "active_provider": ""}))
        .expect_err("providers must be a list");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "providers");
    let error = core
        .save_model_providers(&json!({"providers": [], "extra": 1}))
        .expect_err("unknown patch key");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "settings");
    assert_eq!(core.rag_settings().expect("read settings"), persisted);

    // An empty list is valid and means offline mode.
    let empty = core
        .save_model_providers(&json!({"providers": [], "active_provider": ""}))
        .expect("clear every provider");
    assert_eq!(empty["active_provider"], "");
    assert_eq!(empty["available"], false);
    assert!(empty["providers"].as_array().expect("providers").is_empty());
}

#[cfg(windows)]
#[test]
fn provider_keys_are_write_only_and_removed_with_their_provider() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let secrets_path = dir.join("secrets.json");

    // Seed a legacy single-provider slot by re-labelling a DPAPI entry written
    // through the real secret file. The legacy name is intentionally never
    // writable through the multi-provider API.
    let seed = SecretFile::new(&secrets_path);
    seed.write_provider_api_key("seed", "legacy-marker-key")
        .expect("seed a protected entry");
    let raw = std::fs::read_to_string(&secrets_path).expect("read the seed file");
    let seed_name = provider_secret_name("seed").expect("seed slot name");
    let relabelled = raw.replace(&format!("\"{seed_name}\""), "\"llm_api_key\"");
    assert_ne!(relabelled, raw, "the legacy slot must have been relabelled");
    std::fs::write(&secrets_path, relabelled.as_bytes()).expect("write the legacy slot");

    let providers = json!([
        {"id": "alpha", "label": "Alpha", "kind": "ollama", "model": "m1"},
        {
            "id": "beta",
            "label": "Beta",
            "kind": "openai_compatible",
            "model": "m2",
            "base_url": "http://127.0.0.1:18998/v1",
            "api_key_env": "IW_CORE_TEST_KEY_ENV"
        }
    ]);
    core.save_model_providers(&providers_patch(&providers, "beta"))
        .expect("save the providers");

    let secret = "sk-test-secret-marker-123456";
    let settings = core
        .update_model_provider_key(&json!({"provider_id": "beta", "api_key": secret}))
        .expect("save the independent key");
    let beta = provider_entry(&settings, "beta");
    assert_eq!(beta["api_key_configured"], true);
    assert_eq!(beta["api_key_source"], "store");
    assert_eq!(settings["available"], true);
    assert_no_secret(&settings, secret);
    assert_no_secret(&core.model_settings().expect("model settings"), secret);
    assert_no_secret(&core.rag_status().expect("rag status"), secret);
    assert_no_secret(&core.rag_settings().expect("rag settings"), secret);

    // The disk only holds a protected entry.
    let disk = std::fs::read_to_string(&secrets_path).expect("read the secret file");
    assert!(!disk.contains(secret), "plaintext key on disk: {disk}");
    assert!(disk.contains(&format!("llm_api_key:{}", "beta")));
    assert!(disk.contains("\"kind\":\"dpapi_current_user\""));

    // An empty key changes nothing (not even the file bytes).
    let before = std::fs::read(&secrets_path).expect("read the secret file");
    let unchanged = core
        .update_model_provider_key(&json!({"provider_id": "beta", "api_key": ""}))
        .expect("empty key is a no-op");
    assert_eq!(
        provider_entry(&unchanged, "beta")["api_key_source"],
        "store"
    );
    assert_eq!(std::fs::read(&secrets_path).expect("read again"), before);

    // Clear and replace are mutually exclusive.
    let error = core
        .update_model_provider_key(&json!({
            "provider_id": "beta",
            "api_key": "another-key",
            "clear_api_key": true
        }))
        .expect_err("mutually exclusive key modes");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "api_key");
    assert_no_secret(&serde_json::to_value(&error).expect("error value"), secret);
    let error = core
        .update_model_provider_key(&json!({"provider_id": "unknown", "api_key": "x"}))
        .expect_err("unknown provider");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "provider_id");
    let error = core
        .update_model_provider_key(&json!({"provider_id": "beta", "extra": true}))
        .expect_err("unknown patch key");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "settings");
    let error = core
        .update_model_provider_key(&json!({
            "provider_id": "beta",
            "api_key": "SECRET-MARKER\nbroken"
        }))
        .expect_err("control characters are rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "api_key");
    assert!(
        !error.message().contains("SECRET-MARKER"),
        "the key value must not be echoed: {error}"
    );

    // A non-active provider key can be saved without touching the active one.
    let settings = core
        .update_model_provider_key(&json!({"provider_id": "alpha", "api_key": "alpha-key-value"}))
        .expect("save the non-active key");
    assert_eq!(
        provider_entry(&settings, "alpha")["api_key_source"],
        "store"
    );
    assert_eq!(provider_entry(&settings, "beta")["api_key_source"], "store");

    // Removing alpha clears only alpha's slot; beta and the legacy slot stay.
    let beta_only = Value::Array(vec![providers[1].clone()]);
    let removed = core
        .save_model_providers(&providers_patch(&beta_only, "beta"))
        .expect("remove alpha");
    assert_eq!(removed["providers"].as_array().expect("providers").len(), 1);
    let file = SecretFile::new(&secrets_path);
    assert!(
        !file.api_key_configured("alpha").expect("alpha slot"),
        "removed providers lose their independent key"
    );
    assert!(file.api_key_configured("beta").expect("beta slot"));
    let disk = std::fs::read_to_string(&secrets_path).expect("read the secret file");
    assert!(!disk.contains(&format!("llm_api_key:{}", "alpha")));
    assert!(!disk.contains("alpha-key-value"));
    assert!(
        disk.contains("\"llm_api_key\":"),
        "the legacy slot must never be removed: {disk}"
    );

    // Clearing the active key removes only its slot and reports `none`.
    let cleared = core
        .update_model_provider_key(&json!({"provider_id": "beta", "clear_api_key": true}))
        .expect("clear the active key");
    assert_eq!(provider_entry(&cleared, "beta")["api_key_source"], "none");
    assert_eq!(cleared["available"], false);
    assert!(!file.api_key_configured("beta").expect("beta slot"));
}

#[cfg(windows)]
#[test]
fn startup_migrates_the_legacy_single_provider_credential_once() {
    use inflow_rag::settings::{
        LlmSettings, ProviderKind, ReasoningEffort, OPENCODE_GO_API_KEY_ENV, OPENCODE_GO_BASE_URL,
        OPENCODE_GO_MODEL, RAG_SETTINGS_KEY,
    };

    let dir = TempDataDir::new();
    // A version-1 settings row (single `llm` object, no providers) and a legacy
    // credential slot, written before the core opens.
    let db = Db::open(dir.join("infoworld.db")).expect("open the fixture database");
    let llm = LlmSettings {
        provider: Some(ProviderKind::OpencodeGo),
        model: OPENCODE_GO_MODEL.to_owned(),
        enabled_models: vec![OPENCODE_GO_MODEL.to_owned()],
        base_url: OPENCODE_GO_BASE_URL.to_owned(),
        api_key_env: OPENCODE_GO_API_KEY_ENV.to_owned(),
        temperature: 0.0,
        max_tokens: 1024,
        timeout_seconds: 60.0,
        reasoning_effort: ReasoningEffort::Auto,
        vision_enabled: true,
    };
    let payload = json!({"version": 1, "llm": llm.to_dict()}).to_string();
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)",
                (RAG_SETTINGS_KEY, payload.as_str()),
            )
            .map(|_| ())
            .map_err(|error| inflow_domain::IwError::storage(format!("seed settings: {error}")))
    })
    .expect("seed the version-1 settings");
    drop(db);

    let secrets_path = dir.join("secrets.json");
    let seed = SecretFile::new(&secrets_path);
    seed.write_provider_api_key("seed", "legacy-open-code-key")
        .expect("seed a protected entry");
    let raw = std::fs::read_to_string(&secrets_path).expect("read the seed file");
    let seed_name = provider_secret_name("seed").expect("seed slot name");
    std::fs::write(
        &secrets_path,
        raw.replace(&format!("\"{seed_name}\""), "\"llm_api_key\"")
            .as_bytes(),
    )
    .expect("write the legacy slot");

    let core = open_core(&dir);
    let settings = model_settings(&core);
    assert_eq!(settings["active_provider"], "opencode_go");
    let provider = provider_entry(&settings, "opencode_go");
    assert_eq!(provider["api_key_source"], "store");
    assert_eq!(provider["api_key_configured"], true);
    assert_eq!(settings["available"], true);
    assert_no_secret(&settings, "legacy-open-code-key");

    // The copy is idempotent and the legacy entry itself is never removed.
    drop(core);
    let reopened = open_core(&dir);
    assert_eq!(
        provider_entry(&model_settings(&reopened), "opencode_go")["api_key_source"],
        "store"
    );
    let file = SecretFile::new(&secrets_path);
    assert!(file
        .api_key_configured("opencode_go")
        .expect("migrated slot"));
    let disk = std::fs::read_to_string(&secrets_path).expect("read the secret file");
    assert!(disk.contains("\"llm_api_key\":"));
    assert!(!disk.contains("legacy-open-code-key"));
}

#[cfg(windows)]
#[test]
fn draft_discovery_reuses_the_stored_provider_key() {
    let server = MockServer::new(vec![MockResponse::json(
        200,
        r#"{"data":[{"id":"stored-model"}]}"#,
    )]);
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let providers = json!([{
        "id": "stored_remote",
        "label": "Stored",
        "kind": "openai_compatible",
        "model": "stored-model",
        "base_url": server.url("/v1"),
        "api_key_env": ""
    }]);
    core.save_model_providers(&providers_patch(&providers, "stored_remote"))
        .expect("save the provider");
    let stored_secret = "sk-stored-provider-key";
    core.update_model_provider_key(&json!({
        "provider_id": "stored_remote",
        "api_key": stored_secret
    }))
    .expect("store the key");

    let result = core
        .list_models(Some(&json!({"provider_id": "stored_remote"})))
        .expect("draft discovery with the stored key");
    assert_eq!(result["provider"], "openai_compatible");
    assert_eq!(result["models"], json!(["stored-model"]));
    assert_no_secret(&result, stored_secret);
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method(), "GET");
    assert_eq!(requests[0].path(), "/v1/models");
    assert_eq!(
        requests[0].header("authorization"),
        Some(format!("Bearer {stored_secret}").as_str())
    );
}

// ---------------------------------------------------------------------------
// Draft model discovery / connection probes
// ---------------------------------------------------------------------------

#[test]
fn draft_discovery_and_probe_use_loopback_and_persist_nothing() {
    let server = MockServer::new(vec![
        MockResponse::json(
            200,
            r#"{"data":[{"id":"model-b"},{"id":"model-a"},{"id":"model-b"}]}"#,
        ),
        MockResponse::json(200, r#"{"data":[{"id":"env-model"}]}"#),
        MockResponse::json(200, r#"{"models":[{"name":"llama3"}]}"#),
        MockResponse::json(200, r#"{"choices":[{"message":{"content":"pong"}}]}"#),
    ]);
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let env_name = "IW_CORE_TEST_DRAFT_ENV";
    let base = server.url("/v1");
    let providers = json!([{
        "id": "saved_remote",
        "label": "Saved",
        "kind": "openai_compatible",
        "model": "model-a",
        "base_url": base,
        "api_key_env": env_name
    }]);
    core.save_model_providers(&providers_patch(&providers, "saved_remote"))
        .expect("save the provider");
    let settings_before = core.rag_settings().expect("settings before");
    assert!(
        !dir.join("secrets.json").exists(),
        "draft operations must not create the credential file"
    );

    // 1. A wholly draft configuration with a write-only request key.
    let draft_key = "sk-draft-request-key";
    let discovered = core
        .list_models(Some(&json!({
            "provider": "openai_compatible",
            "base_url": base,
            "api_key_env": "",
            "api_key": draft_key
        })))
        .expect("draft discovery");
    assert_eq!(discovered["provider"], "openai_compatible");
    assert_eq!(discovered["models"], json!(["model-a", "model-b"]));
    assert_no_secret(&discovered, draft_key);
    let requests = server.requests();
    let first = &requests[0];
    assert_eq!(first.method(), "GET");
    assert_eq!(first.path(), "/v1/models");
    assert_eq!(
        first.header("authorization"),
        Some(format!("Bearer {draft_key}").as_str())
    );

    // 2. Falling back to the saved provider's environment variable.
    let env_secret = "env-fallback-key";
    {
        let _guard = EnvVarGuard::set(env_name, env_secret);
        let discovered = core
            .list_models(Some(&json!({"provider_id": "saved_remote"})))
            .expect("saved-provider discovery");
        assert_eq!(discovered["models"], json!(["env-model"]));
        assert_no_secret(&discovered, env_secret);
    }
    let requests = server.requests();
    assert_eq!(
        requests[1].header("authorization"),
        Some(format!("Bearer {env_secret}").as_str())
    );

    // 3. An unsaved provider_id is ignored; Ollama uses `/api/tags`.
    let discovered = core
        .list_models(Some(&json!({
            "provider_id": "not_saved_yet",
            "provider": "ollama",
            "base_url": server.url(""),
            "api_key_env": ""
        })))
        .expect("ollama draft discovery");
    assert_eq!(discovered["provider"], "ollama");
    assert_eq!(discovered["models"], json!(["llama3"]));
    let requests = server.requests();
    assert_eq!(requests[2].method(), "GET");
    assert_eq!(requests[2].path(), "/api/tags");

    // 4. The connection probe sends the draft model and returns the reply.
    let probe_key = "sk-probe-request-key";
    let probe = core
        .test_model(Some(&json!({
            "provider": "openai_compatible",
            "model": "model-a",
            "base_url": base,
            "api_key_env": "",
            "api_key": probe_key
        })))
        .expect("probe the draft provider");
    assert_eq!(probe["provider"], "openai_compatible");
    assert_eq!(probe["model"], "model-a");
    assert_eq!(probe["reply"], "pong");
    assert_no_secret(&probe, probe_key);
    let requests = server.requests();
    let last = &requests[3];
    assert_eq!(last.method(), "POST");
    assert_eq!(last.path(), "/v1/chat/completions");
    assert_eq!(last.body_json()["model"], "model-a");
    assert_eq!(
        last.header("authorization"),
        Some(format!("Bearer {probe_key}").as_str())
    );

    // Nothing was persisted by any of the draft operations.
    assert_eq!(
        core.rag_settings().expect("settings after"),
        settings_before
    );
    let after = model_settings(&core);
    assert_eq!(after["active_provider"], "saved_remote");
    assert_eq!(
        provider_entry(&after, "saved_remote")["api_key_source"],
        "none"
    );
    assert!(
        !dir.join("secrets.json").exists(),
        "draft operations must never write the credential file"
    );

    // Argument validation.
    for (options, field) in [
        (json!({"model": "x"}), "settings"),
        (json!({"provider": 7}), "provider"),
        (json!({"base_url": 7}), "base_url"),
        (json!({"api_key_env": 7}), "api_key_env"),
        (json!({"api_key": 7}), "api_key"),
        (json!({"provider_id": 7}), "provider_id"),
    ] {
        let error = core
            .list_models(Some(&options))
            .expect_err("invalid draft field");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{options}");
        assert_eq!(error.details()["field"], field, "{options}");
    }
    let error = core
        .test_model(Some(&json!({
            "provider": "ollama",
            "base_url": "",
            "model": ""
        })))
        .expect_err("missing model");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(error.details()["field"], "model");
    let error = core
        .list_models(Some(
            &json!({"provider": "openai_compatible", "base_url": ""}),
        ))
        .expect_err("missing endpoint");
    assert_eq!(error.code(), ErrorCode::LlmUnavailable);
    assert_eq!(error.details()["field"], "base_url");
    let error = core
        .list_models(Some(&json!({"provider": "unknown-kind", "base_url": base})))
        .expect_err("unknown provider kind");
    assert_eq!(error.code(), ErrorCode::InvalidRagSettings);
}

#[test]
fn reasoning_effort_is_saved_inherited_and_reaches_the_connection_test() {
    let server = MockServer::new(vec![
        MockResponse::json(200, r#"{"choices":[{"message":{"content":"pong"}}]}"#),
        MockResponse::json(200, r#"{"choices":[{"message":{"content":"pong"}}]}"#),
        MockResponse::json(200, r#"{"choices":[{"message":{"content":"pong"}}]}"#),
    ]);
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let base = server.url("/v1");
    let providers = json!([{
        "id": "saved_remote",
        "label": "Saved",
        "kind": "openai_compatible",
        "model": "model-a",
        "base_url": base.clone(),
        "api_key_env": "",
        "reasoning_effort": "high"
    }]);
    let saved = core
        .save_model_providers(&providers_patch(&providers, "saved_remote"))
        .expect("save a provider with a reasoning level");
    assert_eq!(
        provider_entry(&saved, "saved_remote")["reasoning_effort"],
        "high"
    );
    assert_eq!(
        core.rag_settings().expect("rag settings")["llm"]["reasoning_effort"],
        "high"
    );

    // 1. A draft without a level inherits the saved provider's level.
    core.test_model(Some(&json!({
        "provider_id": "saved_remote",
        "model": "model-a"
    })))
    .expect("probe with the inherited level");

    // 2. A draft level wins over the saved one.
    core.test_model(Some(&json!({
        "provider_id": "saved_remote",
        "model": "model-a",
        "reasoning_effort": "low"
    })))
    .expect("probe with the draft level");

    // 3. `auto` sends no reasoning field at all.
    core.save_model_providers(&providers_patch(
        &json!([{
            "id": "saved_remote",
            "kind": "openai_compatible",
            "model": "model-a",
            "base_url": base.clone(),
            "api_key_env": "",
            "reasoning_effort": "auto"
        }]),
        "saved_remote",
    ))
    .expect("save the auto level");
    core.test_model(Some(&json!({
        "provider_id": "saved_remote",
        "model": "model-a"
    })))
    .expect("probe in auto");

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].body_json()["reasoning_effort"], "high");
    assert_eq!(requests[1].body_json()["reasoning_effort"], "low");
    assert!(
        requests[2].body_json().get("reasoning_effort").is_none(),
        "auto must keep the request body silent"
    );

    // An invalid draft level is field-scoped and sends nothing; model discovery
    // takes no reasoning field at all.
    let error = core
        .test_model(Some(&json!({
            "provider_id": "saved_remote",
            "model": "model-a",
            "reasoning_effort": "extreme"
        })))
        .expect_err("an unknown draft level is rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "reasoning_effort");
    assert_eq!(
        error.details()["allowed"],
        json!(["auto", "low", "medium", "high", "max"])
    );
    let error = core
        .list_models(Some(&json!({
            "provider_id": "saved_remote",
            "reasoning_effort": "high"
        })))
        .expect_err("model discovery takes no reasoning level");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "settings");

    // An invalid saved level is rejected before the write and leaves the row
    // untouched.
    let before = core.rag_settings().expect("settings before");
    let error = core
        .save_model_providers(&providers_patch(
            &json!([{
                "id": "saved_remote",
                "kind": "openai_compatible",
                "model": "model-a",
                "base_url": base,
                "api_key_env": "",
                "reasoning_effort": "extreme"
            }]),
            "saved_remote",
        ))
        .expect_err("an unknown saved level is rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "provider.reasoning_effort");
    assert_eq!(core.rag_settings().expect("settings after"), before);
}

#[test]
fn provider_failures_are_scrubbed_and_never_echo_the_draft_key() {
    let key = "sk-leaked-in-body-marker";
    let body = format!(r#"{{"error":"bad credential {key}"}}"#);
    let server = MockServer::new(vec![MockResponse::json(401, body)]);
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let error = core
        .test_model(Some(&json!({
            "provider": "openai_compatible",
            "model": "model-a",
            "base_url": server.url("/v1"),
            "api_key_env": "",
            "api_key": key
        })))
        .expect_err("the provider rejects the probe");
    assert_eq!(error.code(), ErrorCode::LlmProviderError);
    let rendered = serde_json::to_string(&error).expect("serialise error");
    assert!(
        !rendered.contains(key),
        "the provider error echoed the credential: {rendered}"
    );
    assert!(
        !error
            .message()
            .contains(&dir.path().to_string_lossy().into_owned()),
        "the provider error echoed the data directory: {error}"
    );
}

#[test]
fn embedding_page_lists_the_catalog_and_refuses_uninstalled_builtin_models() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);

    let page = core.embedding_page().expect("embedding page");
    assert_eq!(page.models.models.len(), 3);
    assert!(page.models.models.iter().all(|model| !model.installed));
    assert_eq!(page.settings.provider, "local_hashing");
    assert_eq!(page.settings.device, "auto");
    assert_eq!(page.runtime.requested_device, "auto");
    assert_eq!(
        page.runtime.active_device, None,
        "the hashing provider has no device and never loads a session"
    );

    let error = core
        .save_embedding_settings(&EmbeddingSettingsInput {
            provider: "builtin_onnx".to_owned(),
            model: Some("bge-small-zh-v1.5".to_owned()),
            dimensions: Some(512),
            base_url: None,
            api_key_env: None,
            device: None,
        })
        .expect_err("an uninstalled built-in model must be refused");
    assert_eq!(error.code(), ErrorCode::ValidationError);

    // The remote provider is built (not called) before the write, so an
    // unreachable Ollama endpoint still saves; retrieval degrades later.
    let saved = core
        .save_embedding_settings(&EmbeddingSettingsInput {
            provider: "ollama".to_owned(),
            model: Some("bge-m3".to_owned()),
            dimensions: Some(1024),
            base_url: Some("http://127.0.0.1:11434".to_owned()),
            api_key_env: None,
            device: Some("cpu".to_owned()),
        })
        .expect("save an Ollama embedding config");
    assert_eq!(saved.settings.provider, "ollama");
    assert_eq!(saved.settings.model, "bge-m3");
    assert_eq!(saved.settings.dimensions, 1024);
    assert_eq!(saved.settings.device, "cpu");
    assert_eq!(saved.runtime.requested_device, "cpu");
    assert!(saved.models.active_model.is_none());
}

#[test]
fn semantic_entity_search_reads_pipeline_entity_vectors() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    let db = storage_db(&dir);
    let item_id = "33333333-3333-4333-8333-333333333333";
    let narrative_id = "44444444-4444-4444-8444-444444444444";
    db.write(|transaction| {
        transaction
            .execute_batch(&format!(
                "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                    current_revision, created_at, updated_at, category, tags_json)
                 VALUES ('{item_id}', '预算复盘', 'note', 'normal', 'cloud_allowed', 1, 1, 1,
                         '预算管理', '[\"成本控制\"]');
                 INSERT INTO narratives (id, title, purpose_key, purpose, summary, status, origin,
                                         algorithm_version, revision, created_at, updated_at)
                 VALUES ('{narrative_id}', '项目预算', 'project', '项目复盘',
                         '控制成本与预算', 'active', 'agent', 1, 1, 1, 1);
                 INSERT INTO narrative_items (narrative_id, item_id, added_at)
                 VALUES ('{narrative_id}', '{item_id}', 1);"
            ))
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        Ok(())
    })
    .expect("seed pipeline entities");

    let embedder = inflow_rag::build_embedding_provider(&inflow_rag::EmbeddingSettings::default())
        .expect("embedder");
    inflow_storage::entity_vectors::index_entities(
        &db,
        embedder.as_ref(),
        &[
            inflow_storage::entity_vectors::EntityEntry {
                kind: inflow_storage::entity_vectors::EntityKind::Category,
                key: "预算管理".to_owned(),
                text: "预算管理".to_owned(),
            },
            inflow_storage::entity_vectors::EntityEntry {
                kind: inflow_storage::entity_vectors::EntityKind::Tag,
                key: "成本控制".to_owned(),
                text: "成本控制".to_owned(),
            },
            inflow_storage::entity_vectors::EntityEntry {
                kind: inflow_storage::entity_vectors::EntityKind::Narrative,
                key: narrative_id.to_owned(),
                text: "项目预算\n控制成本与预算".to_owned(),
            },
            // Stale rows: a category no visible item uses any more and a
            // narrative that no longer exists. Neither may reach a caller.
            inflow_storage::entity_vectors::EntityEntry {
                kind: inflow_storage::entity_vectors::EntityKind::Category,
                key: "已停用分类".to_owned(),
                text: "已停用分类".to_owned(),
            },
            inflow_storage::entity_vectors::EntityEntry {
                kind: inflow_storage::entity_vectors::EntityKind::Narrative,
                key: "99999999-9999-4999-8999-999999999999".to_owned(),
                text: "已删除叙事".to_owned(),
            },
        ],
    )
    .expect("index entity vectors");

    let result = core
        .semantic_entity_search("预算", "category", 10)
        .expect("category search");
    assert_eq!(result["kind"], "category");
    assert_eq!(result["provider_id"], "local_hashing");
    assert_eq!(result["degraded"], false);
    assert_eq!(
        result["total"], 1,
        "only the category still in use is counted"
    );
    let hits = result["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1, "the stale category is left out: {hits:?}");
    assert_eq!(hits[0]["key"], "预算管理");
    assert_eq!(hits[0]["item_count"], 1);
    assert!(hits[0]["score"].as_f64().unwrap_or(0.0).is_finite());

    let narrative = core
        .semantic_entity_search("预算", "narrative", 10)
        .expect("narrative search");
    assert_eq!(
        narrative["total"], 1,
        "the deleted narrative is not counted"
    );
    let narrative_hits = narrative["hits"].as_array().expect("hits");
    assert_eq!(narrative_hits.len(), 1, "{narrative_hits:?}");
    assert_eq!(narrative["hits"][0]["key"], narrative_id);
    assert_eq!(narrative["hits"][0]["title"], "项目预算");
    assert_eq!(narrative["hits"][0]["item_count"], 1);

    let error = core
        .semantic_entity_search("预算", "unknown", 10)
        .expect_err("unknown kind");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    let error = core
        .semantic_entity_search("  ", "category", 10)
        .expect_err("blank query");
    assert_eq!(error.code(), ErrorCode::InvalidQuery);
}
