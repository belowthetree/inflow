//! `narrative_update` stage entry point, its guarded skip path, and the
//! settings/result/log/error plumbing only that entry path uses.

use std::collections::BTreeSet;

use rusqlite::Connection;
use serde_json::Value;

use inflow_domain::enums::{CloudPolicy, JobStatus, JobType, SecurityLevel};
use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_domain::validate::utc_now;
use inflow_domain::{language_checkpoint_key, redact_sensitive, ErrorCode, IwError, Result};
use inflow_jobs::models::Job;
use inflow_jobs::repository as jobs_repository;
use inflow_rag::ChatProvider;
use inflow_storage::repositories;

use crate::contracts::{
    PipelineSettingValue, PipelineStage, PipelineStageRun, StageCheckpointPolicy, StageContext,
    StageDecision, StageDefinition, StageFailure, StageOutcome,
};
use crate::registry::narrative_update_definition;
use crate::runner::checkpoint_hash;
use crate::store;

use super::parse::{validate_arguments, Proposal};
use super::plan::{build_plan, NarrativePlan, PlanBuild};
use super::prompt::narrative_messages;
use super::reconcile::{reconcile, CommitDecision, NarrativeReport, NarrativeSummary};
use super::tool::{submission_arguments, submit_narratives_tool};
use super::{
    DEFAULT_MAX_ITEMS, DEFAULT_MAX_NARRATIVES, DEFAULT_MAX_PURPOSE_CHARS, MAX_ITEMS_OPTION,
    MAX_MODEL_CHARS, MAX_NARRATIVES_OPTION, MAX_PROVIDER_ID_CHARS, MAX_PURPOSE_CHARS_OPTION,
    MIN_ITEMS_OPTION, MIN_PURPOSE_CHARS_OPTION, ORIGIN_AGENT, OUTCOME_NO_RELATIONS,
    OUTCOME_SKIPPED, OUTCOME_UNCHANGED, OUTCOME_UPDATED, REASON_CLOUD_POLICY_DENIED,
    REASON_MODEL_UNAVAILABLE, REASON_SUPERSEDED, RELATION_STAGE_ID, STATUS_STALE,
};

/// `narrative_update` pipeline stage implementation.
pub struct NarrativeUpdateStage {
    definition: StageDefinition,
}

impl NarrativeUpdateStage {
    /// Build the stage with the frozen `narrative_update` definition.
    #[must_use]
    pub fn new() -> Self {
        Self {
            definition: narrative_update_definition(),
        }
    }
}

impl Default for NarrativeUpdateStage {
    fn default() -> Self {
        Self::new()
    }
}

impl PipelineStage for NarrativeUpdateStage {
    fn definition(&self) -> &StageDefinition {
        &self.definition
    }

    fn checkpoint_policy(&self, context: &StageContext<'_>) -> StageCheckpointPolicy {
        let Some(item_id) = context.job.item_id() else {
            return StageCheckpointPolicy::AlwaysRun;
        };
        if context.job.job_type() != JobType::ProcessPipeline {
            return StageCheckpointPolicy::AlwaysRun;
        }
        let Some(provider) = context.provider.as_ref().filter(|p| p.available()) else {
            return StageCheckpointPolicy::AlwaysRun;
        };
        let Ok(max_items_limit) = max_items(context.settings) else {
            return StageCheckpointPolicy::AlwaysRun;
        };
        if max_narratives(context.settings).is_err() || max_purpose_chars(context.settings).is_err()
        {
            return StageCheckpointPolicy::AlwaysRun;
        }
        let allow_cloud = allow_cloud(context.settings);

        let Ok(plan_build) = context.db.read(|connection| {
            let Some(item) = repositories::get_item(connection, item_id, true)? else {
                return Ok(None);
            };
            if item.deleted_at().is_some()
                || item.security_level() == SecurityLevel::Secret
                || item.current_revision() != context.input_revision
            {
                return Ok(None);
            }
            if context.remote_provider
                && !(allow_cloud && item.cloud_policy() == CloudPolicy::CloudAllowed)
            {
                return Ok(None);
            }
            let affected = affected_scope(connection, context.job, item_id)?;
            let built = build_plan(
                connection,
                item_id,
                context.input_revision,
                &affected,
                context.remote_provider,
                max_items_limit,
            )?;
            Ok(Some(built))
        }) else {
            return StageCheckpointPolicy::AlwaysRun;
        };

        let Some(PlanBuild::Ready(plan)) = plan_build else {
            return StageCheckpointPolicy::AlwaysRun;
        };
        let Ok(config_hash) = checkpoint_hash(&serde_json::json!({
            "options": &context.settings.options,
            "remote_provider": context.remote_provider,
            "provider_id": provider.provider_id(),
            "model": provider.model(),
            "output_language": language_checkpoint_key(context.ai_output_language, context.ui_locale),
        })) else {
            return StageCheckpointPolicy::AlwaysRun;
        };
        StageCheckpointPolicy::Reusable {
            stage_version: 2,
            config_hash,
            input_hash: plan.snapshot_hash,
        }
    }

    fn can_reuse_checkpoint(
        &self,
        _context: &StageContext<'_>,
        prior: &PipelineStageRun,
    ) -> Result<bool> {
        let outcome = prior.result.get("outcome").and_then(Value::as_str);
        let staled = prior.result.get("staled_count").and_then(Value::as_u64);
        Ok(matches!(outcome, Some(OUTCOME_UPDATED | OUTCOME_UNCHANGED)) && staled == Some(0))
    }

    fn execute(
        &self,
        context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure> {
        let job = context.job;
        if job.job_type() != JobType::ProcessPipeline {
            return Err(StageFailure::fatal(
                IwError::unsupported_operation(
                    "narrative update only executes process_pipeline jobs",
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
        let max_narratives = max_narratives(context.settings).map_err(StageFailure::fatal)?;
        let max_items = max_items(context.settings).map_err(StageFailure::fatal)?;
        let max_purpose_chars = max_purpose_chars(context.settings).map_err(StageFailure::fatal)?;
        let allow_cloud = allow_cloud(context.settings);
        let db = context.db;

        // Fatal preconditions are checked before anything else so a secret or
        // deleted item never reaches a provider or a write.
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
                IwError::secret_not_supported(
                    "narrative update never sends secret items to a model",
                )
                .with_detail("stage_id", self.definition.id.clone()),
            ));
        }
        let item_cloud_policy = item.cloud_policy();
        let item_revision = item.current_revision();
        if item_revision != input_revision {
            context.log(
                "info",
                "narrative_superseded",
                "narrative update stopped because the item revision is no longer current",
                superseded_log_data(input_revision, item_revision, None),
            );
            return Ok(StageOutcome::stop(
                REASON_SUPERSEDED,
                superseded_result(input_revision, item_revision, None),
            ));
        }

        // The affected range must be known even on the skip paths, because a
        // skipped stage still marks the narratives touching that range stale.
        let affected = db
            .read(|connection| affected_scope(connection, job, item_id))
            .map_err(StageFailure::retryable)?;

        let configured_provider = context.provider.clone();
        let Some(provider) = configured_provider else {
            return finish_skip(
                context,
                item_id,
                input_revision,
                &affected,
                REASON_MODEL_UNAVAILABLE,
                "narrative update skipped because no model provider is configured",
                None,
                None,
            );
        };
        if !provider.available() {
            return finish_skip(
                context,
                item_id,
                input_revision,
                &affected,
                REASON_MODEL_UNAVAILABLE,
                "narrative update skipped because the model provider is unavailable",
                Some(provider.as_ref()),
                None,
            );
        }
        if context.remote_provider
            && !(allow_cloud && item_cloud_policy == CloudPolicy::CloudAllowed)
        {
            let details = CloudDetails {
                remote_provider: true,
                allow_cloud,
                cloud_policy: item_cloud_policy.as_str(),
            };
            return finish_skip(
                context,
                item_id,
                input_revision,
                &affected,
                REASON_CLOUD_POLICY_DENIED,
                "narrative update skipped because the cloud policy does not allow a remote model",
                Some(provider.as_ref()),
                Some(details),
            );
        }

        // Build the complete prompt/snapshot plan before the first model call.
        let plan_build = db
            .read(|connection| {
                build_plan(
                    connection,
                    item_id,
                    input_revision,
                    &affected,
                    context.remote_provider,
                    max_items,
                )
            })
            .map_err(plan_failure)?;
        let plan = match plan_build {
            PlanBuild::Ready(plan) => *plan,
            PlanBuild::Superseded { actual_revision } => {
                context.log(
                    "info",
                    "narrative_superseded",
                    "narrative update stopped because the item changed before the model call",
                    superseded_log_data(input_revision, actual_revision, Some(provider.as_ref())),
                );
                return Ok(StageOutcome::stop(
                    REASON_SUPERSEDED,
                    superseded_result(input_revision, actual_revision, Some(provider.as_ref())),
                ));
            }
            PlanBuild::CloudDenied => {
                let details = CloudDetails {
                    remote_provider: true,
                    allow_cloud,
                    cloud_policy: item_cloud_policy.as_str(),
                };
                return finish_skip(
                    context,
                    item_id,
                    input_revision,
                    &affected,
                    REASON_CLOUD_POLICY_DENIED,
                    "narrative update skipped because the target stopped allowing cloud processing",
                    Some(provider.as_ref()),
                    Some(details),
                );
            }
        };

        // Every model call is outside any transaction; only validated drafts
        // survive to the commit attempt.
        let mut proposals: Vec<Vec<Proposal>> = Vec::with_capacity(plan.components.len());
        for (index, component) in plan.components.iter().enumerate() {
            if !component.call_model {
                proposals.push(Vec::new());
                let mut data = identity_data(Some(provider.as_ref()));
                data.insert("component_index".to_owned(), Value::from(index));
                data.insert(
                    "member_count".to_owned(),
                    Value::from(component.members.len()),
                );
                data.insert(
                    "eligible_count".to_owned(),
                    Value::from(component.eligible_count),
                );
                data.insert(
                    "reason".to_owned(),
                    Value::String("insufficient_eligible_items".to_owned()),
                );
                context.log(
                    "info",
                    "narrative_component_skipped",
                    "a narrative component was too small or had too few cloud-eligible items",
                    data,
                );
                continue;
            }
            // A standalone (target-only) component always asks for exactly one
            // narrative; a multi-item component keeps the stage setting.
            let component_narratives = if component.standalone {
                1
            } else {
                max_narratives
            };
            let messages = narrative_messages(
                &plan.target,
                component,
                component_narratives,
                max_items,
                max_purpose_chars,
                context.ai_output_language,
                context.ui_locale,
            );
            // The narrative stage exposes exactly one controlled submission
            // tool; the model text is never parsed.
            let tool = submit_narratives_tool(
                component_narratives,
                max_items,
                max_purpose_chars,
                component.standalone,
            );
            let reply = match provider.chat_with_required_tool(&messages, &tool) {
                Ok(reply) => reply,
                Err(error) => {
                    let mut data = identity_data(Some(provider.as_ref()));
                    data.insert("component_index".to_owned(), Value::from(index));
                    data.insert(
                        "error_code".to_owned(),
                        Value::String(error.code().as_str().to_owned()),
                    );
                    context.log(
                        "warning",
                        "narrative_provider_error",
                        "the narrative model call failed",
                        data,
                    );
                    return Err(StageFailure::retryable(IwError::new(
                        error.code(),
                        "the narrative model call failed",
                    )));
                }
            };
            let drafts = match submission_arguments(&reply).and_then(|arguments| {
                validate_arguments(
                    &arguments,
                    &component.prompt_item_ids,
                    component_narratives,
                    max_items,
                    max_purpose_chars,
                )
            }) {
                Ok(drafts) => drafts,
                Err(error) => {
                    let mut data = identity_data(Some(provider.as_ref()));
                    data.insert("component_index".to_owned(), Value::from(index));
                    data.insert(
                        "error_code".to_owned(),
                        Value::String(error.code().as_str().to_owned()),
                    );
                    context.log(
                        "warning",
                        "narrative_invalid_output",
                        "narrative update rejected the model reply",
                        data,
                    );
                    // A missing submission tool call may be a provider glitch
                    // and is retried; a structural or semantic violation is
                    // final. Only the stable code and fixed message are
                    // recorded.
                    return Err(match error.code() {
                        ErrorCode::InvalidJson => StageFailure::retryable(error),
                        _ => StageFailure::fatal(error),
                    });
                }
            };
            proposals.push(drafts);
        }

        let commit = db.write(|transaction| -> Result<CommitDecision> {
            verify_current_attempt(transaction, job)?;
            let current = match build_plan(
                transaction,
                item_id,
                input_revision,
                &affected,
                context.remote_provider,
                max_items,
            ) {
                Ok(PlanBuild::Ready(current)) => current,
                Ok(PlanBuild::Superseded { .. } | PlanBuild::CloudDenied) => {
                    return Ok(CommitDecision::Conflict);
                }
                Err(error)
                    if matches!(
                        error.code(),
                        ErrorCode::ItemNotFound | ErrorCode::SecretNotSupported
                    ) =>
                {
                    return Ok(CommitDecision::Conflict);
                }
                Err(error) => return Err(error),
            };
            if current.snapshot_hash != plan.snapshot_hash {
                return Ok(CommitDecision::Conflict);
            }
            let report = reconcile(transaction, &current, &proposals)?;
            Ok(CommitDecision::Applied(report))
        });

        match commit {
            Ok(CommitDecision::Applied(report)) => {
                // A standalone call that produced no change is still a real
                // narrative pass; `no_relations` stays reserved for the
                // historical path with no relation and no standalone call.
                let outcome = if report.changed() {
                    OUTCOME_UPDATED
                } else if plan.relation_count == 0 && !plan.standalone {
                    OUTCOME_NO_RELATIONS
                } else {
                    OUTCOME_UNCHANGED
                };
                let mut data = identity_data(Some(provider.as_ref()));
                data.insert("outcome".to_owned(), Value::String(outcome.to_owned()));
                data.insert("standalone".to_owned(), Value::Bool(plan.standalone));
                data.insert("created_count".to_owned(), Value::from(report.created));
                data.insert("updated_count".to_owned(), Value::from(report.updated));
                data.insert("staled_count".to_owned(), Value::from(report.staled));
                data.insert("deleted_count".to_owned(), Value::from(report.deleted));
                data.insert(
                    "affected_item_count".to_owned(),
                    Value::from(plan.affected.len()),
                );
                data.insert(
                    "relation_count".to_owned(),
                    Value::from(plan.relation_count),
                );
                data.insert("input_revision".to_owned(), Value::from(input_revision));
                context.log(
                    "info",
                    "narrative_completed",
                    "narrative reconciliation completed",
                    data,
                );
                Ok(StageOutcome::completed(completed_result(
                    outcome,
                    &plan,
                    &report,
                    provider.as_ref(),
                    input_revision,
                )))
            }
            Ok(CommitDecision::Conflict) => {
                context.log(
                    "warning",
                    "narrative_revision_conflict",
                    "narrative update stopped because its input changed during the model call",
                    superseded_log_data(input_revision, input_revision, Some(provider.as_ref())),
                );
                Err(StageFailure::retryable(
                    IwError::new(
                        ErrorCode::RevisionConflict,
                        "the narrative input changed during the model call; no narrative was committed",
                    )
                    .with_detail("stage_id", self.definition.id.clone()),
                ))
            }
            Err(error) => Err(commit_failure(error)),
        }
    }
}

// ---------------------------------------------------------------------------
// skip path
// ---------------------------------------------------------------------------

/// Cloud policy facts safe to persist in a warning log.
struct CloudDetails<'a> {
    remote_provider: bool,
    allow_cloud: bool,
    cloud_policy: &'a str,
}

/// Mark every Agent narrative touching `affected` as `stale` without touching
/// its membership, then return `Skip(reason, ...)`.
fn finish_skip(
    context: &mut StageContext<'_>,
    item_id: ItemId,
    input_revision: u32,
    affected: &[ItemId],
    reason: &str,
    message: &str,
    provider: Option<&dyn ChatProvider>,
    cloud: Option<CloudDetails<'_>>,
) -> std::result::Result<StageOutcome, StageFailure> {
    let decision = context
        .db
        .write(|transaction| -> Result<StaleDecision> {
            verify_current_attempt(transaction, context.job)?;
            let Some(target) = repositories::get_item(transaction, item_id, true)? else {
                return Err(
                    IwError::item_not_found(item_id).with_detail("stage_id", "narrative_update")
                );
            };
            if target.deleted_at().is_some() {
                return Err(IwError::item_not_found(item_id)
                    .with_detail("deleted", true)
                    .with_detail("stage_id", "narrative_update"));
            }
            if target.security_level() == SecurityLevel::Secret {
                return Err(IwError::secret_not_supported(
                    "narrative update never sends secret items to a model",
                )
                .with_detail("stage_id", "narrative_update"));
            }
            if target.current_revision() != input_revision {
                return Ok(StaleDecision::Superseded {
                    actual_revision: target.current_revision(),
                });
            }
            let now = utc_now();
            let narratives = store::narratives_for_items(transaction, affected)?;
            let mut summaries = Vec::new();
            for mut narrative in narratives {
                if narrative.origin != ORIGIN_AGENT || narrative.status == STATUS_STALE {
                    continue;
                }
                store::set_narrative_status(transaction, &narrative.id, STATUS_STALE, now)?;
                narrative.status = STATUS_STALE.to_owned();
                narrative.updated_at = now;
                summaries.push(NarrativeSummary::from_narrative(&narrative));
            }
            Ok(StaleDecision::Marked(summaries))
        })
        .map_err(skip_failure)?;

    match decision {
        StaleDecision::Superseded { actual_revision } => {
            context.log(
                "info",
                "narrative_superseded",
                "narrative update stopped because the item changed before the skip was recorded",
                superseded_log_data(input_revision, actual_revision, provider),
            );
            Ok(StageOutcome::stop(
                REASON_SUPERSEDED,
                superseded_result(input_revision, actual_revision, provider),
            ))
        }
        StaleDecision::Marked(summaries) => {
            let mut data = identity_data(provider);
            data.insert("reason".to_owned(), Value::String(reason.to_owned()));
            data.insert(
                "affected_item_count".to_owned(),
                Value::from(affected.len()),
            );
            data.insert("staled_count".to_owned(), Value::from(summaries.len()));
            if let Some(cloud) = cloud {
                data.insert(
                    "remote_provider".to_owned(),
                    Value::Bool(cloud.remote_provider),
                );
                data.insert("allow_cloud".to_owned(), Value::Bool(cloud.allow_cloud));
                data.insert(
                    "cloud_policy".to_owned(),
                    Value::String(cloud.cloud_policy.to_owned()),
                );
            }
            context.log("warning", "narrative_skipped", message, data);
            Ok(StageOutcome {
                decision: StageDecision::Skip,
                result: skipped_result(reason, affected, &summaries, provider, input_revision),
            })
        }
    }
}

/// Outcome of the guarded skip transaction.
enum StaleDecision {
    /// The narratives touching the affected range were marked stale.
    Marked(Vec<NarrativeSummary>),
    /// The item moved on; nothing was written.
    Superseded { actual_revision: u32 },
}

// ---------------------------------------------------------------------------
// affected range
// ---------------------------------------------------------------------------

/// Read the current attempt's `relation_build` result and collect the affected
/// item ids. Without that stage result the current item is the whole scope.
fn affected_scope(connection: &Connection, job: &Job, item_id: ItemId) -> Result<Vec<ItemId>> {
    let mut ids: BTreeSet<ItemId> = BTreeSet::new();
    ids.insert(item_id);
    let job_id = job.id().to_string();
    if let Some(run) =
        store::find_stage_run(connection, &job_id, RELATION_STAGE_ID, job.attempts())?
    {
        if run.status == "succeeded" {
            if let Some(values) = run
                .result
                .get("affected_item_ids")
                .and_then(Value::as_array)
            {
                for value in values {
                    let Some(text) = value.as_str() else {
                        return Err(IwError::storage(
                            "relation_build affected_item_ids contains a non-string id",
                        ));
                    };
                    let parsed = ItemId::parse(text, "item_id").map_err(|_| {
                        IwError::storage(
                            "relation_build affected_item_ids contains an invalid item id",
                        )
                    })?;
                    ids.insert(parsed);
                }
            }
        }
    }
    Ok(ids.into_iter().collect())
}

// ---------------------------------------------------------------------------
// results and logs
// ---------------------------------------------------------------------------

fn completed_result(
    outcome: &str,
    plan: &NarrativePlan,
    report: &NarrativeReport,
    provider: &dyn ChatProvider,
    input_revision: u32,
) -> JsonMap {
    let mut result = identity_data(Some(provider));
    result.insert("outcome".to_owned(), Value::String(outcome.to_owned()));
    result.insert("standalone".to_owned(), Value::Bool(plan.standalone));
    result.insert(
        "relation_count".to_owned(),
        Value::from(plan.relation_count),
    );
    result.insert(
        "affected_item_ids".to_owned(),
        string_array(plan.affected.iter().map(ToString::to_string)),
    );
    result.insert(
        "narrative_ids".to_owned(),
        string_array(report.summaries.keys().cloned()),
    );
    result.insert(
        "narratives".to_owned(),
        Value::Array(
            report
                .summaries
                .values()
                .map(NarrativeSummary::to_value)
                .collect(),
        ),
    );
    result.insert("created_count".to_owned(), Value::from(report.created));
    result.insert("updated_count".to_owned(), Value::from(report.updated));
    result.insert("staled_count".to_owned(), Value::from(report.staled));
    result.insert("deleted_count".to_owned(), Value::from(report.deleted));
    result.insert("input_revision".to_owned(), Value::from(input_revision));
    result
}

fn skipped_result(
    reason: &str,
    affected: &[ItemId],
    summaries: &[NarrativeSummary],
    provider: Option<&dyn ChatProvider>,
    input_revision: u32,
) -> JsonMap {
    let mut result = identity_data(provider);
    result.insert(
        "outcome".to_owned(),
        Value::String(OUTCOME_SKIPPED.to_owned()),
    );
    result.insert("reason".to_owned(), Value::String(reason.to_owned()));
    result.insert(
        "affected_item_ids".to_owned(),
        string_array(affected.iter().map(ToString::to_string)),
    );
    let mut ids: Vec<String> = summaries.iter().map(|summary| summary.id.clone()).collect();
    ids.sort();
    result.insert("narrative_ids".to_owned(), string_array(ids));
    result.insert(
        "narratives".to_owned(),
        Value::Array(summaries.iter().map(NarrativeSummary::to_value).collect()),
    );
    result.insert("input_revision".to_owned(), Value::from(input_revision));
    result
}

fn superseded_result(
    input_revision: u32,
    actual_revision: u32,
    provider: Option<&dyn ChatProvider>,
) -> JsonMap {
    let mut result = identity_data(provider);
    result.insert(
        "outcome".to_owned(),
        Value::String(REASON_SUPERSEDED.to_owned()),
    );
    result.insert("input_revision".to_owned(), Value::from(input_revision));
    result.insert("actual_revision".to_owned(), Value::from(actual_revision));
    result
}

fn superseded_log_data(
    input_revision: u32,
    actual_revision: u32,
    provider: Option<&dyn ChatProvider>,
) -> JsonMap {
    let mut data = identity_data(provider);
    data.insert(
        "reason".to_owned(),
        Value::String(REASON_SUPERSEDED.to_owned()),
    );
    data.insert("input_revision".to_owned(), Value::from(input_revision));
    data.insert("actual_revision".to_owned(), Value::from(actual_revision));
    data
}

fn string_array(values: impl IntoIterator<Item = String>) -> Value {
    Value::Array(values.into_iter().map(Value::String).collect())
}

/// Provider/model identity safe for a result or log entry.
fn identity_data(provider: Option<&dyn ChatProvider>) -> JsonMap {
    let mut data = JsonMap::new();
    if let Some(provider) = provider {
        data.insert(
            "provider".to_owned(),
            Value::String(safe_identity(provider.provider_id(), MAX_PROVIDER_ID_CHARS)),
        );
        data.insert(
            "model".to_owned(),
            Value::String(safe_identity(provider.model(), MAX_MODEL_CHARS)),
        );
    }
    data
}

fn safe_identity(value: &str, maximum: usize) -> String {
    redact_sensitive(value, maximum)
}

// ---------------------------------------------------------------------------
// settings
// ---------------------------------------------------------------------------

fn max_narratives(settings: &crate::contracts::PipelineStageSetting) -> Result<usize> {
    let Some(value) = settings.options.get("max_narratives") else {
        return Ok(DEFAULT_MAX_NARRATIVES);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "max_narratives",
            "max_narratives must be an integer between 1 and 8",
        ));
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || !(1.0..=MAX_NARRATIVES_OPTION).contains(number)
    {
        return Err(IwError::validation(
            "max_narratives",
            "max_narratives must be an integer between 1 and 8",
        ));
    }
    Ok(*number as usize)
}

fn max_items(settings: &crate::contracts::PipelineStageSetting) -> Result<usize> {
    let Some(value) = settings.options.get("max_items") else {
        return Ok(DEFAULT_MAX_ITEMS);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "max_items",
            "max_items must be an integer between 2 and 50",
        ));
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || !(MIN_ITEMS_OPTION..=MAX_ITEMS_OPTION).contains(number)
    {
        return Err(IwError::validation(
            "max_items",
            "max_items must be an integer between 2 and 50",
        ));
    }
    Ok(*number as usize)
}

fn max_purpose_chars(settings: &crate::contracts::PipelineStageSetting) -> Result<usize> {
    let Some(value) = settings.options.get("max_purpose_chars") else {
        return Ok(DEFAULT_MAX_PURPOSE_CHARS);
    };
    let PipelineSettingValue::Number(number) = value else {
        return Err(IwError::validation(
            "max_purpose_chars",
            "max_purpose_chars must be an integer between 100 and 10000",
        ));
    };
    if !number.is_finite()
        || number.fract() != 0.0
        || !(MIN_PURPOSE_CHARS_OPTION..=MAX_PURPOSE_CHARS_OPTION).contains(number)
    {
        return Err(IwError::validation(
            "max_purpose_chars",
            "max_purpose_chars must be an integer between 100 and 10000",
        ));
    }
    Ok(*number as usize)
}

fn allow_cloud(settings: &crate::contracts::PipelineStageSetting) -> bool {
    matches!(
        settings.options.get("allow_cloud"),
        Some(PipelineSettingValue::Bool(true))
    )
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
            "the pipeline job attempt is no longer current; no narrative was committed",
        )
        .with_detail("job_id", job.id().to_string())
        .with_detail("expected_attempts", job.attempts())
        .with_detail("actual_attempts", current.attempts())
        .with_detail("status", current.status().as_str()));
    }
    Ok(())
}

/// Pre-model planning errors: a vanished/deleted/secret item is final, storage
/// and relation corruption stays retryable.
fn plan_failure(error: IwError) -> StageFailure {
    match error.code() {
        ErrorCode::ItemNotFound | ErrorCode::SecretNotSupported => StageFailure::fatal(error),
        _ => StageFailure::retryable(error),
    }
}

/// A lost attempt is final for this pass; a changed snapshot/revision is the
/// retryable `revision_conflict` produced by the caller; everything else is a
/// transparent retryable failure.
fn commit_failure(error: IwError) -> StageFailure {
    match error.code() {
        ErrorCode::JobStateError | ErrorCode::JobNotFound => StageFailure::fatal(error),
        _ => StageFailure::retryable(error),
    }
}

/// The skip-path transaction re-reads the subject: a vanished/deleted/secret
/// subject or a lost attempt is final, storage failures stay retryable.
fn skip_failure(error: IwError) -> StageFailure {
    match error.code() {
        ErrorCode::JobStateError
        | ErrorCode::JobNotFound
        | ErrorCode::ItemNotFound
        | ErrorCode::SecretNotSupported => StageFailure::fatal(error),
        _ => StageFailure::retryable(error),
    }
}
