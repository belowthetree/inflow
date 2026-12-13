//! Item-level semantic vectors.
//!
//! Chunk vectors answer "which passage is close to this query"; the relation
//! builder (M4, `docs/semantic-layer-and-validation-design.md` §3.5) needs one
//! vector per item so two items can be compared without joining every chunk.
//! An item vector is the mean of the item's L2-normalised chunk vectors,
//! re-normalised by [`mean_normalized`], stored under the same embedding
//! identity (provider id, model, width) as the chunks it was derived from.
//!
//! This module is storage only: it never embeds anything. Item vectors are
//! written by the three embedding write paths in [`crate::vectors`] (a rebuild
//! recomputes the whole generation, an incremental document index rewrites the
//! one item it touched, and [`crate::vectors::ensure_current`] backfills an
//! existing library once), and [`backfill_generation`] is the derivation both
//! of those paths share. A row is overwritten in place when the identity or the
//! item text changes; rows left behind by an older embedding configuration are
//! ignored by the identity-filtered reads instead of being mixed into one
//! ranking.
//!
//! ## Search semantics
//!
//! Vectors are assumed L2-normalised by the embedder (the [`crate::vectors`]
//! contract), so cosine similarity is a plain dot product; the score is clamped
//! to `[-1, 1]` because a hand-written row may not be normalised. Neighbours are
//! joined against `items`, so soft-deleted and `secret` rows never surface, and
//! a row whose BLOB cannot be decoded or whose width disagrees with the query is
//! skipped rather than failing the whole page: one corrupt derived row must not
//! take relation building away from every other item.

use chrono::Utc;
use inflow_domain::{IwError, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};

use crate::db::Db;
use crate::vectors::{blob_to_vector, vector_to_blob};

/// Largest accepted neighbour page.
pub const MAX_ITEM_NEIGHBORS: u32 = 100;

/// Length of a canonical item identifier (hyphenated UUID).
const ITEM_ID_CHARS: usize = 36;

/// Width of a stored SHA-256 hex text hash.
const TEXT_HASH_CHARS: usize = 64;

/// Largest accepted embedding identity key (provider id or model name).
const MAX_IDENTITY_CHARS: usize = 200;

/// One stored item-level vector.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemVector {
    /// Owning item.
    pub item_id: String,
    /// Item/document revision the vector was derived from.
    pub source_revision: u32,
    /// SHA-256 of the text the vector was derived from.
    pub text_hash: String,
    /// Provider that produced the underlying chunk vectors.
    pub provider_id: String,
    /// Model that produced the underlying chunk vectors.
    pub model: String,
    /// Vector width.
    pub dimensions: u32,
    /// L2-normalised components.
    pub vector: Vec<f32>,
}

/// One nearest item.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemNeighbor {
    /// Item identifier.
    pub item_id: String,
    /// Cosine similarity, clamped to `[-1, 1]`.
    pub similarity: f64,
}

/// Query for [`nearest_items`].
#[derive(Debug, Clone, PartialEq)]
pub struct ItemVectorQuery {
    /// L2-normalised query vector.
    pub vector: Vec<f32>,
    /// Provider identity to search under.
    pub provider_id: String,
    /// Model identity to search under.
    pub model: String,
    /// Vector width of the query and of every candidate.
    pub dimensions: u32,
    /// Optional item to leave out of the result.
    pub exclude_item_id: Option<String>,
    /// Maximum number of neighbours, from `1` to [`MAX_ITEM_NEIGHBORS`].
    pub limit: u32,
    /// Smallest accepted similarity, from `-1.0` to `1.0`.
    pub min_similarity: f64,
}

/// Mean of L2-normalised vectors, re-normalised. `None` for an empty set,
/// mismatched widths, a non-finite component or a zero vector.
#[must_use]
pub fn mean_normalized(vectors: &[Vec<f32>]) -> Option<Vec<f32>> {
    let width = vectors.first()?.len();
    if width == 0 {
        return None;
    }
    // Accumulate in f64: a sum of many unit components stays accurate, and the
    // final cast back to f32 is what the storage format expects.
    let mut sum = vec![0.0f64; width];
    for vector in vectors {
        if vector.len() != width || vector.iter().any(|value| !value.is_finite()) {
            return None;
        }
        let mut norm_squared = 0.0f64;
        for value in vector {
            norm_squared += f64::from(*value) * f64::from(*value);
        }
        let norm = norm_squared.sqrt();
        if !norm.is_finite() || norm == 0.0 {
            return None;
        }
        for (slot, value) in sum.iter_mut().zip(vector.iter()) {
            *slot += f64::from(*value) / norm;
        }
    }
    let count = vectors.len() as f64;
    let mut mean_norm_squared = 0.0f64;
    for value in &mut sum {
        *value /= count;
        mean_norm_squared += *value * *value;
    }
    let mean_norm = mean_norm_squared.sqrt();
    if !mean_norm.is_finite() || mean_norm == 0.0 {
        return None;
    }
    let normalized: Vec<f32> = sum
        .iter()
        .map(|value| (*value / mean_norm) as f32)
        .collect();
    let result_norm = normalized
        .iter()
        .map(|value| f64::from(*value) * f64::from(*value))
        .sum::<f64>()
        .sqrt();
    if !result_norm.is_finite() || result_norm == 0.0 {
        return None;
    }
    Some(normalized)
}

/// Item text hash: SHA-256 hex over one `chunk_id:content_hash` line per chunk.
///
/// The lines are sorted by chunk id, so the same set of chunks always hashes to
/// the same value and any chunk edit changes it. This is the fingerprint stored
/// next to the vector, which lets a later reader tell "same text, same vector"
/// from "the text moved under the vector".
#[must_use]
pub fn item_text_hash(parts: &[(String, String)]) -> String {
    use std::fmt::Write as _;

    let mut ordered: Vec<&(String, String)> = parts.iter().collect();
    ordered.sort_by(|left, right| left.0.cmp(&right.0));
    let mut canonical = String::new();
    for (position, (chunk_id, content_hash)) in ordered.iter().enumerate() {
        if position > 0 {
            canonical.push('\n');
        }
        canonical.push_str(chunk_id);
        canonical.push(':');
        canonical.push_str(content_hash);
    }
    let digest = Sha256::digest(canonical.as_bytes());
    let mut hex = String::with_capacity(TEXT_HASH_CHARS);
    for byte in digest {
        // Writing into a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Upsert one item vector inside the caller's transaction.
///
/// `validation_error` for a malformed id, zero `source_revision`, an
/// empty/over-long key, a hash that is not 64 chars, zero dimensions, a width
/// mismatch or a non-finite component. The caller owns the transaction boundary,
/// so the row can commit atomically with the item and chunk rows it describes.
///
/// # Errors
///
/// `validation_error` as described above, or `storage_error` when SQLite
/// rejects the write (for example because the item does not exist).
#[allow(clippy::too_many_arguments)]
pub fn upsert_item_vector(
    tx: &Transaction<'_>,
    item_id: &str,
    source_revision: u32,
    text_hash: &str,
    provider_id: &str,
    model: &str,
    dimensions: u32,
    vector: &[f32],
) -> Result<()> {
    validate_item_id("item_id", item_id)?;
    if source_revision == 0 {
        return Err(IwError::validation(
            "source_revision",
            "source_revision must be greater than zero",
        ));
    }
    validate_text_hash(text_hash)?;
    validate_identity(provider_id, model)?;
    validate_vector(dimensions, vector)?;
    let blob = vector_to_blob(vector);
    let updated_at = Utc::now().timestamp_micros();
    tx.execute(
        "INSERT INTO item_vectors(
                 item_id, text_hash, provider_id, model, dimensions, vector, source_revision,
                 updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(item_id) DO UPDATE SET
                 text_hash = excluded.text_hash,
                 provider_id = excluded.provider_id,
                 model = excluded.model,
                 dimensions = excluded.dimensions,
                 vector = excluded.vector,
                 source_revision = excluded.source_revision,
                 updated_at = excluded.updated_at",
        params![
            item_id,
            text_hash,
            provider_id,
            model,
            i64::from(dimensions),
            blob,
            i64::from(source_revision),
            updated_at
        ],
    )
    .map_err(|error| storage("failed to upsert an item vector", &error))?;
    Ok(())
}

/// Rewrite every item vector of one embedding generation from its stored chunk
/// vectors.
///
/// Every row this identity currently holds is deleted first, so the generation
/// is rebuilt rather than patched: an item that lost its chunks loses its item
/// vector too, and no stale row can survive a re-derivation.
///
/// The generation is read as one scan ordered by `item_id` then `chunk_id`, and
/// aggregated while it streams: the rows of one item arrive consecutively, so an
/// item is settled (averaged, hashed and written) and released as soon as the
/// scan moves to the next one. Peak memory stays bounded by a single item's
/// chunks instead of the whole generation, and one rebuild is a single table
/// scan instead of one query per item.
///
/// Chunk rows whose BLOB cannot be decoded or whose width disagrees with
/// `dimensions` are skipped, and an item whose mean is undefined (see
/// [`mean_normalized`]) gets no row at all: one corrupt derived row must not
/// take the semantic channel away from every other item.
///
/// This never calls a model — the item vector is derived from chunk vectors that
/// are already stored.
///
/// # Errors
///
/// `validation_error` for an empty or over-long provider id / model, or zero
/// dimensions; `storage_error` when SQLite rejects a statement or an item vector
/// cannot be written.
pub fn backfill_generation(
    tx: &Transaction<'_>,
    generation: i64,
    provider_id: &str,
    model: &str,
    dimensions: u32,
) -> Result<usize> {
    validate_identity(provider_id, model)?;
    if dimensions == 0 {
        return Err(IwError::validation(
            "dimensions",
            "dimensions must be greater than zero",
        ));
    }
    tx.execute(
        "DELETE FROM item_vectors
         WHERE provider_id = ?1 AND model = ?2 AND dimensions = ?3",
        params![provider_id, model, i64::from(dimensions)],
    )
    .map_err(|error| storage("failed to clear the item vectors of a generation", &error))?;
    let expected = dimensions as usize;
    let mut written = 0usize;
    // The item being aggregated right now; settled as soon as the scan reaches
    // the next item id.
    let mut current: Option<(String, StoredChunkVectors)> = None;
    {
        let mut statement = tx
            .prepare(
                "SELECT e.item_id, e.chunk_id, e.content_hash, e.vector, d.revision
                 FROM chunk_embeddings e
                 JOIN chunks c ON c.id = e.chunk_id
                 JOIN documents d ON d.id = c.document_id
                 JOIN items i ON i.id = e.item_id
                 WHERE e.generation = ?1
                   AND d.revision = i.current_revision
                   AND i.deleted_at IS NULL
                   AND i.security_level <> 'secret'
                 ORDER BY e.item_id, e.chunk_id",
            )
            .map_err(|error| storage("failed to prepare the item-vector backfill", &error))?;
        let mut rows = statement
            .query(params![generation])
            .map_err(|error| storage("failed to read the backfilled chunk vectors", &error))?;
        loop {
            // Copy the row out before touching the transaction again: the row
            // borrows the open cursor, while settling an item writes through the
            // same transaction.
            let next = {
                let Some(row) = rows
                    .next()
                    .map_err(|error| storage("failed to read a chunk vector row", &error))?
                else {
                    break;
                };
                let raw_revision = row
                    .get::<_, i64>(4)
                    .map_err(|error| storage("failed to read a chunk revision", &error))?;
                let revision = u32::try_from(raw_revision)
                    .map_err(|_| IwError::storage("stored document revision is out of range"))?;
                (
                    row.get::<_, String>(0)
                        .map_err(|error| storage("failed to read a chunk vector item", &error))?,
                    row.get::<_, String>(1)
                        .map_err(|error| storage("failed to read a chunk vector id", &error))?,
                    row.get::<_, String>(2)
                        .map_err(|error| storage("failed to read a chunk content hash", &error))?,
                    row.get::<_, Vec<u8>>(3)
                        .map_err(|error| storage("failed to read a chunk vector blob", &error))?,
                    revision,
                )
            };
            let (item_id, chunk_id, content_hash, blob, revision) = next;
            if current.as_ref().map(|(current_id, _)| current_id.as_str()) != Some(item_id.as_str())
            {
                if let Some((previous_id, previous)) = current.take() {
                    written +=
                        settle_item(tx, &previous_id, &previous, provider_id, model, dimensions)?;
                }
                current = Some((
                    item_id,
                    StoredChunkVectors {
                        source_revision: revision,
                        parts: Vec::new(),
                        vectors: Vec::new(),
                    },
                ));
            }
            // A corrupt or foreign-width row is skipped, not fatal: it only means
            // this item's mean is computed from the rows that are readable.
            let Ok(vector) = blob_to_vector(&blob) else {
                continue;
            };
            if vector.len() != expected {
                continue;
            }
            if let Some((_, group)) = current.as_mut() {
                group.source_revision = group.source_revision.max(revision);
                group.parts.push((chunk_id, content_hash));
                group.vectors.push(vector);
            }
        }
    }
    if let Some((item_id, stored)) = current.take() {
        written += settle_item(tx, &item_id, &stored, provider_id, model, dimensions)?;
    }
    Ok(written)
}

/// Strictly rebuild `item_vectors` during schema migration (`v12/v13 -> v14`).
///
/// Clears all existing `item_vectors` rows first so unproven `DEFAULT 1` rows,
/// mismatched identities, or mixed/stale revision vectors cannot survive, then
/// derives fresh rows only for visible items whose **every** current-revision
/// chunk in the active ready chunk generation has a matching, decodable,
/// content-hash-verified embedding in the active ready embedding generation.
pub(crate) fn rebuild_verified_for_migration(tx: &Transaction<'_>) -> Result<usize> {
    tx.execute("DELETE FROM item_vectors", [])
        .map_err(|error| storage("failed to clear item vectors during migration", &error))?;

    let active_chunk_gen = crate::index::active_generation(tx)?;
    if active_chunk_gen <= 0 {
        return Ok(0);
    }

    let pointer_raw: Option<String> = tx
        .query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            params![crate::vectors::EMBEDDING_ACTIVE_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage("failed to read active embedding generation pointer", &error))?;
    let pointer_gen = pointer_raw
        .and_then(|value| value.trim().parse::<i64>().ok())
        .unwrap_or(0);

    let pointed_row: Option<(i64, i64, String, String, i64)> = if pointer_gen > 0 {
        tx.query_row(
            "SELECT generation, index_generation, provider_id, model, dimensions
             FROM embedding_generations
             WHERE generation = ?1 AND status = 'ready'",
            params![pointer_gen],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()
        .map_err(|error| storage("failed to read pointed embedding generation", &error))?
    } else {
        None
    };

    let active_emb = match pointed_row {
        Some(row) => Some(row),
        None => tx
            .query_row(
                "SELECT generation, index_generation, provider_id, model, dimensions
                 FROM embedding_generations
                 WHERE status = 'ready'
                 ORDER BY generation DESC
                 LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| storage("failed to read newest ready embedding generation", &error))?,
    };

    let Some((emb_gen, emb_index_gen, provider_id, model, raw_dimensions)) = active_emb else {
        return Ok(0);
    };
    if emb_gen <= 0 || emb_index_gen != active_chunk_gen {
        return Ok(0);
    }
    let Ok(dimensions) = u32::try_from(raw_dimensions) else {
        return Ok(0);
    };
    if dimensions == 0 || validate_identity(&provider_id, &model).is_err() {
        return Ok(0);
    }

    let expected = dimensions as usize;
    let mut written = 0usize;
    let mut current: Option<(String, PendingVerifiedItem)> = None;
    {
        let mut statement = tx
            .prepare(
                "SELECT c.item_id, i.current_revision, c.id, c.content_hash,
                        e.content_hash, e.vector
                 FROM chunks c
                 JOIN documents d ON d.id = c.document_id
                 JOIN items i ON i.id = c.item_id
                 LEFT JOIN chunk_embeddings e
                   ON e.chunk_id = c.id AND e.generation = ?1
                 WHERE c.generation = ?2
                   AND d.revision = i.current_revision
                   AND i.deleted_at IS NULL
                   AND i.security_level <> 'secret'
                 ORDER BY c.item_id ASC, c.id ASC",
            )
            .map_err(|error| storage("failed to prepare verified item-vector migration", &error))?;
        let mut rows = statement
            .query(params![emb_gen, active_chunk_gen])
            .map_err(|error| storage("failed to query chunks for item-vector migration", &error))?;
        loop {
            let next = {
                let Some(row) = rows
                    .next()
                    .map_err(|error| storage("failed to read a migration chunk row", &error))?
                else {
                    break;
                };
                let raw_revision = row
                    .get::<_, i64>(1)
                    .map_err(|error| storage("failed to read a migration item revision", &error))?;
                let revision = u32::try_from(raw_revision)
                    .map_err(|_| IwError::storage("stored item revision is out of range"))?;
                (
                    row.get::<_, String>(0)
                        .map_err(|error| storage("failed to read a migration item id", &error))?,
                    revision,
                    row.get::<_, String>(2)
                        .map_err(|error| storage("failed to read a migration chunk id", &error))?,
                    row.get::<_, String>(3).map_err(|error| {
                        storage("failed to read a migration chunk content_hash", &error)
                    })?,
                    row.get::<_, Option<String>>(4).map_err(|error| {
                        storage("failed to read a migration embedding content_hash", &error)
                    })?,
                    row.get::<_, Option<Vec<u8>>>(5).map_err(|error| {
                        storage("failed to read a migration embedding vector blob", &error)
                    })?,
                )
            };
            let (item_id, revision, chunk_id, chunk_hash, embed_hash, blob) = next;
            if current.as_ref().map(|(current_id, _)| current_id.as_str()) != Some(item_id.as_str())
            {
                if let Some((previous_id, previous)) = current.take() {
                    written += settle_verified_item(
                        tx,
                        &previous_id,
                        &previous,
                        &provider_id,
                        &model,
                        dimensions,
                    )?;
                }
                current = Some((
                    item_id,
                    PendingVerifiedItem {
                        source_revision: revision,
                        complete: true,
                        parts: Vec::new(),
                        vectors: Vec::new(),
                    },
                ));
            }

            let Some((_, group)) = current.as_mut() else {
                continue;
            };
            if !group.complete {
                continue;
            }
            if revision != group.source_revision {
                group.complete = false;
                continue;
            }
            let (Some(embed_hash), Some(blob)) = (embed_hash, blob) else {
                group.complete = false;
                continue;
            };
            if embed_hash != chunk_hash {
                group.complete = false;
                continue;
            }
            let Ok(vector) = blob_to_vector(&blob) else {
                group.complete = false;
                continue;
            };
            if vector.len() != expected {
                group.complete = false;
                continue;
            }
            group.parts.push((chunk_id, chunk_hash));
            group.vectors.push(vector);
        }
    }
    if let Some((item_id, stored)) = current.take() {
        written += settle_verified_item(tx, &item_id, &stored, &provider_id, &model, dimensions)?;
    }
    Ok(written)
}

fn settle_verified_item(
    tx: &Transaction<'_>,
    item_id: &str,
    stored: &PendingVerifiedItem,
    provider_id: &str,
    model: &str,
    dimensions: u32,
) -> Result<usize> {
    if !stored.complete || stored.vectors.is_empty() {
        return Ok(0);
    }
    let Some(vector) = mean_normalized(&stored.vectors) else {
        return Ok(0);
    };
    let text_hash = item_text_hash(&stored.parts);
    upsert_item_vector(
        tx,
        item_id,
        stored.source_revision,
        &text_hash,
        provider_id,
        model,
        dimensions,
        &vector,
    )?;
    Ok(1)
}

/// Turn one item's streamed chunk vectors into its item vector: `1` when a row
/// was written, `0` when the mean is undefined and the item gets no row.
fn settle_item(
    tx: &Transaction<'_>,
    item_id: &str,
    stored: &StoredChunkVectors,
    provider_id: &str,
    model: &str,
    dimensions: u32,
) -> Result<usize> {
    let Some(vector) = mean_normalized(&stored.vectors) else {
        // Undefined mean (widths disagree, a component is non-finite or the
        // vectors cancel out): no row, rather than a row that means nothing.
        return Ok(0);
    };
    let text_hash = item_text_hash(&stored.parts);
    upsert_item_vector(
        tx,
        item_id,
        stored.source_revision,
        &text_hash,
        provider_id,
        model,
        dimensions,
        &vector,
    )?;
    Ok(1)
}

/// Read one item vector; `Ok(None)` when absent.
///
/// # Errors
///
/// `storage_error` when the row cannot be read, its stored width is out of
/// range, or its BLOB cannot be decoded.
pub fn item_vector(connection: &Connection, item_id: &str) -> Result<Option<ItemVector>> {
    let stored: Option<StoredItemVector> = connection
        .query_row(
            "SELECT item_id, text_hash, provider_id, model, dimensions, vector, source_revision
             FROM item_vectors WHERE item_id = ?1",
            params![item_id],
            |row| {
                Ok(StoredItemVector {
                    item_id: row.get(0)?,
                    text_hash: row.get(1)?,
                    provider_id: row.get(2)?,
                    model: row.get(3)?,
                    dimensions: row.get(4)?,
                    vector: row.get(5)?,
                    source_revision: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|error| storage("failed to read an item vector", &error))?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let source_revision = u32::try_from(stored.source_revision)
        .map_err(|_| IwError::storage("stored item vector source_revision is out of range"))?;
    let dimensions = u32::try_from(stored.dimensions)
        .map_err(|_| IwError::storage("stored item vector width is out of range"))?;
    let vector = blob_to_vector(&stored.vector).map_err(|error| {
        IwError::storage(format!(
            "stored item vector is corrupt: {}",
            error.message()
        ))
    })?;
    Ok(Some(ItemVector {
        item_id: stored.item_id,
        source_revision,
        text_hash: stored.text_hash,
        provider_id: stored.provider_id,
        model: stored.model,
        dimensions,
        vector,
    }))
}

/// Delete one item vector; returns whether a row was removed.
///
/// # Errors
///
/// `storage_error` when the row cannot be deleted.
pub fn delete_item_vector(tx: &Transaction<'_>, item_id: &str) -> Result<bool> {
    let removed = tx
        .execute(
            "DELETE FROM item_vectors WHERE item_id = ?1",
            params![item_id],
        )
        .map_err(|error| storage("failed to delete an item vector", &error))?;
    Ok(removed > 0)
}

/// Number of item vectors stored under one identity.
///
/// # Errors
///
/// `storage_error` when the count cannot be read.
pub fn item_vector_count(db: &Db, provider_id: &str, model: &str, dimensions: u32) -> Result<u64> {
    db.read(|connection| {
        connection
            .query_row(
                "SELECT COUNT(*) FROM item_vectors
                 WHERE provider_id = ?1 AND model = ?2 AND dimensions = ?3",
                params![provider_id, model, i64::from(dimensions)],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| storage("failed to count item vectors", &error))
            .and_then(|count| {
                u64::try_from(count)
                    .map_err(|_| IwError::storage("the stored item vector count is negative"))
            })
    })
}

/// Compute the expected `text_hash` for `item_id` from its current-revision
/// chunks in the active ready `index_generations`.
///
/// Returns `Ok(None)` when there is no ready chunk generation or the item has
/// no current-revision chunks (including deleted or secret items).
pub fn expected_item_text_hash(connection: &Connection, item_id: &str) -> Result<Option<String>> {
    let active_chunk_gen = crate::index::active_generation(connection)?;
    if active_chunk_gen <= 0 {
        return Ok(None);
    }
    let mut statement = connection
        .prepare(
            "SELECT c.id, c.content_hash
             FROM chunks c
             JOIN documents d ON d.id = c.document_id
             JOIN items i ON i.id = c.item_id
             WHERE c.item_id = ?1
               AND c.generation = ?2
               AND d.revision = i.current_revision
               AND i.deleted_at IS NULL
               AND i.security_level <> 'secret'
             ORDER BY c.id ASC",
        )
        .map_err(|error| storage("failed to prepare expected item text hash read", &error))?;
    let rows = statement
        .query_map(params![item_id, active_chunk_gen], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| storage("failed to read expected item chunks", &error))?;
    let mut parts = Vec::new();
    for row in rows {
        parts.push(row.map_err(|error| storage("failed to read expected item chunk", &error))?);
    }
    if parts.is_empty() {
        return Ok(None);
    }
    Ok(Some(item_text_hash(&parts)))
}

/// Exact cosine neighbours of `query` under one identity, best first.
///
/// Only rows written under the query's provider id, model and width whose
/// `source_revision` matches `items.current_revision` are considered; a row
/// whose item is soft-deleted or `secret`, whose BLOB cannot be decoded, or
/// whose width disagrees with the query is skipped. The result is ordered by
/// descending similarity and then ascending item id, and the score is clamped
/// to `[-1, 1]` (vectors are compared by plain dot product).
///
/// # Errors
///
/// `validation_error` for an invalid query (see [`ItemVectorQuery`]) or
/// `storage_error` when SQLite rejects the read.
pub fn nearest_items(db: &Db, query: &ItemVectorQuery) -> Result<Vec<ItemNeighbor>> {
    validate_query(query)?;
    db.read(|connection| nearest_items_in(connection, query))
}

/// [`nearest_items`] running against an existing connection or transaction.
pub fn nearest_items_in(
    connection: &Connection,
    query: &ItemVectorQuery,
) -> Result<Vec<ItemNeighbor>> {
    validate_query(query)?;
    let expected = query.vector.len();
    let mut statement = connection
        .prepare(
            "SELECT v.item_id, v.vector
             FROM item_vectors v
             JOIN items i ON i.id = v.item_id
             WHERE v.provider_id = ?1
               AND v.model = ?2
               AND v.dimensions = ?3
               AND v.source_revision = i.current_revision
               AND (?4 IS NULL OR v.item_id <> ?4)
               AND i.deleted_at IS NULL
               AND i.security_level <> 'secret'",
        )
        .map_err(|error| storage("failed to prepare an item neighbour search", &error))?;
    let rows = statement
        .query_map(
            params![
                query.provider_id,
                query.model,
                i64::from(query.dimensions),
                query.exclude_item_id.as_deref(),
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .map_err(|error| storage("failed to read item vectors", &error))?;
    let mut scored: Vec<(f64, String)> = Vec::new();
    for row in rows {
        let (item_id, blob) =
            row.map_err(|error| storage("failed to read an item vector row", &error))?;
        // A corrupt or foreign-width row is skipped, not fatal: one bad
        // derived row must not remove every other neighbour.
        let Ok(vector) = blob_to_vector(&blob) else {
            continue;
        };
        if vector.len() != expected {
            continue;
        }
        let score = dot_product(&query.vector, &vector);
        if !score.is_finite() {
            continue;
        }
        let similarity = score.clamp(-1.0, 1.0);
        if similarity < query.min_similarity {
            continue;
        }
        scored.push((similarity, item_id));
    }
    // Descending similarity, then ascending item id: a total order, so the
    // same data always produces the same ranking.
    scored.sort_by(|left, right| {
        right
            .0
            .total_cmp(&left.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    scored.truncate(query.limit as usize);
    Ok(scored
        .into_iter()
        .map(|(similarity, item_id)| ItemNeighbor {
            item_id,
            similarity,
        })
        .collect())
}

fn validate_query(query: &ItemVectorQuery) -> Result<()> {
    validate_vector(query.dimensions, &query.vector)?;
    if !(1..=MAX_ITEM_NEIGHBORS).contains(&query.limit) {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {MAX_ITEM_NEIGHBORS}"),
        ));
    }
    if !query.min_similarity.is_finite() || !(-1.0..=1.0).contains(&query.min_similarity) {
        return Err(IwError::validation(
            "min_similarity",
            "min_similarity must be a finite number between -1 and 1",
        ));
    }
    validate_identity(&query.provider_id, &query.model)?;
    if let Some(exclude_item_id) = &query.exclude_item_id {
        validate_item_id("item_id", exclude_item_id)?;
    }
    Ok(())
}

/// One row read back by [`item_vector`]. Split out so the `query_row` closure
/// stays a plain column mapping; decoding happens outside it.
struct StoredItemVector {
    item_id: String,
    text_hash: String,
    provider_id: String,
    model: String,
    dimensions: i64,
    vector: Vec<u8>,
    source_revision: i64,
}

/// One item's decodable chunk vectors, accumulated while the generation is
/// scanned and released once the item is settled.
struct StoredChunkVectors {
    /// Item/document revision the chunks came from.
    source_revision: u32,
    /// `(chunk_id, content_hash)` of every decoded chunk, for the text hash.
    parts: Vec<(String, String)>,
    /// The decoded vectors, in chunk-id order.
    vectors: Vec<Vec<f32>>,
}

/// One item's chunk vectors accumulated during strict migration verification.
struct PendingVerifiedItem {
    /// Current revision of the item.
    source_revision: u32,
    /// Remains `true` only if every current-revision chunk of the item has a
    /// matching, decodable, content-hash-verified embedding.
    complete: bool,
    /// `(chunk_id, content_hash)` of every verified chunk.
    parts: Vec<(String, String)>,
    /// Decoded vectors in chunk-id order.
    vectors: Vec<Vec<f32>>,
}

fn validate_item_id(field: &str, item_id: &str) -> Result<()> {
    if item_id.chars().count() != ITEM_ID_CHARS {
        return Err(IwError::validation(
            field,
            format!("{field} must be {ITEM_ID_CHARS} characters"),
        ));
    }
    Ok(())
}

fn validate_text_hash(text_hash: &str) -> Result<()> {
    if text_hash.chars().count() != TEXT_HASH_CHARS {
        return Err(IwError::validation(
            "text_hash",
            format!("text_hash must be {TEXT_HASH_CHARS} characters"),
        ));
    }
    Ok(())
}

fn validate_identity(provider_id: &str, model: &str) -> Result<()> {
    for (field, value) in [("provider_id", provider_id), ("model", model)] {
        if value.trim().is_empty() {
            return Err(IwError::validation(
                field,
                format!("{field} must not be empty"),
            ));
        }
        if value.chars().count() > MAX_IDENTITY_CHARS {
            return Err(IwError::validation(
                field,
                format!("{field} must be at most {MAX_IDENTITY_CHARS} characters"),
            ));
        }
    }
    Ok(())
}

fn validate_vector(dimensions: u32, vector: &[f32]) -> Result<()> {
    if dimensions == 0 {
        return Err(IwError::validation(
            "dimensions",
            "dimensions must be greater than zero",
        ));
    }
    if vector.len() != dimensions as usize {
        return Err(IwError::validation(
            "vector",
            format!("vector must have exactly {dimensions} components"),
        )
        .with_detail("expected_dimensions", dimensions)
        .with_detail("actual_dimensions", vector.len()));
    }
    if vector.iter().any(|value| !value.is_finite()) {
        return Err(IwError::validation(
            "vector",
            "vector components must be finite",
        ));
    }
    Ok(())
}

fn dot_product(left: &[f32], right: &[f32]) -> f64 {
    left.iter()
        .zip(right.iter())
        .map(|(left, right)| f64::from(*left) * f64::from(*right))
        .sum()
}

fn storage(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_domain::ErrorCode;

    const ITEM_ID: &str = "11111111-1111-4111-8111-111111111111";

    fn open_db() -> (inflow_testkit::TempDataDir, Db) {
        let dir = inflow_testkit::TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open");
        (dir, db)
    }

    fn query() -> ItemVectorQuery {
        ItemVectorQuery {
            vector: vec![1.0, 0.0, 0.0],
            provider_id: "fake".to_owned(),
            model: "fake-v1".to_owned(),
            dimensions: 3,
            exclude_item_id: None,
            limit: 10,
            min_similarity: -1.0,
        }
    }

    fn assert_validation<T: std::fmt::Debug>(result: Result<T>, field: &str) {
        let error = result.expect_err("call must be rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], field);
    }

    #[allow(clippy::too_many_arguments)]
    fn try_upsert(
        db: &Db,
        item_id: &str,
        source_revision: u32,
        text_hash: &str,
        provider_id: &str,
        model: &str,
        dimensions: u32,
        vector: &[f32],
    ) -> Result<()> {
        db.write(|transaction| {
            upsert_item_vector(
                transaction,
                item_id,
                source_revision,
                text_hash,
                provider_id,
                model,
                dimensions,
                vector,
            )
        })
    }

    #[test]
    fn mean_normalized_rejects_degenerate_inputs() {
        assert!(mean_normalized(&[]).is_none());
        assert!(mean_normalized(&[Vec::new()]).is_none());
        assert!(mean_normalized(&[vec![1.0, 0.0], vec![1.0, 0.0, 0.0]]).is_none());
        assert!(mean_normalized(&[vec![0.0, 0.0, 0.0]]).is_none());
        assert!(mean_normalized(&[vec![f32::NAN, 0.0, 0.0]]).is_none());
        assert!(mean_normalized(&[vec![f32::INFINITY, 0.0, 0.0]]).is_none());
        assert!(mean_normalized(&[vec![1.0, 0.0], vec![-1.0, 0.0]]).is_none());
    }

    #[test]
    fn mean_normalized_averages_unit_vectors_and_renormalises() {
        let mean = mean_normalized(&[vec![3.0, 4.0], vec![0.0, 1.0]]).expect("mean");
        let norm = mean
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "norm must be 1, got {norm}");
        assert!((mean[0] / mean[1] - 1.0 / 3.0).abs() < 1e-5);

        let single = mean_normalized(&[vec![3.0, 4.0]]).expect("single");
        assert!((single[0] - 0.6).abs() < 1e-6);
        assert!((single[1] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn upsert_validation_names_the_field() {
        let (_dir, db) = open_db();
        let hash = "a".repeat(TEXT_HASH_CHARS);
        let long = "p".repeat(MAX_IDENTITY_CHARS + 1);

        assert_validation(
            try_upsert(&db, "short", 1, &hash, "fake", "v1", 3, &[1.0, 0.0, 0.0]),
            "item_id",
        );
        assert_validation(
            try_upsert(&db, ITEM_ID, 0, &hash, "fake", "v1", 3, &[1.0, 0.0, 0.0]),
            "source_revision",
        );
        assert_validation(
            try_upsert(&db, ITEM_ID, 1, "a", "fake", "v1", 3, &[1.0, 0.0, 0.0]),
            "text_hash",
        );
        assert_validation(
            try_upsert(&db, ITEM_ID, 1, &hash, "", "v1", 3, &[1.0, 0.0, 0.0]),
            "provider_id",
        );
        assert_validation(
            try_upsert(&db, ITEM_ID, 1, &hash, &long, "v1", 3, &[1.0, 0.0, 0.0]),
            "provider_id",
        );
        assert_validation(
            try_upsert(&db, ITEM_ID, 1, &hash, "fake", " ", 3, &[1.0, 0.0, 0.0]),
            "model",
        );
        assert_validation(
            try_upsert(&db, ITEM_ID, 1, &hash, "fake", "v1", 0, &[]),
            "dimensions",
        );
        assert_validation(
            try_upsert(&db, ITEM_ID, 1, &hash, "fake", "v1", 3, &[1.0, 0.0]),
            "vector",
        );
        assert_validation(
            try_upsert(
                &db,
                ITEM_ID,
                1,
                &hash,
                "fake",
                "v1",
                3,
                &[f32::NAN, 0.0, 0.0],
            ),
            "vector",
        );
    }

    #[test]
    fn nearest_validation_names_the_field() {
        let (_dir, db) = open_db();
        let long = "m".repeat(MAX_IDENTITY_CHARS + 1);

        let mut invalid = query();
        invalid.dimensions = 0;
        invalid.vector = Vec::new();
        assert_validation(nearest_items(&db, &invalid), "dimensions");

        let mut invalid = query();
        invalid.vector = vec![1.0, 0.0];
        assert_validation(nearest_items(&db, &invalid), "vector");

        let mut invalid = query();
        invalid.vector = vec![f32::NAN, 0.0, 0.0];
        assert_validation(nearest_items(&db, &invalid), "vector");

        let mut invalid = query();
        invalid.limit = 0;
        assert_validation(nearest_items(&db, &invalid), "limit");

        let mut invalid = query();
        invalid.limit = MAX_ITEM_NEIGHBORS + 1;
        assert_validation(nearest_items(&db, &invalid), "limit");

        let mut invalid = query();
        invalid.min_similarity = f64::NAN;
        assert_validation(nearest_items(&db, &invalid), "min_similarity");

        let mut invalid = query();
        invalid.min_similarity = 1.5;
        assert_validation(nearest_items(&db, &invalid), "min_similarity");

        let mut invalid = query();
        invalid.min_similarity = -1.5;
        assert_validation(nearest_items(&db, &invalid), "min_similarity");

        let mut invalid = query();
        invalid.provider_id = String::new();
        assert_validation(nearest_items(&db, &invalid), "provider_id");

        let mut invalid = query();
        invalid.model = long;
        assert_validation(nearest_items(&db, &invalid), "model");

        let mut invalid = query();
        invalid.exclude_item_id = Some("short".to_owned());
        assert_validation(nearest_items(&db, &invalid), "item_id");
    }
}
