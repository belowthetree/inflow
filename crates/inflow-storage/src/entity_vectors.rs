//! Semantic vectors for pipeline-derived entities.
//!
//! Chunk vectors answer "which text is close to this query"; this module answers
//! the same question for the small, reusable labels the pipeline produces:
//! item categories, tags and narrative titles/summaries. It is deliberately
//! separate from [`crate::vectors`] because entities have no chunk generation,
//! no per-item coverage counters and no rebuild window: one row per entity is
//! overwritten when the embedding identity or the entity text changes.
//!
//! Vectors are assumed L2-normalised by [`Embedder`] (the same contract as
//! [`crate::vectors`]), so similarity is a plain dot product. Reads are bound to
//! the current provider id, model and width; rows left behind by an older
//! embedding configuration are ignored instead of mixed into one ranking.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use chrono::Utc;
use inflow_domain::{ErrorCode, IwError, Result};
use rusqlite::{params, params_from_iter, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::db::Db;
use crate::vectors::{blob_to_vector, vector_to_blob, Embedder};

/// Largest accepted entity key (category, tag or narrative UUID).
pub const MAX_ENTITY_KEY_CHARS: usize = 200;

/// Largest accepted text handed to the embedder for one entity.
pub const MAX_ENTITY_TEXT_CHARS: usize = 8_000;

/// Entities embedded per provider call.
pub const MAX_ENTITY_BATCH: usize = 64;

/// Largest number of keys counted by one `IN (...)` query.
pub const MAX_USAGE_COUNT_KEYS: usize = 64;

/// Smallest accepted semantic search limit.
pub const MIN_SEARCH_LIMIT: u32 = 1;

/// Largest accepted semantic search limit.
pub const MAX_SEARCH_LIMIT: u32 = 100;

/// What kind of pipeline entity a vector belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntityKind {
    /// The item's single category label.
    Category,
    /// One tag label.
    Tag,
    /// One narrative (keyed by its UUID).
    Narrative,
}

impl EntityKind {
    /// Every entity kind, in canonical order.
    pub const ALL: [Self; 3] = [Self::Category, Self::Tag, Self::Narrative];

    /// The stable snake_case wire/storage value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Category => "category",
            Self::Tag => "tag",
            Self::Narrative => "narrative",
        }
    }

    /// Parse a stable wire value.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"] = "kind"` for anything else.
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "category" => Ok(Self::Category),
            "tag" => Ok(Self::Tag),
            "narrative" => Ok(Self::Narrative),
            _ => Err(IwError::validation("kind", "unknown entity kind")),
        }
    }
}

impl fmt::Display for EntityKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One entity text to embed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityEntry {
    /// Entity kind.
    pub kind: EntityKind,
    /// Stable key: the category, the tag, or the narrative UUID.
    pub key: String,
    /// Text handed to the embedder.
    pub text: String,
}

/// One semantic entity search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityHit {
    /// Entity kind.
    pub kind: EntityKind,
    /// Stored entity key.
    pub key: String,
    /// Cosine similarity (vectors are normalised, so a plain dot product).
    pub score: f64,
}

/// One candidate entity row presented to an [`index_entities_with_guard`]
/// write-time guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityWriteCandidate<'a> {
    /// Entity kind.
    pub kind: EntityKind,
    /// Stable entity key.
    pub key: &'a str,
    /// SHA-256 hex digest of the entity text that was just embedded.
    pub text_hash: &'a str,
}

/// Decision returned by the write-time guard passed to
/// [`index_entities_with_guard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityGuardDecision {
    /// Write every embedded entity row.
    ProceedAll,
    /// Write only the `(kind, key)` pairs present in this set.
    ProceedSelected(BTreeSet<(EntityKind, String)>),
    /// Skip the entire batch without writing any row.
    SkipAll,
}

/// Summary of one [`index_entities_with_guard`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityIndexOutcome {
    /// Number of entity rows upserted.
    pub written: usize,
    /// `true` when the guard returned [`EntityGuardDecision::SkipAll`].
    pub skipped_all: bool,
    /// Number of prepared/embedded rows withheld by the guard.
    pub skipped_entries: usize,
}

/// Embed and upsert every valid entity entry.
///
/// Entries are deduplicated by `(kind, key)` (first occurrence wins), blank
/// keys/texts are skipped, and the provider is called in batches. The write is
/// one transaction; an embedding failure leaves every previous row untouched.
///
/// This is [`index_entities_with_guard`] with a guard that always returns
/// [`EntityGuardDecision::ProceedAll`].
///
/// Returns the number of rows written.
///
/// # Errors
///
/// `validation_error` for an over-long key/text, the provider's error, or
/// `storage_error` when SQLite rejects the write.
pub fn index_entities(db: &Db, embedder: &dyn Embedder, entries: &[EntityEntry]) -> Result<usize> {
    index_entities_with_guard(db, embedder, entries, |_, _| {
        Ok(EntityGuardDecision::ProceedAll)
    })
    .map(|outcome| outcome.written)
}

/// [`index_entities`] with a write-time guard executed inside the commit
/// transaction before any row is written.
///
/// When all entries are blank or already up-to-date, `guard` is NOT invoked
/// and `Ok(EntityIndexOutcome { written: 0, skipped_all: false, skipped_entries: 0 })`
/// is returned. Otherwise `guard` runs once inside `db.write` with the
/// candidate `(kind, key, text_hash)` slices so callers can check job state,
/// item revision, or per-entity input freshness atomically before upserting.
///
/// # Errors
///
/// `validation_error` for an over-long key/text, the provider's error,
/// `storage_error` when SQLite rejects a statement, or any error returned by
/// `guard` (which rolls the transaction back).
pub fn index_entities_with_guard<F>(
    db: &Db,
    embedder: &dyn Embedder,
    entries: &[EntityEntry],
    guard: F,
) -> Result<EntityIndexOutcome>
where
    F: FnOnce(
        &rusqlite::Transaction<'_>,
        &[EntityWriteCandidate<'_>],
    ) -> Result<EntityGuardDecision>,
{
    let prepared = prepare_entries(entries)?;
    if prepared.is_empty() {
        return Ok(EntityIndexOutcome {
            written: 0,
            skipped_all: false,
            skipped_entries: 0,
        });
    }

    let dimensions = embedder.dimensions();
    if dimensions == 0 {
        return Err(IwError::new(
            ErrorCode::EmbeddingDimensionMismatch,
            "the embedding provider reports zero dimensions",
        ));
    }

    // Skip entities whose text and embedding identity did not change. Pipeline
    // runs touch the same category/tag/narrative labels repeatedly; re-embedding
    // them every time would make `semantic_index` the most expensive stage.
    let provider_id = embedder.provider_id().to_owned();
    let model = embedder.model().to_owned();
    let prepared = db.read(|connection| {
        let mut changed = Vec::new();
        for entry in prepared {
            let existing: Option<(String, String, String, i64)> = connection
                .query_row(
                    "SELECT text_hash, provider_id, model, dimensions FROM entity_embeddings
                     WHERE kind = ?1 AND entity_key = ?2",
                    params![entry.kind.as_str(), &entry.key],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(|error| {
                    IwError::storage(format!("failed to read an entity embedding: {error}"))
                })?;
            let hash = text_hash(&entry.text);
            let unchanged =
                existing.is_some_and(|(old_hash, old_provider, old_model, old_dims)| {
                    old_hash == hash
                        && old_provider == provider_id
                        && old_model == model
                        && old_dims == i64::from(dimensions)
                });
            if !unchanged {
                changed.push((entry, hash));
            }
        }
        Ok(changed)
    })?;
    if prepared.is_empty() {
        return Ok(EntityIndexOutcome {
            written: 0,
            skipped_all: false,
            skipped_entries: 0,
        });
    }

    let mut rows = Vec::with_capacity(prepared.len());
    for batch in prepared.chunks(MAX_ENTITY_BATCH) {
        let texts: Vec<String> = batch.iter().map(|(entry, _)| entry.text.clone()).collect();
        let vectors = embedder.embed(&texts)?;
        if vectors.len() != texts.len() {
            return Err(IwError::new(
                ErrorCode::EmbeddingProviderError,
                "the embedding provider returned a wrong number of entity vectors",
            ));
        }
        for ((entry, hash), vector) in batch.iter().zip(vectors) {
            if vector.len() != dimensions as usize || vector.iter().any(|value| !value.is_finite())
            {
                return Err(IwError::new(
                    ErrorCode::EmbeddingDimensionMismatch,
                    "the embedding provider returned an invalid entity vector",
                )
                .with_detail("expected_dimensions", dimensions));
            }
            rows.push((
                entry.kind,
                entry.key.clone(),
                hash.clone(),
                vector_to_blob(&vector),
            ));
        }
    }

    let provider_id = embedder.provider_id().to_owned();
    let model = embedder.model().to_owned();
    let now = Utc::now().timestamp_micros();
    let total_rows = rows.len();
    db.write(|transaction| {
        let candidates: Vec<EntityWriteCandidate<'_>> = rows
            .iter()
            .map(|(kind, key, hash, _)| EntityWriteCandidate {
                kind: *kind,
                key: key.as_str(),
                text_hash: hash.as_str(),
            })
            .collect();
        let selected = match guard(transaction, &candidates)? {
            EntityGuardDecision::SkipAll => {
                return Ok(EntityIndexOutcome {
                    written: 0,
                    skipped_all: true,
                    skipped_entries: total_rows,
                });
            }
            EntityGuardDecision::ProceedAll => None,
            EntityGuardDecision::ProceedSelected(selected) => Some(selected),
        };

        let mut written = 0usize;
        for (kind, key, hash, blob) in &rows {
            if selected
                .as_ref()
                .is_some_and(|allowed| !allowed.contains(&(*kind, key.clone())))
            {
                continue;
            }
            transaction
                .execute(
                    "INSERT INTO entity_embeddings(
                         kind, entity_key, text_hash, provider_id, model, dimensions, vector, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(kind, entity_key) DO UPDATE SET
                         text_hash = excluded.text_hash,
                         provider_id = excluded.provider_id,
                         model = excluded.model,
                         dimensions = excluded.dimensions,
                         vector = excluded.vector,
                         updated_at = excluded.updated_at",
                    params![
                        kind.as_str(),
                        key,
                        hash,
                        provider_id,
                        model,
                        i64::from(dimensions),
                        blob,
                        now
                    ],
                )
                .map_err(|error| {
                    IwError::storage(format!("failed to write an entity embedding: {error}"))
                })?;
            written += 1;
        }
        Ok(EntityIndexOutcome {
            written,
            skipped_all: false,
            skipped_entries: total_rows.saturating_sub(written),
        })
    })
}

/// Embed `query` and return the closest entities of one kind.
///
/// Only rows written by the current provider id, model and width are
/// considered; a row whose stored vector cannot be decoded or has another width
/// is skipped. The query uses [`Embedder::embed_query`] so a built-in model's
/// query instruction is applied exactly like chunk retrieval.
///
/// # Errors
///
/// `invalid_query` for a blank/over-long query, `validation_error` for an
/// out-of-range limit, the provider's error, or `storage_error`.
pub fn search_entities(
    db: &Db,
    embedder: &dyn Embedder,
    query: &str,
    kind: EntityKind,
    limit: u32,
) -> Result<Vec<EntityHit>> {
    let query = query.trim();
    if query.is_empty() {
        return Err(IwError::new(
            ErrorCode::InvalidQuery,
            "the semantic entity query is empty",
        ));
    }
    if query.chars().count() > MAX_ENTITY_TEXT_CHARS {
        return Err(IwError::new(
            ErrorCode::InvalidQuery,
            "the semantic entity query is too long",
        )
        .with_detail("maximum_chars", MAX_ENTITY_TEXT_CHARS));
    }
    if !(MIN_SEARCH_LIMIT..=MAX_SEARCH_LIMIT).contains(&limit) {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between {MIN_SEARCH_LIMIT} and {MAX_SEARCH_LIMIT}"),
        ));
    }

    let query_vector = embedder.embed_query(query)?;
    let dimensions = embedder.dimensions();
    if query_vector.len() != dimensions as usize
        || query_vector.iter().any(|value| !value.is_finite())
    {
        return Err(IwError::new(
            ErrorCode::EmbeddingDimensionMismatch,
            "the embedding provider returned an invalid query vector",
        )
        .with_detail("expected_dimensions", dimensions));
    }

    let provider_id = embedder.provider_id().to_owned();
    let model = embedder.model().to_owned();
    db.read(|connection| {
        let mut statement = connection
            .prepare(
                "SELECT entity_key, vector FROM entity_embeddings
                 WHERE kind = ?1 AND provider_id = ?2 AND model = ?3 AND dimensions = ?4",
            )
            .map_err(|error| {
                IwError::storage(format!("failed to prepare an entity search: {error}"))
            })?;
        let rows = statement
            .query_map(
                params![kind.as_str(), provider_id, model, i64::from(dimensions)],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .map_err(|error| {
                IwError::storage(format!("failed to read entity embeddings: {error}"))
            })?;
        let mut hits = Vec::new();
        for row in rows {
            let (key, blob) = row.map_err(|error| {
                IwError::storage(format!("failed to read an entity embedding: {error}"))
            })?;
            // A row whose BLOB cannot be decoded (only possible if the table was
            // written without the width CHECK) or whose width does not match the
            // current identity is skipped instead of failing the whole search.
            let Ok(vector) = blob_to_vector(&blob) else {
                continue;
            };
            if vector.len() != dimensions as usize {
                continue;
            }
            let mut score = 0.0f64;
            for (left, right) in query_vector.iter().zip(vector.iter()) {
                score += f64::from(*left) * f64::from(*right);
            }
            hits.push(EntityHit {
                kind,
                key,
                score: score.clamp(-1.0, 1.0),
            });
        }
        hits.sort_by(|left, right| {
            right
                .score
                .total_cmp(&left.score)
                .then_with(|| left.key.cmp(&right.key))
        });
        hits.truncate(limit as usize);
        Ok(hits)
    })
}

/// Number of readable entity vectors for `kind` under the current identity.
///
/// # Errors
///
/// `storage_error` when the count cannot be read.
pub fn entity_count(db: &Db, embedder: &dyn Embedder, kind: EntityKind) -> Result<u64> {
    let provider_id = embedder.provider_id().to_owned();
    let model = embedder.model().to_owned();
    let dimensions = embedder.dimensions();
    db.read(|connection| {
        connection
            .query_row(
                "SELECT COUNT(*) FROM entity_embeddings
                 WHERE kind = ?1 AND provider_id = ?2 AND model = ?3 AND dimensions = ?4",
                params![kind.as_str(), provider_id, model, i64::from(dimensions)],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| {
                IwError::storage(format!("failed to count entity embeddings: {error}"))
            })
            .and_then(|count| {
                u64::try_from(count)
                    .map_err(|_| IwError::storage("the stored entity embedding count is negative"))
            })
    })
}

/// Number of entity vectors for `kind` under the current identity whose entity
/// is still in use.
///
/// A row survives a rename or a delete, so [`entity_count`] also counts labels
/// no visible item uses any more. This is the number a search can actually
/// return: a category or tag needs at least one visible item (same predicate as
/// [`usage_count`]), a narrative must still exist.
///
/// The visible labels of categories and tags are grouped once and joined against
/// the entity rows, so the work is one scan of `items` rather than a correlated
/// `EXISTS` per entity row (which re-walked `items` and its `json_each` tags for
/// every stored label).
///
/// # Errors
///
/// `storage_error` when the count cannot be read.
pub fn live_entity_count(db: &Db, embedder: &dyn Embedder, kind: EntityKind) -> Result<u64> {
    let provider_id = embedder.provider_id().to_owned();
    let model = embedder.model().to_owned();
    let dimensions = embedder.dimensions();
    let sql = match kind {
        EntityKind::Category => {
            "WITH live(label) AS (
                 SELECT category FROM items
                 WHERE deleted_at IS NULL AND security_level <> 'secret'
                   AND category IS NOT NULL
                 GROUP BY category
             )
             SELECT COUNT(*) FROM entity_embeddings e
             JOIN live ON live.label = e.entity_key
             WHERE e.kind = ?1 AND e.provider_id = ?2 AND e.model = ?3 AND e.dimensions = ?4"
        }
        EntityKind::Tag => {
            "WITH live(label) AS (
                 SELECT lower(tag.value) FROM items, json_each(items.tags_json) AS tag
                 WHERE items.deleted_at IS NULL AND items.security_level <> 'secret'
                 GROUP BY lower(tag.value)
             )
             SELECT COUNT(*) FROM entity_embeddings e
             JOIN live ON live.label = lower(e.entity_key)
             WHERE e.kind = ?1 AND e.provider_id = ?2 AND e.model = ?3 AND e.dimensions = ?4"
        }
        EntityKind::Narrative => {
            "SELECT COUNT(*) FROM entity_embeddings e
             WHERE e.kind = ?1 AND e.provider_id = ?2 AND e.model = ?3 AND e.dimensions = ?4
               AND EXISTS (SELECT 1 FROM narratives n WHERE n.id = e.entity_key)"
        }
    };
    db.read(|connection| {
        connection
            .query_row(
                sql,
                params![kind.as_str(), provider_id, model, i64::from(dimensions)],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| {
                IwError::storage(format!("failed to count live entity embeddings: {error}"))
            })
            .and_then(|count| {
                u64::try_from(count).map_err(|_| {
                    IwError::storage("the stored live entity embedding count is negative")
                })
            })
    })
}

/// How many visible items currently use a category/tag or belong to a narrative.
///
/// Secret and deleted items are excluded for categories/tags; narrative
/// membership is returned as stored (the narrative itself filters visibility
/// when it is read).
///
/// # Errors
///
/// `storage_error` when the count cannot be read.
pub fn usage_count(connection: &rusqlite::Connection, kind: EntityKind, key: &str) -> Result<u64> {
    let sql = match kind {
        EntityKind::Category => {
            "SELECT COUNT(*) FROM items
             WHERE category = ?1 AND deleted_at IS NULL AND security_level <> 'secret'"
        }
        EntityKind::Tag => {
            "SELECT COUNT(DISTINCT items.id) FROM items, json_each(items.tags_json) AS tag
             WHERE lower(tag.value) = lower(?1) AND items.deleted_at IS NULL
               AND items.security_level <> 'secret'"
        }
        EntityKind::Narrative => "SELECT COUNT(*) FROM narrative_items WHERE narrative_id = ?1",
    };
    connection
        .query_row(sql, params![key], |row| row.get::<_, i64>(0))
        .map_err(|error| IwError::storage(format!("failed to count entity usage: {error}")))
        .and_then(|count| {
            u64::try_from(count)
                .map_err(|_| IwError::storage("the stored entity usage count is negative"))
        })
}

/// Usage counts for many keys of one kind.
///
/// Same visibility rules and matching as [`usage_count`] (category: exact
/// match; tag: `lower(tag.value) = lower(key)`; narrative: membership rows as
/// stored). Keys with no rows are absent from the map, and callers read a
/// missing key as `0`. `keys` is deduplicated and counted in chunks of
/// [`MAX_USAGE_COUNT_KEYS`], so one call is a bounded number of queries
/// instead of one query per key.
///
/// The map is keyed by the caller's spelling: a tag key is matched
/// case-insensitively but stored under the string that was passed in, so two
/// keys differing only in case both receive the same count.
///
/// # Errors
///
/// `storage_error` when a count cannot be read.
pub fn usage_counts(
    connection: &rusqlite::Connection,
    kind: EntityKind,
    keys: &[String],
) -> Result<BTreeMap<String, u64>> {
    let unique: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let mut counts = BTreeMap::new();
    let unique: Vec<&str> = unique.into_iter().collect();
    for chunk in unique.chunks(MAX_USAGE_COUNT_KEYS) {
        collect_usage_counts(connection, kind, chunk, &mut counts)?;
    }
    Ok(counts)
}

/// Count one chunk of already-deduplicated keys into `counts`.
fn collect_usage_counts(
    connection: &rusqlite::Connection,
    kind: EntityKind,
    keys: &[&str],
    counts: &mut BTreeMap<String, u64>,
) -> Result<()> {
    let placeholders = vec!["?"; keys.len()].join(", ");
    let lowered = (1..=keys.len())
        .map(|index| format!("lower(?{index})"))
        .collect::<Vec<_>>()
        .join(", ");
    let values = (1..=keys.len())
        .map(|index| format!("(?{index})"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = match kind {
        EntityKind::Category => format!(
            "SELECT category, COUNT(*) FROM items
             WHERE category IN ({placeholders}) AND deleted_at IS NULL
               AND security_level <> 'secret'
             GROUP BY category"
        ),
        // The grouped label counts are joined back to the caller's own spelling,
        // so the result map never leaks a lower-cased key.
        EntityKind::Tag => format!(
            "WITH keys(value) AS (VALUES {values}),
             counts(label, total) AS (
                 SELECT lower(tag.value), COUNT(DISTINCT items.id)
                 FROM items, json_each(items.tags_json) AS tag
                 WHERE lower(tag.value) IN ({lowered})
                   AND items.deleted_at IS NULL AND items.security_level <> 'secret'
                 GROUP BY lower(tag.value)
             )
             SELECT keys.value, COALESCE(counts.total, 0)
             FROM keys LEFT JOIN counts ON counts.label = lower(keys.value)"
        ),
        EntityKind::Narrative => format!(
            "SELECT narrative_id, COUNT(*) FROM narrative_items
             WHERE narrative_id IN ({placeholders})
             GROUP BY narrative_id"
        ),
    };
    let mut statement = connection.prepare(&sql).map_err(|error| {
        IwError::storage(format!("failed to prepare an entity usage count: {error}"))
    })?;
    let rows = statement
        .query_map(params_from_iter(keys.iter().copied()), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| {
            IwError::storage(format!("failed to read entity usage counts: {error}"))
        })?;
    for row in rows {
        let (key, total) = row.map_err(|error| {
            IwError::storage(format!("failed to read an entity usage count: {error}"))
        })?;
        let total = u64::try_from(total)
            .map_err(|_| IwError::storage("the stored entity usage count is negative"))?;
        // "No rows" is absent from the map: a category/narrative is only
        // returned when a row matched, and a tag's zero total means the same.
        if total > 0 {
            counts.insert(key, total);
        }
    }
    Ok(())
}

fn prepare_entries(entries: &[EntityEntry]) -> Result<Vec<EntityEntry>> {
    let mut unique: BTreeMap<(EntityKind, String), EntityEntry> = BTreeMap::new();
    for entry in entries {
        let key = entry.key.trim();
        let text = entry.text.trim();
        if key.is_empty() || text.is_empty() {
            continue;
        }
        if key.chars().count() > MAX_ENTITY_KEY_CHARS {
            return Err(IwError::validation(
                "entity_key",
                format!("entity_key must be at most {MAX_ENTITY_KEY_CHARS} characters"),
            )
            .with_detail("kind", entry.kind.as_str()));
        }
        if text.chars().count() > MAX_ENTITY_TEXT_CHARS {
            return Err(IwError::validation(
                "entity_text",
                format!("entity_text must be at most {MAX_ENTITY_TEXT_CHARS} characters"),
            )
            .with_detail("kind", entry.kind.as_str()));
        }
        unique
            .entry((entry.kind, key.to_owned()))
            .or_insert_with(|| EntityEntry {
                kind: entry.kind,
                key: key.to_owned(),
                text: text.to_owned(),
            });
    }
    Ok(unique.into_values().collect())
}

/// SHA-256 hex digest of an entity's embedded text.
#[must_use]
pub fn text_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_testkit::TempDataDir;

    /// Three dimensions derived from the text so similar strings stay similar.
    struct FakeEmbedder {
        provider: &'static str,
        model: &'static str,
        fail: bool,
    }

    impl FakeEmbedder {
        fn new() -> Self {
            Self {
                provider: "fake",
                model: "fake-v1",
                fail: false,
            }
        }
    }

    impl Embedder for FakeEmbedder {
        fn provider_id(&self) -> &str {
            self.provider
        }

        fn model(&self) -> &str {
            self.model
        }

        fn dimensions(&self) -> u32 {
            3
        }

        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            if self.fail {
                return Err(IwError::new(
                    ErrorCode::EmbeddingProviderError,
                    "fake provider failure",
                ));
            }
            Ok(texts
                .iter()
                .map(|text| {
                    let mut vector = [0.0f32; 3];
                    for (index, character) in text.chars().enumerate() {
                        vector[index % 3] += (character as u32 % 13) as f32;
                    }
                    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
                    vector
                        .iter()
                        .map(|value| if norm > 0.0 { value / norm } else { 0.0 })
                        .collect()
                })
                .collect())
        }
    }

    fn open_db() -> (TempDataDir, Db) {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open");
        (dir, db)
    }

    fn entry(kind: EntityKind, key: &str, text: &str) -> EntityEntry {
        EntityEntry {
            kind,
            key: key.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn entities_round_trip_and_are_ranked_by_similarity() {
        let (_dir, db) = open_db();
        let embedder = FakeEmbedder::new();
        let entries = [
            entry(EntityKind::Category, "预算管理", "预算管理"),
            entry(EntityKind::Category, "项目规划", "项目规划"),
            entry(EntityKind::Tag, "成本控制", "成本控制"),
            entry(EntityKind::Narrative, "nar-1", "项目预算与成本控制"),
        ];
        assert_eq!(index_entities(&db, &embedder, &entries).expect("index"), 4);
        // Re-running with the same text/identity is a no-op.
        assert_eq!(
            index_entities(&db, &embedder, &entries).expect("reindex"),
            0
        );

        let hits = search_entities(&db, &embedder, "预算", EntityKind::Category, 10)
            .expect("search categories");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].kind, EntityKind::Category);
        // Ranking is deterministic and every hit belongs to the requested kind.
        assert!(hits.iter().all(|hit| hit.kind == EntityKind::Category));
        assert!(hits[0].score >= hits[1].score);

        let narratives = search_entities(&db, &embedder, "预算", EntityKind::Narrative, 10)
            .expect("search narratives");
        assert_eq!(narratives.len(), 1);
        assert_eq!(narratives[0].key, "nar-1");
        assert_eq!(
            entity_count(&db, &embedder, EntityKind::Tag).expect("count"),
            1
        );
    }

    #[test]
    fn identity_changes_hide_old_rows_and_upserts_replace_text() {
        let (_dir, db) = open_db();
        let first = FakeEmbedder::new();
        index_entities(
            &db,
            &first,
            &[entry(EntityKind::Category, "预算", "预算管理")],
        )
        .expect("index");
        let hits = search_entities(&db, &first, "预算", EntityKind::Category, 10).expect("search");
        assert_eq!(hits.len(), 1);

        let other = FakeEmbedder {
            model: "fake-v2",
            ..FakeEmbedder::new()
        };
        assert_eq!(
            search_entities(&db, &other, "预算", EntityKind::Category, 10)
                .expect("search new identity")
                .len(),
            0
        );
        index_entities(
            &db,
            &other,
            &[entry(EntityKind::Category, "预算", "预算管理")],
        )
        .expect("reindex");
        assert_eq!(
            search_entities(&db, &other, "预算", EntityKind::Category, 10)
                .expect("search")
                .len(),
            1
        );
        assert_eq!(
            entity_count(&db, &first, EntityKind::Category).expect("count"),
            0
        );
    }

    #[test]
    fn blank_entries_are_skipped_and_failures_leave_rows_untouched() {
        let (_dir, db) = open_db();
        let embedder = FakeEmbedder::new();
        assert_eq!(
            index_entities(
                &db,
                &embedder,
                &[
                    entry(EntityKind::Tag, " ", "x"),
                    entry(EntityKind::Tag, "x", " "),
                    entry(EntityKind::Tag, "有效", "有效"),
                ]
            )
            .expect("index"),
            1
        );
        let failing = FakeEmbedder {
            fail: true,
            ..FakeEmbedder::new()
        };
        assert!(
            index_entities(&db, &failing, &[entry(EntityKind::Tag, "新标签", "新标签")]).is_err()
        );
        assert_eq!(
            entity_count(&db, &embedder, EntityKind::Tag).expect("count"),
            1
        );

        let error =
            search_entities(&db, &embedder, "  ", EntityKind::Tag, 10).expect_err("blank query");
        assert_eq!(error.code(), ErrorCode::InvalidQuery);
        let error =
            search_entities(&db, &embedder, "x", EntityKind::Tag, 0).expect_err("zero limit");
        assert_eq!(error.code(), ErrorCode::ValidationError);
    }

    #[test]
    fn over_long_keys_and_texts_are_rejected() {
        let (_dir, db) = open_db();
        let embedder = FakeEmbedder::new();
        let key = "k".repeat(MAX_ENTITY_KEY_CHARS + 1);
        let error = index_entities(&db, &embedder, &[entry(EntityKind::Tag, &key, "text")])
            .expect_err("long key");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        let text = "t".repeat(MAX_ENTITY_TEXT_CHARS + 1);
        let error = index_entities(&db, &embedder, &[entry(EntityKind::Tag, "k", &text)])
            .expect_err("long text");
        assert_eq!(error.code(), ErrorCode::ValidationError);
    }

    #[test]
    fn live_counts_ignore_labels_no_visible_item_uses() {
        let (_dir, db) = open_db();
        let embedder = FakeEmbedder::new();
        index_entities(
            &db,
            &embedder,
            &[
                entry(EntityKind::Category, "预算管理", "预算管理"),
                entry(EntityKind::Category, "已停用分类", "已停用分类"),
                entry(EntityKind::Tag, "成本控制", "成本控制"),
                entry(EntityKind::Tag, "孤立标签", "孤立标签"),
                entry(
                    EntityKind::Narrative,
                    "33333333-3333-4333-8333-333333333333",
                    "项目预算与成本控制",
                ),
                entry(
                    EntityKind::Narrative,
                    "44444444-4444-4444-8444-444444444444",
                    "已删除叙事",
                ),
            ],
        )
        .expect("index");
        db.write(|transaction| {
            transaction
                .execute_batch(
                    "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                        current_revision, created_at, updated_at, category, tags_json)
                     VALUES ('11111111-1111-4111-8111-111111111111', '预算复盘', 'note', 'normal',
                             'cloud_allowed', 1, 1, 1, '预算管理', '[\"成本控制\"]'),
                            ('22222222-2222-4222-8222-222222222222', '已删除条目', 'note', 'normal',
                             'cloud_allowed', 1, 1, 1, '已停用分类', '[\"孤立标签\"]');
                     UPDATE items SET deleted_at = 1
                      WHERE id = '22222222-2222-4222-8222-222222222222';
                     INSERT INTO narratives (id, title, purpose_key, purpose, summary, status, origin,
                                             algorithm_version, revision, created_at, updated_at)
                     VALUES ('33333333-3333-4333-8333-333333333333', '项目预算', 'project', '复盘',
                             '控制成本', 'active', 'agent', 1, 1, 1, 1);",
                )
                .map_err(|error| IwError::storage(error.to_string()))?;
            Ok(())
        })
        .expect("seed visible rows");

        for kind in EntityKind::ALL {
            assert_eq!(
                entity_count(&db, &embedder, kind).expect("rows"),
                2,
                "{kind}"
            );
            assert_eq!(
                live_entity_count(&db, &embedder, kind).expect("live"),
                1,
                "{kind}"
            );
        }
    }
}
