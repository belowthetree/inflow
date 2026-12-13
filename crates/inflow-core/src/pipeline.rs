//! Pipeline settings, task details and narrative reads exposed by the facade.
//!
//! This module only maps the frozen `inflow-pipeline` contracts onto the wire DTOs
//! and composes their existing reads/writes. It owns no business rule: strict
//! validation lives in `inflow_pipeline::settings`, execution in `PipelineHandler`
//! and narrative membership in `inflow_pipeline::store`.
//!
//! ## Safe mapping
//!
//! * a persisted run's `settings_json` is decoded explicitly: an unreadable
//!   snapshot is an `internal` error instead of being replaced by a default;
//! * timestamps are RFC 3339 UTC strings (the same microsecond format the other
//!   task-center payloads use);
//! * stage results and log data are already sanitised by the pipeline store and
//!   are passed through as `JsonMap`; no credential ever enters this layer.

use chrono::{DateTime, SecondsFormat, Utc};

use inflow_domain::ids::{ItemId, JobId};
use inflow_domain::{IwError, Result};
use inflow_pipeline::settings as pipeline_settings;
use inflow_pipeline::store;
use inflow_pipeline::{
    ItemRelation, Narrative, PipelineLogEntry, PipelineOptionDefinition, PipelineOptionKind,
    PipelineRegistry, PipelineSettingValue, PipelineSettings, PipelineSettingsView,
    PipelineStageRun, PipelineStageSetting, StageDefinition,
};
use inflow_storage::db::Db;

use crate::core::IwCore;
use crate::dto::{
    JobDetails, NarrativeSummary, PipelineLogEntryDetails,
    PipelineOptionDefinition as PipelineOptionDefinitionDto,
    PipelineOptionKind as PipelineOptionKindDto, PipelineRunDetails,
    PipelineSettingValue as PipelineSettingValueDto, PipelineSettings as PipelineSettingsDto,
    PipelineSettingsView as PipelineSettingsViewDto,
    PipelineStageDefinition as PipelineStageDefinitionDto, PipelineStageRunDetails,
    PipelineStageSetting as PipelineStageSettingDto,
};

/// Load the persisted pipeline settings for the worker/settings page.
///
/// Delegates to `inflow_pipeline::settings::load_settings`, whose settings contract
/// now decodes option values through a custom `Deserialize` that keeps working
/// when another dependency enables `serde_json/arbitrary_precision`. A missing
/// row means the defaults; corruption fails closed there.
pub(crate) fn load_pipeline_settings(
    db: &Db,
    definitions: &[StageDefinition],
) -> Result<PipelineSettings> {
    pipeline_settings::load_settings(db, definitions)
}

/// Decode one persisted settings snapshot for the task-details projection.
///
/// Any structural or contract error is `None`; [`run_details`] turns that into
/// an explicit `internal` error instead of fabricating defaults.
fn decode_settings_json(raw: &str) -> Option<PipelineSettings> {
    serde_json::from_str(raw).ok()
}

impl IwCore {
    /// The persisted pipeline settings plus every declared stage definition.
    ///
    /// Corrupt stored settings are rendered fail-closed (the pipeline and every
    /// stage disabled), never as a permissive default. Both the settings and the
    /// definitions come from the built-in registry, so the settings page always
    /// sees the same three ordered stages the worker will execute.
    ///
    /// # Errors
    ///
    /// `storage_error` when the settings row cannot be read at all, plus a
    /// built-in registry construction failure (a programming error, never user
    /// input).
    pub fn desktop_pipeline_settings(&self) -> Result<PipelineSettingsViewDto> {
        let registry = PipelineRegistry::builtin()?;
        let definitions = registry.definitions();
        let settings = load_pipeline_settings(self.db(), &definitions)?;
        Ok(settings_view_dto(PipelineSettingsView {
            settings,
            definitions,
        }))
    }

    /// Strictly validate, persist and return the resulting settings view.
    ///
    /// An unknown version/stage/option, a duplicate or missing stage and a value
    /// of the wrong kind or range are rejected with `validation_error` and
    /// nothing is written. The returned view is re-read after the save, so the
    /// caller sees exactly the persisted canonical form.
    ///
    /// # Errors
    ///
    /// The validation errors of `inflow_pipeline::settings::save_settings`, plus
    /// storage failures.
    pub fn desktop_update_pipeline_settings(
        &self,
        settings: &PipelineSettingsDto,
    ) -> Result<PipelineSettingsViewDto> {
        let registry = PipelineRegistry::builtin()?;
        let definitions = registry.definitions();
        let stored = settings_from_dto(settings);
        pipeline_settings::save_settings(self.db(), &stored, &definitions)?;
        let settings = load_pipeline_settings(self.db(), &definitions)?;
        Ok(settings_view_dto(PipelineSettingsView {
            settings,
            definitions,
        }))
    }

    /// One durable job plus its optional pipeline projection.
    ///
    /// Works for every job type: a job without a `pipeline_runs` row returns
    /// `pipeline = null`. The job read and the pipeline snapshot each contain only
    /// committed state; run/stages/logs share one `Db::snapshot`. Reading details
    /// never retries, executes or re-calls a model.
    ///
    /// # Errors
    ///
    /// `validation_error` for a malformed id, `job_not_found` for an unknown job,
    /// `internal` when the persisted run settings cannot be decoded, plus
    /// storage failures.
    pub fn desktop_job_details(&self, job_id: &str) -> Result<JobDetails> {
        let job_id = JobId::parse(job_id, "job_id")?;
        let canonical = job_id.to_string();
        let payload = self.get_job(&canonical)?;
        let job = crate::desktop::background_job_from_payload(&payload)?;
        let snapshot = self
            .db()
            .snapshot(|connection| store::load_snapshot(connection, &canonical))?;
        let pipeline = snapshot.map(run_details).transpose()?;
        Ok(JobDetails { job, pipeline })
    }

    /// One page of narratives, most recently updated first.
    ///
    /// `limit` is validated by `inflow_pipeline::store` (1–200). Narratives only
    /// carry item ids; callers read the item bodies through the normal item
    /// facade.
    ///
    /// # Errors
    ///
    /// `validation_error` for a limit outside 1–200, plus storage failures.
    pub fn list_narratives(&self, limit: u32, offset: u32) -> Result<Vec<Narrative>> {
        self.db()
            .snapshot(|connection| store::list_narratives(connection, limit, offset))
    }

    /// Every narrative that contains `item_id`, most recently updated first.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "item_id"`) for a malformed id,
    /// plus storage failures.
    pub fn narratives_for_item(&self, item_id: &str) -> Result<Vec<Narrative>> {
        narratives_for_item(self.db(), item_id)
    }

    /// Every narrative that contains `item_id`, most recently updated first.
    ///
    /// The desktop projection maps every `Narrative` field onto
    /// [`NarrativeSummary`]; no row is filtered and a malformed id keeps the
    /// store's `validation_error`. An unknown (but well-formed) item id is a
    /// normal empty result: narratives only carry membership, never a foreign
    /// key to the item table.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "item_id"`) for a malformed id,
    /// plus storage failures.
    pub fn desktop_narratives_for_item(&self, item_id: &str) -> Result<Vec<NarrativeSummary>> {
        Ok(self
            .narratives_for_item(item_id)?
            .into_iter()
            .map(narrative_summary)
            .collect())
    }

    /// One page of narratives projected onto the desktop wire DTO.
    ///
    /// A thin composition of [`IwCore::list_narratives`] and the shared
    /// [`narrative_summary`] mapping, so the paged read and the per-item read
    /// cannot drift apart. The page keeps the store's `updated_at DESC` order,
    /// `limit` is validated by the store (1–200) and reading never rebuilds a
    /// narrative or calls a model — narratives only carry membership and the
    /// item bodies are read through the normal item facade.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "limit"`) for a limit outside
    /// 1–200, plus storage failures.
    pub fn desktop_list_narratives(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<NarrativeSummary>> {
        Ok(self
            .list_narratives(limit, offset)?
            .into_iter()
            .map(narrative_summary)
            .collect())
    }

    /// Every relation that has `item_id` on either end, ordered `from, to, id`.
    ///
    /// Relations only carry item ids, kinds, scores and evidence; the item
    /// bodies stay behind the normal item facade. The read is a single storage
    /// snapshot and never triggers a rebuild.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "item_id"`) for a malformed id,
    /// plus storage failures.
    pub fn relations_for_item(&self, item_id: &str) -> Result<Vec<ItemRelation>> {
        relations_for_item(self.db(), item_id)
    }
}

/// Every narrative that contains `item_id`, most recently updated first.
///
/// This is the free-function body of [`IwCore::narratives_for_item`] so the
/// agent `InfoPort` adapter in [`crate::agent`] reuses the exact read instead of
/// re-implementing it: one storage snapshot, no write, no rebuild and no model
/// call. A malformed id keeps the store's `validation_error`; a well-formed but
/// unknown id is a normal empty result.
///
/// # Errors
///
/// `validation_error` (`details["field"] = "item_id"`) for a malformed id, plus
/// storage failures.
pub(crate) fn narratives_for_item(db: &Db, item_id: &str) -> Result<Vec<Narrative>> {
    let item_id = ItemId::parse(item_id, "item_id")?;
    db.snapshot(|connection| store::narratives_for_item(connection, item_id))
}

/// Every relation that has `item_id` on either end, ordered `from, to, id`.
///
/// This is the free-function body of [`IwCore::relations_for_item`]; the agent
/// adapter shares it so tool reads and facade reads can never drift apart.
///
/// # Errors
///
/// `validation_error` (`details["field"] = "item_id"`) for a malformed id, plus
/// storage failures.
pub(crate) fn relations_for_item(db: &Db, item_id: &str) -> Result<Vec<ItemRelation>> {
    let item_id = ItemId::parse(item_id, "item_id")?;
    db.snapshot(|connection| store::relations_for_item(connection, item_id))
}

/// Map one persisted narrative onto the desktop wire projection.
///
/// The stored narrative owns all values and nothing is derived here, so the DTO
/// is a faithful copy plus the shared RFC 3339 timestamp format. `item_ids`
/// keeps the store's membership order.
fn narrative_summary(narrative: Narrative) -> NarrativeSummary {
    NarrativeSummary {
        id: narrative.id,
        title: narrative.title,
        purpose_key: narrative.purpose_key,
        purpose: narrative.purpose,
        summary: narrative.summary,
        status: narrative.status,
        origin: narrative.origin,
        algorithm_version: narrative.algorithm_version,
        revision: narrative.revision,
        item_ids: narrative.item_ids,
        created_at: timestamp(narrative.created_at),
        updated_at: timestamp(narrative.updated_at),
    }
}

fn settings_view_dto(view: PipelineSettingsView) -> PipelineSettingsViewDto {
    PipelineSettingsViewDto {
        settings: settings_dto(view.settings),
        definitions: view.definitions.iter().map(stage_definition_dto).collect(),
    }
}

fn settings_dto(settings: PipelineSettings) -> PipelineSettingsDto {
    PipelineSettingsDto {
        version: settings.version,
        enabled: settings.enabled,
        stages: settings.stages.iter().map(stage_setting_dto).collect(),
    }
}

fn stage_setting_dto(stage: &PipelineStageSetting) -> PipelineStageSettingDto {
    PipelineStageSettingDto {
        id: stage.id.clone(),
        enabled: stage.enabled,
        options: stage
            .options
            .iter()
            .map(|(key, value)| (key.clone(), setting_value_dto(value)))
            .collect(),
    }
}

fn setting_value_dto(value: &PipelineSettingValue) -> PipelineSettingValueDto {
    match value {
        PipelineSettingValue::Bool(value) => PipelineSettingValueDto::Bool(*value),
        PipelineSettingValue::Number(value) => PipelineSettingValueDto::Number(*value),
        PipelineSettingValue::Text(value) => PipelineSettingValueDto::Text(value.clone()),
    }
}

fn stage_definition_dto(definition: &StageDefinition) -> PipelineStageDefinitionDto {
    PipelineStageDefinitionDto {
        id: definition.id.clone(),
        name: definition.name.clone(),
        description: definition.description.clone(),
        ordinal: definition.ordinal,
        options: definition
            .options
            .iter()
            .map(option_definition_dto)
            .collect(),
    }
}

fn option_definition_dto(option: &PipelineOptionDefinition) -> PipelineOptionDefinitionDto {
    PipelineOptionDefinitionDto {
        key: option.key.clone(),
        label: option.label.clone(),
        description: option.description.clone(),
        kind: option_kind_dto(option.kind),
        default: setting_value_dto(&option.default),
        min: option.min,
        max: option.max,
    }
}

fn option_kind_dto(kind: PipelineOptionKind) -> PipelineOptionKindDto {
    match kind {
        PipelineOptionKind::Boolean => PipelineOptionKindDto::Boolean,
        PipelineOptionKind::Integer => PipelineOptionKindDto::Integer,
        PipelineOptionKind::Number => PipelineOptionKindDto::Number,
        PipelineOptionKind::Text => PipelineOptionKindDto::Text,
    }
}

fn settings_from_dto(settings: &PipelineSettingsDto) -> PipelineSettings {
    PipelineSettings {
        version: settings.version,
        enabled: settings.enabled,
        stages: settings
            .stages
            .iter()
            .map(|stage| PipelineStageSetting {
                id: stage.id.clone(),
                enabled: stage.enabled,
                options: stage
                    .options
                    .iter()
                    .map(|(key, value)| (key.clone(), setting_value_from_dto(value)))
                    .collect(),
            })
            .collect(),
    }
}

fn setting_value_from_dto(value: &PipelineSettingValueDto) -> PipelineSettingValue {
    match value {
        PipelineSettingValueDto::Bool(value) => PipelineSettingValue::Bool(*value),
        PipelineSettingValueDto::Number(value) => PipelineSettingValue::Number(*value),
        PipelineSettingValueDto::Text(value) => PipelineSettingValue::Text(value.clone()),
    }
}

fn run_details(snapshot: store::PipelineRunSnapshot) -> Result<PipelineRunDetails> {
    let run = snapshot.run;
    let settings = decode_settings_json(&run.settings_json).ok_or_else(|| {
        IwError::internal("the persisted pipeline settings snapshot is not readable")
            .with_detail("job_id", run.job_id.clone())
    })?;
    let stage_names = stage_names();
    Ok(PipelineRunDetails {
        job_id: run.job_id,
        item_id: run.item_id,
        input_revision: run.input_revision,
        status: run.status,
        current_stage: run.current_stage,
        outcome: run.outcome,
        settings: settings_dto(settings),
        error_code: run.error_code,
        error_message: run.error_message,
        created_at: timestamp(run.created_at),
        updated_at: timestamp(run.updated_at),
        started_at: optional_timestamp(run.started_at),
        finished_at: optional_timestamp(run.finished_at),
        stages: snapshot
            .stage_runs
            .into_iter()
            .map(|stage_run| stage_run_details(stage_run, &stage_names))
            .collect(),
        logs: snapshot.logs.into_iter().map(log_entry_details).collect(),
    })
}

/// Display name of a stage the built-in registry no longer knows.
///
/// A historical id must never be rendered as if it were a display name.
const UNNAMED_STAGE: &str = "未命名工序";

/// The frozen built-in display names, keyed by stable stage id.
fn stage_names() -> std::collections::BTreeMap<String, String> {
    inflow_pipeline::registry::builtin_definitions()
        .into_iter()
        .map(|definition| (definition.id, definition.name))
        .collect()
}

/// Project the formal display name of one persisted stage id.
fn stage_display_name(
    stage_names: &std::collections::BTreeMap<String, String>,
    stage_id: &str,
) -> String {
    stage_names
        .get(stage_id)
        .cloned()
        .unwrap_or_else(|| UNNAMED_STAGE.to_owned())
}

fn stage_run_details(
    run: PipelineStageRun,
    stage_names: &std::collections::BTreeMap<String, String>,
) -> PipelineStageRunDetails {
    PipelineStageRunDetails {
        id: run.id,
        stage_name: stage_display_name(stage_names, &run.stage_id),
        stage_id: run.stage_id,
        attempt: run.attempt,
        ordinal: run.ordinal,
        status: run.status,
        decision: run.decision,
        result: run.result,
        error_code: run.error_code,
        error_message: run.error_message,
        started_at: optional_timestamp(run.started_at),
        finished_at: optional_timestamp(run.finished_at),
        duration_ms: run.duration_ms,
    }
}

fn log_entry_details(entry: PipelineLogEntry) -> PipelineLogEntryDetails {
    PipelineLogEntryDetails {
        id: entry.id,
        stage_run_id: entry.stage_run_id,
        stage_id: entry.stage_id,
        attempt: entry.attempt,
        level: entry.level,
        event: entry.event,
        message: entry.message,
        data: entry.data,
        created_at: timestamp(entry.created_at),
    }
}

fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, false)
}

fn optional_timestamp(value: Option<DateTime<Utc>>) -> Option<String> {
    value.map(timestamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_domain::models::JsonMap;
    use inflow_pipeline::registry::builtin_definitions;

    fn run_with_settings(settings_json: String) -> store::PipelineRunSnapshot {
        let now = Utc::now();
        store::PipelineRunSnapshot {
            run: inflow_pipeline::PipelineRun {
                job_id: "job-1".to_owned(),
                item_id: "item-1".to_owned(),
                input_revision: 3,
                status: "succeeded".to_owned(),
                current_stage: None,
                outcome: Some("completed".to_owned()),
                settings_json,
                error_code: None,
                error_message: None,
                created_at: now,
                updated_at: now,
                started_at: Some(now),
                finished_at: Some(now),
            },
            stage_runs: vec![inflow_pipeline::PipelineStageRun {
                id: "stage-1".to_owned(),
                job_id: "job-1".to_owned(),
                stage_id: "relation_build".to_owned(),
                attempt: 1,
                ordinal: 20,
                status: "succeeded".to_owned(),
                decision: Some("continue".to_owned()),
                result: JsonMap::new(),
                error_code: None,
                error_message: None,
                started_at: Some(now),
                finished_at: Some(now),
                duration_ms: Some(5),
                input_fingerprint: None,
                created_at: now,
            }],
            logs: vec![inflow_pipeline::PipelineLogEntry {
                id: 7,
                job_id: "job-1".to_owned(),
                stage_run_id: Some("stage-1".to_owned()),
                stage_id: Some("relation_build".to_owned()),
                attempt: 1,
                level: "info".to_owned(),
                event: "stage_completed".to_owned(),
                message: "ok".to_owned(),
                data: JsonMap::new(),
                created_at: now,
            }],
        }
    }

    #[test]
    fn settings_mapping_round_trips_the_canonical_wire_form() {
        let definitions = builtin_definitions();
        let canonical = inflow_pipeline::settings::default_settings(&definitions);
        let wire = settings_dto(canonical.clone());
        assert_eq!(wire.stages.len(), 5);
        assert_eq!(wire.stages[0].id, "semantic_classification");
        assert_eq!(
            settings_from_dto(&wire),
            inflow_pipeline::settings::validate_settings(&canonical, &definitions)
                .expect("the defaults are valid")
        );

        let view = settings_view_dto(PipelineSettingsView {
            settings: canonical,
            definitions: definitions.clone(),
        });
        assert_eq!(view.definitions.len(), 5);
        assert_eq!(view.definitions[1].ordinal, 20);
        assert_eq!(
            view.definitions[1].options[0].kind,
            PipelineOptionKindDto::Number
        );
        // `relation_build` declares `min_score`, `max_candidates` and the three
        // semantic-channel options (T4.2).
        assert_eq!(view.settings.stages[1].options.len(), 5);
        assert_eq!(
            view.settings.stages[1].options.get("semantic_weight"),
            Some(&PipelineSettingValueDto::Number(0.0)),
            "the semantic channel is off by default"
        );
    }

    #[test]
    fn run_details_map_results_logs_and_rfc3339_timestamps() {
        let definitions = builtin_definitions();
        let settings = inflow_pipeline::settings::default_settings(&definitions);
        let encoded = serde_json::to_string(&settings).expect("encode the settings snapshot");
        let decoded = decode_settings_json(&encoded).expect("decode the settings snapshot");
        assert_eq!(decoded, settings);
        let details = run_details(run_with_settings(encoded)).expect("map the run");
        assert_eq!(details.job_id, "job-1");
        assert_eq!(details.input_revision, 3);
        assert_eq!(details.status, "succeeded");
        assert_eq!(details.outcome.as_deref(), Some("completed"));
        assert_eq!(details.stages.len(), 1);
        assert_eq!(details.stages[0].duration_ms, Some(5));
        assert_eq!(details.stages[0].ordinal, 20);
        assert_eq!(
            details.stages[0].stage_name, "动态关联",
            "the stage title is the built-in Chinese name, not the id"
        );
        assert_eq!(details.logs.len(), 1);
        assert_eq!(details.logs[0].stage_id.as_deref(), Some("relation_build"));
        assert!(chrono::DateTime::parse_from_rfc3339(&details.created_at).is_ok());
        assert_eq!(details.settings, settings_dto(settings));
    }

    #[test]
    fn stage_names_project_the_frozen_chinese_names_and_fall_back_for_unknown_ids() {
        let names = stage_names();
        assert_eq!(
            [
                "semantic_classification",
                "relation_build",
                "narrative_update",
                "semantic_index",
                "folder_synthesis",
            ]
            .map(|id| stage_display_name(&names, id)),
            [
                "Agent 语义分类".to_owned(),
                "动态关联".to_owned(),
                "叙事更新".to_owned(),
                "语义实体索引".to_owned(),
                "文件夹语义解读".to_owned(),
            ]
        );
        // The registry is the single source: every built-in id matches its name.
        for definition in builtin_definitions() {
            assert_eq!(stage_display_name(&names, &definition.id), definition.name);
        }

        // A persisted historical id is never rendered as a display name.
        let definitions = builtin_definitions();
        let settings = inflow_pipeline::settings::default_settings(&definitions);
        let encoded = serde_json::to_string(&settings).expect("encode the settings snapshot");
        let mut snapshot = run_with_settings(encoded);
        snapshot.stage_runs[0].stage_id = "legacy_unknown_stage".to_owned();
        let details = run_details(snapshot).expect("map the run");
        assert_eq!(details.stages[0].stage_id, "legacy_unknown_stage");
        assert_eq!(details.stages[0].stage_name, "未命名工序");
        assert_ne!(details.stages[0].stage_name, details.stages[0].stage_id);
    }

    #[test]
    fn narrative_summary_maps_every_field_and_the_microsecond_rfc3339_time() {
        use chrono::{Duration, TimeZone};

        let created = Utc
            .with_ymd_and_hms(2024, 5, 6, 7, 8, 9)
            .single()
            .expect("a valid timestamp")
            + Duration::microseconds(123_456);
        let updated = Utc
            .with_ymd_and_hms(2024, 5, 7, 8, 9, 10)
            .single()
            .expect("a valid timestamp");
        let narrative = Narrative {
            id: "11111111-1111-4111-8111-111111111111".to_owned(),
            title: "项目用途".to_owned(),
            purpose_key: "software_project".to_owned(),
            purpose: "跟踪项目用途".to_owned(),
            summary: "索引与正文共同描述项目。".to_owned(),
            status: "active".to_owned(),
            origin: "pipeline".to_owned(),
            algorithm_version: 3,
            revision: 7,
            item_ids: vec![
                "22222222-2222-4222-8222-222222222222".to_owned(),
                "33333333-3333-4333-8333-333333333333".to_owned(),
            ],
            created_at: created,
            updated_at: updated,
        };

        assert_eq!(
            narrative_summary(narrative),
            NarrativeSummary {
                id: "11111111-1111-4111-8111-111111111111".to_owned(),
                title: "项目用途".to_owned(),
                purpose_key: "software_project".to_owned(),
                purpose: "跟踪项目用途".to_owned(),
                summary: "索引与正文共同描述项目。".to_owned(),
                status: "active".to_owned(),
                origin: "pipeline".to_owned(),
                algorithm_version: 3,
                revision: 7,
                item_ids: vec![
                    "22222222-2222-4222-8222-222222222222".to_owned(),
                    "33333333-3333-4333-8333-333333333333".to_owned(),
                ],
                created_at: "2024-05-06T07:08:09.123456+00:00".to_owned(),
                updated_at: "2024-05-07T08:09:10.000000+00:00".to_owned(),
            }
        );
    }

    #[test]
    fn unreadable_run_settings_are_an_explicit_internal_error() {
        let error = run_details(run_with_settings("not-json".to_owned()))
            .expect_err("an unreadable snapshot must not fall back to defaults");
        assert_eq!(error.code(), inflow_domain::ErrorCode::InternalError);
        assert_eq!(error.details()["job_id"], "job-1");
    }

    #[test]
    fn wire_pipeline_settings_deserialize_under_arbitrary_precision() {
        // `inflow-parsing` enables serde_json/arbitrary_precision in this graph: the
        // custom `Deserialize` for the wire value must still see a plain number.
        let raw = r#"{
            "version": 1,
            "enabled": true,
            "stages": [{
                "id": "semantic_classification",
                "enabled": true,
                "options": {
                    "max_tags": 5,
                    "allow_cloud": false,
                    "note": "plain text"
                }
            }]
        }"#;
        let settings: PipelineSettingsDto =
            serde_json::from_str(raw).expect("the wire settings must decode");
        assert_eq!(settings.stages.len(), 1);
        let options = &settings.stages[0].options;
        assert_eq!(options["max_tags"], PipelineSettingValueDto::Number(5.0));
        assert_eq!(options["allow_cloud"], PipelineSettingValueDto::Bool(false));
        assert_eq!(
            options["note"],
            PipelineSettingValueDto::Text("plain text".to_owned())
        );

        // A value outside the frozen union is rejected without echoing it.
        let bad = r#"{"version":1,"enabled":true,"stages":[{
            "id":"semantic_classification","enabled":true,
            "options":{"leak-marker":{"nested":"leak-marker"}}
        }]}"#;
        let error = serde_json::from_str::<PipelineSettingsDto>(bad)
            .expect_err("an object option value is rejected");
        let rendered = error.to_string();
        assert!(!rendered.contains("leak-marker"), "{rendered}");
        assert!(rendered.contains("boolean, number or string"), "{rendered}");
    }

    #[test]
    fn persisted_pipeline_settings_load_round_trip_and_fail_closed() {
        let dir = inflow_testkit::TempDataDir::new();
        let db = Db::open(dir.join("infoworld.db")).expect("open a test database");
        let definitions = builtin_definitions();

        // Missing row: the defaults, exactly like the pipeline crate.
        assert_eq!(
            load_pipeline_settings(&db, &definitions).expect("default settings"),
            inflow_pipeline::settings::default_settings(&definitions)
        );

        let mut changed = inflow_pipeline::settings::default_settings(&definitions);
        changed.enabled = false;
        changed.stages[1].enabled = false;
        changed.stages[0]
            .options
            .insert("max_tags".to_owned(), PipelineSettingValue::Number(5.0));
        pipeline_settings::save_settings(&db, &changed, &definitions).expect("save settings");
        let loaded = load_pipeline_settings(&db, &definitions).expect("load settings");
        assert_eq!(loaded, changed);
        assert_eq!(
            loaded.stages[0].options["max_tags"],
            PipelineSettingValue::Number(5.0)
        );

        // A corrupt stored row is rendered fail-closed (never a permissive
        // default), and a structurally valid but invalid payload follows the
        // same policy.
        db.write(|transaction| {
            transaction
                .execute(
                    "UPDATE app_metadata SET value = '{bad json' WHERE key = 'pipeline_settings'",
                    [],
                )
                .map(|_| ())
                .map_err(|error| {
                    inflow_domain::IwError::storage(format!("corrupt settings: {error}"))
                })
        })
        .expect("corrupt the stored settings");
        let fail_closed = load_pipeline_settings(&db, &definitions).expect("fail-closed settings");
        assert_eq!(
            fail_closed,
            inflow_pipeline::settings::fail_closed_settings(&definitions)
        );
    }

    fn capture_input(text: &str, title: &str) -> crate::dto::CaptureTextInput {
        crate::dto::CaptureTextInput {
            text: text.to_owned(),
            title: Some(title.to_owned()),
            item_type: None,
            security_level: None,
            source_app: None,
            metadata: None,
            cloud_policy: None,
        }
    }

    #[test]
    fn relations_for_item_reads_both_endpoints_and_rejects_bad_ids() {
        let dir = inflow_testkit::TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open the core");

        let error = core
            .relations_for_item("not-an-id")
            .expect_err("malformed id");
        assert_eq!(error.code(), inflow_domain::ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "item_id");
        let unknown = ItemId::new_v7().to_string();
        assert!(core
            .relations_for_item(&unknown)
            .expect("an unknown item has no relations")
            .is_empty());

        let first = core
            .capture_text(capture_input("关联测试正文甲。", "关联甲"))
            .expect("capture the first note");
        let second = core
            .capture_text(capture_input("关联测试正文乙。", "关联乙"))
            .expect("capture the second note");
        let mut endpoints = [first.item.id.clone(), second.item.id.clone()];
        endpoints.sort();
        let now = Utc::now();
        let relation = ItemRelation {
            id: "11111111-1111-4111-8111-111111111111".to_owned(),
            from_item_id: endpoints[0].clone(),
            to_item_id: endpoints[1].clone(),
            kind: "related_to".to_owned(),
            origin: "pipeline".to_owned(),
            score: 0.6,
            evidence: JsonMap::new(),
            source_revision: 1,
            created_at: now,
            updated_at: now,
        };
        core.db()
            .write(|transaction| store::insert_relation(transaction, &relation))
            .expect("insert the relation");

        let from_first = core
            .relations_for_item(&first.item.id)
            .expect("relations for the first endpoint");
        assert_eq!(from_first.len(), 1);
        assert_eq!(from_first[0].from_item_id, endpoints[0]);
        assert_eq!(from_first[0].to_item_id, endpoints[1]);
        let from_second = core
            .relations_for_item(&second.item.id)
            .expect("relations for the second endpoint");
        assert_eq!(from_second.len(), 1);
        assert_eq!(from_second[0].id, relation.id);
    }
}
