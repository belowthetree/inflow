//! Integration tests for the vector index (`inflow_storage::vectors`).
//!
//! Every test runs on a throw-away data directory (`inflow_testkit::TempDataDir`)
//! and the only embedder is a deterministic in-process fake — there is no
//! network, no model download and no shared state between tests.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::json;
use uuid::Uuid;

use inflow_domain::enums::{ItemType, SecurityLevel};
use inflow_domain::error::{ErrorCode, IwError, Result};
use inflow_domain::ids::{ChunkId, DocumentId, ItemId};
use inflow_domain::retrieval::{SearchFilters, VectorHit};

use inflow_storage::db::Db;
use inflow_storage::item_vectors::{self, item_text_hash, ItemVector, ItemVectorQuery};
use inflow_storage::schema::GenerationStatus;
use inflow_storage::vectors::{
    self, add_embeddings, blob_to_vector, count_embeddings, delete_embeddings_for_item,
    search_vectors, vector_to_blob, Embedder, EmbeddingRow, GuardDecision, EMBEDDING_ACTIVE_KEY,
    EMBEDDING_LAST_ERROR_KEY,
};
use inflow_testkit::TempDataDir;

/// A fixed instant (2025-11-24T00:00:00Z in microseconds) so every fixture
/// timestamp is reproducible.
const NOW: i64 = 1_764_000_000_000_000;
/// One day in microseconds.
const DAY: i64 = 86_400_000_000;

/// Marker words the fake embedder knows. Each one lights exactly one axis, so a
/// test can predict similarity exactly instead of hoping a hash collides the
/// right way.
const MARKERS: [&str; 4] = ["向量", "天气", "会议", "日程"];

fn at(micros: i64) -> DateTime<Utc> {
    Utc.timestamp_micros(micros)
        .single()
        .expect("a valid instant")
}

fn to_storage(error: rusqlite::Error) -> IwError {
    IwError::storage(error.to_string())
}

// ----------------------------------------------------------------------
// Fake embedders
// ----------------------------------------------------------------------

/// Deterministic stand-in for a real provider.
///
/// `embed` maps each known marker word onto its own axis and L2-normalises the
/// result, so two texts that share a topic have similarity `1.0`, texts with
/// different topics `0.0`, and texts without any marker the zero vector (which
/// retrieval drops).
#[derive(Debug, Clone)]
struct TestEmbedder {
    provider: String,
    model: String,
    dimensions: u32,
    remote: bool,
}

impl TestEmbedder {
    fn new(dimensions: u32) -> Self {
        Self::named("test", &format!("test-v1-{dimensions}"), dimensions)
    }

    fn named(provider: &str, model: &str, dimensions: u32) -> Self {
        Self {
            provider: provider.to_owned(),
            model: model.to_owned(),
            dimensions,
            remote: false,
        }
    }

    /// Mark this fake as a provider that sends text off-machine.
    fn remote(mut self) -> Self {
        self.remote = true;
        self
    }
}

impl Embedder for TestEmbedder {
    fn provider_id(&self) -> &str {
        &self.provider
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn dimensions(&self) -> u32 {
        self.dimensions
    }

    fn is_remote(&self) -> bool {
        self.remote
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| marker_vector(text, self.dimensions))
            .collect())
    }
}

fn marker_vector(text: &str, dimensions: u32) -> Vec<f32> {
    let width = dimensions.max(1) as usize;
    let mut vector = vec![0.0f32; width];
    for (axis, marker) in MARKERS.iter().enumerate() {
        if axis < width && text.contains(marker) {
            vector[axis] = 1.0;
        }
    }
    let norm = vector
        .iter()
        .map(|component| component * component)
        .sum::<f32>()
        .sqrt();
    if norm > 0.0 {
        for component in &mut vector {
            *component /= norm;
        }
    }
    vector
}

/// A provider that only supports query embedding. Retrieval must call
/// `Embedder::embed_query`; document embedding during a search is a bug.
struct QueryOnlyEmbedder {
    inner: TestEmbedder,
}

impl Embedder for QueryOnlyEmbedder {
    fn provider_id(&self) -> &str {
        self.inner.provider_id()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn dimensions(&self) -> u32 {
        self.inner.dimensions()
    }

    fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Err(IwError::new(
            ErrorCode::EmbeddingProviderError,
            "search must not embed documents",
        ))
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        self.inner.embed_query(query)
    }
}

/// A provider that always fails, like a dead HTTP endpoint.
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

    fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Err(IwError::new(
            ErrorCode::EmbeddingProviderError,
            "provider exploded",
        ))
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

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
}

/// Builds a new chunk generation from a *second* connection while it embeds.
///
/// This is what a concurrent `index::rebuild` in another process looks like,
/// and it also proves the provider is called outside the write transaction:
/// the second connection could not commit while the writer lock were held.
struct ChunkRebuildEmbedder {
    path: std::path::PathBuf,
    dimensions: u32,
}

impl Embedder for ChunkRebuildEmbedder {
    fn provider_id(&self) -> &str {
        "chunk-rebuild"
    }

    fn model(&self) -> &str {
        "chunk-rebuild-v1"
    }

    fn dimensions(&self) -> u32 {
        self.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let competing = Db::open(&self.path).expect("a second connection");
        competing
            .write(|tx| {
                tx.execute(
                    "INSERT INTO index_generations(
                         generation, chunker_version, status, document_count,
                         chunk_count, created_at, completed_at)
                     VALUES (2, 'v2', 'ready', 0, 0, ?1, ?1)",
                    params![NOW],
                )
                .map_err(to_storage)?;
                Ok(())
            })
            .expect("a concurrent chunk rebuild");
        Ok(texts
            .iter()
            .map(|text| marker_vector(text, self.dimensions))
            .collect())
    }
}

// ----------------------------------------------------------------------
// Fixture
// ----------------------------------------------------------------------

/// A temporary database that removes itself after the test.
///
/// `db` is declared before `_dir` on purpose: fields drop in declaration order,
/// so the connection closes before the directory is deleted (Windows refuses to
/// remove a directory that still has an open file in it).
struct Store {
    db: Db,
    _dir: TempDataDir,
}

impl Store {
    /// An empty database without any chunk generation.
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open a temporary database");
        Self { db, _dir: dir }
    }

    /// A database with one `ready` chunk generation.
    fn with_chunk_generation() -> Self {
        let store = Self::new();
        store.create_chunk_generation(1);
        store
    }

    fn create_chunk_generation(&self, generation: i64) {
        self.db
            .write(|tx| {
                tx.execute(
                    "INSERT INTO index_generations(
                         generation, chunker_version, status, document_count,
                         chunk_count, created_at, completed_at)
                     VALUES (?1, 'v1', 'ready', 0, 0, ?2, ?2)",
                    params![generation, NOW],
                )
                .map_err(to_storage)?;
                Ok(())
            })
            .expect("create a chunk generation");
    }
}

/// One item/document/chunk triple to seed.
struct Doc {
    number: u128,
    title: String,
    content: String,
    heading: Option<String>,
    category: Option<String>,
    tags: Vec<String>,
    item_type: String,
    security_level: String,
    cloud_policy: String,
    updated_at: i64,
    deleted_at: Option<i64>,
    source_locator: Option<String>,
}

impl Doc {
    fn new(number: u128, title: &str, content: &str) -> Self {
        Self {
            number,
            title: title.to_owned(),
            content: content.to_owned(),
            heading: None,
            category: None,
            tags: Vec::new(),
            item_type: "note".to_owned(),
            security_level: "normal".to_owned(),
            cloud_policy: "local_only".to_owned(),
            updated_at: NOW,
            deleted_at: None,
            source_locator: None,
        }
    }

    #[must_use]
    fn heading(mut self, heading: &str) -> Self {
        self.heading = Some(heading.to_owned());
        self
    }

    #[must_use]
    fn category(mut self, category: &str) -> Self {
        self.category = Some(category.to_owned());
        self
    }

    #[must_use]
    fn tags(mut self, tags: &[&str]) -> Self {
        self.tags = tags.iter().map(|tag| (*tag).to_owned()).collect();
        self
    }

    #[must_use]
    fn item_type(mut self, item_type: &str) -> Self {
        self.item_type = item_type.to_owned();
        self
    }

    #[must_use]
    fn security(mut self, level: &str) -> Self {
        self.security_level = level.to_owned();
        self
    }

    /// Allow this item to leave the machine.
    #[must_use]
    fn cloud_allowed(mut self) -> Self {
        self.cloud_policy = "cloud_allowed".to_owned();
        self
    }

    #[must_use]
    fn updated_at(mut self, micros: i64) -> Self {
        self.updated_at = micros;
        self
    }

    #[must_use]
    fn deleted(mut self) -> Self {
        self.deleted_at = Some(NOW + DAY);
        self
    }

    #[must_use]
    fn located(mut self, locator: &str) -> Self {
        self.source_locator = Some(locator.to_owned());
        self
    }
}

/// The ids a seeded document ended up with.
struct Seeded {
    item: ItemId,
    document: DocumentId,
    chunk: ChunkId,
}

fn uuid_for(prefix: u128, number: u128) -> Uuid {
    Uuid::from_u128((prefix << 96) | number)
}

fn item_of(number: u128) -> ItemId {
    ItemId::from_uuid(uuid_for(1, number))
}

fn document_of(number: u128) -> DocumentId {
    DocumentId::from_uuid(uuid_for(2, number))
}

fn chunk_of(number: u128) -> ChunkId {
    ChunkId::from_uuid(uuid_for(3, number))
}

fn content_hash(number: u128) -> String {
    format!("{number:064x}")
}

fn seed_document(store: &Store, generation: i64, doc: &Doc) -> Seeded {
    let seeded = Seeded {
        item: item_of(doc.number),
        document: document_of(doc.number),
        chunk: chunk_of(doc.number),
    };
    let hash = content_hash(doc.number);
    let tags = serde_json::to_string(&doc.tags).expect("serialise tags");
    let length = i64::try_from(doc.content.chars().count()).expect("content length");
    store
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO items(
                     id, title, primary_type, security_level, cloud_policy,
                     current_revision, created_at, updated_at, category,
                     tags_json, deleted_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?7, ?8, ?9, ?10)",
                params![
                    seeded.item.to_string(),
                    doc.title,
                    doc.item_type,
                    doc.security_level,
                    doc.cloud_policy,
                    NOW,
                    doc.updated_at,
                    doc.category,
                    tags,
                    doc.deleted_at,
                ],
            )
            .map_err(to_storage)?;
            tx.execute(
                "INSERT INTO documents(
                     id, item_id, revision, canonical_text, parser_id,
                     parser_version, content_hash, created_at, source_locator)
                 VALUES (?1, ?2, 1, ?3, 'text', '1', ?4, ?5, ?6)",
                params![
                    seeded.document.to_string(),
                    seeded.item.to_string(),
                    doc.content,
                    hash,
                    NOW,
                    doc.source_locator,
                ],
            )
            .map_err(to_storage)?;
            tx.execute(
                "INSERT INTO chunks(
                     id, document_id, item_id, revision, generation, ordinal,
                     heading, content, content_hash, char_start, char_end,
                     chunker_version, created_at)
                 VALUES (?1, ?2, ?3, 1, ?4, 0, ?5, ?6, ?7, 0, ?8, 'v1', ?9)",
                params![
                    seeded.chunk.to_string(),
                    seeded.document.to_string(),
                    seeded.item.to_string(),
                    generation,
                    doc.heading,
                    doc.content,
                    hash,
                    length,
                    NOW,
                ],
            )
            .map_err(to_storage)?;
            Ok(())
        })
        .expect("seed a document");
    seeded
}

// ----------------------------------------------------------------------
// Low-level helpers
// ----------------------------------------------------------------------

/// Insert a `ready` embedding generation and point the metadata at it.
fn seed_embedding_generation(store: &Store, index_generation: i64, dimensions: u32) -> i64 {
    store
        .db
        .write(|tx| {
            let generation: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(generation), 0) + 1 FROM embedding_generations",
                    [],
                    |row| row.get(0),
                )
                .map_err(to_storage)?;
            tx.execute(
                "INSERT INTO embedding_generations(
                     generation, index_generation, provider_id, model, dimensions,
                     status, chunk_count, created_at, completed_at)
                 VALUES (?1, ?2, 'seed', 'seed-v1', ?3, 'ready', 0, ?4, ?4)",
                params![generation, index_generation, i64::from(dimensions), NOW],
            )
            .map_err(to_storage)?;
            tx.execute(
                "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![EMBEDDING_ACTIVE_KEY, generation.to_string()],
            )
            .map_err(to_storage)?;
            Ok(generation)
        })
        .expect("seed an embedding generation")
}

fn add_vector(store: &Store, generation: i64, number: u128, vector: Vec<f32>) {
    let row = EmbeddingRow {
        chunk_id: chunk_of(number),
        item_id: item_of(number),
        content_hash: content_hash(number),
        vector,
    };
    store
        .db
        .write(|tx| add_embeddings(tx, generation, std::slice::from_ref(&row)))
        .expect("add an embedding");
}

fn count(store: &Store, generation: i64) -> u64 {
    store
        .db
        .read(|connection| count_embeddings(connection, generation))
        .expect("count the stored vectors")
}

/// Read one stored item vector.
fn item_vector_of(store: &Store, item: ItemId) -> Option<ItemVector> {
    store
        .db
        .read(|connection| item_vectors::item_vector(connection, &item.to_string()))
        .expect("read an item vector")
}

/// Number of item vectors stored under one identity.
fn item_vector_count_for(store: &Store, provider: &str, model: &str, dimensions: u32) -> u64 {
    item_vectors::item_vector_count(&store.db, provider, model, dimensions)
        .expect("count item vectors")
}

/// Add one more chunk to an already seeded item/document, so an item can carry
/// several chunk vectors whose mean becomes its item vector.
fn seed_extra_chunk(
    store: &Store,
    generation: i64,
    seeded: &Seeded,
    number: u128,
    ordinal: i64,
    content: &str,
) -> (ChunkId, String) {
    let chunk = chunk_of(number);
    let hash = content_hash(number);
    let length = i64::try_from(content.chars().count()).expect("content length");
    store
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO chunks(
                     id, document_id, item_id, revision, generation, ordinal,
                     content, content_hash, char_start, char_end, chunker_version, created_at)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, 0, ?8, 'v1', ?9)",
                params![
                    chunk.to_string(),
                    seeded.document.to_string(),
                    seeded.item.to_string(),
                    generation,
                    ordinal,
                    content,
                    hash,
                    length,
                    NOW,
                ],
            )
            .map_err(to_storage)?;
            Ok(())
        })
        .expect("seed an extra chunk");
    (chunk, hash)
}

/// Add one chunk vector for an explicit `(chunk, item, hash)` triple.
fn add_chunk_vector(
    store: &Store,
    generation: i64,
    chunk: ChunkId,
    item: ItemId,
    content_hash: &str,
    vector: Vec<f32>,
) {
    let row = EmbeddingRow {
        chunk_id: chunk,
        item_id: item,
        content_hash: content_hash.to_owned(),
        vector,
    };
    store
        .db
        .write(|tx| add_embeddings(tx, generation, std::slice::from_ref(&row)))
        .expect("add a chunk embedding");
}

fn stored_vector(store: &Store, chunk: ChunkId, generation: i64) -> Vec<f32> {
    let blob: Vec<u8> = store
        .db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT vector FROM chunk_embeddings
                     WHERE chunk_id = ?1 AND generation = ?2",
                    params![chunk.to_string(), generation],
                    |row| row.get(0),
                )
                .map_err(to_storage)
        })
        .expect("read the stored vector");
    blob_to_vector(&blob).expect("decode the stored vector")
}

/// `(content_hash, dimensions)` of one stored row.
fn stored_metadata(store: &Store, chunk: ChunkId, generation: i64) -> (String, i64) {
    store
        .db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT content_hash, dimensions FROM chunk_embeddings
                     WHERE chunk_id = ?1 AND generation = ?2",
                    params![chunk.to_string(), generation],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .map_err(to_storage)
        })
        .expect("read the stored metadata")
}

fn generation_rows(store: &Store) -> Vec<(i64, String)> {
    store
        .db
        .read(|connection| {
            let mut statement = connection
                .prepare("SELECT generation, status FROM embedding_generations ORDER BY generation")
                .map_err(to_storage)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(to_storage)?;
            let mut collected = Vec::new();
            for row in rows {
                collected.push(row.map_err(to_storage)?);
            }
            Ok(collected)
        })
        .expect("read the embedding generations")
}

fn metadata(store: &Store, key: &str) -> Option<String> {
    store
        .db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT value FROM app_metadata WHERE key = ?1",
                    params![key],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(to_storage)
        })
        .expect("read app_metadata")
}

fn active(store: &Store) -> i64 {
    store
        .db
        .read(vectors::active_generation)
        .expect("read the active embedding generation")
}

fn try_search(
    store: &Store,
    query: &[f32],
    generation: i64,
    index_generation: i64,
    limit: u32,
    filters: &SearchFilters,
) -> Result<Vec<VectorHit>> {
    store.db.read(|connection| {
        search_vectors(
            connection,
            query,
            generation,
            index_generation,
            limit,
            filters,
        )
    })
}

fn search(
    store: &Store,
    query: &[f32],
    generation: i64,
    index_generation: i64,
    limit: u32,
    filters: &SearchFilters,
) -> Vec<VectorHit> {
    try_search(store, query, generation, index_generation, limit, filters)
        .expect("search the vector index")
}

fn ids(hits: &[VectorHit]) -> Vec<ItemId> {
    hits.iter().map(|hit| hit.item_id()).collect()
}

fn filter_category(category: &str) -> SearchFilters {
    SearchFilters::builder()
        .category(Some(category))
        .expect("category")
        .build()
        .expect("filters")
}

fn filter_tags(tags: &[&str]) -> SearchFilters {
    let owned: Vec<String> = tags.iter().map(|tag| (*tag).to_owned()).collect();
    SearchFilters::builder()
        .tags(&owned)
        .expect("tags")
        .build()
        .expect("filters")
}

fn filter_type(item_type: ItemType) -> SearchFilters {
    SearchFilters::builder()
        .item_type(item_type)
        .build()
        .expect("filters")
}

fn filter_security(level: SecurityLevel) -> SearchFilters {
    SearchFilters::builder()
        .security_level(level)
        .expect("security level")
        .build()
        .expect("filters")
}

fn filter_window(after: Option<i64>, before: Option<i64>) -> SearchFilters {
    let mut builder = SearchFilters::builder();
    if let Some(after) = after {
        builder = builder.updated_after(at(after));
    }
    if let Some(before) = before {
        builder = builder.updated_before(at(before));
    }
    builder.build().expect("filters")
}

fn corrupt_blob(store: &Store, chunk: ChunkId, generation: i64, bytes: &[u8]) {
    store
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE chunk_embeddings SET vector = ?1
                 WHERE chunk_id = ?2 AND generation = ?3",
                params![bytes, chunk.to_string(), generation],
            )
            .map_err(to_storage)?;
            Ok(())
        })
        .expect("corrupt a stored vector");
}

fn override_dimensions(store: &Store, chunk: ChunkId, generation: i64, dimensions: i64) {
    store
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE chunk_embeddings SET dimensions = ?1
                 WHERE chunk_id = ?2 AND generation = ?3",
                params![dimensions, chunk.to_string(), generation],
            )
            .map_err(to_storage)?;
            Ok(())
        })
        .expect("override the stored dimensions");
}

fn set_item(store: &Store, item: ItemId, assignment: &str) {
    store
        .db
        .write(|tx| {
            tx.execute(
                &format!("UPDATE items SET {assignment} WHERE id = ?1"),
                params![item.to_string()],
            )
            .map_err(to_storage)?;
            Ok(())
        })
        .expect("update an item");
}

// ----------------------------------------------------------------------
// 1. BLOB codec
// ----------------------------------------------------------------------

#[test]
fn blob_round_trips_through_little_endian_floats() {
    let vector = vec![0.5f32, -1.25, 0.0, 1.0];
    let blob = vector_to_blob(&vector);
    assert_eq!(blob.len(), 16);
    assert_eq!(blob_to_vector(&blob).expect("decode"), vector);

    // Little-endian, IEEE-754 single precision, no padding.
    assert_eq!(
        vector_to_blob(&[0.5]),
        vec![0x00, 0x00, 0x00, 0x3F],
        "0.5 must be 0x3F000000 stored little-endian"
    );
    assert_eq!(
        vector_to_blob(&[-2.0]),
        vec![0x00, 0x00, 0x00, 0xC0],
        "-2.0 must be 0xC0000000 stored little-endian"
    );
    // Exactly what Python's struct.pack("<2f", 0.5, -2.0) produces.
    assert_eq!(
        vector_to_blob(&[0.5, -2.0]),
        vec![0x00, 0x00, 0x00, 0x3F, 0x00, 0x00, 0x00, 0xC0]
    );
    assert_eq!(
        blob_to_vector(&[0x00, 0x00, 0x00, 0x3F]).expect("decode"),
        vec![0.5]
    );
}

#[test]
fn blob_decoding_rejects_corrupt_lengths() {
    for blob in [
        Vec::new(),
        vec![0u8],
        vec![1u8, 2],
        vec![1u8, 2, 3],
        vec![1u8, 2, 3, 4, 5],
    ] {
        let error = blob_to_vector(&blob).expect_err("must reject");
        assert_eq!(error.code(), ErrorCode::EmbeddingError, "blob {blob:?}");
    }
}

#[test]
fn empty_vector_encodes_empty_and_is_never_read_back() {
    let blob = vector_to_blob(&[]);
    assert!(blob.is_empty(), "an empty vector has no bytes");
    // The schema forbids zero dimensions, so an empty BLOB can only be corrupt
    // data; the decoder rejects it exactly like the legacy Python decoder.
    assert_eq!(
        blob_to_vector(&blob).expect_err("empty is corrupt").code(),
        ErrorCode::EmbeddingError
    );
}

// ----------------------------------------------------------------------
// 2. add / delete / count
// ----------------------------------------------------------------------

#[test]
fn add_embeddings_is_idempotent_per_chunk_and_generation() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let generation = seed_embedding_generation(&store, 1, 4);

    let first = EmbeddingRow {
        chunk_id: chunk_of(1),
        item_id: item_of(1),
        content_hash: content_hash(1),
        vector: vec![1.0, 0.0, 0.0, 0.0],
    };
    let written = store
        .db
        .write(|tx| add_embeddings(tx, generation, std::slice::from_ref(&first)))
        .expect("first write");
    assert_eq!(written, 1);
    assert_eq!(count(&store, generation), 1);

    // Same (chunk_id, generation): UPDATE, not a second row.
    let second = EmbeddingRow {
        vector: vec![0.0, 1.0, 0.0, 0.0],
        ..first
    };
    store
        .db
        .write(|tx| add_embeddings(tx, generation, std::slice::from_ref(&second)))
        .expect("second write");
    assert_eq!(count(&store, generation), 1, "no duplicate row");
    assert_eq!(
        stored_vector(&store, chunk_of(1), generation),
        vec![0.0, 1.0, 0.0, 0.0],
        "the second write must win"
    );
    assert_eq!(
        stored_metadata(&store, chunk_of(1), generation),
        (content_hash(1), 4),
        "the row records the chunk hash and the vector width"
    );
}

#[test]
fn add_embeddings_rejects_a_dimension_mismatch() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let generation = seed_embedding_generation(&store, 1, 4);

    let row = EmbeddingRow {
        chunk_id: chunk_of(1),
        item_id: item_of(1),
        content_hash: content_hash(1),
        vector: vec![1.0, 0.0, 0.0],
    };
    let error = store
        .db
        .write(|tx| add_embeddings(tx, generation, &[row]))
        .expect_err("a 3-component vector must not fit a 4-dimension generation");
    assert_eq!(error.code(), ErrorCode::EmbeddingDimensionMismatch);
    assert_eq!(error.details()["expected"], json!(4));
    assert_eq!(error.details()["actual"], json!(3));
    assert_eq!(count(&store, generation), 0, "nothing may be written");
}

#[test]
fn add_embeddings_requires_a_known_generation() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let row = EmbeddingRow {
        chunk_id: chunk_of(1),
        item_id: item_of(1),
        content_hash: content_hash(1),
        vector: vec![1.0, 0.0, 0.0, 0.0],
    };
    let error = store
        .db
        .write(|tx| add_embeddings(tx, 99, &[row]))
        .expect_err("an unknown generation must be rejected");
    assert_eq!(error.code(), ErrorCode::EmbeddingUnavailable);
    assert_eq!(count(&store, 99), 0);
}

#[test]
fn delete_embeddings_for_item_can_target_one_generation() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let first = seed_embedding_generation(&store, 1, 4);
    let second = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, first, 1, vec![1.0, 0.0, 0.0, 0.0]);
    add_vector(&store, second, 1, vec![1.0, 0.0, 0.0, 0.0]);
    assert_eq!(count(&store, first), 1);
    assert_eq!(count(&store, second), 1);

    let deleted = store
        .db
        .write(|tx| delete_embeddings_for_item(tx, item_of(1), Some(first)))
        .expect("delete one generation");
    assert_eq!(deleted, 1);
    assert_eq!(count(&store, first), 0);
    assert_eq!(count(&store, second), 1, "other generations must survive");

    let deleted = store
        .db
        .write(|tx| delete_embeddings_for_item(tx, item_of(1), None))
        .expect("delete every generation");
    assert_eq!(deleted, 1);
    assert_eq!(count(&store, second), 0);
}

// ----------------------------------------------------------------------
// 3. search_vectors
// ----------------------------------------------------------------------

#[test]
fn search_vectors_orders_by_similarity_and_honours_the_limit() {
    let store = Store::with_chunk_generation();
    for number in 1..=4 {
        seed_document(&store, 1, &Doc::new(number, "文档", "内容"));
    }
    let generation = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, generation, 1, vec![1.0, 0.0, 0.0, 0.0]);
    add_vector(&store, generation, 2, vec![0.7, 0.7, 0.0, 0.0]);
    // Orthogonal and opposite vectors are not hits.
    add_vector(&store, generation, 3, vec![0.0, 1.0, 0.0, 0.0]);
    add_vector(&store, generation, 4, vec![-1.0, 0.0, 0.0, 0.0]);

    let query = [1.0f32, 0.0, 0.0, 0.0];
    let hits = search(&store, &query, generation, 1, 10, &SearchFilters::none());
    assert_eq!(ids(&hits), vec![item_of(1), item_of(2)]);
    assert!(hits[0].similarity() > hits[1].similarity());
    assert!(hits[1].similarity() > 0.0);

    let limited = search(&store, &query, generation, 1, 1, &SearchFilters::none());
    assert_eq!(ids(&limited), vec![item_of(1)], "limit must truncate");

    assert!(
        search(&store, &query, generation, 1, 0, &SearchFilters::none()).is_empty(),
        "limit 0 is an empty result, not an error"
    );
    let error = try_search(&store, &[], generation, 1, 10, &SearchFilters::none())
        .expect_err("an empty query vector is a programming error");
    assert_eq!(error.code(), ErrorCode::EmbeddingError);
}

#[test]
fn search_vectors_breaks_ties_by_chunk_id() {
    let store = Store::with_chunk_generation();
    for number in 1..=2 {
        seed_document(&store, 1, &Doc::new(number, "文档", "内容"));
    }
    let generation = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, generation, 2, vec![1.0, 0.0, 0.0, 0.0]);
    add_vector(&store, generation, 1, vec![1.0, 0.0, 0.0, 0.0]);

    let hits = search(
        &store,
        &[1.0, 0.0, 0.0, 0.0],
        generation,
        1,
        10,
        &SearchFilters::none(),
    );
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].similarity(), hits[1].similarity());
    assert_eq!(
        hits.iter().map(|hit| hit.chunk_id()).collect::<Vec<_>>(),
        vec![chunk_of(1), chunk_of(2)],
        "equal similarity is ordered by chunk id"
    );
}

#[test]
fn search_vectors_reports_the_hit_metadata() {
    let store = Store::with_chunk_generation();
    let seeded = seed_document(
        &store,
        1,
        &Doc::new(1, "标题", "向量召回的正文。")
            .heading("小标题")
            .located("p.3"),
    );
    let generation = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, generation, 1, vec![1.0, 0.0, 0.0, 0.0]);

    let hits = search(
        &store,
        &[1.0, 0.0, 0.0, 0.0],
        generation,
        1,
        10,
        &SearchFilters::none(),
    );
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.chunk_id(), seeded.chunk);
    assert_eq!(hit.item_id(), seeded.item);
    assert_eq!(hit.document_id(), seeded.document);
    assert_eq!(hit.title(), "标题");
    assert_eq!(hit.content(), "向量召回的正文。");
    assert_eq!(hit.source_locator(), Some("p.3"));
    assert_eq!(hit.primary_type(), ItemType::Note);
    assert_eq!(hit.security_level(), SecurityLevel::Normal);
    assert_eq!(hit.tags(), &[] as &[String]);
    assert!((hit.similarity() - 1.0).abs() < 1e-9);
}

#[test]
fn search_vectors_never_leaks_across_generations() {
    let store = Store::with_chunk_generation();
    for number in 1..=3 {
        seed_document(&store, 1, &Doc::new(number, "文档", "内容"));
    }
    let first = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, first, 1, vec![1.0, 0.0, 0.0, 0.0]);
    add_vector(&store, first, 2, vec![1.0, 0.0, 0.0, 0.0]);
    let second = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, second, 3, vec![1.0, 0.0, 0.0, 0.0]);

    let query = [1.0f32, 0.0, 0.0, 0.0];
    let first_hits = search(&store, &query, first, 1, 10, &SearchFilters::none());
    assert_eq!(ids(&first_hits), vec![item_of(1), item_of(2)]);
    let second_hits = search(&store, &query, second, 1, 10, &SearchFilters::none());
    assert_eq!(ids(&second_hits), vec![item_of(3)]);
    assert_eq!(count(&store, first), 2);
    assert_eq!(count(&store, second), 1);

    // A generation bound to a different chunk generation is not searched.
    assert!(
        search(&store, &query, first, 2, 10, &SearchFilters::none()).is_empty(),
        "chunks of another index generation must not match"
    );
}

#[test]
fn search_vectors_skips_corrupt_rows_without_failing() {
    let store = Store::with_chunk_generation();
    for number in 1..=3 {
        seed_document(&store, 1, &Doc::new(number, "文档", "内容"));
    }
    let generation = seed_embedding_generation(&store, 1, 4);
    for number in 1..=3 {
        add_vector(&store, generation, number, vec![1.0, 0.0, 0.0, 0.0]);
    }
    corrupt_blob(&store, chunk_of(2), generation, &[1, 2, 3]);
    override_dimensions(&store, chunk_of(3), generation, 8);

    let hits = search(
        &store,
        &[1.0, 0.0, 0.0, 0.0],
        generation,
        1,
        10,
        &SearchFilters::none(),
    );
    assert_eq!(
        ids(&hits),
        vec![item_of(1)],
        "a truncated BLOB and a foreign dimension must be skipped, not fatal"
    );
}

#[test]
fn search_vectors_excludes_deleted_and_secret_items() {
    let store = Store::with_chunk_generation();
    for number in 1..=3 {
        seed_document(&store, 1, &Doc::new(number, "文档", "内容"));
    }
    let generation = seed_embedding_generation(&store, 1, 4);
    for number in 1..=3 {
        add_vector(&store, generation, number, vec![1.0, 0.0, 0.0, 0.0]);
    }
    let query = [1.0f32, 0.0, 0.0, 0.0];
    assert_eq!(
        ids(&search(
            &store,
            &query,
            generation,
            1,
            10,
            &SearchFilters::none()
        )),
        vec![item_of(1), item_of(2), item_of(3)]
    );

    set_item(&store, item_of(1), "deleted_at = 1764000086400000");
    assert_eq!(
        ids(&search(
            &store,
            &query,
            generation,
            1,
            10,
            &SearchFilters::none()
        )),
        vec![item_of(2), item_of(3)],
        "a deleted item is never a hit"
    );

    set_item(&store, item_of(2), "security_level = 'secret'");
    assert_eq!(
        ids(&search(
            &store,
            &query,
            generation,
            1,
            10,
            &SearchFilters::none()
        )),
        vec![item_of(3)],
        "secret items are never a hit"
    );
}

#[test]
fn search_vectors_applies_every_filter() {
    let store = Store::with_chunk_generation();
    seed_document(
        &store,
        1,
        &Doc::new(1, "会议纪要", "向量召回的会议记录。")
            .category("笔记")
            .tags(&["会议", "评审"]),
    );
    seed_document(
        &store,
        1,
        &Doc::new(2, "网页", "向量召回的网页。")
            .category("文档")
            .tags(&["旅游"])
            .item_type("webpage")
            .updated_at(NOW + DAY),
    );
    seed_document(
        &store,
        1,
        &Doc::new(3, "私有笔记", "向量召回的私有记录。")
            .category("笔记")
            .tags(&["会议"])
            .security("private")
            .updated_at(NOW + 2 * DAY),
    );
    let generation = seed_embedding_generation(&store, 1, 4);
    for number in 1..=3 {
        add_vector(&store, generation, number, vec![1.0, 0.0, 0.0, 0.0]);
    }
    let query = [1.0f32, 0.0, 0.0, 0.0];
    let with = |filters: &SearchFilters| -> Vec<ItemId> {
        ids(&search(&store, &query, generation, 1, 10, filters))
    };

    assert_eq!(with(&filter_category("笔记")), vec![item_of(1), item_of(3)]);
    assert_eq!(with(&filter_category("不存在")), Vec::<ItemId>::new());
    assert_eq!(with(&filter_tags(&["会议"])), vec![item_of(1), item_of(3)]);
    assert_eq!(
        with(&filter_tags(&["会议", "评审"])),
        vec![item_of(1)],
        "every tag must be present"
    );
    assert_eq!(
        with(&filter_type(ItemType::Note)),
        vec![item_of(1), item_of(3)]
    );
    assert_eq!(with(&filter_type(ItemType::Webpage)), vec![item_of(2)]);
    assert_eq!(
        with(&filter_security(SecurityLevel::Private)),
        vec![item_of(3)]
    );
    assert_eq!(
        with(&filter_security(SecurityLevel::Normal)),
        vec![item_of(1), item_of(2)]
    );
    assert_eq!(
        with(&filter_window(Some(NOW + DAY), None)),
        vec![item_of(2), item_of(3)],
        "updated_after is inclusive"
    );
    assert_eq!(
        with(&filter_window(None, Some(NOW + DAY))),
        vec![item_of(1), item_of(2)],
        "updated_before is inclusive"
    );
    assert_eq!(
        with(&filter_window(Some(NOW + DAY), Some(NOW + 2 * DAY))),
        vec![item_of(2), item_of(3)]
    );
}

// ----------------------------------------------------------------------
// 4. Status and generation lifecycle
// ----------------------------------------------------------------------

#[test]
fn status_without_a_generation_reports_nothing_usable() {
    let store = Store::with_chunk_generation();
    let status = vectors::status(&store.db).expect("status");
    assert_eq!(status.generation, 0);
    assert_eq!(status.index_generation, 1);
    assert_eq!(status.status, GenerationStatus::Failed);
    assert_eq!(status.chunk_count, 0);
    assert_eq!(status.dimensions, 0);
    assert!(status.provider_id.is_empty());
    assert!(status.created_at.is_none());
    assert!(status.completed_at.is_none());
    assert!(status.last_error.is_none());
    assert_eq!(active(&store), 0);
    assert!(!vectors::is_usable(&store.db).expect("usable"));

    // Nothing is chunked yet, so `ensure_current` must not even try, and must
    // not record a spurious error on a brand-new database.
    let empty = Store::new();
    let status = vectors::ensure_current(&empty.db, &TestEmbedder::new(4)).expect("ensure");
    assert_eq!(status.generation, 0);
    assert!(status.last_error.is_none());
    assert_eq!(
        vectors::pending_items(&empty.db, 10).expect("pending"),
        Vec::<ItemId>::new()
    );
}

#[test]
fn rebuild_builds_a_ready_generation_and_stores_every_chunk() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    for (number, text) in [
        (1, "向量召回：使用嵌入向量进行语义召回。"),
        (2, "今天天气很好，适合散步。"),
        (3, "会议纪要：评审要点。"),
    ] {
        seed_document(&store, 1, &Doc::new(number, "文档", text));
    }

    let status = vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert_eq!(status.status, GenerationStatus::Ready);
    assert_eq!(status.generation, 1);
    assert_eq!(status.index_generation, 1);
    assert_eq!(status.chunk_count, 3);
    assert_eq!(status.provider_id, "test");
    assert_eq!(status.model, "test-v1-4");
    assert_eq!(status.dimensions, 4);
    assert!(status.created_at.is_some());
    assert!(status.completed_at.is_some());
    assert!(status.last_error.is_none());

    assert_eq!(vectors::status(&store.db).expect("status"), status);
    assert_eq!(active(&store), 1);
    assert!(vectors::is_usable(&store.db).expect("usable"));
    assert_eq!(count(&store, 1), 3);
    assert_eq!(generation_rows(&store), vec![(1, "ready".to_owned())]);
    assert_eq!(metadata(&store, EMBEDDING_ACTIVE_KEY), Some("1".to_owned()));
    assert_eq!(metadata(&store, EMBEDDING_LAST_ERROR_KEY), None);
}

#[test]
fn remote_rebuild_skips_local_only_items_and_scopes_progress() {
    let store = Store::with_chunk_generation();
    let remote = TestEmbedder::new(4).remote();
    let _cloud = seed_document(
        &store,
        1,
        &Doc::new(1, "云端", "向量召回：这条允许离开本机。").cloud_allowed(),
    );
    let local = seed_document(
        &store,
        1,
        &Doc::new(2, "本地", "天气很好：这条只允许本地处理。"),
    );

    let status = vectors::rebuild(&store.db, &remote).expect("remote rebuild");
    assert_eq!(status.status, GenerationStatus::Ready);
    assert_eq!(status.chunk_count, 1);
    assert_eq!(count(&store, status.generation), 1);

    let scoped = vectors::progress_for(&store.db, true).expect("scoped progress");
    assert_eq!(scoped.expected_chunk_count, 1);
    assert_eq!(scoped.pending_chunks, 0);

    let all = vectors::progress_for(&store.db, false).expect("all progress");
    assert_eq!(all.expected_chunk_count, 2);
    assert_eq!(all.pending_chunks, 1);

    assert_eq!(
        vectors::pending_items_for(&store.db, 10, true).expect("scoped pending"),
        Vec::new()
    );
    assert_eq!(
        vectors::pending_items_for(&store.db, 10, false).expect("all pending"),
        vec![local.item]
    );
}

#[test]
fn rebuild_reports_monotonic_chunk_progress() {
    let store = Store::with_chunk_generation();
    for (number, text) in [
        (1, "向量召回：使用嵌入向量进行语义召回。"),
        (2, "今天天气很好，适合散步。"),
        (3, "会议纪要：评审要点。"),
    ] {
        seed_document(&store, 1, &Doc::new(number, "文档", text));
    }

    let mut seen = Vec::new();
    let mut on_progress = |done: usize, total: usize| seen.push((done, total));
    let status = vectors::rebuild_with_progress(&store.db, &TestEmbedder::new(4), &mut on_progress)
        .expect("rebuild with progress");

    assert_eq!(status.chunk_count, 3);
    assert_eq!(seen.first(), Some(&(0, 3)));
    assert_eq!(seen.last(), Some(&(3, 3)));
    assert!(seen.windows(2).all(|pair| pair[0].0 <= pair[1].0));
}

#[test]
fn rebuild_only_embeds_visible_current_revision_chunks() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "可见", "向量召回的可见内容。"));
    seed_document(
        &store,
        1,
        &Doc::new(2, "已删除", "向量召回的删除内容。").deleted(),
    );
    seed_document(
        &store,
        1,
        &Doc::new(3, "秘密", "向量召回的机密内容。").security("secret"),
    );

    let status = vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert_eq!(
        status.chunk_count, 1,
        "deleted and secret chunks are skipped"
    );
    assert_eq!(count(&store, status.generation), 1);
    assert_eq!(
        vectors::search_text(&store.db, &embedder, "向量", 10, &SearchFilters::none())
            .expect("search")
            .len(),
        1
    );
}

#[test]
fn ensure_current_is_idempotent_and_rebuilds_on_a_provider_change() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let four = TestEmbedder::new(4);
    let first = vectors::rebuild(&store.db, &four).expect("first rebuild");

    let again = vectors::ensure_current(&store.db, &four).expect("ensure");
    assert_eq!(again, first, "an identical provider needs no rebuild");
    assert_eq!(generation_rows(&store).len(), 1);

    let eight = TestEmbedder::new(8);
    let changed = vectors::ensure_current(&store.db, &eight).expect("rebuild for 8");
    assert!(changed.generation > first.generation);
    assert_eq!(changed.dimensions, 8);
    assert_eq!(changed.model, "test-v1-8");
    assert_eq!(changed.index_generation, 1);
    assert_eq!(changed.chunk_count, 1);
    assert_eq!(
        generation_rows(&store).len(),
        2,
        "the previous generation is kept for rollback"
    );
    assert_eq!(
        metadata(&store, EMBEDDING_ACTIVE_KEY),
        Some(changed.generation.to_string())
    );

    // A third identity change prunes anything older than the previous one.
    let sixteen = TestEmbedder::new(16);
    let third = vectors::ensure_current(&store.db, &sixteen).expect("rebuild for 16");
    assert_eq!(
        generation_rows(&store),
        vec![
            (third.generation - 1, "ready".to_owned()),
            (third.generation, "ready".to_owned()),
        ]
    );

    // The same dimensions under a different provider name is also a change.
    let renamed = TestEmbedder::named("other", "test-v1-16", 16);
    let renamed_status = vectors::ensure_current(&store.db, &renamed).expect("rebuild for other");
    assert!(renamed_status.generation > third.generation);
    assert_eq!(renamed_status.provider_id, "other");
}

#[test]
fn ensure_current_rebuilds_after_a_chunk_generation_change() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let first = vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert_eq!(first.index_generation, 1);

    // A chunk rebuild produces generation 2; the embedding generation is now
    // bound to a generation retrieval no longer reads.
    store.create_chunk_generation(2);
    seed_document(&store, 2, &Doc::new(2, "会议", "会议纪要内容。"));
    assert!(!vectors::is_usable(&store.db).expect("usable"));
    assert!(vectors::pending_items(&store.db, 10)
        .expect("pending")
        .is_empty());

    let current = vectors::ensure_current(&store.db, &embedder).expect("ensure");
    assert_eq!(current.index_generation, 2);
    assert_eq!(current.chunk_count, 1);
    assert!(current.generation > first.generation);
    assert!(vectors::is_usable(&store.db).expect("usable"));
    assert_eq!(count(&store, current.generation), 1);
}

#[test]
fn rebuild_marks_residual_building_generations_failed() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    // A row left behind by a process that died mid-build.
    store
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO embedding_generations(
                     generation, index_generation, provider_id, model, dimensions,
                     status, chunk_count, created_at)
                 VALUES (7, 1, 'stale', 'stale-v1', 4, 'building', 0, ?1)",
                params![NOW],
            )
            .map_err(to_storage)?;
            Ok(())
        })
        .expect("insert a residual building generation");

    let status = vectors::rebuild(&store.db, &TestEmbedder::new(4)).expect("rebuild");
    assert_eq!(status.generation, 8, "the next number is still max + 1");
    assert_eq!(status.status, GenerationStatus::Ready);
    assert_eq!(
        generation_rows(&store),
        vec![(7, "failed".to_owned()), (8, "ready".to_owned())]
    );
    let completed: Option<i64> = store
        .db
        .read(|connection| {
            connection
                .query_row(
                    "SELECT completed_at FROM embedding_generations WHERE generation = 7",
                    [],
                    |row| row.get(0),
                )
                .map_err(to_storage)
        })
        .expect("completed_at");
    assert!(completed.is_some(), "abandoning a build records when");
}

#[test]
fn rebuild_requires_a_chunk_generation() {
    let store = Store::new();
    let error =
        vectors::rebuild(&store.db, &TestEmbedder::new(4)).expect_err("there is nothing to embed");
    assert_eq!(error.code(), ErrorCode::VectorIndexUnavailable);
    assert!(
        generation_rows(&store).is_empty(),
        "a rejected rebuild must not create a generation"
    );
}

#[test]
fn rebuild_rejects_an_incomplete_provider_identity() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    for embedder in [
        TestEmbedder::named("", "m", 4),
        TestEmbedder::named("p", "", 4),
        TestEmbedder::named("p", "m", 0),
    ] {
        let error = vectors::rebuild(&store.db, &embedder).expect_err("incomplete identity");
        assert_eq!(error.code(), ErrorCode::EmbeddingUnavailable);
    }
    assert!(generation_rows(&store).is_empty());
}

// ----------------------------------------------------------------------
// 5. Incremental indexing
// ----------------------------------------------------------------------

#[test]
fn index_pending_only_touches_items_without_vectors() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    // Without a bound generation there is nothing to backfill into.
    assert!(vectors::pending_items(&store.db, 10)
        .expect("pending")
        .is_empty());

    let status = vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert!(vectors::pending_items(&store.db, 10)
        .expect("pending")
        .is_empty());

    seed_document(&store, 1, &Doc::new(2, "会议", "会议纪要内容。"));
    seed_document(&store, 1, &Doc::new(3, "天气", "今天天气很好。"));
    assert_eq!(
        vectors::pending_items(&store.db, 10).expect("pending"),
        vec![item_of(2), item_of(3)]
    );
    assert_eq!(
        vectors::pending_items(&store.db, 1).expect("pending"),
        vec![item_of(2)],
        "limit applies to the item list"
    );
    assert!(vectors::pending_items(&store.db, 0)
        .expect("pending")
        .is_empty());

    let written = vectors::index_pending(&store.db, &embedder, 10).expect("index pending");
    assert_eq!(written, 2);
    assert!(vectors::pending_items(&store.db, 10)
        .expect("pending")
        .is_empty());
    let after = vectors::status(&store.db).expect("status");
    assert_eq!(after.generation, status.generation);
    assert_eq!(after.chunk_count, status.chunk_count + 2);
    assert_eq!(count(&store, after.generation), after.chunk_count);

    // Deleted items are never pending.
    seed_document(
        &store,
        1,
        &Doc::new(4, "已删除", "向量召回的删除内容。").deleted(),
    );
    assert!(vectors::pending_items(&store.db, 10)
        .expect("pending")
        .is_empty());
}

#[test]
fn index_document_is_idempotent_and_scoped_to_the_item() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let status = vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert_eq!(status.chunk_count, 1);

    let second = seed_document(&store, 1, &Doc::new(2, "会议", "会议纪要内容。"));
    let first = vectors::index_document(&store.db, &embedder, second.document).expect("first");
    assert_eq!(first, 1);
    assert_eq!(count(&store, status.generation), 2);

    let again = vectors::index_document(&store.db, &embedder, second.document).expect("second");
    assert_eq!(again, 1);
    assert_eq!(
        count(&store, status.generation),
        2,
        "re-indexing a document must not duplicate rows"
    );
    assert_eq!(
        vectors::status(&store.db).expect("status").chunk_count,
        2,
        "the generation count is refreshed after an incremental write"
    );

    // The incremental vector is searchable right away.
    let hits = vectors::search_text(&store.db, &embedder, "会议", 10, &SearchFilters::none())
        .expect("search");
    assert_eq!(ids(&hits), vec![second.item]);
}

#[test]
fn incremental_writes_with_unknown_ids_are_no_ops() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    vectors::rebuild(&store.db, &embedder).expect("rebuild");

    assert_eq!(
        vectors::index_document(&store.db, &embedder, document_of(99)).expect("unknown document"),
        0
    );
    assert_eq!(
        vectors::index_item(&store.db, &embedder, item_of(99)).expect("unknown item"),
        0
    );
}

#[test]
fn search_text_ranks_the_topical_chunk_first() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    let vector = seed_document(
        &store,
        1,
        &Doc::new(1, "向量召回方案", "向量召回：使用嵌入向量进行语义召回。"),
    );
    let weather = seed_document(
        &store,
        1,
        &Doc::new(2, "天气记录", "今天天气很好，适合散步。"),
    );
    let meeting = seed_document(
        &store,
        1,
        &Doc::new(3, "会议纪要", "会议纪要：评审要点。").category("文档"),
    );
    vectors::rebuild(&store.db, &embedder).expect("rebuild");

    let hits = vectors::search_text(&store.db, &embedder, "向量召回", 10, &SearchFilters::none())
        .expect("search");
    assert_eq!(ids(&hits), vec![vector.item]);
    assert!(hits[0].similarity() > 0.0);
    assert_eq!(hits[0].security_level(), SecurityLevel::Normal);

    // Another topic selects its own chunk; nothing is invented for a topic the
    // library does not cover.
    let weather_hits = vectors::search_text(
        &store.db,
        &embedder,
        "今天天气很好",
        10,
        &SearchFilters::none(),
    )
    .expect("search");
    assert_eq!(ids(&weather_hits), vec![weather.item]);
    assert!(
        vectors::search_text(&store.db, &embedder, "无关话题", 10, &SearchFilters::none())
            .expect("search")
            .is_empty()
    );

    // Filters apply to the vector channel too.
    let filtered = filter_category("文档");
    let filtered_hits =
        vectors::search_text(&store.db, &embedder, "会议", 10, &filtered).expect("search");
    assert_eq!(ids(&filtered_hits), vec![meeting.item]);
    assert!(
        vectors::search_text(&store.db, &embedder, "会议", 10, &filter_category("笔记"))
            .expect("search")
            .is_empty()
    );
}

#[test]
fn search_uses_the_query_side_embedding_path() {
    let store = Store::with_chunk_generation();
    seed_document(
        &store,
        1,
        &Doc::new(1, "向量召回方案", "向量召回：使用嵌入向量进行语义召回。"),
    );
    vectors::rebuild(&store.db, &TestEmbedder::new(4)).expect("rebuild");

    // `embed` would fail loudly if retrieval reused the document path; only
    // `embed_query` can produce the hit.
    let query_only = QueryOnlyEmbedder {
        inner: TestEmbedder::new(4),
    };
    let hits = vectors::search_text(
        &store.db,
        &query_only,
        "向量召回",
        10,
        &SearchFilters::none(),
    )
    .expect("query-side search");
    assert_eq!(ids(&hits), vec![item_of(1)]);
}

#[test]
fn embedding_text_includes_title_heading_and_content() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    // Each marker word lives in exactly one of the three parts, so a hit can
    // only happen if that part was part of the embedded text.
    let title_only = seed_document(&store, 1, &Doc::new(1, "向量召回方案", "正文与主题无关。"));
    let heading_only = seed_document(
        &store,
        1,
        &Doc::new(2, "普通标题", "正文与主题无关。").heading("会议纪要"),
    );
    let content_only = seed_document(&store, 1, &Doc::new(3, "普通标题", "日程安排：明天上午。"));

    vectors::rebuild(&store.db, &embedder).expect("rebuild");

    let title_hits =
        vectors::search_text(&store.db, &embedder, "向量召回", 10, &SearchFilters::none())
            .expect("search");
    assert_eq!(
        ids(&title_hits),
        vec![title_only.item],
        "items.title is part of the embedded text"
    );

    let heading_hits =
        vectors::search_text(&store.db, &embedder, "会议纪要", 10, &SearchFilters::none())
            .expect("search");
    assert_eq!(
        ids(&heading_hits),
        vec![heading_only.item],
        "chunks.heading is part of the embedded text"
    );

    let content_hits =
        vectors::search_text(&store.db, &embedder, "日程安排", 10, &SearchFilters::none())
            .expect("search");
    assert_eq!(
        ids(&content_hits),
        vec![content_only.item],
        "chunks.content is part of the embedded text"
    );
}

#[test]
fn search_text_degrades_to_an_empty_result() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));

    // No generation has been built yet.
    assert!(
        vectors::search_text(&store.db, &embedder, "向量", 10, &SearchFilters::none())
            .expect("search")
            .is_empty()
    );

    vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert!(
        vectors::search_text(&store.db, &embedder, "   ", 10, &SearchFilters::none())
            .expect("search")
            .is_empty(),
        "a blank query is an empty result"
    );
    assert!(
        vectors::search_text(&store.db, &embedder, "向量", 0, &SearchFilters::none())
            .expect("search")
            .is_empty(),
        "limit 0 is an empty result"
    );
}

#[test]
fn search_text_rejects_a_query_dimension_mismatch() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    vectors::rebuild(&store.db, &TestEmbedder::new(4)).expect("rebuild");

    let error = vectors::search_text(
        &store.db,
        &TestEmbedder::new(8),
        "向量",
        10,
        &SearchFilters::none(),
    )
    .expect_err("an 8-dimension query cannot be compared with 4-dimension vectors");
    assert_eq!(error.code(), ErrorCode::EmbeddingDimensionMismatch);
    assert_eq!(error.details()["expected"], json!(4));
    assert_eq!(error.details()["actual"], json!(8));
}

// ----------------------------------------------------------------------
// 6. Failure paths
// ----------------------------------------------------------------------

#[test]
fn a_failing_embedder_marks_the_generation_failed_and_records_the_error() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));

    let error = vectors::rebuild(&store.db, &FailingEmbedder).expect_err("the provider fails");
    assert_eq!(error.code(), ErrorCode::EmbeddingProviderError);

    let status = vectors::status(&store.db).expect("status");
    assert_eq!(status.generation, 0);
    assert_eq!(status.status, GenerationStatus::Failed);
    assert_eq!(status.chunk_count, 0);
    let last_error = status.last_error.clone().expect("the error is recorded");
    assert!(
        last_error.contains("embedding_provider_error"),
        "unexpected text: {last_error}"
    );
    assert!(!vectors::is_usable(&store.db).expect("usable"));
    assert_eq!(active(&store), 0);
    assert_eq!(generation_rows(&store), vec![(1, "failed".to_owned())]);
    assert!(metadata(&store, EMBEDDING_LAST_ERROR_KEY).is_some());
    assert_eq!(count(&store, 1), 0, "a failed build stores no vectors");
}

#[test]
fn a_mismatched_embedder_fails_the_rebuild() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));

    let error = vectors::rebuild(&store.db, &WrongWidthEmbedder).expect_err("wrong width");
    assert_eq!(error.code(), ErrorCode::EmbeddingDimensionMismatch);
    assert_eq!(error.details()["expected"], json!(4));
    assert_eq!(error.details()["actual"], json!(2));
    assert_eq!(generation_rows(&store), vec![(1, "failed".to_owned())]);
    assert!(vectors::status(&store.db)
        .expect("status")
        .last_error
        .expect("recorded")
        .contains("embedding_dimension_mismatch"));
}

#[test]
fn a_second_chunk_generation_during_a_rebuild_is_rejected() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let embedder = ChunkRebuildEmbedder {
        path: store.db.path().to_path_buf(),
        dimensions: 4,
    };

    let error = vectors::rebuild(&store.db, &embedder).expect_err("the chunk index moved");
    assert_eq!(error.code(), ErrorCode::VectorIndexGenerationChanged);
    assert_eq!(error.details()["expected"], json!(1));
    assert_eq!(error.details()["current"], json!(2));
    assert_eq!(
        generation_rows(&store),
        vec![(1, "failed".to_owned())],
        "the abandoned generation is marked failed"
    );
    assert!(vectors::status(&store.db)
        .expect("status")
        .last_error
        .expect("recorded")
        .contains("vector_index_generation_changed"));
    assert_eq!(count(&store, 1), 0, "no vectors may be written");
}

#[test]
fn ensure_current_degrades_when_the_provider_fails() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));

    // A dead provider must not turn into an error that crashes the caller.
    let degraded = vectors::ensure_current(&store.db, &FailingEmbedder).expect("degrades");
    assert_eq!(degraded.status, GenerationStatus::Failed);
    assert!(!vectors::is_usable(&store.db).expect("usable"));
    assert!(degraded.last_error.is_some());
    assert!(generation_rows(&store)
        .iter()
        .all(|(_, status)| status == "failed"));

    // A working provider recovers on the next call, and success clears the
    // recorded error.
    let recovered = vectors::ensure_current(&store.db, &TestEmbedder::new(4)).expect("recover");
    assert_eq!(recovered.status, GenerationStatus::Ready);
    assert_eq!(recovered.last_error, None);
    assert!(vectors::is_usable(&store.db).expect("usable"));
    assert_eq!(metadata(&store, EMBEDDING_LAST_ERROR_KEY), None);
}

// ----------------------------------------------------------------------
// 7. Guarded incremental writes (M4 additive API)
// ----------------------------------------------------------------------

/// Same provider/model/dimensions as [`TestEmbedder`] but lights a *different*
/// axis per marker, so a test can tell a stored vector from a rewritten one.
struct FlippedEmbedder {
    model: String,
    dimensions: u32,
}

impl FlippedEmbedder {
    fn new(dimensions: u32) -> Self {
        Self {
            model: format!("test-v1-{dimensions}"),
            dimensions,
        }
    }
}

impl Embedder for FlippedEmbedder {
    fn provider_id(&self) -> &str {
        "test"
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn dimensions(&self) -> u32 {
        self.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| flipped_vector(text, self.dimensions))
            .collect())
    }
}

/// The [`marker_vector`] axes shifted by two (still unit-normalised).
fn flipped_vector(text: &str, dimensions: u32) -> Vec<f32> {
    let width = dimensions.max(1) as usize;
    let mut vector = vec![0.0f32; width];
    for (axis, marker) in MARKERS.iter().enumerate() {
        let shifted = axis + 2;
        if shifted < width && text.contains(marker) {
            vector[shifted] = 1.0;
        }
    }
    let norm = vector
        .iter()
        .map(|component| component * component)
        .sum::<f32>()
        .sqrt();
    if norm > 0.0 {
        for component in &mut vector {
            *component /= norm;
        }
    }
    vector
}

#[test]
fn guarded_index_rolls_back_on_guard_error_and_skips_on_request() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    let seeded = seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    vectors::rebuild(&store.db, &embedder).expect("rebuild");
    let before = stored_vector(&store, seeded.chunk, 1);
    assert_eq!(before, vec![1.0, 0.0, 0.0, 0.0]);

    let flipped = FlippedEmbedder::new(4);
    let error = vectors::index_document_with_guard(&store.db, &flipped, seeded.document, |_| {
        Err(IwError::new(
            ErrorCode::JobStateError,
            "job is no longer running",
        ))
    })
    .expect_err("a failing guard aborts the write transaction");
    assert_eq!(error.code(), ErrorCode::JobStateError);
    assert_eq!(count(&store, 1), 1, "nothing was deleted");
    assert_eq!(
        stored_vector(&store, seeded.chunk, 1),
        before,
        "nothing was rewritten"
    );

    let skipped = vectors::index_document_with_guard(&store.db, &flipped, seeded.document, |_| {
        Ok(GuardDecision::Skip)
    })
    .expect("a skipping guard is a no-op");
    assert_eq!(skipped, 0);
    assert_eq!(count(&store, 1), 1);
    assert_eq!(stored_vector(&store, seeded.chunk, 1), before);

    // The proceed path runs the guard exactly once and stores the new vector.
    let calls = AtomicUsize::new(0);
    let written = vectors::index_document_with_guard(&store.db, &flipped, seeded.document, |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(GuardDecision::Proceed)
    })
    .expect("the guard proceeds");
    assert_eq!(written, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        stored_vector(&store, seeded.chunk, 1),
        vec![0.0, 0.0, 1.0, 0.0],
        "the guarded write replaced the item's vectors"
    );

    // No document/chunk path never needs the guard.
    let mut called = false;
    assert_eq!(
        vectors::index_document_with_guard(&store.db, &embedder, document_of(99), |_| {
            called = true;
            Ok(GuardDecision::Proceed)
        })
        .expect("unknown document"),
        0
    );
    assert!(!called);
    let mut called = false;
    assert_eq!(
        vectors::index_item_with_guard(&store.db, &embedder, item_of(99), |_| {
            called = true;
            Ok(GuardDecision::Proceed)
        })
        .expect("unknown item"),
        0
    );
    assert!(!called);
}

/// Builds a *new embedding generation* from a second connection while it
/// embeds, which is what a competing `vectors::rebuild` in another process does.
struct EmbeddingRebuildEmbedder {
    path: std::path::PathBuf,
    dimensions: u32,
}

impl Embedder for EmbeddingRebuildEmbedder {
    fn provider_id(&self) -> &str {
        "test"
    }

    fn model(&self) -> &str {
        "test-v1-4"
    }

    fn dimensions(&self) -> u32 {
        self.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let competing = Db::open(&self.path).expect("a second connection");
        vectors::rebuild(&competing, &TestEmbedder::new(self.dimensions))
            .expect("a concurrent embedding rebuild");
        Ok(texts
            .iter()
            .map(|text| marker_vector(text, self.dimensions))
            .collect())
    }
}

#[test]
fn guarded_index_rechecks_the_generation_before_the_guard() {
    let store = Store::with_chunk_generation();
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let embedder = TestEmbedder::new(4);
    vectors::rebuild(&store.db, &embedder).expect("rebuild");
    let competing = EmbeddingRebuildEmbedder {
        path: store.db.path().to_path_buf(),
        dimensions: 4,
    };

    let mut called = false;
    let written = vectors::index_document_with_guard(&store.db, &competing, document_of(1), |_| {
        called = true;
        Ok(GuardDecision::Proceed)
    })
    .expect("a moved generation is reported as zero written");
    assert_eq!(written, 0);
    assert!(
        !called,
        "an embedding generation that moved while embedding is rejected before the guard"
    );
    assert_eq!(count(&store, 1), 1, "the old generation survives");
}

#[test]
fn the_guard_runs_inside_the_write_transaction() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    let seeded = seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    vectors::rebuild(&store.db, &embedder).expect("rebuild");
    let flipped = FlippedEmbedder::new(4);
    let path = store.db.path().to_path_buf();

    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (attempted_tx, attempted_rx) = mpsc::channel::<Result<()>>();
    let competitor = std::thread::spawn(move || {
        entered_rx.recv().expect("the guard signalled its window");
        let competing =
            Db::open_with_timeout(&path, Duration::from_millis(1)).expect("second connection");
        let outcome = competing.write(|tx| {
            tx.execute(
                "INSERT INTO app_metadata(key, value) VALUES ('guard_probe', 'x')",
                [],
            )
            .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        });
        attempted_tx
            .send(outcome)
            .expect("report the competing write");
    });

    let calls = Arc::new(AtomicUsize::new(0));
    let guard_calls = Arc::clone(&calls);
    let written = vectors::index_document_with_guard(
        &store.db,
        &flipped,
        seeded.document,
        move |transaction| {
            guard_calls.fetch_add(1, Ordering::SeqCst);
            // The write lock is held from BEGIN IMMEDIATE until commit: another
            // connection must fail while the guard is running. Were the guard
            // executed before the delete/insert outside the transaction, that
            // second write would succeed.
            entered_tx.send(()).expect("signal the guard window");
            let outcome = attempted_rx.recv().expect("the competing write finished");
            let probe: Option<String> = transaction
                .query_row(
                    "SELECT value FROM app_metadata WHERE key = 'guard_probe'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| IwError::storage(error.to_string()))?;
            assert!(probe.is_none(), "the competing write must have failed");
            assert!(
                outcome.is_err(),
                "a second connection must not write while the guard holds the transaction"
            );
            Ok(GuardDecision::Proceed)
        },
    )
    .expect("the guarded write commits");
    competitor.join().expect("the competitor thread");

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(written, 1);
    assert_eq!(count(&store, 1), 1);
    assert_eq!(
        stored_vector(&store, seeded.chunk, 1),
        vec![0.0, 0.0, 1.0, 0.0],
        "the guarded write replaced the item's vectors while holding the transaction"
    );
}

#[test]
fn progress_counts_current_visible_chunks_and_pending_vectors() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "向量", "向量召回说明。"));
    let empty = vectors::progress(&store.db).expect("progress before a vector build");
    assert_eq!(empty.expected_chunk_count, 1);
    assert_eq!(empty.pending_chunks, 0);

    vectors::rebuild(&store.db, &embedder).expect("build vectors");
    let ready = vectors::progress(&store.db).expect("progress after a vector build");
    assert_eq!(ready.expected_chunk_count, 1);
    assert_eq!(ready.pending_chunks, 0);

    // A second current chunk exists without a vector in the active generation.
    let generation = store
        .db
        .read(inflow_storage::index::active_generation)
        .expect("active chunk generation");
    seed_document(&store, generation, &Doc::new(2, "会议", "会议纪要待嵌入。"));
    let incomplete = vectors::progress(&store.db).expect("incomplete progress");
    assert_eq!(incomplete.expected_chunk_count, 2);
    assert_eq!(incomplete.pending_chunks, 1);

    // Secret/deleted/stale rows never enter either count.
    seed_document(
        &store,
        generation,
        &Doc::new(3, "秘密", "秘密不可见。").security("secret"),
    );
    seed_document(
        &store,
        generation,
        &Doc::new(4, "删除", "删除不可见。").deleted(),
    );
    seed_document(
        &store,
        generation,
        &Doc::new(5, "旧版本", "旧 revision 不可见。"),
    );
    store
        .db
        .write(|tx| {
            tx.execute(
                "UPDATE items SET current_revision = 2 WHERE id = ?1",
                [item_of(5).to_string()],
            )
            .map_err(|error| IwError::storage(error.to_string()))
        })
        .expect("make the fifth item stale");
    let filtered = vectors::progress(&store.db).expect("filtered progress");
    assert_eq!(filtered.expected_chunk_count, 2);
    assert_eq!(filtered.pending_chunks, 1);
}

// ----------------------------------------------------------------------
// 8. Item vectors derived by the embedding write paths (T4.1b)
// ----------------------------------------------------------------------

/// Same provider/model/dimensions as [`TestEmbedder`] but counts every provider
/// call, so a test can prove that a path never embedded anything.
struct CountingEmbedder {
    inner: TestEmbedder,
    calls: Arc<AtomicUsize>,
}

impl CountingEmbedder {
    fn named(provider: &str, model: &str, dimensions: u32) -> Self {
        Self {
            inner: TestEmbedder::named(provider, model, dimensions),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Embedder for CountingEmbedder {
    fn provider_id(&self) -> &str {
        self.inner.provider_id()
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn dimensions(&self) -> u32 {
        self.inner.dimensions()
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.embed(texts)
    }
}

/// Moves the active embedding-generation pointer to a fresh empty `ready`
/// generation from a second connection while it embeds — a competing rebuild
/// that left no vectors of its own behind.
struct GenerationPointerMover {
    path: std::path::PathBuf,
    index_generation: i64,
    dimensions: u32,
}

impl Embedder for GenerationPointerMover {
    fn provider_id(&self) -> &str {
        "test"
    }

    fn model(&self) -> &str {
        "test-v1-4"
    }

    fn dimensions(&self) -> u32 {
        self.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let competing = Db::open(&self.path).expect("a second connection");
        competing
            .write(|tx| {
                let generation: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(generation), 0) + 1 FROM embedding_generations",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(to_storage)?;
                tx.execute(
                    "INSERT INTO embedding_generations(
                         generation, index_generation, provider_id, model, dimensions,
                         status, chunk_count, created_at, completed_at)
                     VALUES (?1, ?2, 'test', 'test-v1-4', ?3, 'ready', 0, ?4, ?4)",
                    params![
                        generation,
                        self.index_generation,
                        i64::from(self.dimensions),
                        NOW
                    ],
                )
                .map_err(to_storage)?;
                tx.execute(
                    "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![EMBEDDING_ACTIVE_KEY, generation.to_string()],
                )
                .map_err(to_storage)?;
                Ok(())
            })
            .expect("move the active embedding generation");
        Ok(texts
            .iter()
            .map(|text| marker_vector(text, self.dimensions))
            .collect())
    }
}

#[test]
fn rebuild_derives_one_item_vector_per_item_with_chunks() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    let first = seed_document(&store, 1, &Doc::new(1, "文档", "向量召回说明。"));
    let second = seed_document(&store, 1, &Doc::new(2, "文档", "天气很好。"));
    // A second chunk on the first item: the item vector must be their mean.
    let (extra_chunk, extra_hash) = seed_extra_chunk(&store, 1, &first, 101, 1, "会议纪要内容。");

    let status = vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert_eq!(status.chunk_count, 3);
    assert_eq!(
        item_vector_count_for(&store, "test", "test-v1-4", 4),
        2,
        "one item vector per item that has chunks"
    );

    let stored = item_vector_of(&store, first.item).expect("the first item has a vector");
    assert_eq!(stored.item_id, first.item.to_string());
    assert_eq!(stored.provider_id, "test");
    assert_eq!(stored.model, "test-v1-4");
    assert_eq!(stored.dimensions, 4);
    let expected = item_vectors::mean_normalized(&[
        stored_vector(&store, first.chunk, status.generation),
        stored_vector(&store, extra_chunk, status.generation),
    ])
    .expect("a defined mean");
    for (actual, wanted) in stored.vector.iter().zip(expected.iter()) {
        assert!(
            (actual - wanted).abs() < 1e-5,
            "{:?} is not the chunk mean {expected:?}",
            stored.vector
        );
    }
    assert_eq!(
        stored.text_hash,
        item_text_hash(&[
            (first.chunk.to_string(), content_hash(1)),
            (extra_chunk.to_string(), extra_hash),
        ])
    );

    // A single-chunk item is its own mean, and the hash covers that chunk.
    let single = item_vector_of(&store, second.item).expect("the second item has a vector");
    assert_eq!(single.vector, vec![0.0, 1.0, 0.0, 0.0]);
    assert_eq!(
        single.text_hash,
        item_text_hash(&[(second.chunk.to_string(), content_hash(2))])
    );
}

#[test]
fn incremental_writes_derive_an_item_vector_only_when_they_write() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    let seeded = seed_document(&store, 1, &Doc::new(1, "文档", "向量召回说明。"));
    vectors::rebuild(&store.db, &embedder).expect("rebuild");
    assert!(item_vector_of(&store, seeded.item).is_some());

    let fresh = seed_document(&store, 1, &Doc::new(2, "文档", "会议纪要内容。"));
    assert_eq!(
        item_vector_of(&store, fresh.item),
        None,
        "a freshly seeded item has no vector yet"
    );

    // A guard that skips leaves no item vector behind.
    let skipped = vectors::index_document_with_guard(&store.db, &embedder, fresh.document, |_| {
        Ok(GuardDecision::Skip)
    })
    .expect("a skipping guard is a no-op");
    assert_eq!(skipped, 0);
    assert_eq!(item_vector_of(&store, fresh.item), None);

    // No chunks means nothing to derive from.
    let before = item_vector_count_for(&store, "test", "test-v1-4", 4);
    assert_eq!(
        vectors::index_document(&store.db, &embedder, document_of(99)).expect("unknown document"),
        0
    );
    assert_eq!(
        item_vector_count_for(&store, "test", "test-v1-4", 4),
        before
    );

    // The writing path derives the vector from the rows it just stored.
    let written = vectors::index_document(&store.db, &embedder, fresh.document).expect("index");
    assert_eq!(written, 1);
    let stored = item_vector_of(&store, fresh.item).expect("the item vector appears");
    assert_eq!(stored.vector, vec![0.0, 0.0, 1.0, 0.0]);
    assert_eq!(
        stored.text_hash,
        item_text_hash(&[(fresh.chunk.to_string(), content_hash(2))])
    );
    assert_eq!(
        item_vector_count_for(&store, "test", "test-v1-4", 4),
        before + 1
    );
}

#[test]
fn a_moved_generation_writes_no_item_vector() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "文档", "向量召回说明。"));
    vectors::rebuild(&store.db, &embedder).expect("rebuild");
    let fresh = seed_document(&store, 1, &Doc::new(2, "文档", "会议纪要内容。"));
    assert_eq!(item_vector_of(&store, fresh.item), None);

    let mover = GenerationPointerMover {
        path: store.db.path().to_path_buf(),
        index_generation: 1,
        dimensions: 4,
    };
    let written = vectors::index_document_with_guard(&store.db, &mover, fresh.document, |_| {
        Ok(GuardDecision::Proceed)
    })
    .expect("a moved generation is reported as zero written");
    assert_eq!(written, 0);
    assert_eq!(
        item_vector_of(&store, fresh.item),
        None,
        "a write that lost the generation race must not leave an item vector"
    );
}

#[test]
fn a_provider_change_rewrites_item_vectors_under_the_new_identity() {
    let store = Store::with_chunk_generation();
    let four = TestEmbedder::new(4);
    seed_document(&store, 1, &Doc::new(1, "文档", "向量召回说明。"));
    seed_document(&store, 1, &Doc::new(2, "文档", "天气很好。"));
    vectors::rebuild(&store.db, &four).expect("first rebuild");
    assert_eq!(item_vector_count_for(&store, "test", "test-v1-4", 4), 2);

    let eight = TestEmbedder::new(8);
    let changed = vectors::ensure_current(&store.db, &eight).expect("rebuild for 8");
    assert_eq!(changed.dimensions, 8);
    assert_eq!(
        item_vector_count_for(&store, "test", "test-v1-4", 4),
        0,
        "the previous identity's rows are gone"
    );
    assert_eq!(item_vector_count_for(&store, "test", "test-v1-8", 8), 2);

    let stored = item_vector_of(&store, item_of(1)).expect("the new identity row");
    assert_eq!(stored.model, "test-v1-8");
    assert_eq!(stored.dimensions, 8);
    assert_eq!(stored.vector, vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);

    // The old identity is not visible to a neighbour search any more.
    let old_identity = ItemVectorQuery {
        vector: vec![1.0, 0.0, 0.0, 0.0],
        provider_id: "test".to_owned(),
        model: "test-v1-4".to_owned(),
        dimensions: 4,
        exclude_item_id: None,
        limit: 10,
        min_similarity: -1.0,
    };
    assert!(item_vectors::nearest_items(&store.db, &old_identity)
        .expect("search the old identity")
        .is_empty());

    let new_identity = ItemVectorQuery {
        vector: vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        provider_id: "test".to_owned(),
        model: "test-v1-8".to_owned(),
        dimensions: 8,
        exclude_item_id: None,
        limit: 10,
        min_similarity: -1.0,
    };
    assert_eq!(
        item_vectors::nearest_items(&store.db, &new_identity)
            .expect("search the new identity")
            .len(),
        2
    );
}

#[test]
fn ensure_current_backfills_an_existing_library_without_embedding() {
    let store = Store::with_chunk_generation();
    // The seeded generation's identity, so `ensure_current` sees a current
    // generation and only the item vectors are missing.
    let embedder = CountingEmbedder::named("seed", "seed-v1", 4);
    let first = seed_document(&store, 1, &Doc::new(1, "文档", "向量召回说明。"));
    let second = seed_document(&store, 1, &Doc::new(2, "文档", "天气很好。"));
    let generation = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, generation, 1, vec![1.0, 0.0, 0.0, 0.0]);
    add_vector(&store, generation, 2, vec![0.0, 1.0, 0.0, 0.0]);
    assert_eq!(item_vector_count_for(&store, "seed", "seed-v1", 4), 0);

    let status = vectors::ensure_current(&store.db, &embedder).expect("ensure");
    assert_eq!(status.generation, generation);
    assert_eq!(embedder.call_count(), 0, "the backfill must never embed");
    assert_eq!(item_vector_count_for(&store, "seed", "seed-v1", 4), 2);
    let stored = item_vector_of(&store, first.item).expect("backfilled row");
    assert_eq!(stored.provider_id, "seed");
    assert_eq!(stored.model, "seed-v1");
    assert_eq!(stored.vector, vec![1.0, 0.0, 0.0, 0.0]);
    assert_eq!(
        stored.text_hash,
        item_text_hash(&[(first.chunk.to_string(), content_hash(1))])
    );
    assert_eq!(
        item_vector_of(&store, second.item)
            .expect("second backfilled row")
            .vector,
        vec![0.0, 1.0, 0.0, 0.0]
    );

    // A second call is a no-op: the rows exist, so nothing is derived again and
    // the provider is still never called.
    let again = vectors::ensure_current(&store.db, &embedder).expect("ensure again");
    assert_eq!(again, status);
    assert_eq!(embedder.call_count(), 0);
    assert_eq!(item_vector_count_for(&store, "seed", "seed-v1", 4), 2);
}

#[test]
fn an_undefined_mean_leaves_the_item_without_a_vector() {
    let store = Store::with_chunk_generation();
    let embedder = CountingEmbedder::named("seed", "seed-v1", 4);
    let cancelling = seed_document(&store, 1, &Doc::new(1, "文档", "向量召回说明。"));
    let (extra_chunk, extra_hash) = seed_extra_chunk(&store, 1, &cancelling, 101, 1, "日程安排。");
    let ordinary = seed_document(&store, 1, &Doc::new(2, "文档", "天气很好。"));
    let generation = seed_embedding_generation(&store, 1, 4);
    // Two opposite unit vectors: their mean is the zero vector, which
    // `mean_normalized` refuses to normalise.
    add_chunk_vector(
        &store,
        generation,
        cancelling.chunk,
        cancelling.item,
        &content_hash(1),
        vec![1.0, 0.0, 0.0, 0.0],
    );
    add_chunk_vector(
        &store,
        generation,
        extra_chunk,
        cancelling.item,
        &extra_hash,
        vec![-1.0, 0.0, 0.0, 0.0],
    );
    add_chunk_vector(
        &store,
        generation,
        ordinary.chunk,
        ordinary.item,
        &content_hash(2),
        vec![0.0, 1.0, 0.0, 0.0],
    );

    vectors::ensure_current(&store.db, &embedder).expect("ensure");
    assert_eq!(embedder.call_count(), 0);
    assert_eq!(
        item_vector_of(&store, cancelling.item),
        None,
        "an item whose chunk vectors cancel out gets no item vector"
    );
    assert!(
        item_vector_of(&store, ordinary.item).is_some(),
        "the item with a defined mean still gets its vector"
    );
    assert_eq!(item_vector_count_for(&store, "seed", "seed-v1", 4), 1);
}

#[test]
fn backfill_generation_clears_the_identity_and_skips_unusable_rows() {
    let store = Store::with_chunk_generation();
    let first = seed_document(&store, 1, &Doc::new(1, "文档", "向量召回说明。"));
    let second = seed_document(&store, 1, &Doc::new(2, "文档", "天气很好。"));
    let stale = seed_document(&store, 1, &Doc::new(3, "文档", "日程安排。"));
    let generation = seed_embedding_generation(&store, 1, 4);
    add_vector(&store, generation, 1, vec![1.0, 0.0, 0.0, 0.0]);
    add_vector(&store, generation, 2, vec![0.0, 1.0, 0.0, 0.0]);
    // A row of the same identity that the stored chunks do not justify: the
    // rewrite must drop it, because this generation has no vectors for it.
    store
        .db
        .write(|tx| {
            item_vectors::upsert_item_vector(
                tx,
                &stale.item.to_string(),
                1,
                &item_text_hash(&[(stale.chunk.to_string(), content_hash(3))]),
                "seed",
                "seed-v1",
                4,
                &[0.0, 0.0, 0.0, 1.0],
            )
        })
        .expect("seed a stale item vector");

    let written = store
        .db
        .write(|tx| item_vectors::backfill_generation(tx, generation, "seed", "seed-v1", 4))
        .expect("backfill the generation");
    assert_eq!(written, 2);
    assert_eq!(item_vector_count_for(&store, "seed", "seed-v1", 4), 2);
    assert_eq!(item_vector_of(&store, stale.item), None);
    assert_eq!(
        item_vector_of(&store, first.item)
            .expect("first row")
            .text_hash,
        item_text_hash(&[(first.chunk.to_string(), content_hash(1))])
    );

    // An undecodable chunk vector is skipped, so the item loses its derived row
    // instead of producing a wrong one.
    corrupt_blob(&store, second.chunk, generation, &[0x00, 0x00]);
    let written = store
        .db
        .write(|tx| item_vectors::backfill_generation(tx, generation, "seed", "seed-v1", 4))
        .expect("backfill again");
    assert_eq!(written, 1);
    assert_eq!(item_vector_of(&store, second.item), None);
    assert!(item_vector_of(&store, first.item).is_some());
    assert_eq!(item_vector_count_for(&store, "seed", "seed-v1", 4), 1);
}

#[test]
fn embedding_text_includes_category_and_tags_for_local_and_remote_providers() {
    let store = Store::with_chunk_generation();
    let embedder = TestEmbedder::new(4);
    let by_category = seed_document(
        &store,
        1,
        &Doc::new(1, "普通标题", "普通正文").category("天气预报"),
    );
    let by_tag = seed_document(
        &store,
        1,
        &Doc::new(2, "普通标题", "普通正文")
            .tags(&["日程", "提醒"])
            .cloud_allowed(),
    );

    vectors::rebuild(&store.db, &embedder).expect("local rebuild");
    assert_eq!(
        ids(
            &vectors::search_text(&store.db, &embedder, "天气", 10, &SearchFilters::none())
                .expect("search by category")
        ),
        vec![by_category.item],
        "items.category is part of the embedded text"
    );
    assert_eq!(
        ids(
            &vectors::search_text(&store.db, &embedder, "日程", 10, &SearchFilters::none())
                .expect("search by tag")
        ),
        vec![by_tag.item],
        "items.tags are part of the embedded text"
    );

    // Remote embedder also embeds category/tags for cloud_allowed items while
    // still keeping local_only items out.
    let remote = TestEmbedder::named("remote", "remote-v1", 4).remote();
    vectors::rebuild(&store.db, &remote).expect("remote rebuild");
    assert_eq!(
        ids(
            &vectors::search_text(&store.db, &remote, "日程", 10, &SearchFilters::none())
                .expect("remote search by tag")
        ),
        vec![by_tag.item]
    );
    assert!(
        vectors::search_text(&store.db, &remote, "天气", 10, &SearchFilters::none())
            .expect("remote excludes local_only")
            .is_empty()
    );
}
