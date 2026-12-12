//! Hybrid retrieval: FTS5 chunk matches fused with vector neighbours by RRF.
//!
//! The two retrieval channels answer different questions about relevance: FTS5
//! finds literal term matches, while the vector channel finds chunks whose
//! embedding is close to the query embedding. Their raw scores are not
//! comparable, so this module fuses them at the **document** level with
//! reciprocal rank fusion (RRF):
//!
//! ```text
//! score(document) = sum over channels of 1 / (rrf_k + rank)
//! ```
//!
//! Only the best chunk per channel per document contributes, and the fused
//! result keeps exactly one representative chunk per document. This module owns
//! no SQL, performs no network access and never embeds content itself: it
//! composes [`inflow_storage::search::search_chunks`] (chunk generation read from
//! [`inflow_storage::index`]) and [`inflow_storage::vectors::search_text`], both of
//! which already apply the visibility and metadata filters and the current
//! generation. The active chunk generation is read through the storage index
//! API, exactly like the legacy Python `IndexManager.active_generation`; no
//! generation lifecycle is managed here.
//!
//! ## Optional post-fusion rerank
//!
//! `rag_settings` can enable three default-off knobs ([`RerankConfig`]): a
//! vector-similarity floor applied to the vector candidates before fusion, a
//! recency decay and a category/tag boost applied to the fused score. Each
//! value at `0` skips its step entirely, so the default configuration keeps the
//! plain-RRF scores and order bit for bit.
//!
//! ## Degradation is explicit, never silent
//!
//! A missing, disabled, incomplete or failing vector channel must not make the
//! library look empty. Search therefore keeps returning full-text results and
//! reports the degradation through [`HybridSearchResult::degraded`] /
//! [`HybridSearchResult::degraded_reason`] instead of silently pretending that
//! nothing was found. The reasons are the stable machine-readable values from
//! the T0 contract:
//!
//! * [`DEGRADED_MODE_FTS`] — the caller asked for `fts` only;
//! * [`DEGRADED_VECTOR_DISABLED`] — no embedding provider is configured and no
//!   vector generation exists;
//! * [`DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE`] — a provider is configured but
//!   unavailable, or it failed while embedding the query;
//! * [`DEGRADED_VECTOR_INDEX_UNAVAILABLE`] — no usable generation for the
//!   current chunk generation / provider identity;
//! * [`DEGRADED_VECTOR_INDEX_INCOMPLETE`] — the active generation is usable but
//!   at least one current chunk has no vector yet;
//! * [`DEGRADED_VECTOR_SEARCH_ERROR`] — the vector query itself failed (storage
//!   side failure); the full-text channel is still returned.
//!
//! `fts` mode never calls [`Embedder::embed`](inflow_storage::vectors::Embedder):
//! the query is not embedded at all. It still reports the vector-index status
//! so callers can explain *why* they are in full-text-only mode.
//!
//! ## Context budgets
//!
//! [`HybridSearcher::collect_context`] turns ranked hits into numbered
//! citations under a hard character budget. The budget counts titles plus
//! snippets in Unicode scalar values (not bytes), at most
//! `max_chunks_per_item` chunks are kept per item, and the **first** citation is
//! always kept — with its snippet truncated — so a tiny budget can never hide
//! the only source. Citation indexes start at 1 and stay contiguous.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use inflow_domain::ids::{DocumentId, ItemId};
use inflow_domain::retrieval::{ChunkSearchHit, SearchFilters, VectorHit};
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::Db;
use inflow_storage::schema::GenerationStatus;
use inflow_storage::search::{make_snippet, tokenize_search_query, DEFAULT_SNIPPET_CHARS};
use inflow_storage::vectors::{self, EmbeddingIndexStatus};
use inflow_storage::{index, search};
use serde_json::{json, Value};

use crate::contracts::{Citation, EmbeddingProvider, HybridHit, HybridSearchResult, SearchMode};

pub use inflow_domain::limits::{
    DEFAULT_CONTEXT_MAX_CHARS, DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM, DEFAULT_RRF_K,
};

/// Default number of full-text chunk candidates before fusion (Python default).
pub const DEFAULT_FTS_CANDIDATE_LIMIT: u32 = inflow_domain::limits::DEFAULT_CANDIDATE_LIMIT;

/// Default number of vector chunk candidates before fusion (Python default).
pub const DEFAULT_VECTOR_CANDIDATE_LIMIT: u32 = inflow_domain::limits::DEFAULT_CANDIDATE_LIMIT;

/// Explicit degradation: the caller asked for full-text search only.
pub const DEGRADED_MODE_FTS: &str = "mode_fts";

/// Explicit degradation: the vector channel is disabled (no embedder configured).
pub const DEGRADED_VECTOR_DISABLED: &str = "vector_disabled";

/// Explicit degradation: the embedding provider is unavailable or failed.
pub const DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE: &str = "embedding_provider_unavailable";

/// Explicit degradation: no usable vector generation exists for the query.
pub const DEGRADED_VECTOR_INDEX_UNAVAILABLE: &str = "vector_index_unavailable";

/// Explicit degradation: the usable generation is missing some current chunks.
pub const DEGRADED_VECTOR_INDEX_INCOMPLETE: &str = "vector_index_incomplete";

/// Explicit degradation: the vector search failed on the storage side.
pub const DEGRADED_VECTOR_SEARCH_ERROR: &str = "vector_search_error";

/// Status text used by the vector payload when no provider is configured.
const STATUS_DISABLED: &str = "disabled";

/// Status text used when a provider is configured but no generation exists.
const STATUS_EMPTY: &str = "empty";

/// Seconds in one day, for the recency half-life decay.
const SECONDS_PER_DAY: f64 = 86_400.0;

/// Post-fusion rerank knobs. Every value at `0` leaves scores and order untouched.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RerankConfig {
    /// Half-life in days of the recency decay applied after fusion; `0` = off.
    pub recency_half_life_days: f64,
    /// Multiplicative boost for hits whose category or a tag contains a query
    /// token; `0` = off.
    pub label_boost: f64,
    /// Lowest vector similarity kept before fusion; `0` = off.
    pub vector_min_similarity: f64,
}

/// The vector channel state behind one search result.
struct VectorChannel {
    /// JSON-safe status payload (`HybridSearchResult::vector`).
    payload: Value,
    /// Whether the channel may be queried at all.
    usable: bool,
    /// Stable degradation reason implied by the status, if any.
    degraded_reason: Option<&'static str>,
}

/// Fuse the FTS5 and vector channels into ranked document-level hits.
pub struct HybridSearcher {
    db: Arc<Db>,
    embedder: Option<Arc<dyn EmbeddingProvider>>,
    rrf_k: u32,
    fts_candidate_limit: u32,
    vector_candidate_limit: u32,
    rerank: RerankConfig,
}

impl HybridSearcher {
    /// Build a searcher with the Python defaults (`k = 60`, 60 candidates).
    ///
    /// Pass `None` when no embedding provider is configured: the vector channel
    /// then reports [`DEGRADED_VECTOR_DISABLED`] and hybrid search degrades to
    /// full-text results instead of failing.
    #[must_use]
    pub fn new(db: Arc<Db>, embedder: Option<Arc<dyn EmbeddingProvider>>) -> Self {
        Self {
            db,
            embedder,
            rrf_k: DEFAULT_RRF_K,
            fts_candidate_limit: DEFAULT_FTS_CANDIDATE_LIMIT,
            vector_candidate_limit: DEFAULT_VECTOR_CANDIDATE_LIMIT,
            rerank: RerankConfig::default(),
        }
    }

    /// Build a searcher with explicit fusion and candidate settings.
    ///
    /// Settings come from `rag_settings`; every value must be at least 1 (the
    /// Python `HybridSearcher` constructor rejects 0 with a validation error).
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` set to the offending setting.
    pub fn with_config(
        db: Arc<Db>,
        embedder: Option<Arc<dyn EmbeddingProvider>>,
        rrf_k: u32,
        fts_candidate_limit: u32,
        vector_candidate_limit: u32,
    ) -> Result<Self> {
        Self::with_config_and_rerank(
            db,
            embedder,
            rrf_k,
            fts_candidate_limit,
            vector_candidate_limit,
            RerankConfig::default(),
        )
    }

    /// Build a searcher with explicit fusion, candidate and rerank settings.
    ///
    /// The rerank values are taken as given: `rag_settings` already validates
    /// them (finite, in range), and a non-positive value simply disables its
    /// step.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` set to the offending fusion /
    /// candidate setting.
    pub fn with_config_and_rerank(
        db: Arc<Db>,
        embedder: Option<Arc<dyn EmbeddingProvider>>,
        rrf_k: u32,
        fts_candidate_limit: u32,
        vector_candidate_limit: u32,
        rerank: RerankConfig,
    ) -> Result<Self> {
        Ok(Self {
            db,
            embedder,
            rrf_k: positive_u32(rrf_k, "rrf_k")?,
            fts_candidate_limit: positive_u32(fts_candidate_limit, "fts_candidate_limit")?,
            vector_candidate_limit: positive_u32(vector_candidate_limit, "vector_candidate_limit")?,
            rerank,
        })
    }

    /// Run the requested channel(s) and fuse them with RRF.
    ///
    /// `mode` selects `hybrid` (both channels), `fts` (full text only) or
    /// `vector` (vector only). A vector failure never raises: it degrades to the
    /// full-text results and is reported through `degraded_reason`. An empty
    /// query raises `invalid_query`; a zero `limit` or `candidate_limit` raises
    /// `validation_error`.
    ///
    /// # Errors
    ///
    /// `invalid_query` for an empty/abusive query, `validation_error` for a zero
    /// limit/candidate window, and `storage_error` when SQLite fails.
    pub fn search(
        &self,
        query: &str,
        limit: u32,
        mode: SearchMode,
        filters: &SearchFilters,
        candidate_limit: Option<u32>,
    ) -> Result<HybridSearchResult> {
        // Tokenization comes first: an empty query is invalid even in vector
        // mode, exactly like the Python implementation.
        let tokens = tokenize_search_query(query)?;
        let checked_limit = positive_u32(limit, "limit")?;
        let (fts_limit, vector_limit) = match candidate_limit {
            Some(value) => {
                let checked = positive_u32(value, "candidate_limit")?;
                (checked, checked)
            }
            None => (self.fts_candidate_limit, self.vector_candidate_limit),
        };

        let vector = self.vector_channel()?;

        let mut fts_hits: Vec<ChunkSearchHit> = Vec::new();
        if mode != SearchMode::Vector {
            fts_hits = self.fts_channel(query, fts_limit, filters)?;
        }

        let mut vector_hits: Vec<VectorHit> = Vec::new();
        let mut vector_error: Option<&'static str> = None;
        if mode != SearchMode::Fts && vector.usable {
            // `usable` is only true when an embedder produced the identity the
            // active generation was built with, so this branch always has one.
            if let Some(embedder) = self.embedder.as_deref() {
                match vectors::search_text(&self.db, embedder, query, vector_limit, filters) {
                    Ok(hits) => vector_hits = hits,
                    Err(error) => vector_error = Some(vector_failure_reason(&error)),
                }
            }
            vector_hits.truncate(to_usize(vector_limit));
            // The similarity floor drops weak candidates only; the score of a
            // retained hit is never rescaled here.
            if self.rerank.vector_min_similarity > 0.0 {
                let minimum = self.rerank.vector_min_similarity;
                vector_hits.retain(|hit| hit.similarity() >= minimum);
            }
        }

        let degraded_reason: Option<String> = if mode == SearchMode::Fts {
            Some(DEGRADED_MODE_FTS.to_owned())
        } else {
            vector_error.or(vector.degraded_reason).map(str::to_owned)
        };
        let degraded = degraded_reason.is_some();

        // One clock read per search, so the recency decay is consistent across
        // every hit of this result.
        let now = Utc::now();
        let fused = self.fuse(&fts_hits, &vector_hits, &tokens, now);
        let hits = fused.into_iter().take(to_usize(checked_limit)).collect();

        let mut channels: BTreeMap<String, u32> = BTreeMap::new();
        channels.insert("fts".to_owned(), to_u32(fts_hits.len()));
        channels.insert("vector".to_owned(), to_u32(vector_hits.len()));

        Ok(HybridSearchResult {
            query: query.to_owned(),
            mode,
            hits,
            degraded,
            degraded_reason,
            vector: vector.payload,
            channels,
        })
    }

    /// Turn ranked hits into numbered citations under a character budget.
    ///
    /// Hits are visited in order; at most `max_chunks_per_item` chunks per
    /// `item_id` are kept, and the budget counts titles plus snippets. The first
    /// citation is always returned (its snippet is truncated when it cannot fit
    /// alone); iteration stops at the first citation that would exceed
    /// `max_chars`. Citation indexes start at 1 and are contiguous.
    ///
    /// # Errors
    ///
    /// `validation_error` when `max_chars` or `max_chunks_per_item` is 0.
    pub fn collect_context(
        &self,
        hits: &[HybridHit],
        max_chars: usize,
        max_chunks_per_item: usize,
    ) -> Result<Vec<Citation>> {
        let budget = positive_usize(max_chars, "max_chars")?;
        let per_item_limit = positive_usize(max_chunks_per_item, "max_chunks_per_item")?;

        let mut citations: Vec<Citation> = Vec::new();
        let mut per_item: HashMap<ItemId, usize> = HashMap::new();
        let mut used_chars: usize = 0;
        for hit in hits {
            if per_item.get(&hit.item_id).copied().unwrap_or_default() >= per_item_limit {
                continue;
            }

            let title = hit.title.clone();
            let mut snippet = hit.snippet.clone();
            let mut cost = title.chars().count() + snippet.chars().count();
            if !citations.is_empty() {
                if used_chars.saturating_add(cost) > budget {
                    break;
                }
            } else if cost > budget {
                // The very first source is still worth citing: keep the title
                // and truncate the snippet so the budget can never go negative.
                let allowance = budget.saturating_sub(title.chars().count());
                snippet = snippet.chars().take(allowance).collect();
                cost = title.chars().count() + snippet.chars().count();
            }

            let index = to_u32(citations.len().saturating_add(1));
            citations.push(Citation {
                index,
                item_id: hit.item_id,
                document_id: hit.document_id,
                chunk_id: hit.chunk_id,
                title,
                source_locator: hit.source_locator.clone(),
                snippet,
            });
            *per_item.entry(hit.item_id).or_insert(0) += 1;
            used_chars = used_chars.saturating_add(cost);
        }
        Ok(citations)
    }

    /// Query the full-text chunk channel inside the active chunk generation.
    fn fts_channel(
        &self,
        query: &str,
        limit: u32,
        filters: &SearchFilters,
    ) -> Result<Vec<ChunkSearchHit>> {
        let mut hits = self.db.read(|connection| {
            let generation = index::active_generation(connection)?;
            search::search_chunks(connection, query, limit, generation, filters)
        })?;
        // The storage query already limits rows; truncate defensively so the
        // candidate window contract holds even if that ever changes.
        hits.truncate(to_usize(limit));
        Ok(hits)
    }

    /// Read the vector status and decide whether/how the channel can answer.
    fn vector_channel(&self) -> Result<VectorChannel> {
        let status = vectors::status(&self.db)?;
        let chunk_generation = self.db.read(index::active_generation)?;

        let provider_available = self
            .embedder
            .as_deref()
            .is_some_and(|provider| provider.available());
        let identity_matches = self.embedder.as_deref().is_some_and(|provider| {
            status.provider_id == provider.provider_id()
                && status.model == provider.model()
                && status.dimensions == provider.dimensions()
        });
        let status_text = status_text(&status, self.embedder.is_some());
        let bound = status.status == GenerationStatus::Ready
            && status.generation > 0
            && status.index_generation == chunk_generation;
        let usable = bound && identity_matches && provider_available;
        // "Incomplete" means a current-revision chunk has no vector in the
        // active generation. Storage counts the exact coverage without this
        // layer writing SQL or limiting the result to one pending item; a
        // remote embedder scopes the count to cloud_allowed rows.
        let remote = self
            .embedder
            .as_deref()
            .is_some_and(|provider| provider.is_remote());
        let progress = vectors::progress_for(&self.db, remote)?;
        let incomplete = usable && progress.pending_chunks > 0;

        let degraded_reason = if status_text == STATUS_DISABLED {
            Some(DEGRADED_VECTOR_DISABLED)
        } else if usable {
            if incomplete {
                Some(DEGRADED_VECTOR_INDEX_INCOMPLETE)
            } else {
                None
            }
        } else if !provider_available {
            Some(DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE)
        } else {
            Some(DEGRADED_VECTOR_INDEX_UNAVAILABLE)
        };

        // Diagnostics only: generation identity and counters, never content.
        let payload = json!({
            "generation": status.generation,
            "index_generation": status.index_generation,
            "provider_id": status.provider_id,
            "model": status.model,
            "dimensions": status.dimensions,
            "status": status_text,
            "chunk_count": status.chunk_count,
            "expected_chunk_count": progress.expected_chunk_count,
            "pending_chunks": progress.pending_chunks,
            "usable": usable,
            "provider_available": provider_available,
            "last_error": status.last_error,
        });

        Ok(VectorChannel {
            payload,
            usable,
            degraded_reason,
        })
    }

    /// Fuse the per-channel chunk candidates into one hit per document.
    ///
    /// `now` is the single clock read of this search; it only matters when the
    /// recency rerank is enabled.
    fn fuse(
        &self,
        fts_hits: &[ChunkSearchHit],
        vector_hits: &[VectorHit],
        tokens: &[String],
        now: DateTime<Utc>,
    ) -> Vec<HybridHit> {
        let mut best_fts: BTreeMap<DocumentId, (u32, &ChunkSearchHit)> = BTreeMap::new();
        for (offset, hit) in fts_hits.iter().enumerate() {
            best_fts
                .entry(hit.document_id())
                .or_insert((rank_from_offset(offset), hit));
        }
        let mut best_vector: BTreeMap<DocumentId, (u32, &VectorHit)> = BTreeMap::new();
        for (offset, hit) in vector_hits.iter().enumerate() {
            best_vector
                .entry(hit.document_id())
                .or_insert((rank_from_offset(offset), hit));
        }

        // Visit documents in id order so fusion itself is deterministic; the
        // final sort by score/updated_at/chunk_id is what the contract exposes.
        let documents: BTreeSet<DocumentId> =
            best_fts.keys().chain(best_vector.keys()).copied().collect();
        let mut fused: Vec<HybridHit> = Vec::with_capacity(documents.len());
        for document_id in documents {
            let fts_entry = best_fts.get(&document_id);
            let vector_entry = best_vector.get(&document_id);
            let mut score = 0.0_f64;
            if let Some((rank, _)) = fts_entry {
                score += reciprocal_rank(self.rrf_k, *rank);
            }
            if let Some((rank, _)) = vector_entry {
                score += reciprocal_rank(self.rrf_k, *rank);
            }
            if let Some(hit) = fuse_document(fts_entry, vector_entry, score, tokens) {
                fused.push(self.rerank_hit(hit, tokens, now));
            }
        }

        fused.sort_by(|left, right| {
            right
                .score
                .total_cmp(&left.score)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
                .then_with(|| left.chunk_id.cmp(&right.chunk_id))
        });
        fused
    }

    /// Apply the optional post-fusion rerank to one representative hit.
    ///
    /// The label boost is applied first (a flat multiplier on the fused RRF
    /// score), then the recency decay. Both steps are skipped entirely at `0`,
    /// so the default configuration never multiplies, never calls `powf` and
    /// therefore leaves the score bit-for-bit unchanged.
    fn rerank_hit(&self, mut hit: HybridHit, tokens: &[String], now: DateTime<Utc>) -> HybridHit {
        if self.rerank.label_boost > 0.0 && label_matches(&hit, tokens) {
            hit.score *= 1.0 + self.rerank.label_boost;
        }
        if self.rerank.recency_half_life_days > 0.0 {
            let age_seconds = (now - hit.updated_at).num_seconds().max(0);
            let age_days = age_seconds as f64 / SECONDS_PER_DAY;
            hit.score *= 0.5_f64.powf(age_days / self.rerank.recency_half_life_days);
        }
        hit
    }
}

/// Whether a query token labels this hit (category or any tag contains it).
///
/// Tokens shorter than two characters are ignored: a single character matches
/// almost any CJK label and would boost the whole page. Both sides are lowered
/// so `Budget` matches `budget`.
fn label_matches(hit: &HybridHit, tokens: &[String]) -> bool {
    let category = hit.category.as_deref().map(str::to_lowercase);
    let tags: Vec<String> = hit.tags.iter().map(|tag| tag.to_lowercase()).collect();
    tokens.iter().any(|token| {
        let token = token.to_lowercase();
        token.chars().count() >= 2
            && (category
                .as_deref()
                .is_some_and(|value| value.contains(token.as_str()))
                || tags.iter().any(|tag| tag.contains(token.as_str())))
    })
}

/// Pick the representative chunk of one fused document.
///
/// The candidate that contributes most wins; on a rank tie the full-text
/// candidate is preferred, then the vector candidate — exactly the Python
/// `_fuse` decision. A vector-only representative gets its snippet from
/// [`make_snippet`] over the full chunk text; the snippet is never copied from
/// an unrelated document.
fn fuse_document(
    fts: Option<&(u32, &ChunkSearchHit)>,
    vector: Option<&(u32, &VectorHit)>,
    score: f64,
    tokens: &[String],
) -> Option<HybridHit> {
    let fts_rank = fts.map(|(rank, _)| *rank);
    let vector_rank = vector.map(|(rank, _)| *rank);
    let use_fts = fts_rank.is_some() && (vector_rank.is_none() || fts_rank <= vector_rank);

    if use_fts {
        let (_, hit) = fts?;
        return Some(HybridHit {
            item_id: hit.item_id(),
            document_id: hit.document_id(),
            chunk_id: hit.chunk_id(),
            title: hit.title().to_owned(),
            primary_type: hit.primary_type(),
            category: hit.category().map(str::to_owned),
            tags: hit.tags().to_vec(),
            snippet: hit.snippet().to_owned(),
            content: hit.content().to_owned(),
            score,
            updated_at: hit.updated_at(),
            source_locator: hit.source_locator().map(str::to_owned),
            cloud_policy: hit.cloud_policy(),
            security_level: hit.security_level(),
            fts_rank,
            vector_rank,
            vector_similarity: vector.map(|(_, entry)| entry.similarity()),
        });
    }

    let (_, hit) = vector?;
    Some(HybridHit {
        item_id: hit.item_id(),
        document_id: hit.document_id(),
        chunk_id: hit.chunk_id(),
        title: hit.title().to_owned(),
        primary_type: hit.primary_type(),
        category: hit.category().map(str::to_owned),
        tags: hit.tags().to_vec(),
        snippet: make_snippet(hit.content(), tokens, DEFAULT_SNIPPET_CHARS),
        content: hit.content().to_owned(),
        score,
        updated_at: hit.updated_at(),
        source_locator: hit.source_locator().map(str::to_owned),
        cloud_policy: hit.cloud_policy(),
        security_level: hit.security_level(),
        fts_rank,
        vector_rank,
        vector_similarity: Some(hit.similarity()),
    })
}

/// The status text reported in the vector payload.
///
/// [`GenerationStatus`] has no "absent" variant, so a missing generation is
/// reported as `disabled` when no provider is configured and `empty` when one
/// is; a present generation always reports its own lifecycle status.
fn status_text(status: &EmbeddingIndexStatus, configured: bool) -> &'static str {
    if status.generation <= 0 {
        if configured {
            STATUS_EMPTY
        } else {
            STATUS_DISABLED
        }
    } else {
        status.status.as_str()
    }
}

/// Map a vector-channel failure onto the stable degradation reasons.
///
/// Storage-side failures mean the vector query broke; every other provider-side
/// error (embedding/model/network/dimension) means the embedding provider is
/// unavailable at query time, mirroring the Python `EmbeddingError` branch.
fn vector_failure_reason(error: &IwError) -> &'static str {
    match error.code() {
        ErrorCode::StorageError
        | ErrorCode::DatabaseClosed
        | ErrorCode::SchemaError
        | ErrorCode::InternalError => DEGRADED_VECTOR_SEARCH_ERROR,
        _ => DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE,
    }
}

/// `1 / (rrf_k + rank)` for one channel contribution.
fn reciprocal_rank(rrf_k: u32, rank: u32) -> f64 {
    1.0 / (f64::from(rrf_k) + f64::from(rank))
}

/// 1-based rank for a zero-based candidate position.
fn rank_from_offset(offset: usize) -> u32 {
    to_u32(offset.saturating_add(1))
}

fn positive_u32(value: u32, field: &str) -> Result<u32> {
    if value == 0 {
        return Err(IwError::validation(
            field,
            format!("{field} must be at least 1"),
        ));
    }
    Ok(value)
}

fn positive_usize(value: usize, field: &str) -> Result<usize> {
    if value == 0 {
        return Err(IwError::validation(
            field,
            format!("{field} must be at least 1"),
        ));
    }
    Ok(value)
}

fn to_usize(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}
