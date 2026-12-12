//! Index generations and chunk lifecycle (M1, task A2).
//!
//! ## What a generation is
//!
//! `documents` is the durable source of truth. Chunks are a *derived* search
//! layer tagged with a generation number: whenever the chunker version (or the
//! supported parser set, in M3) changes, a new generation is built from the
//! canonical text and becomes active atomically. Retrieval always reads the
//! active generation (plan §9.4), so a half-built rebuild can never pollute
//! search results — readers keep seeing the previous `ready` generation while
//! the new one is still `building`.
//!
//! The state machine mirrors `src/infoworld/storage/index.py`:
//!
//! ```text
//!            rebuild()                      rebuild() completes
//!  (none) ------------> building  -----------------------------> ready
//!                          |                                       |
//!                          | chunker/DB error (transaction rolls  | newer rebuild
//!                          | back; the row is gone)                v
//!                          +--> failed (residual rows only)      previous ready is
//!                                                                kept for rollback,
//!                                                                older ones pruned
//! ```
//!
//! * at most one `building` generation exists: [`rebuild`] marks residual
//!   `building` rows as `failed` before creating the next one;
//! * only `ready` generations count as active ([`active_generation`] returns the
//!   highest one, or `0`);
//! * one generation back is retained so an operator can inspect or roll back a
//!   rebuild; anything older is deleted together with its `chunks`, `chunks_fts`
//!   rows and (through the `chunks` foreign key) `chunk_embeddings`.
//!
//! ## One transaction per write
//!
//! Every public mutator opens exactly one [`Db::write`] transaction, except
//! [`index_document_in_transaction`], which deliberately joins the caller's
//! transaction so a capture can write the item, its document and its chunks as
//! one unit. `chunks` and its `chunks_fts` mirror are always inserted/deleted
//! together, so the FTS index can never disagree with the structured table. The
//! counts on `index_generations` are refreshed from `COUNT(*)` /
//! `COUNT(DISTINCT ...)` after the writes, never incremented by hand.
//!
//! ## Chunker injection
//!
//! The chunking algorithm belongs to `inflow-parsing` (M3). This module only
//! consumes [`ChunkDraft`]s through the [`Chunker`] trait, which keeps
//! `inflow-storage` free of a dependency on the parsing layer and lets tests use a
//! deterministic chunker.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};

use inflow_domain::ids::{ChunkId, DocumentId, ItemId};
use inflow_domain::models::Document;
use inflow_domain::{ErrorCode, IwError, Result};

use crate::db::{ts_from_micros, ts_to_micros, Db};

pub use crate::schema::GenerationStatus;

/// One chunk produced by a [`Chunker`], before it is assigned an id/generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkDraft {
    /// Chunk text; must contain at least one non-whitespace character.
    pub content: String,
    /// Nearest heading above the chunk, when the chunker knows one.
    pub heading: Option<String>,
    /// Start offset in the document's canonical text, counted in characters.
    pub char_start: u32,
    /// End offset in the document's canonical text (exclusive).
    pub char_end: u32,
}

impl ChunkDraft {
    /// Validate and build one chunk draft.
    ///
    /// A blank heading normalises to `None` (the legacy `DocumentChunk` did the
    /// same); blank content and `char_end < char_start` are rejected because a
    /// chunk with no searchable text or an inverted span cannot be stored
    /// faithfully.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` set to `content` or `char_end`.
    pub fn new(
        content: &str,
        heading: Option<&str>,
        char_start: u32,
        char_end: u32,
    ) -> Result<Self> {
        if content.trim().is_empty() {
            return Err(IwError::validation(
                "content",
                "chunk content must be non-empty text",
            ));
        }
        if char_end < char_start {
            return Err(IwError::validation(
                "char_end",
                "char_end must not be earlier than char_start",
            ));
        }
        Ok(Self {
            content: content.to_owned(),
            heading: heading
                .map(str::trim)
                .filter(|heading| !heading.is_empty())
                .map(str::to_owned),
            char_start,
            char_end,
        })
    }
}

/// Splits one canonical document into chunks.
///
/// Implemented by `inflow-parsing` in M3 and by tests here; `inflow-storage` must not
/// depend on the parsing layer. Implementations must be `Send + Sync` because
/// M2 workers index documents from a thread pool.
pub trait Chunker: Send + Sync {
    /// Version of the chunking algorithm. A change triggers a full rebuild.
    fn version(&self) -> &str;

    /// Split `document.canonical_text()` into ordered, non-overlapping chunks.
    fn chunk(&self, document: &Document) -> Result<Vec<ChunkDraft>>;
}

/// The externally visible state of the structured index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexStatus {
    /// Highest `ready` generation, or `0` when none exists.
    pub active_generation: i64,
    /// Chunker version reported by the active generation (or by the caller for
    /// [`status`] when there is no active generation).
    pub chunker_version: String,
    /// Status of the active generation when one exists. When no `ready`
    /// generation exists (`active_generation == 0`), this is the **newest**
    /// generation row's status — typically [`GenerationStatus::Building`] during
    /// the first rebuild — or [`GenerationStatus::Failed`] when the table is
    /// empty. `stale_reason` always explains that no ready generation exists in
    /// that case.
    pub status: GenerationStatus,
    /// Number of documents represented in the active generation.
    pub document_count: u64,
    /// Number of chunks in the active generation.
    pub chunk_count: u64,
    /// Why [`ensure_current`] would rebuild, when it would:
    /// `chunker_version_changed` or `no_ready_generation`.
    pub stale_reason: Option<String>,
}

/// Return the highest `ready` generation, or `0` when none exists.
///
/// `building` and `failed` generations are deliberately invisible here: search
/// must only ever read a complete generation (plan §9.4). The number is
/// monotonic across prunes because [`rebuild`] always takes `MAX(generation)+1`.
///
/// # Errors
///
/// `storage_error` when SQLite reports a failure.
pub fn active_generation(conn: &Connection) -> Result<i64> {
    let generation: Option<i64> = conn
        .query_row(
            "SELECT MAX(generation) FROM index_generations WHERE status = 'ready'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to read the active index generation", error))?;
    Ok(generation.unwrap_or(0).max(0))
}

/// Read the current index status and explain whether it is stale.
///
/// When a `ready` generation exists its stored chunker version is compared with
/// `chunker_version`: a mismatch produces
/// `stale_reason = "chunker_version_changed"`. Without any `ready` generation
/// `active_generation` is `0` and the reason is `"no_ready_generation"`; the
/// reported `status` is then the **newest generation row's state** (usually
/// `building` during the first rebuild, or `failed` if the last attempt failed),
/// or `failed` when no generation row exists at all. `stale_reason` is always
/// set in that branch, so callers can tell "no usable index yet" apart from a
/// current `ready` generation.
///
/// # Errors
///
/// `validation_error` for a blank `chunker_version`, `storage_error` for SQLite
/// failures and for a corrupt stored status value.
pub fn status(db: &Db, chunker_version: &str) -> Result<IndexStatus> {
    let version = normalize_chunker_version(chunker_version)?;
    db.snapshot(|conn| read_status(conn, &version))
}

/// Build a generation when the index is missing or stale, otherwise return it.
///
/// Stale means either no `ready` generation exists or the active generation was
/// built by a different chunker version (plan §9.5). The check runs on a read
/// snapshot; [`rebuild`] is the only writer, so there is no lost-update race.
///
/// # Errors
///
/// Propagates [`status`] and [`rebuild`] failures.
pub fn ensure_current(db: &Db, chunker: &dyn Chunker) -> Result<IndexStatus> {
    let version = normalize_chunker_version(chunker.version())?;
    let current = status(db, &version)?;
    if current.active_generation > 0
        && current.status == GenerationStatus::Ready
        && current.chunker_version == version
    {
        return Ok(current);
    }
    rebuild(db, chunker)
}

/// Rebuild the whole index into a fresh generation.
///
/// One transaction:
///
/// 1. mark any residual `building` generation as `failed` (crash recovery);
/// 2. insert `building` at `MAX(generation) + 1`;
/// 3. chunk every canonical document and insert `chunks` + `chunks_fts`;
/// 4. mark the generation `ready` and refresh both counts from actual rows;
/// 5. prune generations older than the previous one.
///
/// Because step 4 commits atomically and readers only accept `ready`, retrieval
/// keeps working against the previous generation for the whole rebuild.
///
/// # Errors
///
/// `validation_error` for a blank chunker version; chunker and SQLite failures
/// roll the transaction back, leaving the previous active generation untouched.
pub fn rebuild(db: &Db, chunker: &dyn Chunker) -> Result<IndexStatus> {
    let version = normalize_chunker_version(chunker.version())?;
    db.write(|transaction| {
        let created_at = ts_to_micros(Utc::now());
        transaction
            .execute(
                "UPDATE index_generations SET status = ?1, completed_at = ?2 \
                 WHERE status = ?3",
                params![
                    GenerationStatus::Failed.as_str(),
                    created_at,
                    GenerationStatus::Building.as_str()
                ],
            )
            .map_err(|error| {
                storage_error("failed to retire a residual building generation", error)
            })?;

        let generation: i64 = transaction
            .query_row(
                "SELECT COALESCE(MAX(generation), 0) + 1 FROM index_generations",
                [],
                |row| row.get(0),
            )
            .map_err(|error| storage_error("failed to allocate an index generation", error))?;
        transaction
            .execute(
                "INSERT INTO index_generations(\
                 generation, chunker_version, status, document_count, chunk_count, created_at\
                 ) VALUES (?1, ?2, ?3, 0, 0, ?4)",
                params![
                    generation,
                    version,
                    GenerationStatus::Building.as_str(),
                    created_at
                ],
            )
            .map_err(|error| storage_error("failed to create an index generation", error))?;

        for (document, title) in load_documents(transaction, None)? {
            let drafts = chunker.chunk(&document)?;
            insert_drafts(
                transaction,
                &document,
                &title,
                &drafts,
                generation,
                &version,
                created_at,
            )?;
        }

        transaction
            .execute(
                "UPDATE index_generations SET status = ?1, completed_at = ?2 \
                 WHERE generation = ?3",
                params![GenerationStatus::Ready.as_str(), created_at, generation],
            )
            .map_err(|error| storage_error("failed to mark the index generation ready", error))?;
        refresh_counts(transaction, generation)?;
        prune_below(transaction, generation - 1)?;
        read_generation(transaction, generation)
    })
}

/// Index one document into an already-`ready` generation, **inside the
/// caller's transaction**.
///
/// This is the primitive `inflow-core` composes with its own item/source/document
/// writes: the item row, its document, its `documents_fts` mirror, the
/// active-generation chunks and the first revision all commit or roll back
/// together. The function never opens a transaction of its own (plan §9.2), so
/// the caller must already hold one and must have written the document row —
/// the foreign keys and the generation check are then evaluated in that same
/// transaction.
///
/// Any chunks the document already had in that generation are replaced, so
/// calling this twice is idempotent and never produces duplicate
/// `(document_id, generation, ordinal)` rows; the generation's counts are
/// refreshed from the actual rows.
///
/// # Errors
///
/// `validation_error` for a blank chunker version, `invalid_params` when the
/// generation is missing or not `ready`, `item_not_found` when the document's
/// item does not exist, plus chunker and SQLite failures. Every failure leaves
/// the caller's transaction to be rolled back by its owner.
pub fn index_document_in_transaction(
    transaction: &Transaction<'_>,
    chunker: &dyn Chunker,
    document: &Document,
    generation: i64,
) -> Result<usize> {
    let version = normalize_chunker_version(chunker.version())?;
    require_ready_generation(transaction, generation)?;
    let title = item_title(transaction, document.item_id())?;
    let drafts = chunker.chunk(document)?;
    delete_document_chunks(transaction, document.id(), generation)?;
    let inserted = insert_drafts(
        transaction,
        document,
        &title,
        &drafts,
        generation,
        &version,
        ts_to_micros(Utc::now()),
    )?;
    refresh_counts(transaction, generation)?;
    Ok(inserted)
}

/// Index one document into an already-`ready` generation in its own
/// transaction.
///
/// Used after a successful parse. Delegates to
/// [`index_document_in_transaction`] so there is exactly one indexing
/// implementation; the semantics (idempotent replacement, refreshed counts) are
/// described there.
///
/// # Errors
///
/// Propagates [`index_document_in_transaction`] failures.
pub fn index_document(
    db: &Db,
    chunker: &dyn Chunker,
    document: &Document,
    generation: i64,
) -> Result<usize> {
    db.write(|transaction| {
        index_document_in_transaction(transaction, chunker, document, generation)
    })
}

/// Re-chunk every document of one item into an already-`ready` generation.
///
/// Called after a re-parse. All revisions stored for the item are re-chunked
/// (search filters stale revisions out by `current_revision`), and each
/// document's existing rows are replaced, so no duplicate rows accumulate.
///
/// # Errors
///
/// `invalid_params` when the generation is missing or not `ready`, plus chunker
/// and SQLite failures.
pub fn reindex_item(
    db: &Db,
    chunker: &dyn Chunker,
    item_id: ItemId,
    generation: i64,
) -> Result<usize> {
    let version = normalize_chunker_version(chunker.version())?;
    db.write(|transaction| {
        require_ready_generation(transaction, generation)?;
        let created_at = ts_to_micros(Utc::now());
        let mut inserted = 0;
        for (document, title) in load_documents(transaction, Some(item_id))? {
            let drafts = chunker.chunk(&document)?;
            delete_document_chunks(transaction, document.id(), generation)?;
            inserted += insert_drafts(
                transaction,
                &document,
                &title,
                &drafts,
                generation,
                &version,
                created_at,
            )?;
        }
        refresh_counts(transaction, generation)?;
        Ok(inserted)
    })
}

/// Delete every generation older than the active one's predecessor.
///
/// Keeps the active generation **and the one before it** for rollback (plan
/// §9.4); `chunks_fts` rows are deleted explicitly because FTS5 virtual tables
/// have no foreign keys, while `chunks` and `chunk_embeddings` disappear through
/// the `ON DELETE CASCADE` chain on `index_generations`.
///
/// Returns the number of generation rows removed (`0` when there is nothing to
/// prune). Pruning is also part of every [`rebuild`].
///
/// # Errors
///
/// `storage_error` when SQLite reports a failure.
pub fn prune_generations(db: &Db) -> Result<usize> {
    db.write(|transaction| {
        let active = active_generation(transaction)?;
        if active == 0 {
            return Ok(0);
        }
        prune_below(transaction, active - 1)
    })
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/// Stored `index_generations` columns used by status/rebuild.
struct GenerationRow {
    chunker_version: String,
    status: String,
    document_count: i64,
    chunk_count: i64,
}

fn read_status(conn: &Connection, chunker_version: &str) -> Result<IndexStatus> {
    let active = active_generation(conn)?;
    if active == 0 {
        let latest = conn
            .query_row(
                "SELECT chunker_version, status, document_count, chunk_count \
                 FROM index_generations ORDER BY generation DESC LIMIT 1",
                [],
                generation_row,
            )
            .optional()
            .map_err(|error| storage_error("failed to read the newest index generation", error))?;
        let (status, document_count, chunk_count) = match latest {
            Some(row) => (
                GenerationStatus::parse(&row.status, "index_generations.status")?,
                row.document_count,
                row.chunk_count,
            ),
            None => (GenerationStatus::Failed, 0, 0),
        };
        return Ok(IndexStatus {
            active_generation: 0,
            chunker_version: chunker_version.to_owned(),
            status,
            document_count: to_u64(document_count),
            chunk_count: to_u64(chunk_count),
            stale_reason: Some("no_ready_generation".to_owned()),
        });
    }

    let row = load_generation(conn, active)?;
    let Some(row) = row else {
        // A ready row disappearing between two reads cannot happen on a
        // snapshot, but treating it as "nothing is active" is the safe answer.
        return Ok(IndexStatus {
            active_generation: 0,
            chunker_version: chunker_version.to_owned(),
            status: GenerationStatus::Failed,
            document_count: 0,
            chunk_count: 0,
            stale_reason: Some("no_ready_generation".to_owned()),
        });
    };
    let stale_reason = if row.chunker_version == chunker_version {
        None
    } else {
        Some("chunker_version_changed".to_owned())
    };
    Ok(IndexStatus {
        active_generation: active,
        chunker_version: row.chunker_version,
        status: GenerationStatus::parse(&row.status, "index_generations.status")?,
        document_count: to_u64(row.document_count),
        chunk_count: to_u64(row.chunk_count),
        stale_reason,
    })
}

fn read_generation(conn: &Connection, generation: i64) -> Result<IndexStatus> {
    let row = load_generation(conn, generation)?
        .ok_or_else(|| IwError::internal("the index generation disappeared during rebuild"))?;
    Ok(IndexStatus {
        active_generation: generation,
        chunker_version: row.chunker_version,
        status: GenerationStatus::parse(&row.status, "index_generations.status")?,
        document_count: to_u64(row.document_count),
        chunk_count: to_u64(row.chunk_count),
        stale_reason: None,
    })
}

fn load_generation(conn: &Connection, generation: i64) -> Result<Option<GenerationRow>> {
    conn.query_row(
        "SELECT chunker_version, status, document_count, chunk_count \
         FROM index_generations WHERE generation = ?1",
        [generation],
        generation_row,
    )
    .optional()
    .map_err(|error| storage_error("failed to read an index generation", error))
}

fn generation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GenerationRow> {
    Ok(GenerationRow {
        chunker_version: row.get(0)?,
        status: row.get(1)?,
        document_count: row.get(2)?,
        chunk_count: row.get(3)?,
    })
}

fn require_ready_generation(transaction: &Transaction<'_>, generation: i64) -> Result<()> {
    if generation < 1 {
        return Err(IwError::invalid_params(
            "generation must be a positive integer",
        ));
    }
    let status: Option<String> = transaction
        .query_row(
            "SELECT status FROM index_generations WHERE generation = ?1",
            [generation],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to read the target index generation", error))?;
    match status.as_deref() {
        Some("ready") => Ok(()),
        Some(other) => Err(IwError::invalid_params(format!(
            "index generation {generation} is not ready (status {other})"
        ))),
        None => Err(IwError::invalid_params(format!(
            "index generation {generation} does not exist"
        ))),
    }
}

fn item_title(conn: &Connection, item_id: ItemId) -> Result<String> {
    conn.query_row(
        "SELECT title FROM items WHERE id = ?1",
        [item_id.to_string()],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| storage_error("failed to read the item title", error))?
    .ok_or_else(|| IwError::item_not_found(item_id))
}

/// Load documents (all of them, or all of one item) together with item titles.
///
/// Ordering is deterministic (`item_id`, `revision`, `id`) so a rebuild produces
/// stable ordinals for the same input.
fn load_documents(conn: &Connection, item_id: Option<ItemId>) -> Result<Vec<(Document, String)>> {
    let (sql, params): (&str, Vec<String>) = match item_id {
        Some(item_id) => (
            "SELECT d.id, d.item_id, d.revision, d.canonical_text, d.parser_id, \
             d.parser_version, d.content_hash, d.created_at, d.source_locator, i.title \
             FROM documents d JOIN items i ON i.id = d.item_id \
             WHERE d.item_id = ?1 ORDER BY d.item_id ASC, d.revision ASC, d.id ASC",
            vec![item_id.to_string()],
        ),
        None => (
            "SELECT d.id, d.item_id, d.revision, d.canonical_text, d.parser_id, \
             d.parser_version, d.content_hash, d.created_at, d.source_locator, i.title \
             FROM documents d JOIN items i ON i.id = d.item_id \
             ORDER BY d.item_id ASC, d.revision ASC, d.id ASC",
            Vec::new(),
        ),
    };
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage_error("failed to prepare a document scan", error))?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(params), |row| {
            Ok(DocumentScanRow {
                id: row.get(0)?,
                item_id: row.get(1)?,
                revision: row.get(2)?,
                canonical_text: row.get(3)?,
                parser_id: row.get(4)?,
                parser_version: row.get(5)?,
                content_hash: row.get(6)?,
                created_at: row.get(7)?,
                source_locator: row.get(8)?,
                title: row.get(9)?,
            })
        })
        .map_err(|error| storage_error("failed to scan documents for indexing", error))?;

    let mut documents: Vec<(Document, String)> = Vec::new();
    for row in rows {
        let row =
            row.map_err(|error| storage_error("failed to read a document index row", error))?;
        documents.push((row.to_document()?, row.title));
    }
    Ok(documents)
}

struct DocumentScanRow {
    id: String,
    item_id: String,
    revision: i64,
    canonical_text: String,
    parser_id: String,
    parser_version: String,
    content_hash: String,
    created_at: i64,
    source_locator: Option<String>,
    title: String,
}

impl DocumentScanRow {
    fn to_document(&self) -> Result<Document> {
        Document::from_parts(
            DocumentId::parse(&self.id, "document_id")?,
            ItemId::parse(&self.item_id, "item_id")?,
            u32::try_from(self.revision)
                .map_err(|_| IwError::storage("stored documents.revision is out of range"))?,
            &self.canonical_text,
            &self.parser_id,
            &self.parser_version,
            &self.content_hash,
            ts_from_micros(self.created_at)?,
            self.source_locator.as_deref(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_drafts(
    transaction: &Transaction<'_>,
    document: &Document,
    title: &str,
    drafts: &[ChunkDraft],
    generation: i64,
    chunker_version: &str,
    created_at: i64,
) -> Result<usize> {
    let document_id = document.id().to_string();
    let item_id = document.item_id().to_string();
    let revision = i64::from(document.revision());
    for (ordinal, draft) in drafts.iter().enumerate() {
        let ordinal = u32::try_from(ordinal)
            .map_err(|_| IwError::internal("a document produced too many chunks"))?;
        let chunk_id = ChunkId::new_v7().to_string();
        let content_hash = sha256_hex(&draft.content);
        transaction
            .execute(
                "INSERT INTO chunks(\
                 id, document_id, item_id, revision, generation, ordinal, heading, \
                 content, content_hash, char_start, char_end, chunker_version, created_at\
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    &chunk_id,
                    &document_id,
                    &item_id,
                    revision,
                    generation,
                    i64::from(ordinal),
                    draft.heading.as_deref(),
                    &draft.content,
                    &content_hash,
                    i64::from(draft.char_start),
                    i64::from(draft.char_end),
                    chunker_version,
                    created_at,
                ],
            )
            .map_err(|error| storage_error("failed to insert a chunk", error))?;
        // The Python `ChunkRepository.add` indexed `heading + "\n" + content`
        // so a word that only appears in the section heading still matches its
        // chunk. An empty heading means content alone, never a leading newline.
        let fts_body = match draft.heading.as_deref() {
            Some(heading) if !heading.is_empty() => format!("{heading}\n{}", draft.content),
            _ => draft.content.clone(),
        };
        transaction
            .execute(
                "INSERT INTO chunks_fts(chunk_id, item_id, generation, title, body) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![&chunk_id, &item_id, generation, title, &fts_body],
            )
            .map_err(|error| storage_error("failed to insert a chunk into chunks_fts", error))?;
    }
    Ok(drafts.len())
}

fn delete_document_chunks(
    transaction: &Transaction<'_>,
    document_id: DocumentId,
    generation: i64,
) -> Result<()> {
    let document_id = document_id.to_string();
    transaction
        .execute(
            "DELETE FROM chunks_fts WHERE chunk_id IN \
             (SELECT id FROM chunks WHERE document_id = ?1 AND generation = ?2)",
            params![&document_id, generation],
        )
        .map_err(|error| storage_error("failed to clear a document's FTS rows", error))?;
    transaction
        .execute(
            "DELETE FROM chunks WHERE document_id = ?1 AND generation = ?2",
            params![&document_id, generation],
        )
        .map_err(|error| storage_error("failed to clear a document's chunks", error))?;
    Ok(())
}

fn refresh_counts(transaction: &Transaction<'_>, generation: i64) -> Result<()> {
    transaction
        .execute(
            "UPDATE index_generations SET \
             document_count = (SELECT COUNT(DISTINCT document_id) FROM chunks WHERE generation = ?1), \
             chunk_count = (SELECT COUNT(*) FROM chunks WHERE generation = ?1) \
             WHERE generation = ?1",
            [generation],
        )
        .map_err(|error| storage_error("failed to refresh index generation counts", error))?;
    Ok(())
}

fn prune_below(transaction: &Transaction<'_>, keep_from: i64) -> Result<usize> {
    if keep_from < 1 {
        return Ok(0);
    }
    transaction
        .execute(
            "DELETE FROM chunks_fts WHERE chunk_id IN \
             (SELECT id FROM chunks WHERE generation < ?1)",
            [keep_from],
        )
        .map_err(|error| storage_error("failed to prune old FTS chunks", error))?;
    let deleted = transaction
        .execute(
            "DELETE FROM index_generations WHERE generation < ?1",
            [keep_from],
        )
        .map_err(|error| storage_error("failed to prune old index generations", error))?;
    Ok(deleted)
}

fn normalize_chunker_version(value: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(IwError::validation(
            "chunker_version",
            "chunker_version must be non-empty text",
        ));
    }
    Ok(trimmed.to_owned())
}

fn sha256_hex(value: &str) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(value.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        // Writing into a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn storage_error(context: &str, error: rusqlite::Error) -> IwError {
    IwError::new(ErrorCode::StorageError, format!("{context}: {error}"))
}
