//! Embedding generations and exact cosine vector search (M1, task A3).
//!
//! Vectors are derived data: every chunk of the *active* chunk generation can
//! carry one embedding per *embedding* generation. An embedding generation
//! records the provider, model and dimensions it was built with and is bound to
//! the chunk generation it was derived from, so changing the embedder, its
//! dimensions, or the chunk generation makes the stored generation stale
//! instead of silently mixing incompatible vectors (plan §9.4, §9.6).
//!
//! ## Layering
//!
//! * **Storage format** — [`vector_to_blob`] / [`blob_to_vector`] are the only
//!   code that knows the on-disk representation: tightly packed little-endian
//!   `f32`. That is byte-identical to the legacy Python
//!   `struct.pack("<Nf", ...)` in `infoworld.rag.embeddings`, so the same data
//!   directory can be read by both implementations.
//! * **Repository** — [`add_embeddings`], [`delete_embeddings_for_item`],
//!   [`count_embeddings`] and [`search_vectors`] are stateless functions over an
//!   open connection or transaction. Writes take a `&Transaction` so the caller
//!   composes them into one unit of work.
//! * **Manager** — [`status`], [`ensure_current`], [`rebuild`],
//!   [`index_document`], [`index_item`], [`pending_items`], [`index_pending`]
//!   and [`search_text`] orchestrate generations and take a `&Db`, so each step
//!   gets its own write transaction. The embedder is injected through the
//!   [`Embedder`] trait; this crate never performs network I/O (the real
//!   providers live in `inflow-rag`, M4).
//! * **Guarded incremental writes** — [`index_document_with_guard`] and
//!   [`index_item_with_guard`] are the same operations with a [`GuardDecision`]
//!   callback evaluated **inside** the write transaction, after the active
//!   generation re-check and before any vector is deleted or inserted. A
//!   [`GuardDecision::Skip`] leaves the stored vectors untouched, and an error
//!   from the guard rolls the whole write transaction back. The M4 embed handler
//!   uses this to re-read the job/revision in the same transaction that would
//!   write, so a cancelled or stale-revision job can never delete or store a
//!   vector. The unguarded entry points behave exactly as before (they pass a
//!   guard that always proceeds).
//!
//! The *chunk* generation an embedding generation is bound to is read through
//! [`crate::index::active_generation`] — the single definition of "the active
//! chunk generation" in this crate — so the two layers cannot disagree about
//! which generation is current.
//!
//! ## Search semantics
//!
//! Cosine similarity over unit vectors *is* a dot product, so nothing is
//! normalised here: normalisation is part of the [`Embedder`] contract. Rows
//! whose similarity is `<= 0` (orthogonal or opposite) are not hits. A row
//! whose stored `dimensions` column or BLOB does not match the query is
//! skipped rather than failing the whole search, because one corrupt row must
//! not take retrieval away from every other chunk.
//!
//! ## Generation lifecycle
//!
//! 1. [`rebuild`] marks any residual `building` generation as `failed`, then
//!    allocates `max(generation) + 1` and inserts it as `building` — both in
//!    one transaction, so a crashed build is always visible afterwards.
//! 2. It embeds every visible chunk of the active chunk generation in batches
//!    of [`BATCH_SIZE`], outside the write transaction (a provider call must
//!    never hold the writer lock).
//! 3. In a second transaction it re-checks the chunk generation, writes the
//!    vectors, flips the row to `ready`, moves the [`EMBEDDING_ACTIVE_KEY`]
//!    pointer, clears the recorded error and prunes generations older than the
//!    previous one (one generation is kept for rollback).
//!
//! A failed build marks its generation `failed` and records
//! `"{code}: {message}"` under [`EMBEDDING_LAST_ERROR_KEY`] (the legacy
//! `embedding_last_error` key), so [`status`] can explain the degradation
//! instead of failing. [`ensure_current`] mirrors the legacy "degrade, never
//! block startup" rule: it reports a failed rebuild through [`status`] rather
//! than propagating it. The explicit [`rebuild`] call does propagate.
//!
//! ## Item vectors
//!
//! Every path that stores chunk vectors also stores the derived item vector that
//! [`crate::item_vectors`] serves to the relation builder, always inside the same
//! write transaction as the chunk rows: the rebuild recreates the whole
//! generation at the end of `finish_generation`, [`index_document_with_guard`]
//! rewrites the one item it touched, and [`ensure_current`] backfills a library
//! that was written before item vectors existed — its first open after the
//! upgrade. All three derive the vector from chunk vectors that are already
//! stored, so no path ever asks the provider for an item vector.
//!
//! Rebuilds are serialised by the `BEGIN IMMEDIATE` writer lock, not by a
//! dedicated rebuild mutex: two processes that rebuild at the same time each
//! commit a complete generation, and the pointer moved by whichever commits last
//! wins. Nothing observes a half-built generation, but the loser's work is
//! wasted — the job layer (M2) is expected not to schedule two rebuilds.
//!
//! ## Deviations from `infoworld.storage.vectors` (all deliberate)
//!
//! | Python | here | why |
//! | --- | --- | --- |
//! | status is a free-form string (`empty`/`disabled`/`ready`/…) | [`GenerationStatus`] plus `generation == 0` for "none" | the enum is the schema's own vocabulary (schema.rs) |
//! | a failed rebuild leaves no row | the `building` row is created first and flipped to `failed` | failures must be diagnosable after the process exits |
//! | ties break on descending `chunk_id` (`heapq.nlargest`) | ties break on ascending `chunk_id` | both are deterministic; ascending reads naturally |
//! | the active generation comes only from `app_metadata` | the pointer decides, and the highest `ready` generation is the fallback | a lost pointer must not hide a complete index |

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Transaction};
use serde_json::Value as JsonValue;

use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use inflow_domain::error::{ErrorCode, IwError, Result};
use inflow_domain::ids::{ChunkId, DocumentId, ItemId};
use inflow_domain::retrieval::{SearchFilters, VectorHit};

use crate::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros, Db};
use crate::item_vectors;
use crate::schema::GenerationStatus;

/// The write-transaction type handed to an incremental-write guard.
///
/// Re-exported so a higher layer that builds a guard closure (the `inflow-rag` embed
/// handler) can name the argument without taking a direct `rusqlite`
/// dependency; the guard still runs inside the same `Db::write` transaction.
pub use rusqlite::Transaction as WriteTransaction;

/// `app_metadata` key holding the active embedding generation number.
pub const EMBEDDING_ACTIVE_KEY: &str = "active_embedding_generation";

/// `app_metadata` key holding the last recorded vector-index error.
pub const EMBEDDING_LAST_ERROR_KEY: &str = "embedding_last_error";

/// Chunks embedded per provider call during a rebuild or backfill.
///
/// Matches the legacy `VectorIndexManager(batch_size=32)` default: large enough
/// to amortise an HTTP round trip, small enough to bound peak memory.
pub const BATCH_SIZE: usize = 32;

/// Hard cap on the chunks one synchronous rebuild may embed (legacy
/// `_MAX_REBUILD_CHUNKS`): a rebuild holds every vector in memory.
pub const MAX_REBUILD_CHUNKS: usize = 200_000;

/// Longest recorded error text (legacy `_record_error` truncated to 500).
const MAX_ERROR_LENGTH: usize = 500;

// ----------------------------------------------------------------------
// Vector <-> BLOB
// ----------------------------------------------------------------------

/// Serialise a vector as tightly packed little-endian `f32`.
///
/// The layout is the one the Python core writes (`struct.pack("<Nf", ...)`), so
/// a database produced by either implementation stays readable by the other.
/// An empty slice encodes to an empty BLOB; the schema forbids zero dimensions,
/// so a stored empty vector only ever appears as corrupt data (and
/// [`blob_to_vector`] rejects it, exactly like the legacy decoder).
#[must_use]
pub fn vector_to_blob(vector: &[f32]) -> Vec<u8> {
    let mut blob = Vec::with_capacity(std::mem::size_of_val(vector));
    for component in vector {
        blob.extend_from_slice(&component.to_le_bytes());
    }
    blob
}

/// Deserialise a BLOB produced by [`vector_to_blob`].
///
/// # Errors
///
/// `embedding_error` when the BLOB is empty or its length is not a multiple of
/// four: that data cannot have come from [`vector_to_blob`].
pub fn blob_to_vector(blob: &[u8]) -> Result<Vec<f32>> {
    if blob.is_empty() || !blob.len().is_multiple_of(4) {
        return Err(IwError::new(
            ErrorCode::EmbeddingError,
            "stored embedding vector is corrupt",
        ));
    }
    let (lanes, _tail) = blob.as_chunks::<4>();
    let mut vector = Vec::with_capacity(lanes.len());
    for lane in lanes {
        vector.push(f32::from_le_bytes(*lane));
    }
    Ok(vector)
}

/// The piece of the embedder this crate depends on.
///
/// Implemented by `inflow-rag` (M4) for the local hashing provider and the HTTP
/// providers. Implementations must be thread-safe and must return
/// L2-**normalised** vectors of exactly [`Embedder::dimensions`] components:
/// [`search_vectors`] compares by plain dot product.
pub trait Embedder: Send + Sync {
    /// Stable provider identifier (`local_hashing`, `openai`, …).
    fn provider_id(&self) -> &str;

    /// Model name; part of the generation identity, like the provider.
    fn model(&self) -> &str;

    /// Vector width; a change forces a rebuild.
    fn dimensions(&self) -> u32;

    /// Whether this provider sends text to another machine.
    ///
    /// Remote providers must never index `local_only` items: rebuilds,
    /// incremental writes and coverage counters all filter those rows out.
    fn is_remote(&self) -> bool {
        false
    }

    /// Embed a batch of texts.
    ///
    /// The result must have the same length as `texts`, and every vector must
    /// have exactly [`Embedder::dimensions`] finite components.
    ///
    /// # Errors
    ///
    /// Whatever the provider reports (network, quota, model failure) as an
    /// [`IwError`]; the caller records it and marks the build failed.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;

    /// Embed one search query.
    ///
    /// Providers whose model needs a query-side instruction (BGE, E5) override
    /// this; the default keeps the historical `embed` semantics. Retrieval uses
    /// this method so document and query prefixes never mix.
    ///
    /// # Errors
    ///
    /// The provider's error, or `embedding_provider_error` when it returns a
    /// wrong number of vectors.
    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        let vectors = self.embed(&[query.to_owned()])?;
        if vectors.len() != 1 {
            return Err(IwError::new(
                ErrorCode::EmbeddingProviderError,
                "embedding provider returned a wrong number of query vectors",
            )
            .with_detail("provider", self.provider_id().to_owned()));
        }
        vectors
            .into_iter()
            .next()
            .ok_or_else(|| IwError::internal("one query vector disappeared"))
    }
}

/// Public state of the active embedding generation.
///
/// `generation == 0` means *no usable generation exists*; [`Self::status`] is
/// then [`GenerationStatus::Failed`], because [`GenerationStatus`] has no
/// "absent" variant. [`Self::last_error`] distinguishes "never built" from
/// "the last build failed".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingIndexStatus {
    /// Active embedding generation, `0` when there is none.
    pub generation: i64,
    /// Chunk generation the active embedding generation was built from.
    pub index_generation: i64,
    /// Provider that produced the vectors.
    pub provider_id: String,
    /// Model that produced the vectors.
    pub model: String,
    /// Vector width of the stored vectors.
    pub dimensions: u32,
    /// Lifecycle state (`Ready` only for a usable generation).
    pub status: GenerationStatus,
    /// Number of stored vectors in the active generation.
    pub chunk_count: u64,
    /// When the generation was created.
    pub created_at: Option<DateTime<Utc>>,
    /// When the generation became ready (or was abandoned).
    pub completed_at: Option<DateTime<Utc>>,
    /// Last recorded build error (`"{code}: {message}"`), if any.
    pub last_error: Option<String>,
}

/// Current-chunk coverage of the active embedding generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EmbeddingIndexProgress {
    /// Visible chunks at the current revision in the active chunk generation.
    pub expected_chunk_count: u64,
    /// Expected chunks that have no vector in the active embedding generation.
    pub pending_chunks: u64,
}

/// One vector to persist for a chunk of the active chunk generation.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingRow {
    /// The chunk the vector belongs to.
    pub chunk_id: ChunkId,
    /// The item owning the chunk (denormalised for per-item deletes).
    pub item_id: ItemId,
    /// Hash of the chunk text the vector was computed from.
    pub content_hash: String,
    /// The vector itself, already normalised by the embedder.
    pub vector: Vec<f32>,
}

// ----------------------------------------------------------------------
// Low-level repository
// ----------------------------------------------------------------------

const UPSERT_EMBEDDING_SQL: &str = "
INSERT INTO chunk_embeddings(
    chunk_id, generation, item_id, dimensions, vector, content_hash, created_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(chunk_id, generation) DO UPDATE SET
    dimensions = excluded.dimensions,
    vector = excluded.vector,
    content_hash = excluded.content_hash,
    created_at = excluded.created_at";

/// Insert (or replace) the vectors of one generation.
///
/// Idempotent by construction: `(chunk_id, generation)` is the primary key and
/// a second write of the same chunk updates the existing row.
///
/// # Errors
///
/// * `validation_error` when `generation` is not positive;
/// * `embedding_unavailable` when the generation row does not exist;
/// * `embedding_dimension_mismatch` when a vector's width differs from the
///   generation's recorded `dimensions` — nothing is written in that case.
pub fn add_embeddings(
    tx: &Transaction<'_>,
    generation: i64,
    rows: &[EmbeddingRow],
) -> Result<usize> {
    if generation < 1 {
        return Err(IwError::validation(
            "generation",
            "generation must be a positive integer",
        ));
    }
    let dimensions = generation_dimensions(tx, generation)?;
    // Check every row before writing any, so a bad batch cannot leave the
    // generation half-populated inside the caller's transaction.
    for row in rows {
        if row.vector.len() != dimensions as usize {
            return Err(dimension_mismatch(dimensions as usize, row.vector.len()));
        }
    }
    let now = ts_to_micros(inflow_domain::validate::utc_now());
    for row in rows {
        tx.execute(
            UPSERT_EMBEDDING_SQL,
            params![
                row.chunk_id.to_string(),
                generation,
                row.item_id.to_string(),
                i64::from(dimensions),
                vector_to_blob(&row.vector),
                row.content_hash,
                now,
            ],
        )
        .map_err(|error| storage("failed to store an embedding vector", &error))?;
    }
    Ok(rows.len())
}

/// Delete the vectors of one item, optionally restricted to one generation.
///
/// Returns the number of deleted rows.
///
/// # Errors
///
/// `storage_error` when SQLite rejects the delete.
pub fn delete_embeddings_for_item(
    tx: &Transaction<'_>,
    item_id: ItemId,
    generation: Option<i64>,
) -> Result<usize> {
    let deleted = match generation {
        Some(generation) => tx.execute(
            "DELETE FROM chunk_embeddings WHERE item_id = ?1 AND generation = ?2",
            params![item_id.to_string(), generation],
        ),
        None => tx.execute(
            "DELETE FROM chunk_embeddings WHERE item_id = ?1",
            params![item_id.to_string()],
        ),
    }
    .map_err(|error| storage("failed to delete embedding vectors", &error))?;
    Ok(deleted)
}

/// Number of stored vectors in one generation.
///
/// # Errors
///
/// `storage_error` when SQLite rejects the count.
pub fn count_embeddings(conn: &Connection, generation: i64) -> Result<u64> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM chunk_embeddings WHERE generation = ?1",
            params![generation],
            |row| row.get(0),
        )
        .map_err(|error| storage("failed to count embedding vectors", &error))?;
    u64::try_from(count).map_err(|_| IwError::storage("stored embedding count is negative"))
}

/// Exact cosine search over one embedding generation.
///
/// The vectors are compared against `query` by dot product (they are unit
/// vectors, so that *is* the cosine), best first. Rows from other generations,
/// rows whose chunk is not in `index_generation`, rows of deleted or `secret`
/// items, and rows that fail [`SearchFilters`] never become hits; rows whose
/// dimensions or BLOB disagree with `query` are skipped individually.
///
/// # Errors
///
/// * `embedding_error` when `query` is empty;
/// * `storage_error` when SQLite rejects the query.
pub fn search_vectors(
    conn: &Connection,
    query: &[f32],
    generation: i64,
    index_generation: i64,
    limit: u32,
    filters: &SearchFilters,
) -> Result<Vec<VectorHit>> {
    if query.is_empty() {
        return Err(IwError::new(
            ErrorCode::EmbeddingError,
            "query vector must not be empty",
        ));
    }
    if limit == 0 || generation <= 0 || index_generation <= 0 {
        return Ok(Vec::new());
    }

    let mut values: Vec<SqlValue> = Vec::with_capacity(2 + 8);
    values.push(SqlValue::Integer(generation));
    values.push(SqlValue::Integer(index_generation));
    let mut clauses: Vec<&'static str> = Vec::new();
    push_filter_clauses(filters, &mut clauses, &mut values);

    // Only fixed fragments are concatenated; every value is bound.
    let mut sql = String::from(
        "SELECT e.chunk_id, e.vector, e.dimensions, e.item_id,
                c.document_id, c.content, d.source_locator,
                i.title, i.primary_type, i.category, i.tags_json, i.updated_at,
                i.cloud_policy, i.security_level
         FROM chunk_embeddings e
         JOIN chunks c ON c.id = e.chunk_id
         JOIN documents d ON d.id = c.document_id
         JOIN items i ON i.id = c.item_id
         WHERE e.generation = ? AND c.generation = ?
           AND d.revision = i.current_revision
           AND i.deleted_at IS NULL
           AND i.security_level <> 'secret'",
    );
    for clause in &clauses {
        sql.push_str(" AND ");
        sql.push_str(clause);
    }
    sql.push_str(" ORDER BY e.chunk_id ASC");

    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage("failed to prepare the vector search", &error))?;
    let mapped = statement
        .query_map(params_from_iter(values.iter()), |row| {
            Ok(HitRow {
                chunk_id: row.get(0)?,
                vector: row.get(1)?,
                dimensions: row.get(2)?,
                item_id: row.get(3)?,
                document_id: row.get(4)?,
                content: row.get(5)?,
                source_locator: row.get(6)?,
                title: row.get(7)?,
                primary_type: row.get(8)?,
                category: row.get(9)?,
                tags_json: row.get(10)?,
                updated_at: row.get(11)?,
                cloud_policy: row.get(12)?,
                security_level: row.get(13)?,
            })
        })
        .map_err(|error| storage("failed to run the vector search", &error))?;

    let expected = query.len();
    // `None` when the query is wider than SQLite's INTEGER: no stored row can
    // match, so every row is skipped.
    let expected_width = i64::try_from(expected).ok();
    let mut scored: Vec<(f64, ChunkId, VectorHit)> = Vec::new();
    for row in mapped {
        let row = row.map_err(|error| storage("failed to read a vector search row", &error))?;
        // A row that belongs to a foreign or corrupt generation is skipped, not
        // fatal: retrieval must survive one bad vector.
        if Some(row.dimensions) != expected_width {
            continue;
        }
        let Ok(vector) = blob_to_vector(&row.vector) else {
            continue;
        };
        if vector.len() != expected {
            continue;
        }
        let similarity = dot_product(query, &vector);
        if !similarity.is_finite() || similarity <= 0.0 {
            continue;
        }
        let Some(hit) = row.into_hit(similarity) else {
            continue;
        };
        scored.push((similarity, hit.chunk_id(), hit));
    }

    // Descending similarity, then ascending chunk id: total order, so the same
    // data always produces the same ranking.
    scored.sort_by(|left, right| {
        right
            .0
            .total_cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    scored.truncate(limit as usize);
    Ok(scored.into_iter().map(|(_, _, hit)| hit).collect())
}

// ----------------------------------------------------------------------
// Manager: status
// ----------------------------------------------------------------------

/// Read the active embedding generation, honouring only `ready` rows.
///
/// A pointer at a `building` or `failed` generation — or at a generation whose
/// row is gone — reads as `0`, so callers cannot accidentally read a generation
/// that is not complete.
///
/// # Errors
///
/// `storage_error` when SQLite rejects the metadata or generation query.
pub fn active_generation(conn: &Connection) -> Result<i64> {
    Ok(active_row(conn)?
        .map(|row| row.generation)
        .unwrap_or_default())
}

/// Whether the vector channel can answer: a `ready` generation bound to the
/// current chunk generation, with at least one stored vector.
///
/// # Errors
///
/// `storage_error` when SQLite rejects the status query.
pub fn is_usable(db: &Db) -> Result<bool> {
    Ok(snapshot(db)?.is_usable())
}

/// Public state of the active embedding generation.
///
/// # Errors
///
/// `storage_error` when SQLite rejects the status query, or when a stored
/// status value is outside the schema's `CHECK` set.
pub fn status(db: &Db) -> Result<EmbeddingIndexStatus> {
    Ok(snapshot(db)?.status)
}

// ----------------------------------------------------------------------
// Manager: build lifecycle
// ----------------------------------------------------------------------

/// Rebuild only when the stored generation no longer matches the world.
///
/// A rebuild happens when there is no `ready` generation, when the generation
/// is bound to an older chunk generation, or when
/// `(provider_id, model, dimensions)` differs from `embedder`. Otherwise the
/// current status is returned untouched, which makes this safe to call on every
/// startup.
///
/// Failures do **not** propagate (the legacy behaviour: the core must stay usable
/// in full-text-only mode); they are recorded and visible through
/// [`EmbeddingIndexStatus::last_error`] and [`is_usable`].
///
/// A database that already holds chunk vectors but no item vectors — every
/// library written before item vectors existed — gets them backfilled here, once,
/// on its first open: the rows are derived from the stored chunk vectors and the
/// embedder is not called. That backfill is best effort too: it runs on the
/// startup path, so a failure only means the semantic channel stays unavailable
/// until the next rebuild, which recomputes the rows anyway.
///
/// # Errors
///
/// `storage_error` when SQLite rejects a status or metadata query.
pub fn ensure_current(db: &Db, embedder: &dyn Embedder) -> Result<EmbeddingIndexStatus> {
    let current = snapshot(db)?;
    if !current.needs_rebuild(embedder) {
        backfill_item_vectors(db, &current);
        return Ok(current.status);
    }
    if current.chunk_generation <= 0 {
        // Nothing has been chunked yet: there is no index to embed, and
        // recording an error here would just scare the first startup.
        return Ok(current.status);
    }
    match rebuild(db, embedder) {
        Ok(status) => Ok(status),
        Err(error) => {
            // `rebuild` already marked its generation failed; recording here as
            // well covers the failures that happen before a generation exists
            // (an incomplete provider identity, for example). Recording twice
            // with the same text is harmless — the key is overwritten.
            record_error(db, &error);
            status(db)
        }
    }
}

/// Embed every visible chunk into a fresh generation and switch to it.
///
/// The previous `ready` generation is retained for rollback; anything older is
/// pruned. A failure marks the new generation `failed`, records the error and
/// propagates it.
///
/// # Errors
///
/// * `embedding_unavailable` when the embedder identity is incomplete or no
///   chunk generation exists yet;
/// * `vector_index_too_large` when more than [`MAX_REBUILD_CHUNKS`] chunks would
///   be embedded;
/// * `embedding_provider_error` / `embedding_dimension_mismatch` when the
///   provider misbehaves;
/// * `vector_index_generation_changed` when the chunk index moved during the
///   build;
/// * `storage_error` when SQLite rejects a statement.
pub fn rebuild(db: &Db, embedder: &dyn Embedder) -> Result<EmbeddingIndexStatus> {
    rebuild_with_progress(db, embedder, &mut |_, _| {})
}

/// [`rebuild`] with chunk-level progress.
///
/// `on_progress(completed_chunks, total_chunks)` runs once with `(0, total)`
/// after the snapshot and after every embedded batch. It is called on the
/// caller's thread, so it must stay cheap (the core stores two atomics).
///
/// # Errors
///
/// The same errors as [`rebuild`].
pub fn rebuild_with_progress(
    db: &Db,
    embedder: &dyn Embedder,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<EmbeddingIndexStatus> {
    let identity = ProviderIdentity::from_embedder(embedder)?;

    let (index_generation, chunks) = db.snapshot(|connection| {
        let index_generation = active_index_generation(connection)?;
        let chunks = if index_generation > 0 {
            let sql = if embedder.is_remote() {
                CHUNK_ROWS_CLOUD_SQL
            } else {
                CHUNK_ROWS_SQL
            };
            query_chunk_rows(connection, sql, &[SqlValue::Integer(index_generation)])?
        } else {
            Vec::new()
        };
        Ok((index_generation, chunks))
    })?;
    if index_generation <= 0 {
        return Err(IwError::new(
            ErrorCode::VectorIndexUnavailable,
            "no active chunk generation: build the text index first",
        ));
    }
    if chunks.len() > MAX_REBUILD_CHUNKS {
        return Err(IwError::new(
            ErrorCode::VectorIndexTooLarge,
            "the vector index is too large to rebuild synchronously",
        )
        .with_detail("chunks", chunks.len())
        .with_detail("maximum", MAX_REBUILD_CHUNKS));
    }

    let generation = begin_generation(db, index_generation, &identity)?;
    on_progress(0, chunks.len());
    let rows = match embed_rows_with_progress(embedder, &identity, &chunks, on_progress) {
        Ok(rows) => rows,
        Err(error) => {
            fail_generation(db, generation, &error);
            return Err(error);
        }
    };
    match finish_generation(db, generation, index_generation, &identity, &rows) {
        Ok(()) => status(db),
        Err(error) => {
            fail_generation(db, generation, &error);
            Err(error)
        }
    }
}

/// What a write-time guard decides about one incremental vector write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardDecision {
    /// Continue with the delete-then-insert of this item's vectors.
    Proceed,
    /// Skip the write entirely: no vector is deleted, inserted or counted.
    Skip,
}

/// Embed the current-revision chunks of one document.
///
/// Returns the number of vectors written. A document whose item has no
/// current-revision chunks (a stale revision, a deleted item, an unknown id)
/// yields `0` instead of an error, so the embed job can treat "nothing to do"
/// and "done" the same way.
///
/// The write is delete-then-insert **per item**, because sibling documents of
/// the same item share the vector rows: embedding only this document's chunks
/// while deleting all of the item's vectors would drop the siblings.
///
/// This is [`index_document_with_guard`] with a guard that always proceeds.
///
/// # Errors
///
/// * `vector_index_unavailable` when no generation can be made current;
/// * the provider's error, or `embedding_dimension_mismatch`;
/// * `storage_error` when SQLite rejects a statement.
pub fn index_document(db: &Db, embedder: &dyn Embedder, document_id: DocumentId) -> Result<usize> {
    index_document_with_guard(db, embedder, document_id, |_| Ok(GuardDecision::Proceed))
}

/// [`index_document`] with a write-time guard.
///
/// `guard` runs exactly once, **inside** the write transaction: after the
/// active embedding generation has been re-checked and before the item's
/// vectors are deleted. Returning [`GuardDecision::Skip`] makes the call a
/// no-op that reports `0`; returning an error rolls the transaction back, so no
/// vector is deleted or inserted. A generation that changed while the vectors
/// were computed is checked before the guard and reported as `0` without ever
/// calling it.
///
/// # Errors
///
/// The same errors as [`index_document`], plus the guard's own error (which
/// aborts the write transaction).
pub fn index_document_with_guard(
    db: &Db,
    embedder: &dyn Embedder,
    document_id: DocumentId,
    guard: impl FnOnce(&Transaction<'_>) -> Result<GuardDecision>,
) -> Result<usize> {
    let mut current = snapshot(db)?;
    if !current.is_bound() {
        // A rebuild may make the generation current; its outcome is read back
        // from the database rather than trusted from the return value, because
        // `ensure_current` degrades instead of propagating.
        ensure_current(db, embedder)?;
        current = snapshot(db)?;
    }
    if !current.is_bound() {
        let reason = current
            .status
            .last_error
            .clone()
            .unwrap_or_else(|| "vector index is not ready".to_owned());
        return Err(IwError::new(ErrorCode::VectorIndexUnavailable, reason));
    }

    let generation = current.status.generation;
    let identity = ProviderIdentity {
        provider_id: current.status.provider_id.clone(),
        model: current.status.model.clone(),
        dimensions: current.status.dimensions,
    };
    let (item_id, chunks) = db.read(|connection| {
        let Some(item_id) = document_item(connection, document_id)? else {
            return Ok((None, Vec::new()));
        };
        let sql = if embedder.is_remote() {
            ITEM_CHUNK_ROWS_CLOUD_SQL
        } else {
            ITEM_CHUNK_ROWS_SQL
        };
        let chunks = query_chunk_rows(
            connection,
            sql,
            &[
                SqlValue::Text(item_id.to_string()),
                SqlValue::Integer(current.chunk_generation),
            ],
        )?;
        Ok((Some(item_id), chunks))
    })?;
    let Some(item_id) = item_id else {
        return Ok(0);
    };
    if chunks.is_empty() {
        return Ok(0);
    }

    let source_revision = chunks.iter().map(|chunk| chunk.revision).max().unwrap_or(1);
    let embedded = embed_rows(embedder, &identity, &chunks)?;
    let written = db.write(|tx| {
        if active_generation(tx)? != generation {
            // A concurrent rebuild switched generations; the job will be
            // retried against the new generation.
            return Ok(0);
        }
        if guard(tx)? == GuardDecision::Skip {
            return Ok(0);
        }
        delete_embeddings_for_item(tx, item_id, Some(generation))?;
        let written = add_embeddings(tx, generation, &embedded)?;
        // `embedded` holds every current chunk of the item — siblings of this
        // document included, because the delete above was per item — so the item
        // vector is derived from the item's full chunk set. Written in the same
        // transaction as the chunk rows it describes.
        write_item_vector(
            tx,
            &identity,
            &item_id.to_string(),
            source_revision,
            &embedded,
        )?;
        refresh_generation_count(tx, generation)?;
        Ok(written)
    })?;
    Ok(written)
}

/// Embed the current revision of one item.
///
/// Returns the number of vectors written; an unknown item (or an item without a
/// document at its current revision) yields `0`.
///
/// This is [`index_item_with_guard`] with a guard that always proceeds.
///
/// # Errors
///
/// The same errors as [`index_document`].
pub fn index_item(db: &Db, embedder: &dyn Embedder, item_id: ItemId) -> Result<usize> {
    index_item_with_guard(db, embedder, item_id, |_| Ok(GuardDecision::Proceed))
}

/// [`index_item`] with a write-time guard.
///
/// The current revision's document is resolved first; when there is none the
/// call is an idempotent `0` and the guard is never invoked because no vector
/// could be written. Otherwise the guard semantics are exactly those of
/// [`index_document_with_guard`].
///
/// # Errors
///
/// The same errors as [`index_item`], plus the guard's own error.
pub fn index_item_with_guard(
    db: &Db,
    embedder: &dyn Embedder,
    item_id: ItemId,
    guard: impl FnOnce(&Transaction<'_>) -> Result<GuardDecision>,
) -> Result<usize> {
    let document = db.read(|connection| current_document(connection, item_id))?;
    match document {
        Some(document_id) => index_document_with_guard(db, embedder, document_id, guard),
        None => Ok(0),
    }
}

/// Items whose current-revision chunks have no vector in the active generation.
///
/// Ordered by item id so a backfill is reproducible. Returns nothing when no
/// generation is bound to the current chunk generation — there is nothing to
/// backfill into.
///
/// # Errors
///
/// `storage_error` when SQLite rejects the query.
pub fn pending_items(db: &Db, limit: u32) -> Result<Vec<ItemId>> {
    pending_items_for(db, limit, false)
}

/// [`pending_items`] scoped to the provider: a remote embedder never backfills
/// `local_only` items.
///
/// # Errors
///
/// `storage_error` when SQLite rejects the query.
pub fn pending_items_for(db: &Db, limit: u32, cloud_allowed_only: bool) -> Result<Vec<ItemId>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let current = snapshot(db)?;
    if !current.is_bound() {
        return Ok(Vec::new());
    }
    let sql = if cloud_allowed_only {
        PENDING_ITEMS_CLOUD_SQL
    } else {
        PENDING_ITEMS_SQL
    };
    db.read(|connection| {
        let mut statement = connection
            .prepare(sql)
            .map_err(|error| storage("failed to prepare the pending-item query", &error))?;
        let mapped = statement
            .query_map(
                params![
                    current.status.generation,
                    current.chunk_generation,
                    i64::from(limit)
                ],
                |row| row.get::<_, String>(0),
            )
            .map_err(|error| storage("failed to run the pending-item query", &error))?;
        let mut items = Vec::new();
        for row in mapped {
            let raw = row.map_err(|error| storage("failed to read a pending item", &error))?;
            items.push(ItemId::parse(&raw, "item_id")?);
        }
        Ok(items)
    })
}

/// Count current visible chunks and those still missing from the vector index.
///
/// This is the read-only counterpart of the legacy `EmbeddingIndexStatus`
/// `expected_chunk_count`/`pending_chunks` fields. Counts never include secret,
/// deleted or stale-revision rows. An absent generation has zero pending chunks.
pub fn progress(db: &Db) -> Result<EmbeddingIndexProgress> {
    progress_for(db, false)
}

/// [`progress`] scoped to the provider: remote embedders must not count
/// `local_only` rows, otherwise the coverage status would stay incomplete
/// forever (those rows are intentionally never embedded).
///
/// # Errors
///
/// `storage_error` when SQLite rejects the count queries.
pub fn progress_for(db: &Db, cloud_allowed_only: bool) -> Result<EmbeddingIndexProgress> {
    let current = snapshot(db)?;
    let extra = if cloud_allowed_only {
        " AND i.cloud_policy = 'cloud_allowed'"
    } else {
        ""
    };
    let expected_sql = format!(
        "SELECT COUNT(*) FROM chunks c
         JOIN documents d ON d.id = c.document_id
         JOIN items i ON i.id = c.item_id
         WHERE c.generation = ?1 AND d.revision = i.current_revision
           AND i.deleted_at IS NULL AND i.security_level <> 'secret'{extra}"
    );
    let pending_sql = format!(
        "SELECT COUNT(*) FROM chunks c
         JOIN documents d ON d.id = c.document_id
         JOIN items i ON i.id = c.item_id
         LEFT JOIN chunk_embeddings e
           ON e.chunk_id = c.id AND e.generation = ?1
         WHERE c.generation = ?2 AND d.revision = i.current_revision
           AND i.deleted_at IS NULL AND i.security_level <> 'secret'{extra}
           AND e.chunk_id IS NULL"
    );
    db.read(|connection| {
        let expected = if current.chunk_generation > 0 {
            connection.query_row(&expected_sql, [current.chunk_generation], |row| {
                row.get::<_, i64>(0)
            })
        } else {
            Ok(0)
        }
        .map_err(|error| storage("failed to count expected embedding chunks", &error))?;
        let pending = if current.status.generation > 0 && current.chunk_generation > 0 {
            connection.query_row(
                &pending_sql,
                params![current.status.generation, current.chunk_generation],
                |row| row.get::<_, i64>(0),
            )
        } else {
            Ok(0)
        }
        .map_err(|error| storage("failed to count pending embedding chunks", &error))?;
        Ok(EmbeddingIndexProgress {
            expected_chunk_count: u64::try_from(expected)
                .map_err(|_| IwError::storage("expected embedding chunk count is out of range"))?,
            pending_chunks: u64::try_from(pending)
                .map_err(|_| IwError::storage("pending embedding chunk count is out of range"))?,
        })
    })
}

/// Backfill every pending item, up to `limit`, and return the vectors written.
///
/// # Errors
///
/// The same errors as [`index_item`].
pub fn index_pending(db: &Db, embedder: &dyn Embedder, limit: u32) -> Result<usize> {
    let mut written = 0;
    for item_id in pending_items_for(db, limit, embedder.is_remote())? {
        written += index_item(db, embedder, item_id)?;
    }
    Ok(written)
}

/// Embed `query` and return the nearest chunks of the active generation.
///
/// Returns an empty vector (never an error) when the query is blank, `limit` is
/// zero, or no usable generation exists: the hybrid channel decides whether to
/// report `degraded`, this layer only refuses to invent hits.
///
/// # Errors
///
/// * the provider's error from [`Embedder::embed`];
/// * `embedding_provider_error` when the provider returns a wrong number of
///   vectors;
/// * `embedding_dimension_mismatch` when the query vector width differs from the
///   generation's dimensions;
/// * `storage_error` when SQLite rejects the search.
pub fn search_text(
    db: &Db,
    embedder: &dyn Embedder,
    query: &str,
    limit: u32,
    filters: &SearchFilters,
) -> Result<Vec<VectorHit>> {
    if query.trim().is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let current = snapshot(db)?;
    if !current.is_bound() {
        return Ok(Vec::new());
    }
    let vector = embedder.embed_query(query)?;
    if vector.len() != current.status.dimensions as usize {
        return Err(dimension_mismatch(
            current.status.dimensions as usize,
            vector.len(),
        ));
    }
    db.read(|connection| {
        search_vectors(
            connection,
            &vector,
            current.status.generation,
            current.chunk_generation,
            limit,
            filters,
        )
    })
}

// ----------------------------------------------------------------------
// Internals: status
// ----------------------------------------------------------------------

/// One row of `embedding_generations`.
struct GenerationRow {
    generation: i64,
    index_generation: i64,
    provider_id: String,
    model: String,
    dimensions: u32,
    status: GenerationStatus,
    chunk_count: u64,
    created_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
}

/// The status plus the chunk generation it has to be compared against.
struct Snapshot {
    status: EmbeddingIndexStatus,
    chunk_generation: i64,
}

impl Snapshot {
    /// A `ready` generation built from the current chunk generation.
    fn is_bound(&self) -> bool {
        self.status.status == GenerationStatus::Ready
            && self.status.generation > 0
            && self.status.index_generation == self.chunk_generation
    }

    /// Bound *and* holding at least one vector.
    fn is_usable(&self) -> bool {
        self.is_bound() && self.status.chunk_count > 0
    }

    /// Whether `embedder` requires a rebuild.
    fn needs_rebuild(&self, embedder: &dyn Embedder) -> bool {
        !self.is_bound()
            || self.status.provider_id != embedder.provider_id()
            || self.status.model != embedder.model()
            || self.status.dimensions != embedder.dimensions()
    }
}

fn snapshot(db: &Db) -> Result<Snapshot> {
    db.read(|connection| {
        let chunk_generation = active_index_generation(connection)?;
        let last_error = read_last_error(connection)?;
        let status = match active_row(connection)? {
            Some(row) => EmbeddingIndexStatus {
                generation: row.generation,
                index_generation: row.index_generation,
                provider_id: row.provider_id,
                model: row.model,
                dimensions: row.dimensions,
                status: row.status,
                chunk_count: row.chunk_count,
                created_at: row.created_at,
                completed_at: row.completed_at,
                last_error,
            },
            None => EmbeddingIndexStatus {
                generation: 0,
                index_generation: chunk_generation,
                provider_id: String::new(),
                model: String::new(),
                dimensions: 0,
                status: GenerationStatus::Failed,
                chunk_count: 0,
                created_at: None,
                completed_at: None,
                last_error,
            },
        };
        Ok(Snapshot {
            status,
            chunk_generation,
        })
    })
}

/// The active `ready` generation, if any.
///
/// The [`EMBEDDING_ACTIVE_KEY`] pointer decides *which* `ready` generation is
/// active (that is what makes a deliberate rollback possible). It is not a
/// single point of failure: when it is missing, names a row that no longer
/// exists or names a generation that is not `ready`, the highest `ready`
/// generation is used instead, so a lost pointer cannot hide an index that is
/// otherwise complete.
fn active_row(conn: &Connection) -> Result<Option<GenerationRow>> {
    let pointer = read_metadata_i64(conn, EMBEDDING_ACTIVE_KEY)?;
    if pointer > 0 {
        if let Some(row) = load_generation(conn, pointer)? {
            if row.status == GenerationStatus::Ready {
                return Ok(Some(row));
            }
        }
    }
    let newest: Option<i64> = conn
        .query_row(
            "SELECT MAX(generation) FROM embedding_generations WHERE status = 'ready'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| storage("failed to read the newest embedding generation", &error))?;
    match newest {
        Some(generation) if generation > 0 => load_generation(conn, generation),
        _ => Ok(None),
    }
}

/// Raw `embedding_generations` row, still in SQLite's integer/string types.
struct RawGeneration {
    generation: i64,
    index_generation: i64,
    provider_id: String,
    model: String,
    dimensions: i64,
    status: String,
    chunk_count: i64,
    created_at: Option<i64>,
    completed_at: Option<i64>,
}

impl TryFrom<RawGeneration> for GenerationRow {
    type Error = IwError;

    fn try_from(raw: RawGeneration) -> Result<Self> {
        Ok(Self {
            generation: raw.generation,
            index_generation: raw.index_generation,
            provider_id: raw.provider_id,
            model: raw.model,
            dimensions: u32::try_from(raw.dimensions)
                .map_err(|_| IwError::storage("stored embedding dimensions are out of range"))?,
            status: GenerationStatus::parse(&raw.status, "embedding_generations.status")?,
            chunk_count: u64::try_from(raw.chunk_count)
                .map_err(|_| IwError::storage("stored embedding chunk count is negative"))?,
            created_at: ts_from_micros_opt(raw.created_at)?,
            completed_at: ts_from_micros_opt(raw.completed_at)?,
        })
    }
}

fn load_generation(conn: &Connection, generation: i64) -> Result<Option<GenerationRow>> {
    let raw = conn
        .query_row(
            "SELECT generation, index_generation, provider_id, model, dimensions,
                    status, chunk_count, created_at, completed_at
             FROM embedding_generations WHERE generation = ?1",
            params![generation],
            |row| {
                Ok(RawGeneration {
                    generation: row.get(0)?,
                    index_generation: row.get(1)?,
                    provider_id: row.get(2)?,
                    model: row.get(3)?,
                    dimensions: row.get(4)?,
                    status: row.get(5)?,
                    chunk_count: row.get(6)?,
                    created_at: row.get(7)?,
                    completed_at: row.get(8)?,
                })
            },
        )
        .optional()
        .map_err(|error| storage("failed to read the embedding generation", &error))?;
    raw.map(GenerationRow::try_from).transpose()
}

fn generation_dimensions(conn: &Connection, generation: i64) -> Result<u32> {
    let dimensions: Option<i64> = conn
        .query_row(
            "SELECT dimensions FROM embedding_generations WHERE generation = ?1",
            params![generation],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage("failed to read the embedding dimensions", &error))?;
    match dimensions {
        Some(value) => u32::try_from(value)
            .map_err(|_| IwError::storage("stored embedding dimensions are out of range")),
        None => Err(IwError::new(
            ErrorCode::EmbeddingUnavailable,
            format!("embedding generation {generation} does not exist"),
        )),
    }
}

// ----------------------------------------------------------------------
// Internals: chunk collection
// ----------------------------------------------------------------------

const CHUNK_ROWS_SQL: &str = "
SELECT c.id, c.item_id, c.content_hash, c.heading, c.content, i.title, i.category, i.tags_json, d.revision
FROM chunks c
JOIN documents d ON d.id = c.document_id
JOIN items i ON i.id = c.item_id
WHERE c.generation = ?1 AND d.revision = i.current_revision
  AND i.deleted_at IS NULL AND i.security_level <> 'secret'
ORDER BY c.item_id ASC, c.document_id ASC, c.ordinal ASC";

const ITEM_CHUNK_ROWS_SQL: &str = "
SELECT c.id, c.item_id, c.content_hash, c.heading, c.content, i.title, i.category, i.tags_json, d.revision
FROM chunks c
JOIN documents d ON d.id = c.document_id
JOIN items i ON i.id = c.item_id
WHERE c.item_id = ?1 AND c.generation = ?2
  AND d.revision = i.current_revision
  AND i.deleted_at IS NULL AND i.security_level <> 'secret'
ORDER BY c.document_id ASC, c.ordinal ASC";

/// Rebuild candidates when the provider is remote: `local_only` rows stay out.
const CHUNK_ROWS_CLOUD_SQL: &str = "
SELECT c.id, c.item_id, c.content_hash, c.heading, c.content, i.title, i.category, i.tags_json, d.revision
FROM chunks c
JOIN documents d ON d.id = c.document_id
JOIN items i ON i.id = c.item_id
WHERE c.generation = ?1 AND d.revision = i.current_revision
  AND i.deleted_at IS NULL AND i.security_level <> 'secret'
  AND i.cloud_policy = 'cloud_allowed'
ORDER BY c.item_id ASC, c.document_id ASC, c.ordinal ASC";

/// Per-item incremental candidates for a remote provider.
const ITEM_CHUNK_ROWS_CLOUD_SQL: &str = "
SELECT c.id, c.item_id, c.content_hash, c.heading, c.content, i.title, i.category, i.tags_json, d.revision
FROM chunks c
JOIN documents d ON d.id = c.document_id
JOIN items i ON i.id = c.item_id
WHERE c.item_id = ?1 AND c.generation = ?2
  AND d.revision = i.current_revision
  AND i.deleted_at IS NULL AND i.security_level <> 'secret'
  AND i.cloud_policy = 'cloud_allowed'
ORDER BY c.document_id ASC, c.ordinal ASC";

/// A chunk of the active generation, with everything an embedding needs.
struct ChunkRow {
    chunk_id: ChunkId,
    item_id: ItemId,
    revision: u32,
    content_hash: String,
    title: String,
    category: Option<String>,
    tags: Vec<String>,
    heading: Option<String>,
    content: String,
}

struct RawChunk {
    chunk_id: String,
    item_id: String,
    content_hash: String,
    heading: Option<String>,
    content: String,
    title: String,
    category: Option<String>,
    tags_json: String,
    revision: i64,
}

impl TryFrom<RawChunk> for ChunkRow {
    type Error = IwError;

    fn try_from(raw: RawChunk) -> Result<Self> {
        let revision = u32::try_from(raw.revision)
            .map_err(|_| IwError::storage("stored document revision is out of range"))?;
        let tags: Vec<String> = serde_json::from_str::<Vec<String>>(&raw.tags_json)
            .unwrap_or_default()
            .into_iter()
            .map(|tag| tag.trim().to_owned())
            .filter(|tag| !tag.is_empty())
            .collect();
        Ok(Self {
            chunk_id: ChunkId::parse(&raw.chunk_id, "chunk_id")?,
            item_id: ItemId::parse(&raw.item_id, "item_id")?,
            revision,
            content_hash: raw.content_hash,
            title: raw.title,
            category: raw.category,
            tags,
            heading: raw.heading,
            content: raw.content,
        })
    }
}

fn query_chunk_rows(conn: &Connection, sql: &str, values: &[SqlValue]) -> Result<Vec<ChunkRow>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage("failed to prepare the chunk query", &error))?;
    let mapped = statement
        .query_map(params_from_iter(values.iter()), |row| {
            Ok(RawChunk {
                chunk_id: row.get(0)?,
                item_id: row.get(1)?,
                content_hash: row.get(2)?,
                heading: row.get(3)?,
                content: row.get(4)?,
                title: row.get(5)?,
                category: row.get(6)?,
                tags_json: row.get(7)?,
                revision: row.get(8)?,
            })
        })
        .map_err(|error| storage("failed to run the chunk query", &error))?;
    let mut chunks = Vec::new();
    for row in mapped {
        let raw = row.map_err(|error| storage("failed to read a chunk", &error))?;
        chunks.push(ChunkRow::try_from(raw)?);
    }
    Ok(chunks)
}

/// The text handed to the embedder: title, classification metadata (category
/// and tags when present), heading and content, non-empty parts joined by a
/// newline.
fn embedding_text(chunk: &ChunkRow) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if !chunk.title.is_empty() {
        parts.push(chunk.title.clone());
    }
    if let Some(category) = chunk
        .category
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        parts.push(category.to_owned());
    }
    if !chunk.tags.is_empty() {
        parts.push(chunk.tags.join(" "));
    }
    if let Some(heading) = chunk.heading.as_deref() {
        if !heading.is_empty() {
            parts.push(heading.to_owned());
        }
    }
    if !chunk.content.is_empty() {
        parts.push(chunk.content.clone());
    }
    parts.join("\n")
}

fn document_item(conn: &Connection, document_id: DocumentId) -> Result<Option<ItemId>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT item_id FROM documents WHERE id = ?1",
            params![document_id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage("failed to read the document", &error))?;
    raw.map(|value| ItemId::parse(&value, "item_id"))
        .transpose()
}

fn current_document(conn: &Connection, item_id: ItemId) -> Result<Option<DocumentId>> {
    let revision: Option<i64> = conn
        .query_row(
            "SELECT current_revision FROM items WHERE id = ?1",
            params![item_id.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage("failed to read the item", &error))?;
    let Some(revision) = revision else {
        return Ok(None);
    };
    let raw: Option<String> = conn
        .query_row(
            "SELECT id FROM documents WHERE item_id = ?1 AND revision = ?2
             ORDER BY id ASC LIMIT 1",
            params![item_id.to_string(), revision],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage("failed to read the current document", &error))?;
    raw.map(|value| DocumentId::parse(&value, "document_id"))
        .transpose()
}

const PENDING_ITEMS_SQL: &str = "
SELECT DISTINCT c.item_id
FROM chunks c
JOIN documents d ON d.id = c.document_id
JOIN items i ON i.id = c.item_id
LEFT JOIN chunk_embeddings e ON e.chunk_id = c.id AND e.generation = ?1
WHERE c.generation = ?2 AND d.revision = i.current_revision
  AND i.deleted_at IS NULL AND i.security_level <> 'secret'
  AND e.chunk_id IS NULL
ORDER BY c.item_id ASC
LIMIT ?3";

/// Pending items for a remote provider: `local_only` rows stay out.
const PENDING_ITEMS_CLOUD_SQL: &str = "
SELECT DISTINCT c.item_id
FROM chunks c
JOIN documents d ON d.id = c.document_id
JOIN items i ON i.id = c.item_id
LEFT JOIN chunk_embeddings e ON e.chunk_id = c.id AND e.generation = ?1
WHERE c.generation = ?2 AND d.revision = i.current_revision
  AND i.deleted_at IS NULL AND i.security_level <> 'secret'
  AND i.cloud_policy = 'cloud_allowed'
  AND e.chunk_id IS NULL
ORDER BY c.item_id ASC
LIMIT ?3";

// ----------------------------------------------------------------------
// Internals: build steps
// ----------------------------------------------------------------------

/// Provider identity recorded on a generation.
struct ProviderIdentity {
    provider_id: String,
    model: String,
    dimensions: u32,
}

impl ProviderIdentity {
    fn from_embedder(embedder: &dyn Embedder) -> Result<Self> {
        let provider_id = embedder.provider_id().to_owned();
        let model = embedder.model().to_owned();
        let dimensions = embedder.dimensions();
        if provider_id.is_empty() || model.is_empty() || dimensions == 0 {
            return Err(IwError::new(
                ErrorCode::EmbeddingUnavailable,
                "embedding provider identity is incomplete",
            ));
        }
        Ok(Self {
            provider_id,
            model,
            dimensions,
        })
    }
}

/// Fail any residual `building` generation and insert the new one, atomically.
fn begin_generation(db: &Db, index_generation: i64, identity: &ProviderIdentity) -> Result<i64> {
    db.write(|tx| {
        let now = ts_to_micros(inflow_domain::validate::utc_now());
        // A `building` row can only be a leftover from an interrupted process.
        tx.execute(
            "UPDATE embedding_generations SET status = 'failed', completed_at = ?1
             WHERE status = 'building'",
            params![now],
        )
        .map_err(|error| storage("failed to abandon stale embedding generations", &error))?;
        let generation: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(generation), 0) + 1 FROM embedding_generations",
                [],
                |row| row.get(0),
            )
            .map_err(|error| storage("failed to allocate an embedding generation", &error))?;
        tx.execute(
            "INSERT INTO embedding_generations(
                 generation, index_generation, provider_id, model, dimensions,
                 status, chunk_count, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'building', 0, ?6)",
            params![
                generation,
                index_generation,
                identity.provider_id,
                identity.model,
                i64::from(identity.dimensions),
                now,
            ],
        )
        .map_err(|error| storage("failed to create an embedding generation", &error))?;
        Ok(generation)
    })
}

/// Mark a generation failed and record why; best effort by design.
fn fail_generation(db: &Db, generation: i64, error: &IwError) {
    let text = error_text(error);
    // Swallowing the failure of the failure path is deliberate: the caller is
    // already returning the original error.
    let _ = db.write(|tx| {
        let now = ts_to_micros(inflow_domain::validate::utc_now());
        tx.execute(
            "UPDATE embedding_generations SET status = 'failed', completed_at = ?1
             WHERE generation = ?2",
            params![now, generation],
        )
        .map_err(|error| storage("failed to mark the embedding generation failed", &error))?;
        set_metadata(tx, EMBEDDING_LAST_ERROR_KEY, &text)
    });
}

/// Write the vectors, derive the generation's item vectors, flip the generation
/// to `ready` and move the pointer.
///
/// The item vectors are recomputed for the whole generation
/// ([`item_vectors::backfill_generation`]) in the same transaction, so the
/// semantic channel never observes a half-rebuilt generation: a failure rolls
/// the whole finalisation back and the caller marks the generation failed.
fn finish_generation(
    db: &Db,
    generation: i64,
    index_generation: i64,
    identity: &ProviderIdentity,
    rows: &[EmbeddingRow],
) -> Result<()> {
    db.write(|tx| {
        let current = active_index_generation(tx)?;
        if current != index_generation {
            return Err(IwError::new(
                ErrorCode::VectorIndexGenerationChanged,
                "the chunk index changed during the vector rebuild",
            )
            .with_detail("expected", index_generation)
            .with_detail("current", current));
        }
        add_embeddings(tx, generation, rows)?;
        item_vectors::backfill_generation(
            tx,
            generation,
            &identity.provider_id,
            &identity.model,
            identity.dimensions,
        )?;
        let count = count_embeddings(tx, generation)?;
        let count = i64::try_from(count)
            .map_err(|_| IwError::internal("embedding count does not fit in SQLite INTEGER"))?;
        let now = ts_to_micros(inflow_domain::validate::utc_now());
        tx.execute(
            "UPDATE embedding_generations
             SET status = 'ready', chunk_count = ?1, completed_at = ?2
             WHERE generation = ?3",
            params![count, now, generation],
        )
        .map_err(|error| storage("failed to finalise the embedding generation", &error))?;
        set_metadata(tx, EMBEDDING_ACTIVE_KEY, &generation.to_string())?;
        tx.execute(
            "DELETE FROM app_metadata WHERE key = ?1",
            params![EMBEDDING_LAST_ERROR_KEY],
        )
        .map_err(|error| storage("failed to clear the recorded embedding error", &error))?;
        // Keep the previous generation for rollback, drop anything older.
        tx.execute(
            "DELETE FROM embedding_generations WHERE generation < ?1",
            params![generation - 1],
        )
        .map_err(|error| storage("failed to prune embedding generations", &error))?;
        Ok(())
    })
}

/// One-off item-vector backfill for a library written before item vectors
/// existed.
///
/// Does nothing unless a `ready` generation is bound to the active chunk
/// generation, holds at least one vector and has no item vector under its
/// identity yet — the state of every database created before schema v5's write
/// path existed. The rows are derived from stored chunk vectors only, so the
/// embedder is never called.
///
/// Every failure is swallowed by design: this runs on the startup path, where
/// degrading is required and a missing item vector only disables the semantic
/// channel until the next rebuild.
fn backfill_item_vectors(db: &Db, current: &Snapshot) {
    if !current.is_bound() {
        return;
    }
    let generation = current.status.generation;
    let provider_id = current.status.provider_id.clone();
    let model = current.status.model.clone();
    let dimensions = current.status.dimensions;
    let outcome = (|| -> Result<()> {
        let stored = db.read(|connection| count_embeddings(connection, generation))?;
        if stored == 0 {
            // Nothing was ever embedded: there is nothing to derive from.
            return Ok(());
        }
        if item_vectors::item_vector_count(db, &provider_id, &model, dimensions)? > 0 {
            // Already backfilled (or rebuilt with item vectors in place).
            return Ok(());
        }
        db.write(|tx| {
            item_vectors::backfill_generation(tx, generation, &provider_id, &model, dimensions)?;
            Ok(())
        })?;
        Ok(())
    })();
    // Swallowing the failure is deliberate; see the doc comment above.
    let _ = outcome;
}

/// Recompute `chunk_count` after an incremental write.
fn refresh_generation_count(tx: &Transaction<'_>, generation: i64) -> Result<()> {
    let count = count_embeddings(tx, generation)?;
    let count = i64::try_from(count)
        .map_err(|_| IwError::internal("embedding count does not fit in SQLite INTEGER"))?;
    tx.execute(
        "UPDATE embedding_generations SET chunk_count = ?1 WHERE generation = ?2",
        params![count, generation],
    )
    .map_err(|error| storage("failed to refresh the embedding chunk count", &error))?;
    Ok(())
}

/// Store one item's derived vector from the chunk rows just written for it.
///
/// The mean of the item's chunk vectors is re-normalised by
/// [`item_vectors::mean_normalized`] and fingerprinted with
/// [`item_vectors::item_text_hash`]. When the mean is undefined — the item's
/// vectors cancel out, or a row's components are not finite — the item's row is
/// deleted instead of being left stale, so a reader never sees a vector that no
/// longer describes the item's text.
///
/// Never calls the embedder: everything it needs was already computed for the
/// chunk rows in `rows`.
fn write_item_vector(
    tx: &Transaction<'_>,
    identity: &ProviderIdentity,
    item_id: &str,
    source_revision: u32,
    rows: &[EmbeddingRow],
) -> Result<()> {
    let mut parts = Vec::with_capacity(rows.len());
    let mut vectors = Vec::with_capacity(rows.len());
    for row in rows {
        parts.push((row.chunk_id.to_string(), row.content_hash.clone()));
        vectors.push(row.vector.clone());
    }
    match item_vectors::mean_normalized(&vectors) {
        Some(vector) => {
            let text_hash = item_vectors::item_text_hash(&parts);
            item_vectors::upsert_item_vector(
                tx,
                item_id,
                source_revision,
                &text_hash,
                &identity.provider_id,
                &identity.model,
                identity.dimensions,
                &vector,
            )
        }
        None => {
            item_vectors::delete_item_vector(tx, item_id)?;
            Ok(())
        }
    }
}

fn embed_rows(
    embedder: &dyn Embedder,
    identity: &ProviderIdentity,
    chunks: &[ChunkRow],
) -> Result<Vec<EmbeddingRow>> {
    embed_rows_with_progress(embedder, identity, chunks, &mut |_, _| {})
}

fn embed_rows_with_progress(
    embedder: &dyn Embedder,
    identity: &ProviderIdentity,
    chunks: &[ChunkRow],
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<EmbeddingRow>> {
    let mut embedded = Vec::with_capacity(chunks.len());
    for batch in chunks.chunks(BATCH_SIZE) {
        let texts: Vec<String> = batch.iter().map(embedding_text).collect();
        let vectors = embed_batch(embedder, identity, &texts)?;
        for (chunk, vector) in batch.iter().zip(vectors) {
            embedded.push(EmbeddingRow {
                chunk_id: chunk.chunk_id,
                item_id: chunk.item_id,
                content_hash: chunk.content_hash.clone(),
                vector,
            });
        }
        on_progress(embedded.len(), chunks.len());
    }
    Ok(embedded)
}

fn embed_batch(
    embedder: &dyn Embedder,
    identity: &ProviderIdentity,
    texts: &[String],
) -> Result<Vec<Vec<f32>>> {
    let vectors = embedder.embed(texts)?;
    if vectors.len() != texts.len() {
        return Err(IwError::new(
            ErrorCode::EmbeddingProviderError,
            "embedding provider returned a wrong number of vectors",
        )
        .with_detail("provider", identity.provider_id.clone()));
    }
    for vector in &vectors {
        if vector.len() != identity.dimensions as usize {
            return Err(dimension_mismatch(
                identity.dimensions as usize,
                vector.len(),
            ));
        }
    }
    Ok(vectors)
}

// ----------------------------------------------------------------------
// Internals: search rows
// ----------------------------------------------------------------------

struct HitRow {
    chunk_id: String,
    vector: Vec<u8>,
    dimensions: i64,
    item_id: String,
    document_id: String,
    content: String,
    source_locator: Option<String>,
    title: String,
    primary_type: String,
    category: Option<String>,
    tags_json: String,
    updated_at: i64,
    cloud_policy: String,
    security_level: String,
}

impl HitRow {
    /// Build a hit, or `None` when a stored column cannot be a domain value.
    ///
    /// Skipping instead of failing is what keeps one corrupt row from breaking
    /// retrieval for every other chunk.
    fn into_hit(self, similarity: f64) -> Option<VectorHit> {
        Some(VectorHit::new(
            ChunkId::parse(&self.chunk_id, "chunk_id").ok()?,
            ItemId::parse(&self.item_id, "item_id").ok()?,
            DocumentId::parse(&self.document_id, "document_id").ok()?,
            &self.title,
            ItemType::parse(&self.primary_type, "primary_type").ok()?,
            self.category.as_deref(),
            decode_tags(&self.tags_json),
            &self.content,
            ts_from_micros(self.updated_at).ok()?,
            self.source_locator.as_deref(),
            CloudPolicy::parse(&self.cloud_policy, "cloud_policy").ok()?,
            SecurityLevel::parse(&self.security_level, "security_level").ok()?,
            similarity,
        ))
    }
}

fn push_filter_clauses(
    filters: &SearchFilters,
    clauses: &mut Vec<&'static str>,
    values: &mut Vec<SqlValue>,
) {
    if let Some(item_type) = filters.item_type() {
        clauses.push("i.primary_type = ?");
        values.push(SqlValue::Text(item_type.as_str().to_owned()));
    }
    if let Some(category) = filters.category() {
        clauses.push("i.category = ?");
        values.push(SqlValue::Text(category.to_owned()));
    }
    for tag in filters.tags() {
        clauses.push("EXISTS (SELECT 1 FROM json_each(i.tags_json) AS jf WHERE jf.value = ?)");
        values.push(SqlValue::Text(tag.clone()));
    }
    if let Some(after) = filters.updated_after() {
        clauses.push("i.updated_at >= ?");
        values.push(SqlValue::Integer(ts_to_micros(after)));
    }
    if let Some(before) = filters.updated_before() {
        clauses.push("i.updated_at <= ?");
        values.push(SqlValue::Integer(ts_to_micros(before)));
    }
    if let Some(level) = filters.security_level() {
        clauses.push("i.security_level = ?");
        values.push(SqlValue::Text(level.as_str().to_owned()));
    }
}

/// Cosine similarity of an already-normalised query and stored vector.
fn dot_product(query: &[f32], vector: &[f32]) -> f64 {
    query
        .iter()
        .zip(vector)
        .map(|(left, right)| f64::from(*left) * f64::from(*right))
        .sum()
}

/// Decode `items.tags_json`, ignoring anything that is not a string.
fn decode_tags(raw: &str) -> Vec<String> {
    match serde_json::from_str::<JsonValue>(raw) {
        Ok(JsonValue::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                JsonValue::String(tag) => Some(tag),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

// ----------------------------------------------------------------------
// Internals: metadata and errors
// ----------------------------------------------------------------------

fn active_index_generation(conn: &Connection) -> Result<i64> {
    // The chunk generation has exactly one definition in this crate
    // ([`crate::index::active_generation`]): the highest `ready`
    // `index_generations` row. Reusing it keeps "active chunks" and "active
    // embeddings" impossible to disagree about which generation is current.
    crate::index::active_generation(conn)
}

fn read_metadata_i64(conn: &Connection, key: &str) -> Result<i64> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage("failed to read app_metadata", &error))?;
    // A non-numeric value is treated as absent, matching the legacy reader.
    Ok(raw
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0)
        .max(0))
}

fn read_last_error(conn: &Connection) -> Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM app_metadata WHERE key = ?1",
        params![EMBEDDING_LAST_ERROR_KEY],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| storage("failed to read the recorded embedding error", &error))
}

fn set_metadata(tx: &Transaction<'_>, key: &str, value: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map_err(|error| storage("failed to write app_metadata", &error))?;
    Ok(())
}

/// `"{code}: {message}"`, truncated like the legacy recorder.
fn error_text(error: &IwError) -> String {
    let text = format!("{}: {}", error.code(), error.message());
    text.chars().take(MAX_ERROR_LENGTH).collect()
}

fn record_error(db: &Db, error: &IwError) {
    let text = error_text(error);
    let _ = db.write(|tx| set_metadata(tx, EMBEDDING_LAST_ERROR_KEY, &text));
}

fn dimension_mismatch(expected: usize, actual: usize) -> IwError {
    IwError::new(
        ErrorCode::EmbeddingDimensionMismatch,
        "embedding dimensions do not match the configured value",
    )
    .with_detail("expected", expected)
    .with_detail("actual", actual)
}

fn storage(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
