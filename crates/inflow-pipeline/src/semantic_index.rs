//! Semantic vectors for the pipeline's own outputs (T5).
//!
//! `semantic_classification` produces a category and tags; `narrative_update`
//! produces narrative titles/summaries. This stage turns those reusable labels
//! into entity vectors so callers can answer "which categories/tags/narratives
//! are semantically close to this query" without sending the whole document
//! corpus through the chunk index.
//!
//! The stage never calls a chat model. It uses the embedding provider injected
//! by the core; when that provider is remote, the item must still be
//! `cloud_allowed` and the stage's own `allow_cloud` option must be on. A
//! narrative title/summary is model-written from every member's body, so a
//! remote embedder additionally skips narratives that still have a `local_only`,
//! secret or deleted member. A missing/unavailable provider is a skip, not a
//! failure: the pipeline's classification/relation/narrative results must not be
//! lost just because the vector model is not installed.

use std::cell::RefCell;
use std::collections::BTreeSet;

use inflow_domain::enums::{CloudPolicy, JobStatus, SecurityLevel};
use inflow_domain::{ErrorCode, IwError};
use inflow_rag::EmbeddingProvider;
use inflow_storage::entity_vectors::{
    self, EntityEntry, EntityGuardDecision, EntityKind, EntityWriteCandidate,
};
use inflow_storage::repositories;
use inflow_storage::schema::GenerationStatus;
use inflow_storage::vectors::{self, GuardDecision};

use crate::contracts::{
    PipelineSettingValue, PipelineStage, StageContext, StageDefinition, StageFailure, StageOutcome,
};
use crate::registry::option;

/// Stage id used by settings and the task-details view.
pub const STAGE_ID: &str = "semantic_index";

/// Stage ordinal: after classification, relations and narratives.
pub const STAGE_ORDINAL: u32 = 40;

/// Default bound on narratives embedded for one item.
pub const DEFAULT_MAX_NARRATIVES: i64 = 20;

/// Hard bound on narratives per run; the narrative stage itself produces at
/// most a handful per component, so this only protects against a huge graph.
pub const MAX_NARRATIVES: i64 = 100;

/// Member ids checked per query when a remote embedder needs the per-member
/// cloud policy of the item's narratives.
const MEMBER_ID_BATCH: usize = 64;

/// The stage definition.
#[must_use]
pub fn semantic_index_definition() -> StageDefinition {
    StageDefinition {
        id: STAGE_ID.to_owned(),
        name: "语义实体索引".to_owned(),
        description: "把当前信息的分类、标签和叙事写成向量，供按实体语义检索。".to_owned(),
        ordinal: STAGE_ORDINAL,
        options: vec![
            option(
                "index_categories",
                "索引分类",
                "为当前信息的分类标签建立向量。",
                crate::contracts::PipelineOptionKind::Boolean,
                PipelineSettingValue::Bool(true),
                None,
                None,
            ),
            option(
                "index_tags",
                "索引标签",
                "为当前信息的每个标签建立向量。",
                crate::contracts::PipelineOptionKind::Boolean,
                PipelineSettingValue::Bool(true),
                None,
                None,
            ),
            option(
                "index_narratives",
                "索引叙事",
                "为当前信息所属叙事的标题与摘要建立向量。",
                crate::contracts::PipelineOptionKind::Boolean,
                PipelineSettingValue::Bool(true),
                None,
                None,
            ),
            option(
                "max_narratives",
                "叙事数量上限",
                "单次最多为多少个所属叙事建立向量。",
                crate::contracts::PipelineOptionKind::Integer,
                PipelineSettingValue::Number(DEFAULT_MAX_NARRATIVES as f64),
                Some(1.0),
                Some(MAX_NARRATIVES as f64),
            ),
            option(
                "allow_cloud",
                "允许云端向量模型",
                "默认允许云端模型，但条目本身仍须允许云端处理；local_only 条目不会发送给远端 embedding。",
                crate::contracts::PipelineOptionKind::Boolean,
                PipelineSettingValue::Bool(true),
                None,
                None,
            ),
        ],
    }
}

/// Built-in stage that writes category/tag/narrative vectors.
#[derive(Debug)]
pub struct SemanticIndexStage {
    definition: StageDefinition,
}

impl SemanticIndexStage {
    /// Build the stage with its frozen definition.
    #[must_use]
    pub fn new() -> Self {
        Self {
            definition: semantic_index_definition(),
        }
    }
}

impl Default for SemanticIndexStage {
    fn default() -> Self {
        Self::new()
    }
}

impl PipelineStage for SemanticIndexStage {
    fn definition(&self) -> &StageDefinition {
        &self.definition
    }

    fn execute(
        &self,
        context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure> {
        let Some(item_id) = context.job.item_id() else {
            return Err(StageFailure::fatal(
                IwError::validation("item_id", "process_pipeline jobs require an item")
                    .with_detail("stage_id", STAGE_ID),
            ));
        };
        let input_revision = context.input_revision;

        let embedder = match context.embedder.clone() {
            Some(embedder) if embedder.available() => embedder,
            _ => {
                context.log(
                    "info",
                    "semantic_index_skipped",
                    "semantic entity indexing skipped because no embedding provider is available",
                    empty_data(),
                );
                return Ok(StageOutcome::skipped("embedding_unavailable"));
            }
        };

        let job_id = context.job.id();
        let job_id_str = job_id.to_string();
        let attempt = context.job.attempts();
        let (item, narratives, classification_applied) = context
            .db
            .read(|connection| {
                verify_current_attempt_parts(connection, job_id, attempt)?;
                let item = repositories::get_item(connection, item_id, false)?;
                let narratives = crate::store::narratives_for_item(connection, item_id)?;
                let classification_applied = crate::store::find_stage_run(
                    connection,
                    &job_id_str,
                    "semantic_classification",
                    attempt,
                )?
                .is_some_and(|stage| {
                    stage
                        .result
                        .get("outcome")
                        .and_then(serde_json::Value::as_str)
                        == Some("applied")
                });
                Ok((item, narratives, classification_applied))
            })
            .map_err(storage_or_attempt_failure)?;

        let Some(item) = item else {
            return Err(StageFailure::fatal(
                IwError::item_not_found(item_id).with_detail("stage_id", STAGE_ID),
            ));
        };
        if item.security_level() == SecurityLevel::Secret {
            context.log(
                "info",
                "semantic_index_skipped",
                "semantic entity indexing skipped for a secret item",
                empty_data(),
            );
            return Ok(StageOutcome::skipped("secret_not_indexed"));
        }
        if item.current_revision() != input_revision {
            context.log(
                "info",
                "semantic_index_skipped",
                "semantic entity indexing skipped because the item revision is no longer current",
                empty_data(),
            );
            return Ok(StageOutcome::skipped("revision_superseded"));
        }

        let allow_cloud = option_bool(context, "allow_cloud", true);
        if embedder.is_remote()
            && !(allow_cloud && item.cloud_policy() == CloudPolicy::CloudAllowed)
        {
            let mut data = identity_data(embedder.as_ref());
            data.insert(
                "cloud_policy".to_owned(),
                serde_json::Value::String(item.cloud_policy().as_str().to_owned()),
            );
            data.insert(
                "allow_cloud".to_owned(),
                serde_json::Value::Bool(allow_cloud),
            );
            data.insert(
                "reason".to_owned(),
                serde_json::Value::String("cloud_policy_denied".to_owned()),
            );
            context.log(
                "warning",
                "semantic_index_skipped",
                "semantic entity indexing skipped because the cloud policy does not allow a remote embedding provider",
                data,
            );
            return Ok(StageOutcome::skipped("cloud_policy_denied"));
        }

        // A narrative title/summary is written from every member's body, so a
        // remote embedder must not receive one that still has a local_only,
        // secret or deleted member — the same per-member rule the narrative
        // stage applies before it prompts a remote chat model.
        let remote_blocked = if embedder.is_remote() {
            let blocked = narratives_blocked_for_remote(context, &narratives)?;
            if !blocked.is_empty() {
                let mut data = identity_data(embedder.as_ref());
                data.insert(
                    "narratives_cloud_blocked".to_owned(),
                    serde_json::Value::from(blocked.len()),
                );
                context.log(
                    "warning",
                    "semantic_index_narratives_skipped",
                    "narratives with a member that may not be sent to a remote embedding provider were skipped",
                    data,
                );
            }
            blocked
        } else {
            BTreeSet::new()
        };

        let entries = build_entries(context, &item, &narratives, &remote_blocked)?;
        if entries.is_empty() {
            context.log(
                "info",
                "semantic_index_skipped",
                "semantic entity indexing skipped because there is nothing to index",
                identity_data(embedder.as_ref()),
            );
            return Ok(StageOutcome::skipped("no_entities"));
        }
        let initial_categories = entries
            .iter()
            .filter(|entry| entry.kind == EntityKind::Category)
            .count();
        let initial_tags = entries
            .iter()
            .filter(|entry| entry.kind == EntityKind::Tag)
            .count();
        let initial_narratives = entries
            .iter()
            .filter(|entry| entry.kind == EntityKind::Narrative)
            .count();

        let is_remote = embedder.is_remote();
        let item_id_str = item_id.to_string();
        let guard_report = RefCell::new(EntityGuardReport::default());
        match entity_vectors::index_entities_with_guard(
            context.db,
            embedder.as_ref(),
            &entries,
            |tx, candidates| {
                guard_entity_writes(
                    tx,
                    candidates,
                    job_id,
                    attempt,
                    item_id,
                    &item_id_str,
                    input_revision,
                    is_remote,
                    allow_cloud,
                    &guard_report,
                )
            },
        ) {
            Ok(_) => {}
            Err(error) => {
                let code = error.code();
                if matches!(
                    code,
                    ErrorCode::JobStateError | ErrorCode::JobNotFound | ErrorCode::ItemNotFound
                ) {
                    return Err(StageFailure::fatal(error));
                }
                // Entity vectors are derived data: a failing embedding provider
                // must never turn an otherwise successful classification /
                // relation / narrative run into a failed pipeline. The skip is
                // logged with a redacted reason and the next pipeline pass can
                // retry. A storage failure is not a provider failure, though: it
                // stays retryable so a transient SQLite error is not silently
                // dropped, and an invalid entity gets its own skip reason.
                let reason = match code {
                    ErrorCode::StorageError | ErrorCode::DatabaseClosed => {
                        return Err(StageFailure::retryable(error));
                    }
                    ErrorCode::ValidationError => "invalid_entity",
                    _ => "embedding_provider_error",
                };
                let message = match reason {
                    "invalid_entity" => {
                        "semantic entity indexing was skipped because an entity key or text is invalid"
                    }
                    _ => "semantic entity indexing was skipped because the embedding provider failed",
                };
                let mut data = identity_data(embedder.as_ref());
                data.insert(
                    "reason".to_owned(),
                    serde_json::Value::String(reason.to_owned()),
                );
                data.insert(
                    "error_code".to_owned(),
                    serde_json::Value::String(code.as_str().to_owned()),
                );
                data.insert(
                    "detail".to_owned(),
                    serde_json::Value::String(inflow_domain::redact_sensitive(
                        &error.to_string(),
                        200,
                    )),
                );
                context.log("warning", "semantic_index_skipped", message, data);
                return Ok(StageOutcome::skipped(reason));
            }
        }

        let guard_report = guard_report.into_inner();
        match guard_report.skip_reason {
            Some("item_missing") => {
                return Err(StageFailure::fatal(
                    IwError::item_not_found(item_id).with_detail("stage_id", STAGE_ID),
                ));
            }
            Some("secret_not_indexed") => {
                context.log(
                    "info",
                    "semantic_index_skipped",
                    "semantic entity indexing skipped for a secret item",
                    empty_data(),
                );
                return Ok(StageOutcome::skipped("secret_not_indexed"));
            }
            Some("revision_superseded") => {
                context.log(
                    "info",
                    "semantic_index_skipped",
                    "semantic entity indexing skipped because the item revision is no longer current",
                    empty_data(),
                );
                return Ok(StageOutcome::skipped("revision_superseded"));
            }
            Some("cloud_policy_denied") => {
                context.log(
                    "warning",
                    "semantic_index_skipped",
                    "semantic entity indexing skipped because the cloud policy does not allow a remote embedding provider",
                    identity_data(embedder.as_ref()),
                );
                return Ok(StageOutcome::skipped("cloud_policy_denied"));
            }
            _ => {}
        }

        // When `semantic_classification` updated this item's category/tags in
        // the current pipeline run, refresh its chunk/item vectors (best-effort)
        // so semantic search reflects the new classification metadata.
        if classification_applied {
            refresh_item_chunk_vectors(
                context,
                embedder.as_ref(),
                job_id,
                attempt,
                item_id,
                input_revision,
            )?;
        }

        let categories = initial_categories.saturating_sub(guard_report.rejected_categories);
        let tags = initial_tags.saturating_sub(guard_report.rejected_tags);
        let narratives = initial_narratives.saturating_sub(guard_report.rejected_narratives);
        let total = categories + tags + narratives;
        if total == 0 && guard_report.skip_reason == Some("all_candidates_stale") {
            context.log(
                "info",
                "semantic_index_skipped",
                "semantic entity indexing skipped because all pending entity candidates became stale before commit",
                identity_data(embedder.as_ref()),
            );
            return Ok(StageOutcome::skipped("all_candidates_stale"));
        }

        let total_remote_blocked = remote_blocked.len() + guard_report.remote_blocked_count;
        let mut data = identity_data(embedder.as_ref());
        data.insert("categories".to_owned(), serde_json::Value::from(categories));
        data.insert("tags".to_owned(), serde_json::Value::from(tags));
        data.insert("narratives".to_owned(), serde_json::Value::from(narratives));
        data.insert("total".to_owned(), serde_json::Value::from(total));
        if total_remote_blocked > 0 {
            data.insert(
                "narratives_cloud_blocked".to_owned(),
                serde_json::Value::from(total_remote_blocked),
            );
        }
        context.log(
            "info",
            "semantic_index_completed",
            "semantic entity vectors were written for the current item",
            data.clone(),
        );

        let mut result = data;
        result.insert(
            "reason".to_owned(),
            serde_json::Value::String("indexed".to_owned()),
        );
        Ok(StageOutcome::completed(result))
    }
}

#[derive(Debug, Default)]
struct EntityGuardReport {
    skip_reason: Option<&'static str>,
    rejected_categories: usize,
    rejected_tags: usize,
    rejected_narratives: usize,
    remote_blocked_count: usize,
}

#[allow(clippy::too_many_arguments)]
fn guard_entity_writes(
    tx: &rusqlite::Transaction<'_>,
    candidates: &[EntityWriteCandidate<'_>],
    job_id: inflow_domain::ids::JobId,
    expected_attempts: u32,
    item_id: inflow_domain::ids::ItemId,
    item_id_str: &str,
    input_revision: u32,
    is_remote: bool,
    allow_cloud: bool,
    report: &RefCell<EntityGuardReport>,
) -> inflow_domain::Result<EntityGuardDecision> {
    verify_current_attempt_parts(tx, job_id, expected_attempts)?;
    let mut state = report.borrow_mut();

    let Some(current) = repositories::get_item(tx, item_id, false)? else {
        state.skip_reason = Some("item_missing");
        return Ok(EntityGuardDecision::SkipAll);
    };
    if current.security_level() == SecurityLevel::Secret {
        state.skip_reason = Some("secret_not_indexed");
        return Ok(EntityGuardDecision::SkipAll);
    }
    if current.current_revision() != input_revision {
        state.skip_reason = Some("revision_superseded");
        return Ok(EntityGuardDecision::SkipAll);
    }
    if is_remote && !(allow_cloud && current.cloud_policy() == CloudPolicy::CloudAllowed) {
        state.skip_reason = Some("cloud_policy_denied");
        return Ok(EntityGuardDecision::SkipAll);
    }

    let current_category = normalized_category_key(&current);
    let current_tags = normalized_tag_keys(&current);
    let mut allowed = BTreeSet::new();

    for candidate in candidates {
        match candidate.kind {
            EntityKind::Category => {
                if current_category == Some(candidate.key) {
                    allowed.insert((EntityKind::Category, candidate.key.to_owned()));
                } else {
                    state.rejected_categories += 1;
                }
            }
            EntityKind::Tag => {
                if current_tags.contains(candidate.key) {
                    allowed.insert((EntityKind::Tag, candidate.key.to_owned()));
                } else {
                    state.rejected_tags += 1;
                }
            }
            EntityKind::Narrative => {
                let mut keep = false;
                if let Some(narrative) = crate::store::narrative(tx, candidate.key)? {
                    if narrative.item_ids.iter().any(|id| id == item_id_str)
                        && entity_vectors::text_hash(&narrative_text(&narrative))
                            == candidate.text_hash
                    {
                        if is_remote {
                            let blocked = narratives_blocked_for_remote_in(
                                tx,
                                std::slice::from_ref(&narrative),
                            )?;
                            if blocked.is_empty() {
                                keep = true;
                            } else {
                                state.remote_blocked_count += 1;
                            }
                        } else {
                            keep = true;
                        }
                    }
                }
                if keep {
                    allowed.insert((EntityKind::Narrative, candidate.key.to_owned()));
                } else {
                    state.rejected_narratives += 1;
                }
            }
        }
    }

    if allowed.is_empty() {
        state.skip_reason = Some("all_candidates_stale");
        return Ok(EntityGuardDecision::SkipAll);
    }
    Ok(EntityGuardDecision::ProceedSelected(allowed))
}

fn normalized_category_key(item: &inflow_domain::models::Item) -> Option<&str> {
    item.category()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn normalized_tag_keys(item: &inflow_domain::models::Item) -> BTreeSet<String> {
    item.tags()
        .iter()
        .map(|tag| tag.trim())
        .filter(|tag| !tag.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn build_entries(
    context: &StageContext<'_>,
    item: &inflow_domain::models::Item,
    narratives: &[crate::contracts::Narrative],
    remote_blocked: &BTreeSet<String>,
) -> std::result::Result<Vec<EntityEntry>, StageFailure> {
    let mut entries = Vec::new();
    if option_bool(context, "index_categories", true) {
        if let Some(category) = normalized_category_key(item) {
            entries.push(EntityEntry {
                kind: EntityKind::Category,
                key: category.to_owned(),
                text: category.to_owned(),
            });
        }
    }
    if option_bool(context, "index_tags", true) {
        for tag in item.tags() {
            let tag = tag.trim();
            if tag.is_empty() {
                continue;
            }
            entries.push(EntityEntry {
                kind: EntityKind::Tag,
                // Tags are compared case-insensitively everywhere else
                // (normalisation, relation scoring, usage counts), so the vector
                // key is lower-cased too: "Rust" and "rust" from different items
                // must not become two rows that each report the same usage.
                key: tag.to_lowercase(),
                text: tag.to_owned(),
            });
        }
    }
    if option_bool(context, "index_narratives", true) {
        let max = option_integer(context, "max_narratives", DEFAULT_MAX_NARRATIVES)
            .clamp(1, MAX_NARRATIVES) as usize;
        for narrative in narratives
            .iter()
            .filter(|narrative| !remote_blocked.contains(&narrative.id))
            .take(max)
        {
            let text = narrative_text(narrative);
            if text.is_empty() {
                continue;
            }
            entries.push(EntityEntry {
                kind: EntityKind::Narrative,
                key: narrative.id.clone(),
                text,
            });
        }
    }
    Ok(entries)
}

/// Ids of the narratives whose membership may not be sent to a remote provider.
///
/// A narrative is model-written from every member's title, category, tags and
/// body excerpt, so one `local_only`, secret or deleted member taints the stored
/// title/summary even when the item that triggers this stage is `cloud_allowed`.
/// Membership is read as stored; the narrative stage applies the same per-member
/// rule before it prompts a remote chat model.
fn narratives_blocked_for_remote(
    context: &StageContext<'_>,
    narratives: &[crate::contracts::Narrative],
) -> std::result::Result<BTreeSet<String>, StageFailure> {
    context
        .db
        .read(|connection| narratives_blocked_for_remote_in(connection, narratives))
        .map_err(StageFailure::retryable)
}

fn narratives_blocked_for_remote_in(
    connection: &rusqlite::Connection,
    narratives: &[crate::contracts::Narrative],
) -> inflow_domain::Result<BTreeSet<String>> {
    let mut member_ids: Vec<String> = narratives
        .iter()
        .flat_map(|narrative| narrative.item_ids.iter().cloned())
        .collect();
    member_ids.sort();
    member_ids.dedup();
    if member_ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut blocked_members = BTreeSet::new();
    for batch in member_ids.chunks(MEMBER_ID_BATCH) {
        let placeholders = vec!["?"; batch.len()].join(",");
        let sql = format!(
            "SELECT id FROM items WHERE id IN ({placeholders})
             AND (cloud_policy <> 'cloud_allowed' OR deleted_at IS NOT NULL
                  OR security_level = 'secret')"
        );
        let mut statement = connection.prepare(&sql).map_err(|error| {
            IwError::storage(format!(
                "failed to prepare the narrative member check: {error}"
            ))
        })?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(batch.iter()), |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| {
                IwError::storage(format!("failed to read narrative members: {error}"))
            })?;
        for row in rows {
            blocked_members.insert(row.map_err(|error| {
                IwError::storage(format!("failed to read a narrative member: {error}"))
            })?);
        }
    }
    Ok(narratives
        .iter()
        .filter(|narrative| {
            narrative
                .item_ids
                .iter()
                .any(|member| blocked_members.contains(member))
        })
        .map(|narrative| narrative.id.clone())
        .collect())
}

fn narrative_text(narrative: &crate::contracts::Narrative) -> String {
    let title = narrative.title.trim();
    let summary = narrative.summary.trim();
    match (title.is_empty(), summary.is_empty()) {
        (true, true) => String::new(),
        (false, true) => title.to_owned(),
        (true, false) => summary.to_owned(),
        (false, false) => format!("{title}\n{summary}"),
    }
}

fn option_bool(context: &StageContext<'_>, key: &str, default: bool) -> bool {
    match context.settings.options.get(key) {
        Some(PipelineSettingValue::Bool(value)) => *value,
        _ => default,
    }
}

fn option_integer(context: &StageContext<'_>, key: &str, default: i64) -> i64 {
    match context.settings.options.get(key) {
        Some(PipelineSettingValue::Number(value)) if value.is_finite() => *value as i64,
        _ => default,
    }
}

fn empty_data() -> inflow_domain::models::JsonMap {
    inflow_domain::models::JsonMap::new()
}

fn refresh_item_chunk_vectors(
    context: &mut StageContext<'_>,
    embedder: &dyn EmbeddingProvider,
    job_id: inflow_domain::ids::JobId,
    expected_attempts: u32,
    item_id: inflow_domain::ids::ItemId,
    input_revision: u32,
) -> std::result::Result<(), StageFailure> {
    let Ok(status) = vectors::status(context.db) else {
        return Ok(());
    };
    let identity_matches = status.status == GenerationStatus::Ready
        && status.generation > 0
        && status.provider_id == embedder.provider_id()
        && status.model == embedder.model()
        && status.dimensions == embedder.dimensions();
    if !identity_matches {
        return Ok(());
    }
    if let Err(error) = vectors::index_item_with_guard(context.db, embedder, item_id, |tx| {
        verify_current_attempt_parts(tx, job_id, expected_attempts)?;
        let current = repositories::get_item(tx, item_id, false)?;
        if current.is_some_and(|item| {
            item.current_revision() == input_revision
                && item.security_level() != SecurityLevel::Secret
        }) {
            Ok(GuardDecision::Proceed)
        } else {
            Ok(GuardDecision::Skip)
        }
    }) {
        if matches!(
            error.code(),
            ErrorCode::JobStateError | ErrorCode::JobNotFound | ErrorCode::ItemNotFound
        ) {
            return Err(StageFailure::fatal(error));
        }
        let mut data = identity_data(embedder);
        data.insert(
            "error_code".to_owned(),
            serde_json::Value::String(error.code().as_str().to_owned()),
        );
        context.log(
            "warning",
            "semantic_index_chunk_refresh_skipped",
            "post-classification chunk vector refresh was skipped",
            data,
        );
    }
    Ok(())
}

fn verify_current_attempt_parts(
    connection: &rusqlite::Connection,
    job_id: inflow_domain::ids::JobId,
    expected_attempts: u32,
) -> inflow_domain::Result<()> {
    let Some(current) = inflow_jobs::repository::get(connection, job_id)? else {
        return Err(IwError::job_not_found(job_id));
    };
    if current.status() != JobStatus::Running || current.attempts() != expected_attempts {
        return Err(IwError::new(
            ErrorCode::JobStateError,
            "the pipeline job attempt is no longer current; no semantic vector was committed",
        )
        .with_detail("job_id", job_id.to_string())
        .with_detail("expected_attempts", expected_attempts)
        .with_detail("actual_attempts", current.attempts())
        .with_detail("status", current.status().as_str()));
    }
    Ok(())
}

fn storage_or_attempt_failure(error: IwError) -> StageFailure {
    match error.code() {
        ErrorCode::JobStateError | ErrorCode::JobNotFound | ErrorCode::ItemNotFound => {
            StageFailure::fatal(error)
        }
        _ => StageFailure::retryable(error),
    }
}

fn identity_data(embedder: &dyn EmbeddingProvider) -> inflow_domain::models::JsonMap {
    let mut data = inflow_domain::models::JsonMap::new();
    data.insert(
        "provider_id".to_owned(),
        serde_json::Value::String(embedder.provider_id().to_owned()),
    );
    data.insert(
        "model".to_owned(),
        serde_json::Value::String(embedder.model().to_owned()),
    );
    data.insert(
        "dimensions".to_owned(),
        serde_json::Value::from(embedder.dimensions()),
    );
    data.insert(
        "remote".to_owned(),
        serde_json::Value::Bool(embedder.is_remote()),
    );
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn definition_is_frozen_at_ordinal_forty() {
        let definition = semantic_index_definition();
        assert_eq!(definition.id, STAGE_ID);
        assert_eq!(definition.ordinal, 40);
        assert_eq!(definition.options.len(), 5);
        assert!(definition
            .options
            .iter()
            .any(|option| option.key == "max_narratives"));
    }

    #[test]
    fn narrative_text_joins_title_and_summary_without_blank_parts() {
        let mut narrative = crate::contracts::Narrative {
            id: "n".to_owned(),
            title: "项目预算".to_owned(),
            purpose_key: "p".to_owned(),
            purpose: "说明".to_owned(),
            summary: "控制成本".to_owned(),
            status: "active".to_owned(),
            origin: "agent".to_owned(),
            algorithm_version: 1,
            revision: 1,
            item_ids: Vec::new(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        assert_eq!(narrative_text(&narrative), "项目预算\n控制成本");
        narrative.summary = "  ".to_owned();
        assert_eq!(narrative_text(&narrative), "项目预算");
        narrative.title = " ".to_owned();
        assert_eq!(narrative_text(&narrative), "");
    }

    /// The stage contract must at least construct without a database: the core
    /// wires the real one, and this guards against an accidental private field.
    #[test]
    fn stage_keeps_its_definition() {
        let stage = SemanticIndexStage::new();
        assert_eq!(stage.definition().id, STAGE_ID);
    }
}
