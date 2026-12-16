//! Frozen public contracts shared by the runner, built-in stages and facades.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use inflow_domain::models::JsonMap;
use inflow_domain::{AiOutputLanguage, IwError, Locale, Result};
use inflow_jobs::models::Job;
use inflow_rag::{ChatProvider, EmbeddingProvider};
use inflow_storage::Db;
use serde::{Deserialize, Serialize};

pub const PIPELINE_SETTINGS_VERSION: u32 = 1;
pub const PIPELINE_ALGORITHM_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineOptionKind {
    Boolean,
    Integer,
    Number,
    Text,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PipelineSettingValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

impl<'de> Deserialize<'de> for PipelineSettingValue {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Bool(value) => Ok(Self::Bool(value)),
            serde_json::Value::Number(value) => value
                .as_f64()
                .filter(|number| number.is_finite())
                .map(Self::Number)
                .ok_or_else(|| serde::de::Error::custom("pipeline option number is not finite")),
            serde_json::Value::String(value) => Ok(Self::Text(value)),
            _ => Err(serde::de::Error::custom(
                "pipeline option must be a boolean, number or string",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineOptionDefinition {
    pub key: String,
    pub label: String,
    pub description: String,
    pub kind: PipelineOptionKind,
    pub default: PipelineSettingValue,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub ordinal: u32,
    pub options: Vec<PipelineOptionDefinition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineStageSetting {
    pub id: String,
    pub enabled: bool,
    pub options: BTreeMap<String, PipelineSettingValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineSettings {
    pub version: u32,
    pub enabled: bool,
    pub stages: Vec<PipelineStageSetting>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineSettingsView {
    pub settings: PipelineSettings,
    pub definitions: Vec<StageDefinition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageDecision {
    Continue,
    Skip,
    Stop,
}

impl StageDecision {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Skip => "skip",
            Self::Stop => "stop",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StageOutcome {
    pub decision: StageDecision,
    pub result: JsonMap,
}

impl StageOutcome {
    #[must_use]
    pub fn completed(result: JsonMap) -> Self {
        Self {
            decision: StageDecision::Continue,
            result,
        }
    }

    #[must_use]
    pub fn skipped(reason: &str) -> Self {
        Self {
            decision: StageDecision::Skip,
            result: inflow_domain::models::JsonMap::from_iter([(
                "reason".to_owned(),
                serde_json::Value::String(reason.to_owned()),
            )]),
        }
    }

    #[must_use]
    pub fn stop(reason: &str, result: JsonMap) -> Self {
        let mut result = result;
        result.insert(
            "reason".to_owned(),
            serde_json::Value::String(reason.to_owned()),
        );
        Self {
            decision: StageDecision::Stop,
            result,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StageFailure {
    pub error: IwError,
    pub retryable: bool,
}

impl StageFailure {
    #[must_use]
    pub fn retryable(error: IwError) -> Self {
        Self {
            error,
            retryable: true,
        }
    }

    #[must_use]
    pub fn fatal(error: IwError) -> Self {
        Self {
            error,
            retryable: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PipelineLogDraft {
    pub level: String,
    pub event: String,
    pub message: String,
    pub data: JsonMap,
}

/// Trusted inputs supplied by the runner. Stage implementations cannot select
/// another job, revision, provider or persisted setting.
pub struct StageContext<'a> {
    pub db: &'a Db,
    pub job: &'a Job,
    pub stage_run_id: &'a str,
    pub input_revision: u32,
    pub settings: &'a PipelineStageSetting,
    pub provider: Option<Arc<dyn ChatProvider>>,
    /// Embedding provider injected by the core for stages that derive vectors
    /// (currently `semantic_index`). `None` means "not configured"; a stage must
    /// skip instead of failing the pipeline.
    pub embedder: Option<Arc<dyn EmbeddingProvider>>,
    pub remote_provider: bool,
    pub ai_output_language: AiOutputLanguage,
    pub ui_locale: Locale,
    pub(crate) logs: Vec<PipelineLogDraft>,
}

impl<'a> StageContext<'a> {
    #[must_use]
    pub fn new(
        db: &'a Db,
        job: &'a Job,
        stage_run_id: &'a str,
        input_revision: u32,
        settings: &'a PipelineStageSetting,
        provider: Option<Arc<dyn ChatProvider>>,
        remote_provider: bool,
    ) -> Self {
        Self {
            db,
            job,
            stage_run_id,
            input_revision,
            settings,
            provider,
            embedder: None,
            remote_provider,
            ai_output_language: AiOutputLanguage::default(),
            ui_locale: Locale::default(),
            logs: Vec::new(),
        }
    }

    pub fn log(&mut self, level: &str, event: &str, message: &str, data: JsonMap) {
        self.logs.push(PipelineLogDraft {
            level: level.to_owned(),
            event: event.to_owned(),
            message: message.to_owned(),
            data,
        });
    }
}

/// Checkpoint policy controlling whether a prior attempt's `succeeded`/`continue`
/// stage output may be reused when inputs, configuration and upstream state match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageCheckpointPolicy {
    /// Always run this stage on every attempt.
    AlwaysRun,
    /// Allow reusing a prior `succeeded`/`continue` stage row whose computed
    /// 64-hex fingerprint matches `(stage_id, stage_version, input_revision,
    /// upstream_chain, config_hash, input_hash)`.
    Reusable {
        stage_version: u32,
        config_hash: String,
        input_hash: String,
    },
}

pub trait PipelineStage: Send + Sync {
    fn definition(&self) -> &StageDefinition;
    fn execute(
        &self,
        context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure>;

    /// Declare whether this stage's prior `continue` output can be checkpointed
    /// and reused across retry attempts. Defaults to [`StageCheckpointPolicy::AlwaysRun`].
    fn checkpoint_policy(&self, _context: &StageContext<'_>) -> StageCheckpointPolicy {
        StageCheckpointPolicy::AlwaysRun
    }

    /// Re-verify whether a matching prior checkpoint row is still safe to reuse.
    fn can_reuse_checkpoint(
        &self,
        _context: &StageContext<'_>,
        _prior: &PipelineStageRun,
    ) -> inflow_domain::Result<bool> {
        Ok(true)
    }

    /// Project a stage result into a retry-stable value for downstream
    /// `upstream_chain` checkpoint hashing without changing persisted `result_json`.
    fn upstream_checkpoint_output(&self, result: &JsonMap) -> serde_json::Value {
        serde_json::Value::Object(result.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineRun {
    pub job_id: String,
    pub item_id: String,
    pub input_revision: u32,
    pub status: String,
    pub current_stage: Option<String>,
    pub outcome: Option<String>,
    pub settings_json: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineStageRun {
    pub id: String,
    pub job_id: String,
    pub stage_id: String,
    pub attempt: u32,
    pub ordinal: u32,
    pub status: String,
    pub decision: Option<String>,
    pub result: JsonMap,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_fingerprint: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineLogEntry {
    pub id: u64,
    pub job_id: String,
    pub stage_run_id: Option<String>,
    pub stage_id: Option<String>,
    pub attempt: u32,
    pub level: String,
    pub event: String,
    pub message: String,
    pub data: JsonMap,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemRelation {
    pub id: String,
    pub from_item_id: String,
    pub to_item_id: String,
    pub kind: String,
    pub origin: String,
    pub score: f64,
    pub evidence: JsonMap,
    pub source_revision: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Narrative {
    pub id: String,
    pub title: String,
    pub purpose_key: String,
    pub purpose: String,
    pub summary: String,
    pub status: String,
    pub origin: String,
    pub algorithm_version: u32,
    pub revision: u32,
    pub item_ids: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Shared validation for stage-produced optional human-readable text.
pub fn bounded_text(value: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            field,
            format!("{field} must not be empty"),
        ));
    }
    if cleaned.chars().count() > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be at most {maximum} characters"),
        ));
    }
    Ok(cleaned.to_owned())
}
