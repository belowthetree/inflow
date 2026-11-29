//! Integration tests for hybrid FTS + vector RRF retrieval and citations.
//!
//! Every test runs against a throw-away SQLite database created by
//! `iw_testkit::TempDataDir`. The chunks and vectors come from the real
//! `iw-storage` index/vector generations (a deterministic one-chunk-per-line
//! chunker plus the real `HashingEmbedding` provider), so the two channels,
//! their filters and the degradation checks exercise the same code paths the
//! service uses. A fake embedder is only used to *steer* the vector channel
//! (unavailable / failing); persistence always goes through the real database.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};

use iw_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use iw_domain::ids::{ChunkId, DocumentId, ItemId};
use iw_domain::models::{Document, Item};
use iw_domain::retrieval::SearchFilters;
use iw_domain::{ErrorCode, IwError};
use iw_rag::contracts::EmbeddingProvider;
use iw_rag::embeddings::HashingEmbedding;
use iw_rag::hybrid::{
    HybridSearcher, DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM, DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE,
    DEGRADED_MODE_FTS, DEGRADED_VECTOR_DISABLED, DEGRADED_VECTOR_INDEX_INCOMPLETE,
    DEGRADED_VECTOR_INDEX_UNAVAILABLE, DEGRADED_VECTOR_SEARCH_ERROR,
};
use iw_rag::{HybridHit, SearchMode};
use iw_storage::db::Db;
use iw_storage::index::{self, ChunkDraft, Chunker};
use iw_storage::repositories;
use iw_storage::search::make_snippet;
use iw_storage::vectors::{self, Embedder};
use iw_testkit::TempDataDir;

const CHUNKER_VERSION: &str = "hybrid-test-chunker-1";

fn base_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2024, 1, 1, 12, 0, 0)
        .single()
        .expect("a valid UTC instant")
}

fn later(seconds: i64) -> DateTime<Utc> {
    base_time() + chrono::Duration::seconds(seconds)
}

/// A throw-away database plus the temp directory keeping it alive.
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

    /// Insert one item and its current-revision document (no chunks yet).
    fn seed(&self, item: &Item, text: &str) -> Document {
        self.seed_with_locator(item, text, None)
    }

    fn seed_with_locator(&self, item: &Item, text: &str, locator: Option<&str>) -> Document {
        let document = Document::from_parts(
            DocumentId::new_v7(),
            item.id(),
            1,
            text,
            "core.text",
            "1",
            &format!("{:064x}", text.chars().count()),
            base_time(),
            locator,
        )
        .expect("build the document");
        self.db
            .write(|transaction| {
                repositories::insert_item(transaction, item)?;
                repositories::add_document(transaction, &document, item.title())?;
                Ok(())
            })
            .expect("seed the item and its document");
        document
    }

    fn rebuild_chunk_index(&self) {
        index::ensure_current(&self.db, &LineChunker).expect("build the chunk index");
    }

    fn build_indices(&self, embedder: &dyn Embedder) {
        self.rebuild_chunk_index();
        vectors::ensure_current(&self.db, embedder).expect("build the vector index");
    }

    fn active_chunk_generation(&self) -> i64 {
        self.db
            .read(index::active_generation)
            .expect("read the active chunk generation")
    }

    fn item(&self, item_id: ItemId) -> Item {
        self.db
            .read(|connection| repositories::get_item(connection, item_id, true))
            .expect("read the item")
            .expect("the seeded item exists")
    }

    /// Add a document to the active chunk generation without embedding it.
    fn add_to_chunk_index(&self, document: &Document) {
        let generation = self.active_chunk_generation();
        index::index_document(&self.db, &LineChunker, document, generation)
            .expect("index the document incrementally");
    }

    fn update(&self, item: &Item) {
        self.db
            .write(|transaction| repositories::update_item(transaction, item).map(|_| ()))
            .expect("update the item");
    }

    /// Flip `security_level` directly: the public repository deliberately does
    /// not expose a reclassification write, but retrieval must still honour it.
    fn mark_secret(&self, item_id: ItemId) {
        self.db
            .write(|transaction| {
                transaction
                    .execute(
                        "UPDATE items SET security_level = 'secret' WHERE id = ?1",
                        [item_id.to_string()],
                    )
                    .map(|_| ())
                    .map_err(|error| IwError::storage(format!("flip security level: {error}")))
            })
            .expect("mark the item secret");
    }
}

/// One chunk per non-empty line, so tests control the chunk count exactly.
struct LineChunker;

impl Chunker for LineChunker {
    fn version(&self) -> &str {
        CHUNKER_VERSION
    }

    fn chunk(&self, document: &Document) -> iw_domain::Result<Vec<ChunkDraft>> {
        let mut drafts = Vec::new();
        let mut offset: u32 = 0;
        for line in document.canonical_text().split('\n') {
            let length = u32::try_from(line.chars().count()).unwrap_or(u32::MAX);
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                drafts.push(ChunkDraft::new(
                    trimmed,
                    None,
                    offset,
                    offset.saturating_add(length),
                )?);
            }
            offset = offset.saturating_add(length).saturating_add(1);
        }
        Ok(drafts)
    }
}

fn item(title: &str) -> Item {
    Item::new(ItemId::new_v7(), title).expect("build the item")
}

fn item_at(title: &str, updated_at: DateTime<Utc>) -> Item {
    Item::new(ItemId::new_v7(), title)
        .and_then(|item| item.with_timestamps(base_time(), updated_at))
        .expect("build the item with timestamps")
}

fn build_default_indices(store: &Store) {
    store.build_indices(&HashingEmbedding::new());
}

fn default_searcher(store: &Store) -> HybridSearcher {
    HybridSearcher::new(
        Arc::clone(&store.db),
        Some(Arc::new(HashingEmbedding::new())),
    )
}

fn with_config(store: &Store, rrf_k: u32, fts_limit: u32, vector_limit: u32) -> HybridSearcher {
    HybridSearcher::with_config(
        Arc::clone(&store.db),
        Some(Arc::new(HashingEmbedding::new())),
        rrf_k,
        fts_limit,
        vector_limit,
    )
    .expect("valid searcher configuration")
}

fn channel(result: &iw_rag::HybridSearchResult, name: &str) -> u32 {
    result.channels.get(name).copied().unwrap_or_default()
}

fn error_field(error: &IwError) -> Option<&str> {
    error
        .details()
        .get("field")
        .and_then(serde_json::Value::as_str)
}

// ----------------------------------------------------------------------
// Fake embedders: only used to steer the vector channel
// ----------------------------------------------------------------------

/// Wraps the real hashing provider, counts query embeddings and can fail.
///
/// Building an index always uses the real provider, so the persisted vectors
/// are production data; this stub reproduces the same provider identity so the
/// active generation is considered usable against it.
struct StubEmbedder {
    inner: HashingEmbedding,
    embed_calls: Arc<AtomicUsize>,
    available: bool,
    failure: Option<ErrorCode>,
}

impl StubEmbedder {
    fn new(available: bool, failure: Option<ErrorCode>) -> (Self, Arc<AtomicUsize>) {
        let embed_calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                inner: HashingEmbedding::new(),
                embed_calls: Arc::clone(&embed_calls),
                available,
                failure,
            },
            embed_calls,
        )
    }
}

impl Embedder for StubEmbedder {
    fn provider_id(&self) -> &str {
        self.inner.provider_id()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn dimensions(&self) -> u32 {
        self.inner.dimensions()
    }

    fn embed(&self, texts: &[String]) -> iw_domain::Result<Vec<Vec<f32>>> {
        self.embed_calls.fetch_add(1, Ordering::SeqCst);
        match self.failure {
            Some(code) => Err(IwError::new(code, "forced vector-channel failure")),
            None => self.inner.embed(texts),
        }
    }
}

impl EmbeddingProvider for StubEmbedder {
    fn available(&self) -> bool {
        self.available
    }
}

fn searcher_with_stub(store: &Store, stub: StubEmbedder) -> HybridSearcher {
    let embedder: Arc<dyn EmbeddingProvider> = Arc::new(stub);
    HybridSearcher::new(Arc::clone(&store.db), Some(embedder))
}

// ----------------------------------------------------------------------
// 1. Keyword hit + metadata + JSON-safe diagnostics
// ----------------------------------------------------------------------
#[test]
fn hybrid_finds_keyword_hit_with_metadata_and_safe_vector_payload() {
    let store = Store::new();
    let tags = vec!["alpha".to_owned(), "beta".to_owned()];
    let note = Item::new(ItemId::new_v7(), "Budget planning")
        .expect("item")
        .with_primary_type(ItemType::Note)
        .with_category(Some("笔记"))
        .expect("category")
        .with_tags(&tags)
        .expect("tags");
    let document = store.seed_with_locator(
        &note,
        "budgetneedle quarterly planning notes for the local team",
        Some("file:///notes/budget.md"),
    );
    build_default_indices(&store);
    let searcher = default_searcher(&store);

    let result = searcher
        .search(
            "budgetneedle",
            5,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");

    assert_eq!(result.mode, SearchMode::Hybrid);
    assert!(!result.degraded, "both channels are healthy");
    assert_eq!(result.degraded_reason, None);
    assert_eq!(channel(&result, "fts"), 1);
    assert_eq!(channel(&result, "vector"), 1);
    assert_eq!(
        result.channels.len(),
        2,
        "both channel counters are reported"
    );
    assert_eq!(result.hits.len(), 1);

    let hit = &result.hits[0];
    assert_eq!(hit.item_id, note.id());
    assert_eq!(hit.document_id, document.id());
    assert_eq!(hit.title, "Budget planning");
    assert_eq!(hit.primary_type, ItemType::Note);
    assert_eq!(hit.category.as_deref(), Some("笔记"));
    assert_eq!(hit.tags, tags);
    assert_eq!(
        hit.source_locator.as_deref(),
        Some("file:///notes/budget.md")
    );
    assert_eq!(hit.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(hit.security_level, SecurityLevel::Normal);
    assert!(hit.content.contains("budgetneedle"));
    assert!(hit.snippet.contains("budgetneedle"));
    assert_eq!(hit.fts_rank, Some(1));
    assert_eq!(hit.vector_rank, Some(1));
    assert!(hit.vector_similarity.is_some_and(|value| value > 0.0));
    let expected_score = 2.0 * (1.0 / (f64::from(iw_rag::DEFAULT_RRF_K) + 1.0));
    assert!(
        (hit.score - expected_score).abs() < 1e-12,
        "one document ranked first by both channels scores 2/(k+1)"
    );

    let vector = &result.vector;
    assert_eq!(vector["status"], "ready");
    assert_eq!(vector["provider_id"], "local_hashing");
    assert_eq!(vector["model"], "hashing-v2-384");
    assert_eq!(vector["dimensions"].as_u64(), Some(384));
    assert_eq!(vector["chunk_count"].as_u64(), Some(1));
    assert_eq!(vector["expected_chunk_count"].as_u64(), Some(1));
    assert_eq!(vector["pending_chunks"].as_u64(), Some(0));
    assert_eq!(vector["usable"], true);
    assert_eq!(vector["provider_available"], true);
    assert!(vector["generation"]
        .as_i64()
        .is_some_and(|value| value >= 1));
    // Diagnostics must never leak chunk/item content.
    let serialized = serde_json::to_string(vector).expect("serialise the vector payload");
    assert!(!serialized.contains("budgetneedle"));
    assert!(!serialized.contains("planning"));
}

// ----------------------------------------------------------------------
// 2. RRF fusion over both channels, one hit per document
// ----------------------------------------------------------------------
#[test]
fn rrf_fuses_both_channels_and_keeps_one_hit_per_document() {
    let store = Store::new();
    let literal = item("Fusion ranking guide");
    store.seed(
        &literal,
        "fusion ranking guide: fusion ranking combines lexical and semantic retrieval.",
    );
    let vector_only = item("Ranking notes");
    store.seed(
        &vector_only,
        "ranking ranking ranking ranking ranking ranking",
    );
    build_default_indices(&store);
    let searcher = default_searcher(&store);

    let result = searcher
        .search(
            "fusion ranking",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(!result.degraded);
    assert_eq!(channel(&result, "fts"), 1, "only one chunk mentions fusion");
    assert_eq!(channel(&result, "vector"), 2);
    assert_eq!(result.hits.len(), 2, "one representative per document");
    assert_eq!(
        result
            .hits
            .iter()
            .map(|hit| hit.document_id)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        2
    );

    let literal_hit = &result.hits[0];
    assert_eq!(literal_hit.item_id, literal.id());
    assert_eq!(literal_hit.fts_rank, Some(1));
    assert!(literal_hit.vector_rank.is_some());
    assert!(literal_hit
        .vector_similarity
        .is_some_and(|value| value > 0.0));

    let vector_hit = &result.hits[1];
    assert_eq!(vector_hit.item_id, vector_only.id());
    assert_eq!(vector_hit.fts_rank, None);
    assert!(vector_hit.vector_rank.is_some());
    assert!(
        literal_hit.score > vector_hit.score,
        "the document found by both channels must outrank a vector-only document"
    );
    assert!(vector_hit.snippet.contains("ranking"));

    // Vector-only snippets come from the storage `make_snippet` helper over the
    // full representative chunk, never from unrelated text.
    let tokens = vec!["fusion".to_owned(), "ranking".to_owned()];
    assert_eq!(
        vector_hit.snippet,
        make_snippet(&vector_hit.content, &tokens, 180)
    );

    let vector_mode = searcher
        .search(
            "fusion ranking",
            10,
            SearchMode::Vector,
            &SearchFilters::none(),
            None,
        )
        .expect("vector search");
    assert_eq!(channel(&vector_mode, "fts"), 0);
    assert_eq!(channel(&vector_mode, "vector"), 2);
    assert_eq!(vector_mode.hits.len(), 2);
    assert!(vector_mode.hits.iter().all(|hit| hit.fts_rank.is_none()));
    assert!(vector_mode.hits.iter().all(|hit| hit.vector_rank.is_some()));
}

// ----------------------------------------------------------------------
// 3. fts mode never calls the embedder
// ----------------------------------------------------------------------
#[test]
fn fts_mode_never_embeds_and_reports_mode_fts() {
    let store = Store::new();
    let note = item("Mode note");
    store.seed(&note, "ftsmodeneedle full-text only content");
    store.rebuild_chunk_index();
    let (stub, embed_calls) = StubEmbedder::new(true, None);
    let searcher = searcher_with_stub(&store, stub);

    let result = searcher
        .search(
            "ftsmodeneedle",
            10,
            SearchMode::Fts,
            &SearchFilters::none(),
            None,
        )
        .expect("fts search");
    assert_eq!(embed_calls.load(Ordering::SeqCst), 0, "fts never embeds");
    assert_eq!(result.mode, SearchMode::Fts);
    assert!(result.degraded);
    assert_eq!(result.degraded_reason.as_deref(), Some(DEGRADED_MODE_FTS));
    assert_eq!(channel(&result, "fts"), 1);
    assert_eq!(channel(&result, "vector"), 0);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].item_id, note.id());
    assert_eq!(result.hits[0].fts_rank, Some(1));
    assert_eq!(result.hits[0].vector_rank, None);
    assert_eq!(result.vector["status"], "empty");
}

// ----------------------------------------------------------------------
// 4. Missing / mismatched / disabled vector channels degrade to FTS
// ----------------------------------------------------------------------
#[test]
fn missing_vector_generation_degrades_to_full_text() {
    let store = Store::new();
    let note = item("Degrade note");
    store.seed(&note, "degradeneedle notes");
    store.rebuild_chunk_index();
    let searcher = default_searcher(&store);

    let result = searcher
        .search(
            "degradeneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_INDEX_UNAVAILABLE)
    );
    assert_eq!(channel(&result, "fts"), 1);
    assert_eq!(channel(&result, "vector"), 0);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].item_id, note.id());
    assert_eq!(result.vector["status"], "empty");
    assert_eq!(result.vector["usable"], false);
    assert_eq!(result.vector["provider_available"], true);

    let vector_mode = searcher
        .search(
            "degradeneedle",
            10,
            SearchMode::Vector,
            &SearchFilters::none(),
            None,
        )
        .expect("vector search");
    assert!(vector_mode.hits.is_empty());
    assert_eq!(channel(&vector_mode, "fts"), 0);
    assert_eq!(channel(&vector_mode, "vector"), 0);
    assert_eq!(
        vector_mode.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_INDEX_UNAVAILABLE)
    );
}

#[test]
fn mismatched_embedding_identity_reports_the_index_as_unavailable() {
    let store = Store::new();
    store.seed(&item("Identity note"), "identityneedle notes");
    build_default_indices(&store);
    let mismatched: Arc<dyn EmbeddingProvider> =
        Arc::new(HashingEmbedding::with_dimensions(192).expect("192 dimensions"));
    let searcher = HybridSearcher::new(Arc::clone(&store.db), Some(mismatched));

    let result = searcher
        .search(
            "identityneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_INDEX_UNAVAILABLE)
    );
    assert_eq!(channel(&result, "vector"), 0);
    assert_eq!(result.hits.len(), 1, "the full-text channel still answers");
    assert_eq!(result.vector["status"], "ready");
    assert_eq!(result.vector["usable"], false);
    assert_eq!(result.vector["provider_available"], true);
}

#[test]
fn disabled_vector_channel_reports_vector_disabled() {
    let store = Store::new();
    let note = item("Disabled note");
    store.seed(&note, "disabledneedle notes");
    store.rebuild_chunk_index();
    let searcher = HybridSearcher::new(Arc::clone(&store.db), None);

    let result = searcher
        .search(
            "disabledneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_DISABLED)
    );
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.vector["status"], "disabled");
    assert_eq!(result.vector["provider_id"], "");
    assert_eq!(result.vector["dimensions"].as_u64(), Some(0));
    assert_eq!(result.vector["usable"], false);
    assert_eq!(result.vector["provider_available"], false);

    let vector_mode = searcher
        .search(
            "disabledneedle",
            10,
            SearchMode::Vector,
            &SearchFilters::none(),
            None,
        )
        .expect("vector search");
    assert!(vector_mode.hits.is_empty());
    assert_eq!(
        vector_mode.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_DISABLED)
    );
}

// ----------------------------------------------------------------------
// 5. Provider failures and vector-query failures degrade, never raise
// ----------------------------------------------------------------------
#[test]
fn configured_but_unavailable_provider_degrades_without_embedding() {
    let store = Store::new();
    store.seed(&item("Provider note"), "providerneedle notes");
    build_default_indices(&store);
    let (stub, embed_calls) = StubEmbedder::new(false, None);
    let searcher = searcher_with_stub(&store, stub);

    let result = searcher
        .search(
            "providerneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert_eq!(embed_calls.load(Ordering::SeqCst), 0);
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE)
    );
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.vector["provider_available"], false);
    assert_eq!(result.vector["usable"], false);
    assert_eq!(result.vector["status"], "ready");
}

#[test]
fn provider_failure_during_the_vector_query_degrades_to_full_text() {
    let store = Store::new();
    store.seed(&item("Failing note"), "failureneedle notes");
    build_default_indices(&store);
    let (stub, embed_calls) = StubEmbedder::new(true, Some(ErrorCode::EmbeddingProviderError));
    let searcher = searcher_with_stub(&store, stub);

    let result = searcher
        .search(
            "failureneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert_eq!(embed_calls.load(Ordering::SeqCst), 1);
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE)
    );
    assert_eq!(channel(&result, "fts"), 1);
    assert_eq!(channel(&result, "vector"), 0);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].fts_rank, Some(1));
    assert_eq!(result.vector["status"], "ready");
    assert_eq!(result.vector["usable"], true, "the index itself is healthy");
}

#[test]
fn storage_failure_during_the_vector_query_maps_to_vector_search_error() {
    let store = Store::new();
    store.seed(&item("Storage note"), "searcherrorneedle notes");
    build_default_indices(&store);
    let (stub, _calls) = StubEmbedder::new(true, Some(ErrorCode::StorageError));
    let searcher = searcher_with_stub(&store, stub);

    let result = searcher
        .search(
            "searcherrorneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_SEARCH_ERROR)
    );
    assert_eq!(channel(&result, "fts"), 1);
    assert_eq!(channel(&result, "vector"), 0);
    assert_eq!(result.hits.len(), 1);

    let vector_mode = searcher
        .search(
            "searcherrorneedle",
            10,
            SearchMode::Vector,
            &SearchFilters::none(),
            None,
        )
        .expect("vector search");
    assert!(vector_mode.hits.is_empty());
    assert_eq!(
        vector_mode.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_SEARCH_ERROR)
    );
}

// ----------------------------------------------------------------------
// 6. A partially built generation is reported honestly
// ----------------------------------------------------------------------
#[test]
fn incomplete_vector_generation_is_reported_and_fts_still_answers() {
    let store = Store::new();
    let first = item("First note");
    store.seed(&first, "incompleteneedle first chunk");
    build_default_indices(&store);

    // A document committed into the active chunk generation after the vector
    // build: its chunk has no vector, so the generation is incomplete.
    let second = item("Second note");
    let document = store.seed(&second, "incompleteneedle second chunk");
    store.add_to_chunk_index(&document);

    let searcher = default_searcher(&store);
    let result = searcher
        .search(
            "incompleteneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_INDEX_INCOMPLETE)
    );
    assert_eq!(channel(&result, "fts"), 2);
    assert_eq!(channel(&result, "vector"), 1);
    assert_eq!(result.hits.len(), 2);
    assert_eq!(result.vector["status"], "ready");
    assert_eq!(result.vector["usable"], true);
    assert_eq!(result.vector["chunk_count"].as_u64(), Some(1));
    assert_eq!(result.vector["expected_chunk_count"].as_u64(), Some(2));
    assert_eq!(result.vector["pending_chunks"].as_u64(), Some(1));

    let second_hit = result
        .hits
        .iter()
        .find(|hit| hit.item_id == second.id())
        .expect("the unembedded document still appears through FTS");
    assert_eq!(second_hit.fts_rank, Some(2));
    assert_eq!(second_hit.vector_rank, None);

    let vector_mode = searcher
        .search(
            "incompleteneedle",
            10,
            SearchMode::Vector,
            &SearchFilters::none(),
            None,
        )
        .expect("vector search");
    assert_eq!(channel(&vector_mode, "fts"), 0);
    assert_eq!(channel(&vector_mode, "vector"), 1);
    assert_eq!(vector_mode.hits.len(), 1);
    assert_eq!(
        vector_mode.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_INDEX_INCOMPLETE)
    );
}

// ----------------------------------------------------------------------
// 7. Filters apply identically to both channels
// ----------------------------------------------------------------------
#[test]
fn filters_restrict_both_channels() {
    let store = Store::new();
    let note_tags = vec!["alpha".to_owned()];
    let note = item("会议纪要")
        .with_primary_type(ItemType::Note)
        .with_category(Some("笔记"))
        .expect("category")
        .with_tags(&note_tags)
        .expect("tags");
    store.seed(
        &note,
        "filterneedle filterneedle meeting minutes for the launch project",
    );
    let document_tags = vec!["beta".to_owned()];
    let document_item = item("设计文档")
        .with_primary_type(ItemType::Document)
        .with_category(Some("文档"))
        .expect("category")
        .with_tags(&document_tags)
        .expect("tags");
    store.seed(
        &document_item,
        "filterneedle filterneedle design document describing the architecture",
    );
    build_default_indices(&store);
    let searcher = default_searcher(&store);

    let everything = searcher
        .search(
            "filterneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert_eq!(everything.hits.len(), 2);
    assert_eq!(channel(&everything, "fts"), 2);
    assert_eq!(channel(&everything, "vector"), 2);

    let by_category = SearchFilters::builder()
        .category(Some("笔记"))
        .expect("category")
        .build()
        .expect("filters");
    let filtered = searcher
        .search("filterneedle", 10, SearchMode::Hybrid, &by_category, None)
        .expect("filtered search");
    assert!(!filtered.degraded);
    assert_eq!(filtered.hits.len(), 1);
    assert_eq!(filtered.hits[0].item_id, note.id());
    assert_eq!(
        channel(&filtered, "fts"),
        1,
        "the FTS channel applies the filter"
    );
    assert_eq!(
        channel(&filtered, "vector"),
        1,
        "the vector channel applies the same filter"
    );

    let by_tag = SearchFilters::builder()
        .tags(&note_tags)
        .expect("tags")
        .build()
        .expect("filters");
    let by_tag_result = searcher
        .search("filterneedle", 10, SearchMode::Hybrid, &by_tag, None)
        .expect("tag search");
    assert_eq!(by_tag_result.hits.len(), 1);
    assert_eq!(by_tag_result.hits[0].item_id, note.id());

    let by_type = SearchFilters::builder()
        .item_type(ItemType::Document)
        .build()
        .expect("filters");
    let by_type_result = searcher
        .search("filterneedle", 10, SearchMode::Hybrid, &by_type, None)
        .expect("type search");
    assert_eq!(by_type_result.hits.len(), 1);
    assert_eq!(by_type_result.hits[0].item_id, document_item.id());
    assert_eq!(by_type_result.hits[0].category.as_deref(), Some("文档"));
}

// ----------------------------------------------------------------------
// 8. Secret / deleted / stale-revision rows are invisible to both channels
// ----------------------------------------------------------------------
#[test]
fn secret_deleted_and_stale_revision_items_are_invisible_to_both_channels() {
    let store = Store::new();
    let visible = item("Visible note");
    store.seed(&visible, "visiblenote visible content");
    let deleted = item("Deleted note");
    store.seed(&deleted, "visiblenote deleted content");
    let secret = item("Secret note");
    store.seed(&secret, "visiblenote secret content");
    let stale = item("Stale note");
    store.seed(&stale, "visiblenote stale revision content");
    // All four chunks and vectors exist before the visibility changes.
    build_default_indices(&store);

    let deleted_item = store.item(deleted.id()).with_deleted_at(Some(later(60)));
    store.update(&deleted_item);
    let stale_item = store
        .item(stale.id())
        .with_current_revision(2)
        .expect("revision 2");
    store.update(&stale_item);
    store.mark_secret(secret.id());

    let searcher = default_searcher(&store);
    let result = searcher
        .search(
            "visiblenote",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(
        !result.degraded,
        "hidden rows must not make the usable generation look incomplete"
    );
    assert_eq!(result.degraded_reason, None);
    assert_eq!(result.hits.len(), 1, "only the visible item survives");
    assert_eq!(result.hits[0].item_id, visible.id());
    assert_eq!(channel(&result, "fts"), 1, "the FTS join drops hidden rows");
    assert_eq!(
        channel(&result, "vector"),
        1,
        "the vector join drops the same rows"
    );

    let vector_mode = searcher
        .search(
            "visiblenote",
            10,
            SearchMode::Vector,
            &SearchFilters::none(),
            None,
        )
        .expect("vector search");
    assert_eq!(vector_mode.hits.len(), 1);
    assert_eq!(vector_mode.hits[0].item_id, visible.id());
}

// ----------------------------------------------------------------------
// 9. A rebuilt chunk generation never reads vectors from the old one
// ----------------------------------------------------------------------
#[test]
fn rebuilding_the_chunk_index_never_reads_the_old_vector_generation() {
    let store = Store::new();
    store.seed(&item("Generation note"), "generationneedle alpha");
    store.seed(&item("Second generation note"), "generationneedle beta");
    build_default_indices(&store);

    // A fresh chunk generation invalidates the embedding generation binding.
    index::rebuild(&store.db, &LineChunker).expect("rebuild the chunk index");
    assert_eq!(store.active_chunk_generation(), 2);

    let searcher = default_searcher(&store);
    let result = searcher
        .search(
            "generationneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert!(result.degraded);
    assert_eq!(
        result.degraded_reason.as_deref(),
        Some(DEGRADED_VECTOR_INDEX_UNAVAILABLE)
    );
    assert_eq!(channel(&result, "fts"), 2);
    assert_eq!(channel(&result, "vector"), 0);
    assert_eq!(result.hits.len(), 2);
    assert!(
        result.hits.iter().all(|hit| hit.vector_rank.is_none()),
        "no vector from the old generation may leak in"
    );
    assert_eq!(result.vector["index_generation"].as_i64(), Some(1));
    assert_eq!(result.vector["status"], "ready");
}

// ----------------------------------------------------------------------
// 10. Limits, candidate windows and deterministic ordering
// ----------------------------------------------------------------------
#[test]
fn limit_and_candidate_windows_are_enforced() {
    let store = Store::new();
    for index in 0..3 {
        store.seed(
            &item(&format!("Window note {index}")),
            &format!("windowneedle note number {index} about topic{index}"),
        );
    }
    build_default_indices(&store);
    let searcher = default_searcher(&store);

    let limited = searcher
        .search(
            "windowneedle",
            1,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert_eq!(limited.hits.len(), 1);
    assert!(channel(&limited, "fts") >= 1);

    let narrow = with_config(&store, 60, 2, 1)
        .search(
            "windowneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("candidate-window search");
    assert_eq!(channel(&narrow, "fts"), 2);
    assert_eq!(channel(&narrow, "vector"), 1);

    let override_limit = searcher
        .search(
            "windowneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            Some(1),
        )
        .expect("candidate_limit search");
    assert_eq!(channel(&override_limit, "fts"), 1);
    assert_eq!(channel(&override_limit, "vector"), 1);

    let wider = searcher
        .search(
            "windowneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            Some(2),
        )
        .expect("candidate_limit search");
    assert_eq!(channel(&wider, "fts"), 2);
    assert_eq!(channel(&wider, "vector"), 2);

    let first = searcher
        .search(
            "windowneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("repeat search");
    let second = searcher
        .search(
            "windowneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("repeat search");
    assert_eq!(first, second, "the same data must produce the same result");
    let scores: Vec<f64> = first.hits.iter().map(|hit| hit.score).collect();
    let mut sorted = scores.clone();
    sorted.sort_by(|left, right| right.total_cmp(left));
    assert_eq!(scores, sorted);
}

#[test]
fn fusion_order_is_score_then_updated_at_then_chunk_id() {
    let store = Store::new();
    let older = item_at("Older note", later(10));
    // High term frequency wins the BM25 ranking, but the many distinct filler
    // tokens dilute the hashed vector enough that the second document is the
    // vector channel's best candidate.
    store.seed(
        &older,
        "tiebreakneedle tiebreakneedle tiebreakneedle tiebreakneedle \
         tiebreakneedle tiebreakneedle tiebreakneedle tiebreakneedle \
         alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo \
         lima mike november oscar papa quebec romeo sierra tango",
    );
    let newer = item_at("N", later(20));
    store.seed(&newer, "tiebreakneedle");
    build_default_indices(&store);

    // One candidate per channel: the FTS best (older) and the vector best
    // (newer) contribute the same 1/(k+1) score.
    let searcher = with_config(&store, 60, 1, 1);
    let result = searcher
        .search(
            "tiebreakneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("hybrid search");
    assert_eq!(channel(&result, "fts"), 1);
    assert_eq!(channel(&result, "vector"), 1);
    assert_eq!(
        result.hits.len(),
        2,
        "the windows select different documents"
    );
    assert!(
        (result.hits[0].score - result.hits[1].score).abs() < 1e-12,
        "both documents only have a rank-1 contribution"
    );
    assert_eq!(
        result.hits[0].item_id,
        newer.id(),
        "the newer item wins the updated_at tie-break"
    );

    // Equal timestamps now: the chunk id ascending is the final tie-break.
    let updated_older = store
        .item(older.id())
        .with_timestamps(base_time(), later(20))
        .expect("timestamps");
    store.update(&updated_older);
    let tied = searcher
        .search(
            "tiebreakneedle",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            None,
        )
        .expect("tied search");
    assert_eq!(tied.hits.len(), 2);
    assert!(tied.hits[0].chunk_id < tied.hits[1].chunk_id);
}

// ----------------------------------------------------------------------
// 11. collect_context budgets, per-item caps and citation numbering
// ----------------------------------------------------------------------
fn context_hit(item_id: ItemId, chunk_id: ChunkId, title: &str, snippet: &str) -> HybridHit {
    HybridHit {
        item_id,
        document_id: DocumentId::new_v7(),
        chunk_id,
        title: title.to_owned(),
        primary_type: ItemType::Note,
        category: Some("笔记".to_owned()),
        tags: vec!["tag".to_owned()],
        snippet: snippet.to_owned(),
        content: format!("{snippet} content"),
        score: 1.0,
        updated_at: base_time(),
        source_locator: None,
        cloud_policy: CloudPolicy::LocalOnly,
        security_level: SecurityLevel::Normal,
        fts_rank: Some(1),
        vector_rank: None,
        vector_similarity: None,
    }
}

fn chunk(value: u8) -> ChunkId {
    ChunkId::parse(
        &format!("123e4567-e89b-42d3-a456-4266141740{value:02x}"),
        "chunk_id",
    )
    .expect("chunk id")
}

#[test]
fn collect_context_caps_items_and_characters() {
    let store = Store::new();
    let searcher = default_searcher(&store);
    let item_a = ItemId::new_v7();
    let item_b = ItemId::new_v7();
    let hits = vec![
        context_hit(item_a, chunk(1), "Source title", "alpha snippet"),
        context_hit(item_a, chunk(2), "Source title", "beta snippet"),
        context_hit(item_a, chunk(3), "Source title", "gamma snippet"),
        context_hit(item_b, chunk(4), "Source title", "delta snippet"),
    ];

    let context = searcher
        .collect_context(&hits, 10_000, DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM)
        .expect("collect context");
    assert_eq!(
        context
            .iter()
            .map(|citation| citation.index)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(
        context
            .iter()
            .map(|citation| citation.chunk_id)
            .collect::<Vec<_>>(),
        vec![chunk(1), chunk(2), chunk(4)]
    );
    assert_eq!(context[0].item_id, item_a);
    assert_eq!(context[2].item_id, item_b);
    assert_eq!(context[0].title, "Source title");
    assert_eq!(context[0].snippet, "alpha snippet");
    assert_eq!(context[0].source_locator, None);

    let single = searcher
        .collect_context(&hits, 10_000, 1)
        .expect("collect context");
    assert_eq!(
        single
            .iter()
            .map(|citation| citation.chunk_id)
            .collect::<Vec<_>>(),
        vec![chunk(1), chunk(4)]
    );
    assert_eq!(
        single
            .iter()
            .map(|citation| citation.index)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );

    let first_cost = "Source title".chars().count() + "alpha snippet".chars().count();
    let budget = searcher
        .collect_context(&hits, first_cost + 1, 2)
        .expect("collect context");
    assert_eq!(budget.len(), 1);
    assert_eq!(budget[0].chunk_id, chunk(1));

    let truncated = searcher
        .collect_context(&hits, 20, 2)
        .expect("collect context");
    assert_eq!(truncated.len(), 1);
    assert_eq!(truncated[0].index, 1);
    assert!(
        truncated[0].title.chars().count() + truncated[0].snippet.chars().count() <= 20,
        "the first citation is truncated to the budget"
    );
    assert_eq!(truncated[0].snippet, "alpha sn");
    assert!(searcher
        .collect_context(&[], 10_000, 2)
        .expect("empty context")
        .is_empty());
}

#[test]
fn collect_context_counts_unicode_characters_not_bytes() {
    let store = Store::new();
    let searcher = default_searcher(&store);
    let hit = context_hit(ItemId::new_v7(), chunk(9), "会议纪要", "预算片段六字");
    // 4 title characters + 6 snippet characters = 10; a 6-character budget can
    // only keep 2 snippet characters, and must never slice a multi-byte char.
    let context = searcher
        .collect_context(&[hit], 6, 1)
        .expect("collect context");
    assert_eq!(context.len(), 1);
    assert_eq!(context[0].title, "会议纪要");
    assert_eq!(context[0].snippet, "预算");
    assert_eq!(
        context[0].title.chars().count() + context[0].snippet.chars().count(),
        6
    );
}

// ----------------------------------------------------------------------
// 12. Validation contract
// ----------------------------------------------------------------------
#[test]
fn search_rejects_invalid_queries_limits_and_modes() {
    let store = Store::new();
    let searcher = default_searcher(&store);

    let blank = searcher
        .search("   ", 10, SearchMode::Hybrid, &SearchFilters::none(), None)
        .expect_err("a blank query is invalid");
    assert_eq!(blank.code(), ErrorCode::InvalidQuery);

    let zero_limit = searcher
        .search("text", 0, SearchMode::Hybrid, &SearchFilters::none(), None)
        .expect_err("limit 0 is invalid");
    assert_eq!(zero_limit.code(), ErrorCode::ValidationError);
    assert_eq!(error_field(&zero_limit), Some("limit"));

    let zero_candidate = searcher
        .search(
            "text",
            10,
            SearchMode::Hybrid,
            &SearchFilters::none(),
            Some(0),
        )
        .expect_err("candidate_limit 0 is invalid");
    assert_eq!(zero_candidate.code(), ErrorCode::ValidationError);
    assert_eq!(error_field(&zero_candidate), Some("candidate_limit"));

    assert!(SearchMode::parse("semantic").is_err());
    assert_eq!(
        SearchMode::parse(" FTS ").expect("trimmed mode"),
        SearchMode::Fts
    );
    assert_eq!(
        SearchMode::parse("Vector").expect("case-insensitive mode"),
        SearchMode::Vector
    );
}

#[test]
fn constructor_and_context_budgets_reject_zero() {
    let store = Store::new();
    let embedder: Arc<dyn EmbeddingProvider> = Arc::new(HashingEmbedding::new());

    for (rrf_k, fts_limit, vector_limit, field) in [
        (0, 60, 60, "rrf_k"),
        (60, 0, 60, "fts_candidate_limit"),
        (60, 60, 0, "vector_candidate_limit"),
    ] {
        let error = HybridSearcher::with_config(
            Arc::clone(&store.db),
            Some(Arc::clone(&embedder)),
            rrf_k,
            fts_limit,
            vector_limit,
        )
        .err()
        .expect("zero settings are invalid");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error_field(&error), Some(field));
    }

    let searcher = default_searcher(&store);
    for (max_chars, per_item, field) in [(0, 2, "max_chars"), (6_000, 0, "max_chunks_per_item")] {
        let error = searcher
            .collect_context(&[], max_chars, per_item)
            .expect_err("zero budgets are invalid");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error_field(&error), Some(field));
    }
}
