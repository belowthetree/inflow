//! Integration tests for the real `embed_document` job handler.
//!
//! Every test runs against a throw-away SQLite database created by
//! `inflow_testkit::TempDataDir`; embeddings are the deterministic local hashing
//! provider, so no network or model is involved. The tests cover the real
//! generation lifecycle (`ensure_current` + guarded incremental write), the
//! stale-revision/cancellation write barriers and the retry classification of
//! the handler's failures.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};

use inflow_domain::enums::{JobStatus, JobType, SecurityLevel};
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::models::{Document, Item};
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_jobs::worker::{HandlerRegistry, JobHandler, Worker};
use inflow_rag::contracts::EmbeddingProvider;
use inflow_rag::embed_handler::EmbedHandler;
use inflow_rag::embeddings::HashingEmbedding;
use inflow_storage::db::Db;
use inflow_storage::index::{self, ChunkDraft, Chunker};
use inflow_storage::repositories;
use inflow_storage::vectors::{self, Embedder};
use inflow_testkit::TempDataDir;

use inflow_domain::retrieval::SearchFilters;

const CHUNKER_VERSION: &str = "test-chunker-1";
const LEASE_SECONDS: u32 = 300;

fn now() -> DateTime<Utc> {
    Utc::now()
}

// ----------------------------------------------------------------------
// Fixture
// ----------------------------------------------------------------------

struct Store {
    db: Arc<Db>,
    _dir: TempDataDir,
}

impl Store {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db =
            Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open a temporary database"));
        Self { db, _dir: dir }
    }

    fn queue(&self) -> JobQueue {
        JobQueue::new(Arc::clone(&self.db))
    }
}

/// One chunk per document, so tests can reason about vector counts exactly.
struct SingleChunkChunker;

impl Chunker for SingleChunkChunker {
    fn version(&self) -> &str {
        CHUNKER_VERSION
    }

    fn chunk(&self, document: &Document) -> inflow_domain::Result<Vec<ChunkDraft>> {
        let text = document.canonical_text();
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let length = u32::try_from(text.chars().count()).unwrap_or(u32::MAX);
        Ok(vec![ChunkDraft::new(text, None, 0, length)?])
    }
}

fn content_hash(text: &str) -> String {
    format!("{:064x}", text.chars().count())
}

/// Insert one item and (optionally) its current-revision document.
fn seed_item(store: &Store, title: &str, text: Option<&str>) -> (ItemId, Option<Document>) {
    let item = Item::new(ItemId::new_v7(), title).expect("item");
    let item_id = item.id();
    let document = text.map(|text| {
        Document::from_parts(
            DocumentId::new_v7(),
            item_id,
            1,
            text,
            "text",
            "1",
            &content_hash(text),
            now(),
            None,
        )
        .expect("document")
    });
    store
        .db
        .write(|transaction| {
            repositories::insert_item(transaction, &item)?;
            if let Some(document) = &document {
                repositories::add_document(transaction, document, item.title())?;
            }
            Ok(())
        })
        .expect("seed the item");
    (item_id, document)
}

/// Rebuild the chunk index and the vector index over everything seeded so far.
fn build_indices(store: &Store, embedder: &dyn Embedder) {
    index::ensure_current(&store.db, &SingleChunkChunker).expect("build the chunk index");
    vectors::ensure_current(&store.db, embedder).expect("build the vector index");
}

fn active_chunk_generation(store: &Store) -> i64 {
    index::status(&store.db, CHUNKER_VERSION)
        .expect("chunk index status")
        .active_generation
}

/// Add a document to the active chunk generation (the parse-commit path).
fn add_document_to_index(store: &Store, document: &Document) {
    let generation = active_chunk_generation(store);
    index::index_document(&store.db, &SingleChunkChunker, document, generation)
        .expect("index the document");
}

fn vector_count(store: &Store) -> u64 {
    let status = vectors::status(&store.db).expect("vector status");
    store
        .db
        .read(|connection| vectors::count_embeddings(connection, status.generation))
        .expect("count the vectors")
}

fn local_handler(store: &Store) -> EmbedHandler {
    EmbedHandler::new(Arc::clone(&store.db), Arc::new(HashingEmbedding::default()))
}

fn handler_with(store: &Store, embedder: Arc<dyn EmbeddingProvider>) -> EmbedHandler {
    EmbedHandler::new(Arc::clone(&store.db), embedder)
}

fn worker_with(store: &Store, handler: EmbedHandler) -> Worker {
    let mut registry = HandlerRegistry::new();
    registry
        .register(handler)
        .expect("register the embed handler");
    Worker::new(store.queue(), registry)
}

fn enqueue_embed(store: &Store, item_id: ItemId) -> Job {
    store
        .queue()
        .enqueue(item_id, JobType::EmbedDocument, 0, 3, None, now())
        .expect("enqueue an embed job")
        .job
}

fn claim_embed(queue: &JobQueue) -> Job {
    queue
        .claim_next(now(), LEASE_SECONDS, Some(JobType::EmbedDocument))
        .expect("claim")
        .expect("one claimable embed job")
}

/// Run one already-claimed job through the real worker and return its final row.
fn run_worker(store: &Store, handler: EmbedHandler, job: &Job) -> Job {
    worker_with(store, handler)
        .process_job(job, now())
        .expect("the worker processes the job")
}

// ----------------------------------------------------------------------
// Happy paths
// ----------------------------------------------------------------------

#[test]
fn the_handler_embeds_the_current_document_and_its_vectors_are_searchable() {
    let store = Store::new();
    let (item_id, document) = seed_item(
        &store,
        "向量召回方案",
        Some("向量召回：使用嵌入向量进行语义召回。"),
    );
    assert!(document.is_some());
    build_indices(&store, &HashingEmbedding::default());
    enqueue_embed(&store, item_id);
    let claimed = claim_embed(&store.queue());
    assert_eq!(
        claimed.idempotency_key(),
        format!("embed_document:{item_id}:r1")
    );

    let finished = run_worker(&store, local_handler(&store), &claimed);
    assert_eq!(finished.status(), JobStatus::Succeeded);
    assert_eq!(finished.progress(), 100);
    assert_eq!(finished.error_code(), None);

    let status = vectors::status(&store.db).expect("vector status");
    assert_eq!(status.provider_id, "local_hashing");
    assert_eq!(status.model, "hashing-v2-384");
    assert_eq!(status.dimensions, 384);
    assert_eq!(status.chunk_count, 1);
    assert_eq!(vector_count(&store), 1);

    let hits = vectors::search_text(
        &store.db,
        &HashingEmbedding::default(),
        "向量召回 嵌入",
        10,
        &SearchFilters::none(),
    )
    .expect("search the active generation");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].item_id(), item_id);
    assert!(hits[0].similarity() > 0.0);
}

#[test]
fn the_handler_writes_incrementally_into_the_active_generation() {
    let store = Store::new();
    let (first, _) = seed_item(&store, "向量", Some("向量召回说明。"));
    build_indices(&store, &HashingEmbedding::default());
    let before = vectors::status(&store.db).expect("vector status");
    assert_eq!(before.chunk_count, 1);

    let (second, document) = seed_item(&store, "会议纪要", Some("会议纪要：评审要点与日程。"));
    let document = document.expect("document");
    add_document_to_index(&store, &document);
    enqueue_embed(&store, second);
    let claimed = claim_embed(&store.queue());
    local_handler(&store)
        .execute(&claimed, &store.queue())
        .expect("the handler embeds the new document");

    let after = vectors::status(&store.db).expect("vector status");
    assert_eq!(
        after.generation, before.generation,
        "the incremental write stays in the active generation"
    );
    assert_eq!(after.chunk_count, 2);
    assert_eq!(vector_count(&store), 2);

    let hits = vectors::search_text(
        &store.db,
        &HashingEmbedding::default(),
        "会议纪要",
        10,
        &SearchFilters::none(),
    )
    .expect("search");
    assert_eq!(
        hits.first()
            .map(inflow_domain::retrieval::VectorHit::item_id),
        Some(second),
        "the incrementally embedded item is the best match for its own text"
    );
    // The first item's vector is untouched by the second item's write.
    assert_eq!(
        vectors::search_text(
            &store.db,
            &HashingEmbedding::default(),
            "向量召回",
            10,
            &SearchFilters::none(),
        )
        .expect("search")
        .iter()
        .filter(|hit| hit.item_id() == first)
        .count(),
        1
    );
}

// ----------------------------------------------------------------------
// Idempotent no-op paths
// ----------------------------------------------------------------------

#[test]
fn items_without_a_current_document_or_chunks_are_idempotent_successes() {
    let store = Store::new();
    build_indices(&store, &HashingEmbedding::default());

    // No document at all.
    let (without_document, _) = seed_item(&store, "没有正文", None);
    // Document committed after the chunk index was built: no chunks for it.
    let (without_chunks, _) = seed_item(&store, "没有分块", Some("尚未分块的内容。"));
    // Soft-deleted item: enqueued while alive, then deleted before the run.
    let (deleted, _) = seed_item(&store, "已删除", Some("已删除的内容。"));
    // Secret item: its content is excluded from the vector index by design.
    let secret = Item::new(ItemId::new_v7(), "秘密")
        .expect("item")
        .with_security_level(SecurityLevel::Secret);
    let secret_id = secret.id();
    store
        .db
        .write(|transaction| repositories::insert_item(transaction, &secret))
        .expect("seed the secret item");

    for item_id in [without_document, without_chunks, secret_id] {
        enqueue_embed(&store, item_id);
        let claimed = claim_embed(&store.queue());
        let result = local_handler(&store).execute(&claimed, &store.queue());
        assert!(
            result.is_ok(),
            "a job without current-revision chunks must be an idempotent success (item {item_id})"
        );
    }

    // The deleted item's job must be enqueued while the item still exists.
    enqueue_embed(&store, deleted);
    let deleted_job = claim_embed(&store.queue());
    store
        .db
        .write(|transaction| {
            let item = repositories::get_item(transaction, deleted, false)?
                .expect("the seeded item exists");
            let deleted_item = item.clone().with_deleted_at(Some(now()));
            repositories::update_item(transaction, &deleted_item).map(|_| ())
        })
        .expect("soft delete the item");
    assert!(local_handler(&store)
        .execute(&deleted_job, &store.queue())
        .is_ok());

    assert_eq!(vector_count(&store), 0);
}

// ----------------------------------------------------------------------
// Write barriers: stale revision and cancellation
// ----------------------------------------------------------------------

/// Embeds normally but bumps the item revision from a second connection while
/// the provider call is running, exactly like a concurrent re-parse.
struct RevisionBumpingEmbedder {
    path: PathBuf,
    item_id: ItemId,
    expected_revision: u32,
    bumped: AtomicBool,
    inner: HashingEmbedding,
}

impl Embedder for RevisionBumpingEmbedder {
    fn provider_id(&self) -> &str {
        "local_hashing"
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn dimensions(&self) -> u32 {
        self.inner.dimensions()
    }

    fn embed(&self, texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        if !self.bumped.swap(true, Ordering::SeqCst) {
            let competing = Db::open(&self.path)?;
            competing.write(|transaction| {
                repositories::update_item_with_revision_guard(
                    transaction,
                    self.item_id,
                    self.expected_revision,
                    |item| {
                        item.clone()
                            .with_current_revision(self.expected_revision + 1)
                    },
                )
                .map(|_| ())
            })?;
        }
        self.inner.embed(texts)
    }
}

impl EmbeddingProvider for RevisionBumpingEmbedder {
    fn available(&self) -> bool {
        true
    }
}

#[test]
fn a_revision_that_moved_while_embedding_is_fatal_and_writes_nothing() {
    let store = Store::new();
    build_indices(&store, &HashingEmbedding::default());
    let (item_id, document) = seed_item(&store, "向量", Some("向量召回说明。"));
    add_document_to_index(&store, &document.expect("document"));
    assert_eq!(vector_count(&store), 0);

    enqueue_embed(&store, item_id);
    let claimed = claim_embed(&store.queue());
    let embedder = Arc::new(RevisionBumpingEmbedder {
        path: store.db.path().to_path_buf(),
        item_id,
        expected_revision: 1,
        bumped: AtomicBool::new(false),
        inner: HashingEmbedding::default(),
    });
    let finished = run_worker(&store, handler_with(&store, embedder), &claimed);

    assert_eq!(finished.status(), JobStatus::Failed);
    assert_eq!(finished.error_code(), Some("revision_conflict"));
    assert!(
        !finished.is_active(),
        "a stale revision must not stay in the retry loop"
    );
    assert_eq!(
        vector_count(&store),
        0,
        "the guard must roll back before deleting or writing any vector"
    );
    let item = store
        .db
        .read(|connection| repositories::get_item(connection, item_id, false))
        .expect("read")
        .expect("item");
    assert_eq!(item.current_revision(), 2);
}

/// Blocks inside `embed` until the test releases it, so the cancellation window
/// is deterministic.
struct BlockingEmbedder {
    inner: HashingEmbedding,
    started: Arc<(Mutex<bool>, Condvar)>,
    released: Arc<(Mutex<bool>, Condvar)>,
}

impl BlockingEmbedder {
    fn new() -> Self {
        Self {
            inner: HashingEmbedding::default(),
            started: Arc::new((Mutex::new(false), Condvar::new())),
            released: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }
}

impl Embedder for BlockingEmbedder {
    fn provider_id(&self) -> &str {
        "local_hashing"
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn dimensions(&self) -> u32 {
        self.inner.dimensions()
    }

    fn embed(&self, texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        {
            let (lock, condvar) = &*self.started;
            let mut started = lock
                .lock()
                .map_err(|_| IwError::internal("started mutex poisoned"))?;
            *started = true;
            condvar.notify_all();
        }
        {
            let (lock, condvar) = &*self.released;
            let mut released = lock
                .lock()
                .map_err(|_| IwError::internal("released mutex poisoned"))?;
            while !*released {
                released = condvar
                    .wait(released)
                    .map_err(|_| IwError::internal("released condvar poisoned"))?;
            }
        }
        self.inner.embed(texts)
    }
}

impl EmbeddingProvider for BlockingEmbedder {
    fn available(&self) -> bool {
        true
    }
}

fn wait_until_embedding_starts(gate: &Arc<(Mutex<bool>, Condvar)>) {
    let (lock, condvar) = &**gate;
    let started = lock.lock().expect("started lock");
    let (_started, wait) = condvar
        .wait_timeout_while(started, Duration::from_secs(10), |started| !*started)
        .expect("wait for the embedder");
    assert!(!wait.timed_out(), "the embedder never started");
}

fn release_embedding(gate: &Arc<(Mutex<bool>, Condvar)>) {
    let (lock, condvar) = &**gate;
    let mut released = lock.lock().expect("release lock");
    *released = true;
    condvar.notify_all();
}

#[test]
fn a_cancellation_during_embedding_writes_nothing_and_is_never_overwritten() {
    let store = Store::new();
    build_indices(&store, &HashingEmbedding::default());
    let (item_id, document) = seed_item(&store, "向量", Some("向量召回说明。"));
    add_document_to_index(&store, &document.expect("document"));
    assert_eq!(vector_count(&store), 0);

    enqueue_embed(&store, item_id);
    let claimed = claim_embed(&store.queue());
    let embedder = Arc::new(BlockingEmbedder::new());
    let gate_started = Arc::clone(&embedder.started);
    let gate_released = Arc::clone(&embedder.released);
    let handler = handler_with(&store, embedder);
    let worker = worker_with(&store, handler);
    let worker_job = claimed.clone();
    let (result_tx, result_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let outcome = worker.process_job(&worker_job, now());
        result_tx.send(outcome).expect("report the job outcome");
    });

    wait_until_embedding_starts(&gate_started);
    store
        .queue()
        .cancel(claimed.id(), now())
        .expect("cancel the running job");
    release_embedding(&gate_released);
    let outcome = result_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the worker finishes")
        .expect("the worker reports a row");
    thread.join().expect("worker thread");

    assert_eq!(outcome.status(), JobStatus::Cancelled);
    assert_eq!(
        vector_count(&store),
        0,
        "a cancelled job must not write vectors"
    );
}

#[test]
fn a_lease_takeover_during_embedding_writes_nothing_and_preserves_new_attempt() {
    let store = Store::new();
    build_indices(&store, &HashingEmbedding::default());
    let (item_id, document) = seed_item(&store, "向量", Some("向量召回说明。"));
    add_document_to_index(&store, &document.expect("document"));
    assert_eq!(vector_count(&store), 0);

    enqueue_embed(&store, item_id);
    let claimed = claim_embed(&store.queue());
    assert_eq!(claimed.attempts(), 1);
    let embedder = Arc::new(BlockingEmbedder::new());
    let gate_started = Arc::clone(&embedder.started);
    let gate_released = Arc::clone(&embedder.released);
    let handler = handler_with(&store, embedder);
    let worker = worker_with(&store, handler);
    let worker_job = claimed.clone();
    let (result_tx, result_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let outcome = worker.process_job(&worker_job, now());
        result_tx.send(outcome).expect("report the job outcome");
    });

    wait_until_embedding_starts(&gate_started);
    store
        .queue()
        .fail_for_attempt(
            claimed.id(),
            1,
            "lease_expired",
            Some("simulated lease expiry"),
            true,
            now(),
            Some(0),
        )
        .expect("requeue attempt 1");
    let attempt2 = claim_embed(&store.queue());
    assert_eq!(attempt2.attempts(), 2);

    release_embedding(&gate_released);
    let outcome = result_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the worker finishes")
        .expect("the worker reports authoritative state");
    thread.join().expect("worker thread");

    assert_eq!(outcome.status(), JobStatus::Running);
    assert_eq!(outcome.attempts(), 2);
    assert_eq!(
        vector_count(&store),
        0,
        "stale attempt 1 must not write vectors while attempt 2 is running"
    );
}

// ----------------------------------------------------------------------
// Retry classification
// ----------------------------------------------------------------------

/// A configured-but-unavailable provider (no network probe, just `available`).
struct UnavailableEmbedder;

impl Embedder for UnavailableEmbedder {
    fn provider_id(&self) -> &str {
        "unavailable"
    }

    fn model(&self) -> &str {
        "unavailable-v1"
    }

    fn dimensions(&self) -> u32 {
        384
    }

    fn embed(&self, _texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        Err(IwError::new(
            ErrorCode::EmbeddingUnavailable,
            "provider is not available",
        ))
    }
}

impl EmbeddingProvider for UnavailableEmbedder {
    fn available(&self) -> bool {
        false
    }
}

/// A provider that fails every call, like a dead model endpoint.
struct FailingEmbedder;

impl Embedder for FailingEmbedder {
    fn provider_id(&self) -> &str {
        "failing"
    }

    fn model(&self) -> &str {
        "failing-v1"
    }

    fn dimensions(&self) -> u32 {
        4
    }

    fn embed(&self, _texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        Err(IwError::new(
            ErrorCode::EmbeddingProviderError,
            "provider exploded",
        ))
    }
}

impl EmbeddingProvider for FailingEmbedder {
    fn available(&self) -> bool {
        true
    }
}

/// Declares four dimensions but returns two-component vectors.
struct WrongWidthEmbedder;

impl Embedder for WrongWidthEmbedder {
    fn provider_id(&self) -> &str {
        "wrong-width"
    }

    fn model(&self) -> &str {
        "wrong-width-v1"
    }

    fn dimensions(&self) -> u32 {
        4
    }

    fn embed(&self, texts: &[String]) -> inflow_domain::Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
}

impl EmbeddingProvider for WrongWidthEmbedder {
    fn available(&self) -> bool {
        true
    }
}

#[test]
fn a_missing_provider_is_retryable_and_writes_nothing() {
    let store = Store::new();
    let (item_id, _) = seed_item(&store, "向量", Some("向量召回说明。"));
    enqueue_embed(&store, item_id);
    let claimed = claim_embed(&store.queue());
    let failure = handler_with(&store, Arc::new(UnavailableEmbedder))
        .execute(&claimed, &store.queue())
        .expect_err("an unavailable provider fails the job");
    assert!(failure.retryable, "a missing provider may come back");
    assert_eq!(failure.code(), ErrorCode::EmbeddingUnavailable);
    assert_eq!(vector_count(&store), 0);
}

#[test]
fn a_transient_provider_failure_while_building_the_generation_is_retryable() {
    let store = Store::new();
    let (item_id, _) = seed_item(&store, "向量", Some("向量召回说明。"));
    index::ensure_current(&store.db, &SingleChunkChunker).expect("chunk index");
    enqueue_embed(&store, item_id);
    let claimed = claim_embed(&store.queue());
    let failure = handler_with(&store, Arc::new(FailingEmbedder))
        .execute(&claimed, &store.queue())
        .expect_err("the generation cannot be built");
    assert!(failure.retryable, "a provider error may resolve on retry");
    assert_eq!(failure.code(), ErrorCode::EmbeddingProviderError);
    assert_eq!(vector_count(&store), 0);
}

#[test]
fn a_dimension_mismatch_is_fatal() {
    let store = Store::new();
    let (item_id, _) = seed_item(&store, "向量", Some("向量召回说明。"));
    index::ensure_current(&store.db, &SingleChunkChunker).expect("chunk index");
    enqueue_embed(&store, item_id);
    let claimed = claim_embed(&store.queue());
    let failure = handler_with(&store, Arc::new(WrongWidthEmbedder))
        .execute(&claimed, &store.queue())
        .expect_err("the wrong width cannot be stored");
    assert!(
        !failure.retryable,
        "a dimension mismatch is deterministic and must not retry forever"
    );
    assert_eq!(failure.code(), ErrorCode::EmbeddingDimensionMismatch);
    assert_eq!(vector_count(&store), 0);
}

#[test]
fn invalid_jobs_are_fatal_before_any_write() {
    let store = Store::new();
    let item_id = ItemId::new_v7();
    let parse_job = Job::new(
        Some(item_id),
        JobType::ParseDocument,
        &item_id.to_string(),
        "parse:test",
        0,
        3,
        Some(1),
        now(),
    )
    .expect("parse job");
    let failure = local_handler(&store)
        .execute(&parse_job, &store.queue())
        .expect_err("wrong job type");
    assert!(!failure.retryable);
    assert_eq!(failure.code(), ErrorCode::UnsupportedOperation);

    let unpinned = Job::new(
        Some(item_id),
        JobType::EmbedDocument,
        &item_id.to_string(),
        "embed:test",
        0,
        3,
        None,
        now(),
    )
    .expect("embed job without a revision");
    let failure = local_handler(&store)
        .execute(&unpinned, &store.queue())
        .expect_err("missing subject revision");
    assert!(!failure.retryable);
    assert_eq!(failure.code(), ErrorCode::InvalidInput);
    assert_eq!(failure.error.details()["reason"], "missing_item_revision");
}
