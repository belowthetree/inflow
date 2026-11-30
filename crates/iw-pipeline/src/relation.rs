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
//! 4. selects candidates with one parameterised `WHERE category = ? OR
//!    EXISTS (json_each(tags_json) ...)` query — never a full-table scan — from
//!    non-deleted, non-secret items other than the current one;
//! 5. scores them `min(1, same_category*0.4 + shared_tag_count*0.3)`, drops
//!    scores below `min_score`, orders `score DESC, item id ASC`, truncates to
//!    `max_candidates` and inserts the surviving edges.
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

use std::collections::BTreeSet;

use rusqlite::types::Value as SqlValue;
use rusqlite::{params_from_iter, Connection};
use serde_json::Value;
use uuid::Uuid;

use iw_domain::enums::{JobStatus, JobType, SecurityLevel};
use iw_domain::ids::ItemId;
use iw_domain::limits;
use iw_domain::models::JsonMap;
use iw_domain::validate::utc_now;
use iw_domain::{ErrorCode, IwError, Result};
use iw_jobs::models::Job;
use iw_jobs::repository as jobs_repository;
use iw_storage::repositories;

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

/// Score contribution of one shared category.
const CATEGORY_SCORE: f64 = 0.4;
/// Score contribution of one shared tag.
const TAG_SCORE: f64 = 0.3;

const KIND_RELATED_TO: &str = "related_to";
const ORIGIN_PIPELINE: &str = "pipeline";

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

        // One short transaction: delete + insert + the affected range are one
        // unit, and the job attempt/revision are re-checked inside it.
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
                )?;
                let now = utc_now();
                let mut summaries = Vec::with_capacity(candidates.len());
                let mut new_neighbours = BTreeSet::new();
                for candidate in &candidates {
                    let current_id = item_id.to_string();
                    let (from, to) = if current_id < candidate.item_id {
                        (current_id, candidate.item_id.clone())
                    } else {
                        (candidate.item_id.clone(), current_id)
                    };
                    let evidence = evidence_map(candidate);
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
                }))
            })
            .map_err(failure)?;

        match decision {
            RebuildDecision::Applied(report) => {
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
}

/// One scored candidate edge.
struct Candidate {
    item_id: String,
    score: f64,
    shared_category: Option<String>,
    shared_tags: Vec<String>,
    category_part: f64,
    tag_part: f64,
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
/// the current item.
fn candidates_in(
    connection: &Connection,
    item_id: ItemId,
    category: Option<&str>,
    tags: &[String],
    min_score: f64,
    max_candidates: usize,
) -> Result<Vec<Candidate>> {
    let current_lowered: Vec<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
    let rows = candidate_rows(connection, item_id, category, tags)?;
    let mut candidates = Vec::new();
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
        let category_part = if shared_category.is_some() {
            CATEGORY_SCORE
        } else {
            0.0
        };
        let tag_part = TAG_SCORE * shared_tags.len() as f64;
        let score = (category_part + tag_part).min(1.0);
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
        });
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

fn evidence_map(candidate: &Candidate) -> JsonMap {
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
    result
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
