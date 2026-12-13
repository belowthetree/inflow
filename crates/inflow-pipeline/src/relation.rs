//! Dynamic category/tag relation stage (T2).
//!
//! `relation_build` rebuilds exactly the pipeline relations that touch the
//! current item. One short `Db::write` transaction:
//!
//! 1. re-checks that the job is still `running` with the attempt number in
//!    [`StageContext::job`] and that the item still has
//!    `current_revision == context.input_revision`; a moved revision is a safe
//!    `Stop(superseded)` (the newer revision's job rebuilds), a lost attempt is
//!    a fatal `job_state_error` with nothing written;
//! 2. reads the old adjacency;
//! 3. deletes every `origin = 'pipeline'` edge that has the current item on
//!    either end;
//! 4. selects label candidates with one parameterised `WHERE category = ? OR
//!    EXISTS (json_each(tags_json) ...)` query — never a full-table scan — from
//!    non-deleted, non-secret items other than the current one;
//! 5. scores them `min(1, same_category*0.4 + shared_tag_count*0.3)`, drops
//!    scores below `min_score`, orders `score DESC, item id ASC`, truncates to
//!    `max_candidates` and inserts the surviving edges.
//!
//! ## Semantic channel (T4.2)
//!
//! `semantic_weight` (default `0`, which keeps the channel off) blends already
//! stored item-level vectors (`inflow_storage::item_vectors`) into the same
//! ranking. The vector and nearest-neighbour reads happen *inside* the same
//! `Db::write` transaction and verify `source_revision == input_revision` as
//! well as `text_hash` freshness against active chunks: this stage never calls a
//! model. When the channel is enabled the stage reads the current item's vector
//! under the active embedder identity (provider id, model, width), takes its
//! `semantic_candidates` nearest items at or above `semantic_min_similarity`
//! and scores
//!
//! ```text
//! label    = min(1, same_category*0.4 + shared_tag_count*0.3)
//! semantic = semantic_weight * similarity
//! score    = min(1, label + (1 - label) * semantic)
//! ```
//!
//! so a label score is only ever raised and a pure semantic edge starts from a
//! zero label. Every reason the channel cannot run — no embedder, no stored
//! vector, a different embedding identity or a storage error — degrades to
//! "not enabled" with that reason in the stage result; it never fails the
//! stage. With the default weight the candidates, the scores and the evidence
//! are exactly the label-only ones.
//!
//! Edges are stored normalised: the endpoint strings are ordered, so
//! `from_item_id < to_item_id`, there is no self loop and `(A,B)`/`(B,A)` cannot
//! both exist. Each edge carries `shared_category`, `shared_tags` and
//! `score_parts` as JSON evidence. `source_revision` is the input revision, and
//! timestamps are UTC microseconds.
//!
//! The stage result always contains `affected_item_ids` (old neighbours ∪ new
//! neighbours ∪ the current item, sorted), `relation_count`, `removed_count` and
//! `relations` (`relation_id`, `other_item_id`, `score`, `evidence`). That is
//! the range `narrative_update` (T2c) consumes through
//! [`crate::store::find_stage_run`], so a removed old neighbour is still in
//! scope when the new component is reconciled.
//!
//! A missing/soft-deleted/secret subject item and a non-`process_pipeline` job
//! are fatal. Options are expected to have been validated already; a wrong type
//! or an out-of-range `min_score`/`max_candidates` fails closed instead of
//! silently widening the rebuild.
//!
//! Case-insensitive tag comparison follows the domain normalisation: the SQL
//! pre-filter uses SQLite `lower()` (ASCII) and the shared-tag evidence is
//! recomputed in Rust with Unicode `to_lowercase`, so the stored evidence only
//! lists tags the item really shares.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::types::Value as SqlValue;
use rusqlite::{params_from_iter, Connection};
use serde_json::Value;
use uuid::Uuid;

use inflow_domain::enums::{JobStatus, JobType, SecurityLevel};
use inflow_domain::ids::ItemId;
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::validate::utc_now;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::models::Job;
use inflow_jobs::repository as jobs_repository;
use inflow_storage::item_vectors::{self, ItemNeighbor, ItemVectorQuery};
use inflow_storage::repositories;

use crate::contracts::{
    ItemRelation, PipelineSettingValue, PipelineStage, StageContext, StageDefinition, StageFailure,
    StageOutcome,
};
use crate::registry::relation_build_definition;
use crate::store;

/// `min_score` default, matching the declared option default.
const DEFAULT_MIN_SCORE: f64 = 0.4;
/// `max_candidates` default, matching the declared option default.
const DEFAULT_MAX_CANDIDATES: usize = 50;
/// Declared upper bound of `max_candidates`.
const MAX_CANDIDATES_OPTION: f64 = 200.0;

/// `semantic_candidates` default, matching the declared option default.
const DEFAULT_SEMANTIC_CANDIDATES: usize = 20;
/// Declared upper bound of `semantic_candidates` (also the storage page cap).
const MAX_SEMANTIC_CANDIDATES_OPTION: f64 = 100.0;
/// `semantic_min_similarity` default, matching the declared option default.
const DEFAULT_SEMANTIC_MIN_SIMILARITY: f64 = 0.7;
/// `semantic_weight` default: zero keeps the semantic channel off.
const DEFAULT_SEMANTIC_WEIGHT: f64 = 0.0;

/// Score contribution of one shared category.
const CATEGORY_SCORE: f64 = 0.4;
/// Score contribution of one shared tag.
const TAG_SCORE: f64 = 0.3;

const KIND_RELATED_TO: &str = "related_to";
const ORIGIN_PIPELINE: &str = "pipeline";

/// Semantic reason: the option pair switched the channel off.
const SEMANTIC_REASON_DISABLED: &str = "disabled";
/// Semantic reason: no embedding provider, or it is not available.
const SEMANTIC_REASON_EMBEDDING_UNAVAILABLE: &str = "embedding_unavailable";
/// Semantic reason: no stored item vector under the current identity.
const SEMANTIC_REASON_ITEM_VECTOR_UNAVAILABLE: &str = "item_vector_unavailable";
/// Semantic reason: the stored item vector belongs to a stale revision or text hash.
const SEMANTIC_REASON_STALE_ITEM_VECTOR: &str = "stale_item_vector";
/// Semantic reason: reading the vector or its neighbours failed.
const SEMANTIC_REASON_STORAGE_ERROR: &str = "storage_error";

/// Stop reason: a newer item revision took the item over.
const REASON_SUPERSEDED: &str = "superseded";
/// Result outcome for a successful rebuild.
const OUTCOME_REBUILT: &str = "rebuilt";
/// Result outcome for a stage stopped by a newer revision.
const OUTCOME_SUPERSEDED: &str = "superseded";

/// `relation_build` pipeline stage implementation.
pub struct RelationBuildStage {
    definition: StageDefinition,
}

impl RelationBuildStage {
    /// Build the stage with the frozen `relation_build` definition.
    #[must_use]
    pub fn new() -> Self {
        Self {
            definition: relation_build_definition(),
        }
    }
}

impl Default for RelationBuildStage {
    fn default() -> Self {
        Self::new()
    }
}

impl PipelineStage for RelationBuildStage {
    fn definition(&self) -> &StageDefinition {
        &self.definition
    }

    fn upstream_checkpoint_output(&self, result: &JsonMap) -> Value {
        let mut projected = JsonMap::new();
        for key in [
            "outcome",
            "input_revision",
            "actual_revision",
            "reason",
            "affected_item_ids",
            "relation_count",
            "semantic",
        ] {
            if let Some(value) = result.get(key) {
                projected.insert(key.to_owned(), value.clone());
            }
        }
        if let Some(Value::Array(relations)) = result.get("relations") {
            let mut stable_relations: Vec<JsonMap> = relations
                .iter()
                .filter_map(Value::as_object)
                .map(|entry| {
                    let mut rel = JsonMap::new();
                    if let Some(other) = entry.get("other_item_id") {
                        rel.insert("other_item_id".to_owned(), other.clone());
                    }
                    rel.insert(
                        "kind".to_owned(),
                        entry
                            .get("kind")
                            .cloned()
                            .unwrap_or_else(|| Value::String(KIND_RELATED_TO.to_owned())),
                    );
                    if let Some(score) = entry.get("score") {
                        let normalized = score.as_f64().map_or_else(
                            || score.clone(),
                            |value| Value::from(if value == 0.0 { 0.0 } else { value }),
                        );
                        rel.insert("score".to_owned(), normalized);
                    }
                    if let Some(evidence) = entry.get("evidence") {
                        rel.insert("evidence".to_owned(), evidence.clone());
                    }
                    rel
                })
                .collect();
            stable_relations.sort_by(|left, right| {
                let left_other = left
                    .get("other_item_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let right_other = right
                    .get("other_item_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let left_kind = left.get("kind").and_then(Value::as_str).unwrap_or("");
                let right_kind = right.get("kind").and_then(Value::as_str).unwrap_or("");
                let left_score = left.get("score").and_then(Value::as_f64).unwrap_or(0.0);
                let right_score = right.get("score").and_then(Value::as_f64).unwrap_or(0.0);
                left_other
                    .cmp(right_other)
                    .then_with(|| left_kind.cmp(right_kind))
                    .then_with(|| left_score.total_cmp(&right_score))
            });
            projected.insert(
                "relations".to_owned(),
                Value::Array(stable_relations.into_iter().map(Value::Object).collect()),
            );
        }
        Value::Object(projected)
    }

    fn execute(
        &self,
        context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure> {
        let job = context.job;
        if job.job_type() != JobType::ProcessPipeline {
            return Err(StageFailure::fatal(
                IwError::unsupported_operation(
                    "relation build only executes process_pipeline jobs",
                )
                .with_detail("job_type", job.job_type().as_str())
                .with_detail("stage_id", self.definition.id.clone()),
            ));
        }
        let Some(item_id) = job.item_id() else {
            return Err(StageFailure::fatal(
                IwError::validation("item_id", "process_pipeline jobs require an item")
                    .with_detail("stage_id", self.definition.id.clone()),
            ));
        };
        let input_revision = context.input_revision;
        let min_score = min_score(context.settings).map_err(StageFailure::fatal)?;
        let max_candidates = max_candidates(context.settings).map_err(StageFailure::fatal)?;
        let semantic_candidates =
            semantic_candidates_option(context.settings).map_err(StageFailure::fatal)?;
        let semantic_min_similarity =
            semantic_min_similarity_option(context.settings).map_err(StageFailure::fatal)?;
        let semantic_weight =
            semantic_weight_option(context.settings).map_err(StageFailure::fatal)?;
        let semantic_requested = semantic_weight > 0.0 && semantic_candidates > 0;
        let db = context.db;

        // Early, non-transactional check so a missing/secret/deleted item or a
        // stale revision fails before any write attempt. The transaction below
        // repeats the revision check authoritatively.
        let item = db
            .read(|connection| repositories::get_item(connection, item_id, true))
            .map_err(StageFailure::retryable)?;
        let Some(item) = item else {
            return Err(StageFailure::fatal(
                IwError::item_not_found(item_id)
                    .with_detail("stage_id", self.definition.id.clone()),
            ));
        };
        if item.deleted_at().is_some() {
            return Err(StageFailure::fatal(
                IwError::item_not_found(item_id)
                    .with_detail("deleted", true)
                    .with_detail("stage_id", self.definition.id.clone()),
            ));
        }
        if item.security_level() == SecurityLevel::Secret {
            return Err(StageFailure::fatal(
                IwError::secret_not_supported("relation build never links secret items")
                    .with_detail("stage_id", self.definition.id.clone()),
            ));
        }
        let item_revision = item.current_revision();
        if item_revision != input_revision {
            context.log(
                "info",
                "relation_build_superseded",
                "relation build stopped because the item revision is no longer current",
                superseded_log_data(input_revision, item_revision),
            );
            return Ok(StageOutcome::stop(
                REASON_SUPERSEDED,
                superseded_result(input_revision, item_revision),
            ));
        }

        let semantic_request = resolve_semantic_request(
            context,
            semantic_weight,
            semantic_candidates,
            semantic_min_similarity,
        );

        // One short transaction: delete + insert + the affected range are one
        // unit, and the job attempt/revision + vector freshness are re-checked inside it.
        let decision = db
            .write(|transaction| -> Result<RebuildDecision> {
                verify_current_attempt(transaction, job)?;
                let Some(current) = repositories::get_item(transaction, item_id, true)? else {
                    return Err(
                        IwError::item_not_found(item_id).with_detail("stage_id", "relation_build")
                    );
                };
                if current.deleted_at().is_some() {
                    return Err(IwError::item_not_found(item_id)
                        .with_detail("deleted", true)
                        .with_detail("stage_id", "relation_build"));
                }
                if current.security_level() == SecurityLevel::Secret {
                    return Err(IwError::secret_not_supported(
                        "relation build never links secret items",
                    )
                    .with_detail("stage_id", "relation_build"));
                }
                if current.current_revision() != input_revision {
                    return Ok(RebuildDecision::Superseded {
                        actual_revision: current.current_revision(),
                    });
                }

                let semantic = read_semantic_channel_in(
                    transaction,
                    item_id,
                    input_revision,
                    semantic_request.as_ref(),
                );

                let old_edges = store::relations_for_item(transaction, item_id)?;
                let old_neighbours: BTreeSet<String> = old_edges
                    .iter()
                    .map(|relation| other_end(relation, item_id))
                    .collect();
                let removed = store::delete_pipeline_relations_for_item(transaction, item_id)?;

                let candidates = candidates_in(
                    transaction,
                    item_id,
                    current.category(),
                    current.tags(),
                    min_score,
                    max_candidates,
                    &semantic,
                )?;
                let now = utc_now();
                let mut summaries = Vec::with_capacity(candidates.len());
                let mut new_neighbours = BTreeSet::new();
                let mut semantic_edges = 0usize;
                for candidate in &candidates {
                    let current_id = item_id.to_string();
                    let (from, to) = if current_id < candidate.item_id {
                        (current_id, candidate.item_id.clone())
                    } else {
                        (candidate.item_id.clone(), current_id)
                    };
                    let evidence = evidence_map(candidate, &semantic);
                    let relation = ItemRelation {
                        id: Uuid::now_v7().to_string(),
                        from_item_id: from,
                        to_item_id: to,
                        kind: KIND_RELATED_TO.to_owned(),
                        origin: ORIGIN_PIPELINE.to_owned(),
                        score: candidate.score,
                        evidence,
                        source_revision: input_revision,
                        created_at: now,
                        updated_at: now,
                    };
                    store::insert_relation(transaction, &relation)?;
                    if candidate.semantic_similarity > 0.0 {
                        semantic_edges += 1;
                    }
                    new_neighbours.insert(candidate.item_id.clone());
                    summaries.push(relation_summary(&relation, item_id));
                }

                let mut affected = old_neighbours;
                affected.extend(new_neighbours);
                affected.insert(item_id.to_string());
                Ok(RebuildDecision::Applied(RelationRebuild {
                    affected_item_ids: affected.into_iter().collect(),
                    relation_count: summaries.len(),
                    removed_count: removed,
                    relations: summaries,
                    semantic_active: semantic.active,
                    semantic_reason: semantic.reason,
                    semantic_candidate_count: semantic.neighbour_count(),
                    semantic_edge_count: semantic_edges,
                }))
            })
            .map_err(failure)?;

        match decision {
            RebuildDecision::Applied(report) => {
                if semantic_requested && !report.semantic_active {
                    context.log(
                        "warning",
                        "relation_build_semantic_skipped",
                        "relation build ran without the requested semantic channel",
                        semantic_skipped_log_data(
                            report.semantic_reason,
                            semantic_weight,
                            semantic_candidates,
                        ),
                    );
                }
                let result = applied_result(&report, input_revision);
                context.log(
                    "info",
                    "relation_build_completed",
                    "relation build rebuilt the item's dynamic relations",
                    rebuild_log_data(&report, input_revision, min_score, max_candidates),
                );
                Ok(StageOutcome::completed(result))
            }
            RebuildDecision::Superseded { actual_revision } => {
                context.log(
                    "info",
                    "relation_build_superseded",
                    "relation build stopped because the item changed before the rebuild committed",
                    superseded_log_data(input_revision, actual_revision),
                );
                Ok(StageOutcome::stop(
                    REASON_SUPERSEDED,
                    superseded_result(input_revision, actual_revision),
                ))
            }
        }
    }
}

/// Outcome of the guarded rebuild transaction.
enum RebuildDecision {
    /// The rebuild happened; carries the safe summary.
    Applied(RelationRebuild),
    /// The item moved on; no write was attempted.
    Superseded { actual_revision: u32 },
}

/// Safe summary of one completed rebuild.
struct RelationRebuild {
    affected_item_ids: Vec<String>,
    relation_count: usize,
    removed_count: usize,
    relations: Vec<JsonMap>,
    /// Whether the semantic channel contributed to this rebuild.
    semantic_active: bool,
    /// Why the channel did not run; `None` when it did.
    semantic_reason: Option<&'static str>,
    /// Semantic neighbours that were read (`0` when the channel was off).
    semantic_candidate_count: usize,
    /// Kept edges that carry a semantic component.
    semantic_edge_count: usize,
}

/// The semantic channel of one rebuild.
///
/// `active` is the only flag the scorer branches on: when it is false the
/// similarity map is empty and the weight is zero, so the label-only scoring,
/// evidence and stage result are reproduced exactly.
struct SemanticChannel {
    active: bool,
    reason: Option<&'static str>,
    weight: f64,
    /// Similarity of each neighbour keyed by item id (`BTreeMap` keeps the
    /// merged candidate order deterministic).
    similarities: BTreeMap<String, f64>,
}

impl SemanticChannel {
    /// A channel that did not run, with the reason recorded for the result.
    fn inactive(reason: &'static str) -> Self {
        Self {
            active: false,
            reason: Some(reason),
            weight: 0.0,
            similarities: BTreeMap::new(),
        }
    }

    /// Stored similarity of one label candidate; zero when it is not a
    /// neighbour.
    fn similarity(&self, item_id: &str) -> f64 {
        if !self.active {
            return 0.0;
        }
        self.similarities.get(item_id).copied().unwrap_or(0.0)
    }

    /// The semantic component the score formula uses:
    /// `semantic_weight * similarity`.
    fn weighted(&self, similarity: f64) -> f64 {
        if !self.active {
            return 0.0;
        }
        self.weight * similarity
    }

    /// `min(1, label + (1 - label) * weighted)`: additive, so the label part is
    /// never reduced.
    fn score(&self, label: f64, similarity: f64) -> f64 {
        (label + (1.0 - label) * self.weighted(similarity)).min(1.0)
    }

    /// Number of neighbours the channel read.
    fn neighbour_count(&self) -> usize {
        self.similarities.len()
    }
}

/// One scored candidate edge.
struct Candidate {
    item_id: String,
    score: f64,
    shared_category: Option<String>,
    shared_tags: Vec<String>,
    category_part: f64,
    tag_part: f64,
    /// Stored cosine similarity to the current item; `0.0` when the candidate
    /// is not a semantic neighbour or the channel is off.
    semantic_similarity: f64,
}

/// A candidate row as read from `items`; tags are still JSON text.
struct CandidateRow {
    item_id: String,
    category: Option<String>,
    tags: Vec<String>,
}

// ---------------------------------------------------------------------------
// candidate selection and scoring
// ---------------------------------------------------------------------------

/// Select, score and bound the candidates that share a category or a tag with
/// the current item, merging the semantic neighbours when that channel ran.
fn candidates_in(
    connection: &Connection,
    item_id: ItemId,
    category: Option<&str>,
    tags: &[String],
    min_score: f64,
    max_candidates: usize,
    semantic: &SemanticChannel,
) -> Result<Vec<Candidate>> {
    let current_lowered: Vec<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
    let rows = candidate_rows(connection, item_id, category, tags)?;
    let mut candidates = Vec::new();
    // Label candidates, whether or not they survive `min_score`: a neighbour
    // that shares a label must not be added a second time as a pure semantic
    // candidate with a zero label.
    let mut labelled: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        let shared_category = match (category, row.category.as_deref()) {
            (Some(current), Some(candidate)) if current == candidate => Some(current.to_owned()),
            _ => None,
        };
        let candidate_lowered: Vec<String> =
            row.tags.iter().map(|tag| tag.to_lowercase()).collect();
        let mut shared_tags = Vec::new();
        for (index, tag) in tags.iter().enumerate() {
            if candidate_lowered
                .iter()
                .any(|candidate| candidate == &current_lowered[index])
            {
                shared_tags.push(tag.clone());
            }
        }
        if shared_category.is_none() && shared_tags.is_empty() {
            continue;
        }
        labelled.insert(row.item_id.clone());
        let category_part = if shared_category.is_some() {
            CATEGORY_SCORE
        } else {
            0.0
        };
        let tag_part = TAG_SCORE * shared_tags.len() as f64;
        let label = label_score(category_part, tag_part);
        let semantic_similarity = semantic.similarity(&row.item_id);
        let score = semantic.score(label, semantic_similarity);
        if score < min_score {
            continue;
        }
        candidates.push(Candidate {
            item_id: row.item_id,
            score,
            shared_category,
            shared_tags,
            category_part,
            tag_part,
            semantic_similarity,
        });
    }

    // A neighbour that shares no category or tag is still a candidate when the
    // semantic channel ran: its label part is zero and its whole score comes
    // from the similarity. With the channel off the map is empty, so no pure
    // semantic candidate can appear.
    if semantic.active {
        for (item_id, similarity) in &semantic.similarities {
            if labelled.contains(item_id) {
                continue;
            }
            let score = semantic.score(0.0, *similarity);
            if score < min_score {
                continue;
            }
            candidates.push(Candidate {
                item_id: item_id.clone(),
                score,
                shared_category: None,
                shared_tags: Vec::new(),
                category_part: 0.0,
                tag_part: 0.0,
                semantic_similarity: *similarity,
            });
        }
    }

    candidates.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.item_id.cmp(&right.item_id))
    });
    candidates.truncate(max_candidates);
    Ok(candidates)
}

/// The label part of the score: `min(1, category + tags)`.
fn label_score(category_part: f64, tag_part: f64) -> f64 {
    (category_part + tag_part).min(1.0)
}

/// Read the bounded candidate rows with one parameterised query.
///
/// Only rows that share the current category or at least one lower-cased tag
/// are returned, so the work is bounded by the matching set rather than by the
/// whole `items` table. The tag placeholder count is bounded by the domain tag
/// limit; every value stays a bound parameter.
fn candidate_rows(
    connection: &Connection,
    item_id: ItemId,
    category: Option<&str>,
    tags: &[String],
) -> Result<Vec<CandidateRow>> {
    if category.is_none() && tags.is_empty() {
        return Ok(Vec::new());
    }

    let mut values: Vec<SqlValue> = Vec::with_capacity(tags.len() + 2);
    values.push(SqlValue::Text(item_id.to_string()));
    let mut matches: Vec<String> = Vec::with_capacity(2);
    if let Some(category) = category {
        matches.push("category = ?".to_owned());
        values.push(SqlValue::Text(category.to_owned()));
    }
    let lowered_tags: Vec<String> = tags
        .iter()
        .take(limits::MAX_TAGS)
        .map(|tag| tag.to_lowercase())
        .collect();
    if !lowered_tags.is_empty() {
        let placeholders = vec!["?"; lowered_tags.len()].join(",");
        matches.push(format!(
            "EXISTS (SELECT 1 FROM json_each(items.tags_json) AS tag \
             WHERE lower(tag.value) IN ({placeholders}))"
        ));
        values.extend(lowered_tags.into_iter().map(SqlValue::Text));
    }

    let sql = format!(
        "SELECT id, category, tags_json FROM items
         WHERE id <> ? AND deleted_at IS NULL AND security_level <> 'secret'
           AND ({}) ORDER BY id ASC",
        matches.join(" OR ")
    );
    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| storage("failed to prepare the relation candidate query", error))?;
    let mut rows = statement
        .query(params_from_iter(values))
        .map_err(|error| storage("failed to run the relation candidate query", error))?;
    let mut candidates = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage("failed to read a relation candidate row", error))?
    {
        let item_id: String = row
            .get(0)
            .map_err(|error| storage("failed to read a relation candidate row", error))?;
        let category: Option<String> = row
            .get(1)
            .map_err(|error| storage("failed to read a relation candidate row", error))?;
        let raw_tags: String = row
            .get(2)
            .map_err(|error| storage("failed to read a relation candidate row", error))?;
        let tags: Vec<String> = serde_json::from_str(&raw_tags).map_err(|_| {
            IwError::storage("stored items.tags_json is not a JSON array of strings")
        })?;
        candidates.push(CandidateRow {
            item_id,
            category,
            tags,
        });
    }
    Ok(candidates)
}

// ---------------------------------------------------------------------------
// result and evidence
// ---------------------------------------------------------------------------

fn evidence_map(candidate: &Candidate, semantic: &SemanticChannel) -> JsonMap {
    let mut evidence = JsonMap::new();
    evidence.insert(
        "shared_category".to_owned(),
        candidate
            .shared_category
            .as_ref()
            .map_or(Value::Null, |category| Value::String(category.clone())),
    );
    evidence.insert(
        "shared_tags".to_owned(),
        Value::Array(
            candidate
                .shared_tags
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    let mut parts = JsonMap::new();
    parts.insert("category".to_owned(), Value::from(candidate.category_part));
    parts.insert("tags".to_owned(), Value::from(candidate.tag_part));
    // The semantic keys only exist when the channel ran, so a default rebuild
    // keeps its historical evidence shape byte for byte.
    if semantic.active {
        parts.insert(
            "label".to_owned(),
            Value::from(label_score(candidate.category_part, candidate.tag_part)),
        );
        parts.insert(
            "semantic".to_owned(),
            Value::from(semantic.weighted(candidate.semantic_similarity)),
        );
        evidence.insert(
            "semantic_similarity".to_owned(),
            Value::from(candidate.semantic_similarity),
        );
    }
    evidence.insert("score_parts".to_owned(), Value::Object(parts));
    evidence
}

fn relation_summary(relation: &ItemRelation, item_id: ItemId) -> JsonMap {
    let mut summary = JsonMap::new();
    summary.insert("relation_id".to_owned(), Value::String(relation.id.clone()));
    summary.insert(
        "other_item_id".to_owned(),
        Value::String(other_end(relation, item_id)),
    );
    summary.insert("score".to_owned(), Value::from(relation.score));
    summary.insert(
        "evidence".to_owned(),
        Value::Object(relation.evidence.clone()),
    );
    summary
}

fn other_end(relation: &ItemRelation, item_id: ItemId) -> String {
    if relation.from_item_id == item_id.to_string() {
        relation.to_item_id.clone()
    } else {
        relation.from_item_id.clone()
    }
}

fn applied_result(report: &RelationRebuild, input_revision: u32) -> JsonMap {
    let mut result = JsonMap::new();
    result.insert(
        "outcome".to_owned(),
        Value::String(OUTCOME_REBUILT.to_owned()),
    );
    result.insert("input_revision".to_owned(), Value::from(input_revision));
    result.insert(
        "affected_item_ids".to_owned(),
        Value::Array(
            report
                .affected_item_ids
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    result.insert(
        "relation_count".to_owned(),
        Value::from(report.relation_count),
    );
    result.insert(
        "removed_count".to_owned(),
        Value::from(report.removed_count),
    );
    result.insert(
        "relations".to_owned(),
        Value::Array(
            report
                .relations
                .iter()
                .cloned()
                .map(Value::Object)
                .collect(),
        ),
    );
    result.insert(
        "semantic".to_owned(),
        semantic_result(
            report.semantic_active,
            report.semantic_reason,
            report.semantic_candidate_count,
            report.semantic_edge_count,
        ),
    );
    result
}

/// The `semantic` block of a stage result.
fn semantic_result(
    active: bool,
    reason: Option<&'static str>,
    candidates: usize,
    edges: usize,
) -> Value {
    let mut semantic = JsonMap::new();
    semantic.insert("active".to_owned(), Value::Bool(active));
    semantic.insert(
        "reason".to_owned(),
        reason.map_or(Value::Null, |reason| Value::String(reason.to_owned())),
    );
    semantic.insert("candidates".to_owned(), Value::from(candidates));
    semantic.insert("edges".to_owned(), Value::from(edges));
    Value::Object(semantic)
}

fn superseded_result(input_revision: u32, actual_revision: u32) -> JsonMap {
    let mut result = JsonMap::new();
    result.insert(
        "outcome".to_owned(),
        Value::String(OUTCOME_SUPERSEDED.to_owned()),
    );
    result.insert("input_revision".to_owned(), Value::from(input_revision));
    result.insert("actual_revision".to_owned(), Value::from(actual_revision));
    result.insert("affected_item_ids".to_owned(), Value::Array(Vec::new()));
    result.insert("relation_count".to_owned(), Value::from(0_u32));
    result.insert("removed_count".to_owned(), Value::from(0_u32));
    result.insert("relations".to_owned(), Value::Array(Vec::new()));
    result.insert("semantic".to_owned(), semantic_result(false, None, 0, 0));
    result
}

fn rebuild_log_data(
    report: &RelationRebuild,
    input_revision: u32,
    min_score: f64,
    max_candidates: usize,
) -> JsonMap {
    let mut data = JsonMap::new();
    data.insert("input_revision".to_owned(), Value::from(input_revision));
    data.insert(
        "relation_count".to_owned(),
        Value::from(report.relation_count),
    );
    data.insert(
        "removed_count".to_owned(),
        Value::from(report.removed_count),
    );
    data.insert(
        "affected_item_count".to_owned(),
        Value::from(report.affected_item_ids.len()),
    );
    data.insert(
        "affected_item_ids".to_owned(),
        Value::Array(
            report
                .affected_item_ids
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    data.insert("min_score".to_owned(), Value::from(min_score));
    data.insert("max_candidates".to_owned(), Value::from(max_candidates));
    if report.semantic_active {
        data.insert(
            "semantic_candidates".to_owned(),
            Value::from(report.semantic_candidate_count),
        );
        data.insert(
            "semantic_edges".to_owned(),
            Value::from(report.semantic_edge_count),
        );
    }
    data
}

/// Log data for a requested-but-unavailable semantic channel.
///
/// Only the enumerated reason and the requested bounds are recorded; the
/// underlying storage/provider error is never echoed.
fn semantic_skipped_log_data(
    reason: Option<&'static str>,
    weight: f64,
    candidates: usize,
) -> JsonMap {
    let mut data = JsonMap::new();
    data.insert(
        "reason".to_owned(),
        Value::String(reason.unwrap_or(SEMANTIC_REASON_DISABLED).to_owned()),
    );
    data.insert("semantic_weight".to_owned(), Value::from(weight));
    data.insert("semantic_candidates".to_owned(), Value::from(candidates));
    data
}

fn superseded_log_data(input_revision: u32, actual_revision: u32) -> JsonMap {
    let mut data = JsonMap::new();
    data.insert(
        "reason".to_owned(),
        Value::String(REASON_SUPERSEDED.to_owned()),
    );
    data.insert("input_revision".to_owned(), Value::from(input_revision));
    data.insert("actual_revision".to_owned(), Value::from(actual_revision));
    data
}

// ---------------------------------------------------------------------------
// settings
// ---------------------------------------------------------------------------

/// Read and bound the declared `min_score` option.
///
/// An absent option uses the declared default. Settings are validated before a
/// runner is built, so a wrong type or an out-of-range value fails closed
/// instead of silently widening the rebuild.
fn min_score(settings: &crate::contracts::PipelineStageSetting) -> Result<f64> {
    let Some(value) = settings.options.get("min_score") else {
        return Ok(DEFAULT_MIN_SCORE);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "min_score",
            "min_score must be a finite number between 0 and 1",
        ));
    };
    if !number.is_finite() || !(0.0..=1.0).contains(number) {
        return Err(IwError::validation(
            "min_score",
            "min_score must be a finite number between 0 and 1",
        ));
    }
    Ok(*number)
}

/// Read and bound the declared `max_candidates` option.
fn max_candidates(settings: &crate::contracts::PipelineStageSetting) -> Result<usize> {
    let Some(value) = settings.options.get("max_candidates") else {
        return Ok(DEFAULT_MAX_CANDIDATES);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "max_candidates",
            "max_candidates must be an integer between 1 and 200",
        ));
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || !(1.0..=MAX_CANDIDATES_OPTION).contains(number)
    {
        return Err(IwError::validation(
            "max_candidates",
            "max_candidates must be an integer between 1 and 200",
        ));
    }
    Ok(*number as usize)
}

/// Read and bound the declared `semantic_candidates` option.
///
/// `0` is valid and disables the semantic channel, the same as a zero
/// `semantic_weight`.
fn semantic_candidates_option(settings: &crate::contracts::PipelineStageSetting) -> Result<usize> {
    let Some(value) = settings.options.get("semantic_candidates") else {
        return Ok(DEFAULT_SEMANTIC_CANDIDATES);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "semantic_candidates",
            "semantic_candidates must be an integer between 0 and 100",
        ));
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || !(0.0..=MAX_SEMANTIC_CANDIDATES_OPTION).contains(number)
    {
        return Err(IwError::validation(
            "semantic_candidates",
            "semantic_candidates must be an integer between 0 and 100",
        ));
    }
    Ok(*number as usize)
}

/// Read and bound the declared `semantic_min_similarity` option.
fn semantic_min_similarity_option(
    settings: &crate::contracts::PipelineStageSetting,
) -> Result<f64> {
    let Some(value) = settings.options.get("semantic_min_similarity") else {
        return Ok(DEFAULT_SEMANTIC_MIN_SIMILARITY);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "semantic_min_similarity",
            "semantic_min_similarity must be a finite number between 0 and 1",
        ));
    };
    if !number.is_finite() || !(0.0..=1.0).contains(number) {
        return Err(IwError::validation(
            "semantic_min_similarity",
            "semantic_min_similarity must be a finite number between 0 and 1",
        ));
    }
    Ok(*number)
}

/// Read and bound the declared `semantic_weight` option.
fn semantic_weight_option(settings: &crate::contracts::PipelineStageSetting) -> Result<f64> {
    let Some(value) = settings.options.get("semantic_weight") else {
        return Ok(DEFAULT_SEMANTIC_WEIGHT);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "semantic_weight",
            "semantic_weight must be a finite number between 0 and 1",
        ));
    };
    if !number.is_finite() || !(0.0..=1.0).contains(number) {
        return Err(IwError::validation(
            "semantic_weight",
            "semantic_weight must be a finite number between 0 and 1",
        ));
    }
    Ok(*number)
}

// ---------------------------------------------------------------------------
// semantic channel
// ---------------------------------------------------------------------------

struct SemanticRequest {
    provider_id: String,
    model: String,
    dimensions: u32,
    weight: f64,
    limit: usize,
    min_similarity: f64,
}

fn resolve_semantic_request(
    context: &StageContext<'_>,
    weight: f64,
    limit: usize,
    min_similarity: f64,
) -> std::result::Result<SemanticRequest, &'static str> {
    if weight <= 0.0 || limit == 0 {
        return Err(SEMANTIC_REASON_DISABLED);
    }
    let Some(embedder) = context
        .embedder
        .as_ref()
        .filter(|embedder| embedder.available())
    else {
        return Err(SEMANTIC_REASON_EMBEDDING_UNAVAILABLE);
    };
    Ok(SemanticRequest {
        provider_id: embedder.provider_id().to_owned(),
        model: embedder.model().to_owned(),
        dimensions: embedder.dimensions(),
        weight,
        limit,
        min_similarity,
    })
}

/// Read and freshness-verify stored vectors for the current item and its
/// semantic neighbours inside the relation write transaction.
///
/// This never calls a model: it only reuses vectors an embedding write already
/// stored. Every failure degrades to [`SemanticChannel::inactive`] with the
/// reason recorded, so a missing vector, stale revision/text hash or an
/// unreadable table cannot fail a rebuild; the caller logs the skip.
fn read_semantic_channel_in(
    connection: &Connection,
    item_id: ItemId,
    input_revision: u32,
    request: std::result::Result<&SemanticRequest, &&'static str>,
) -> SemanticChannel {
    let req = match request {
        Ok(req) => req,
        Err(reason) => return SemanticChannel::inactive(reason),
    };
    let current_id = item_id.to_string();

    let Ok(stored) = item_vectors::item_vector(connection, &current_id) else {
        return SemanticChannel::inactive(SEMANTIC_REASON_STORAGE_ERROR);
    };
    let Some(stored) = stored else {
        return SemanticChannel::inactive(SEMANTIC_REASON_ITEM_VECTOR_UNAVAILABLE);
    };
    // A vector from another provider/model/width is not comparable: the
    // identity-filtered read would silently mix two embedding spaces.
    if stored.provider_id != req.provider_id
        || stored.model != req.model
        || stored.dimensions != req.dimensions
    {
        return SemanticChannel::inactive(SEMANTIC_REASON_ITEM_VECTOR_UNAVAILABLE);
    }
    if stored.source_revision != input_revision {
        return SemanticChannel::inactive(SEMANTIC_REASON_STALE_ITEM_VECTOR);
    }
    match item_vectors::expected_item_text_hash(connection, &current_id) {
        Ok(Some(expected_hash)) if expected_hash != stored.text_hash => {
            return SemanticChannel::inactive(SEMANTIC_REASON_STALE_ITEM_VECTOR);
        }
        Ok(_) => {}
        Err(_) => return SemanticChannel::inactive(SEMANTIC_REASON_STORAGE_ERROR),
    }

    let query = ItemVectorQuery {
        vector: stored.vector,
        provider_id: req.provider_id.clone(),
        model: req.model.clone(),
        dimensions: req.dimensions,
        exclude_item_id: Some(current_id),
        limit: u32::try_from(req.limit).unwrap_or(item_vectors::MAX_ITEM_NEIGHBORS),
        min_similarity: req.min_similarity,
    };
    let neighbours = match item_vectors::nearest_items_in(connection, &query) {
        Ok(neighbours) => neighbours,
        Err(_) => return SemanticChannel::inactive(SEMANTIC_REASON_STORAGE_ERROR),
    };

    let mut similarities = BTreeMap::new();
    for ItemNeighbor {
        item_id: neighbor_id,
        similarity,
    } in neighbours
    {
        match item_vectors::expected_item_text_hash(connection, &neighbor_id) {
            Ok(Some(expected_hash)) => match item_vectors::item_vector(connection, &neighbor_id) {
                Ok(Some(neighbor_vector)) if neighbor_vector.text_hash == expected_hash => {
                    similarities.insert(neighbor_id, similarity);
                }
                Ok(_) => {}
                Err(_) => return SemanticChannel::inactive(SEMANTIC_REASON_STORAGE_ERROR),
            },
            Ok(None) => {
                similarities.insert(neighbor_id, similarity);
            }
            Err(_) => return SemanticChannel::inactive(SEMANTIC_REASON_STORAGE_ERROR),
        }
    }

    SemanticChannel {
        active: true,
        reason: None,
        weight: req.weight,
        similarities,
    }
}

// ---------------------------------------------------------------------------
// guards and error mapping
// ---------------------------------------------------------------------------

/// Refuse to write unless the job row still belongs to this attempt.
fn verify_current_attempt(connection: &Connection, job: &Job) -> Result<()> {
    let Some(current) = jobs_repository::get(connection, job.id())? else {
        return Err(IwError::job_not_found(job.id()));
    };
    if current.status() != JobStatus::Running || current.attempts() != job.attempts() {
        return Err(IwError::new(
            ErrorCode::JobStateError,
            "the pipeline job attempt is no longer current; no relation was committed",
        )
        .with_detail("job_id", job.id().to_string())
        .with_detail("expected_attempts", job.attempts())
        .with_detail("actual_attempts", current.attempts())
        .with_detail("status", current.status().as_str()));
    }
    Ok(())
}

/// A lost attempt or a vanished item is final for this pass; storage failures
/// remain retryable.
fn failure(error: IwError) -> StageFailure {
    match error.code() {
        ErrorCode::JobStateError
        | ErrorCode::JobNotFound
        | ErrorCode::ItemNotFound
        | ErrorCode::SecretNotSupported => StageFailure::fatal(error),
        _ => StageFailure::retryable(error),
    }
}

/// Map one `rusqlite` failure to a storage error without leaking local paths.
fn storage(context: impl std::fmt::Display, error: rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
