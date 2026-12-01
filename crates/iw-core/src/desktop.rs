//! M7 desktop command wire layer.
//!
//! The Tauri shell keeps its pre-M7 command names and argument shapes. Every
//! data command calls one of the typed facades below on `spawn_blocking` and
//! returns an [`crate::dto`] value; those Rust definitions are the ts-rs source
//! for `desktop/src/bridge/generated`, so the desktop crate never maps
//! snake_case JSON itself.
//!
//! The facades are deliberately thin compositions of the existing use cases:
//! jobs use the durable queue, Agent/model/parsing/history calls delegate to the
//! M5/M4/Python-shaped typed wire facades and map that wire into the camelCase
//! DTO without a second JSON decode. No new business rule and no write outside
//! the existing use cases is added here.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Map, Value};

use iw_agent::DEFAULT_AGENT_LIMIT;
use iw_domain::enums::JobStatus;
use iw_domain::models::JsonMap;
use iw_domain::{ErrorCode, IwError, Result};
use iw_jobs::queue::JobQueue;
use iw_parsing::{
    build_parsing_status, load_settings, merge_settings, save_settings, ParsingEngineStatusPayload,
    ParsingSettings as DomainParsingSettings,
};
use iw_storage::paths::{read_bootstrap_data_dir, update_bootstrap_data_dir, DataDirSource};

use crate::core::IwCore;
use crate::dto::{
    AgentAskInput, AgentAskResult, AgentCancelResult, AgentRunPage, AgentRunStarted,
    AgentSessionDetail, AgentSessionList, AgentStartInput, BackgroundJob, JobCounts, ModelList,
    ModelListInput, ModelProbe, ModelProbeInput, ModelProviderInput, ModelProviderKeyInput,
    ModelProvidersPatch, ModelSettings, ParsingEngineStatus, ParsingSettings, ParsingStatus,
    StorageSettings, StorageSource,
};

impl IwCore {
    /// The desktop task-center page: newest jobs with optional status filter.
    ///
    /// `limit` is validated by the queue (1–500); the desktop command clamps it
    /// to its historical 1–200 page before calling this facade.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_jobs`].
    pub fn desktop_list_jobs(
        &self,
        status: Option<&str>,
        limit: u32,
    ) -> Result<Vec<BackgroundJob>> {
        let page = self.list_jobs(status, None, limit, 0)?;
        let jobs = page
            .get("jobs")
            .and_then(Value::as_array)
            .ok_or_else(|| IwError::internal("job list payload does not contain jobs"))?;
        jobs.iter().map(background_job_from_payload).collect()
    }

    /// Exact per-status counts for the desktop header badge.
    ///
    /// # Errors
    ///
    /// Storage failures from the six-state aggregate query.
    pub fn desktop_job_counts(&self) -> Result<JobCounts> {
        let counts = JobQueue::new(self.db_handle()).count_by_status()?;
        Ok(JobCounts {
            queued: counts.queued,
            running: counts.running,
            retry_wait: counts.retry_wait,
            succeeded: counts.succeeded,
            failed: counts.failed,
            cancelled: counts.cancelled,
        })
    }

    /// Cancel one durable job and return the updated task-center row.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::cancel_job`].
    pub fn desktop_cancel_job(&self, job_id: &str) -> Result<BackgroundJob> {
        background_job_from_payload(&self.cancel_job(job_id)?)
    }

    /// Retry one durable job and return the updated task-center row.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::retry_job`].
    pub fn desktop_retry_job(&self, job_id: &str) -> Result<BackgroundJob> {
        background_job_from_payload(&self.retry_job(job_id)?)
    }

    /// One non-streaming Agent question (`auto`, limit 8, read-only tools).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_ask`].
    pub fn desktop_agent_ask(&self, input: &AgentAskInput) -> Result<AgentAskResult> {
        let wire = self.agent_ask_wire(
            &input.question,
            input.session_id.as_deref(),
            crate::AgentMode::Auto,
            DEFAULT_AGENT_LIMIT,
            &BTreeSet::new(),
        )?;
        Ok(AgentAskResult::from(wire))
    }

    /// Start one streaming Agent run and return the immediate receipt.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_start`], plus `validation_error` for a
    /// supplied unknown `mode`.
    pub fn desktop_agent_start(&self, input: &AgentStartInput) -> Result<AgentRunStarted> {
        let mode = match input.mode.as_deref() {
            Some(raw) => crate::AgentMode::parse(raw)?,
            None => crate::AgentMode::Auto,
        };
        let limit = input.limit.unwrap_or(DEFAULT_AGENT_LIMIT);
        let wire =
            self.agent_start_wire(&input.question, input.session_id.as_deref(), mode, limit)?;
        Ok(AgentRunStarted::from(wire))
    }

    /// Read the incremental events after `cursor` and the terminal result.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_events`].
    pub fn desktop_agent_events(&self, run_id: &str, cursor: u64) -> Result<AgentRunPage> {
        Ok(AgentRunPage::from(self.agent_events_wire(run_id, cursor)?))
    }

    /// Ask a streaming run to stop.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::agent_cancel`].
    pub fn desktop_agent_cancel(&self, run_id: &str) -> Result<AgentCancelResult> {
        Ok(AgentCancelResult::from(self.agent_cancel_wire(run_id)?))
    }

    /// One page of persisted Agent sessions, newest first.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_agent_sessions`].
    pub fn desktop_list_agent_sessions(&self, limit: u32, offset: u32) -> Result<AgentSessionList> {
        Ok(AgentSessionList::from(
            self.list_agent_sessions_wire(limit, offset)?,
        ))
    }

    /// One persisted Agent session with its messages in sequence order.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::get_agent_session`].
    pub fn desktop_get_agent_session(&self, session_id: &str) -> Result<AgentSessionDetail> {
        Ok(AgentSessionDetail::from(
            self.get_agent_session_wire(session_id)?,
        ))
    }

    /// Safe multi-provider model settings (never a credential).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::model_settings`].
    pub fn desktop_model_settings(&self) -> Result<ModelSettings> {
        Ok(ModelSettings::from(self.model_settings_wire()?))
    }

    /// Replace the provider list/active provider and return the new settings.
    ///
    /// The typed patch is converted into the snake_case request the existing
    /// use case already validates; the key is never part of this DTO.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::save_model_providers`].
    pub fn desktop_save_model_providers(
        &self,
        patch: &ModelProvidersPatch,
    ) -> Result<ModelSettings> {
        let providers: Vec<Value> = patch.providers.iter().map(model_provider_value).collect();
        let request = json!({
            "providers": providers,
            "active_provider": patch.active_provider,
        });
        Ok(ModelSettings::from(
            self.save_model_providers_wire(&request)?,
        ))
    }

    /// Write or clear one provider's write-only credential and return settings.
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::update_model_provider_key`].
    pub fn desktop_update_model_provider_key(
        &self,
        input: &ModelProviderKeyInput,
    ) -> Result<ModelSettings> {
        let request = model_key_patch_value(input);
        Ok(ModelSettings::from(
            self.update_model_provider_key_wire(&request)?,
        ))
    }

    /// Discover a provider's models from the settings draft (read-only).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::list_models`].
    pub fn desktop_list_models(&self, input: &ModelListInput) -> Result<ModelList> {
        let options = model_list_options(input);
        Ok(ModelList::from(self.list_models_wire(Some(&options))?))
    }

    /// Send one tiny chat request with the settings draft (read-only).
    ///
    /// # Errors
    ///
    /// The same errors as [`IwCore::test_model`].
    pub fn desktop_test_model(&self, input: &ModelProbeInput) -> Result<ModelProbe> {
        let options = model_probe_options(input);
        Ok(ModelProbe::from(self.test_model_wire(Some(&options))?))
    }

    /// The running data directory plus a pending locator change.
    ///
    /// The running directory never moves: `configured_data_dir` is re-read from
    /// `bootstrap.json` on every call, exactly like the legacy facade, and
    /// `restart_required` reports a pending move.
    ///
    /// # Errors
    ///
    /// `data_directory_error` when the locator cannot be read.
    pub fn desktop_storage_settings(&self) -> Result<StorageSettings> {
        let resolution = self.storage_resolution();
        let data_dir = self.data_dir();
        let default_data_dir = resolution.default_data_dir();
        let configured = read_bootstrap_data_dir(default_data_dir)?
            .unwrap_or_else(|| default_data_dir.to_path_buf());
        let can_update = resolution.can_update();
        Ok(StorageSettings {
            data_dir: path_text(data_dir),
            default_data_dir: path_text(default_data_dir),
            configured_data_dir: path_text(&configured),
            source: storage_source(resolution.source()),
            can_update,
            restart_required: can_update && configured != data_dir,
        })
    }

    /// Write only the bootstrap locator; the running core stays put.
    ///
    /// # Errors
    ///
    /// `storage_update_forbidden` when the startup source outranks the locator
    /// (explicit input or environment), `validation_error` for an invalid path,
    /// plus locator filesystem errors.
    pub fn desktop_update_storage_settings(&self, data_dir: &str) -> Result<StorageSettings> {
        if !self.storage_resolution().can_update() {
            return Err(IwError::new(
                ErrorCode::StorageUpdateForbidden,
                "data directory is overridden by the startup source",
            )
            .with_detail("source", self.storage_resolution().source().as_str()));
        }
        if data_dir.trim().is_empty() {
            return Err(IwError::validation(
                "data_dir",
                "data_dir must not be empty",
            ));
        }
        update_bootstrap_data_dir(Path::new(data_dir))?;
        self.desktop_storage_settings()
    }

    /// Persisted OCR/ASR settings (no engine probing, no command execution).
    ///
    /// # Errors
    ///
    /// `storage_error` when the settings row cannot be read at all.
    pub fn desktop_parsing_settings(&self) -> Result<ParsingSettings> {
        let settings = load_settings(self.db())?;
        Ok(parsing_settings_dto(&settings))
    }

    /// Persist the full nine-field OCR/ASR settings and return the new values.
    ///
    /// Engine modes are validated by `iw-parsing` (the retired Python ASR modes
    /// are rejected with `validation_error`); a failed validation writes
    /// nothing. The desktop pool reloads settings per job, so the change applies
    /// to the next job without restarting the app.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid field, plus storage failures.
    pub fn desktop_update_parsing_settings(
        &self,
        settings: &ParsingSettings,
    ) -> Result<ParsingSettings> {
        let current = load_settings(self.db())?;
        let patch = parsing_settings_patch(settings);
        let merged = merge_settings(&current, &patch)?;
        save_settings(self.db(), &merged)?;
        Ok(parsing_settings_dto(&merged))
    }

    /// Persisted settings plus OCR/ASR availability for the settings page.
    ///
    /// # Errors
    ///
    /// Settings/read errors and engine construction failures from
    /// [`build_parsing_status`].
    pub fn desktop_parsing_status(&self) -> Result<ParsingStatus> {
        let settings = load_settings(self.db())?;
        let payload = build_parsing_status(&settings)?;
        Ok(ParsingStatus {
            settings: parsing_settings_dto(&payload.settings),
            ocr: parsing_engine_status_dto(payload.ocr),
            asr: parsing_engine_status_dto(payload.asr),
        })
    }
}

/// Convert one typed engine status into the desktop DTO.
fn parsing_engine_status_dto(status: ParsingEngineStatusPayload) -> ParsingEngineStatus {
    ParsingEngineStatus {
        mode: status.mode,
        engine: status.engine,
        available: status.available,
        detail: status.detail,
    }
}

/// Build the task-center row from one `Job.to_dict()` payload.
///
/// `item_id` is `""` for the four `memory_*` maintenance jobs (the payload's
/// nullable item id); the desktop DTO historically required a string, so the
/// empty sentinel keeps that wire shape without inventing an item.
pub(crate) fn background_job_from_payload(payload: &Value) -> Result<BackgroundJob> {
    let status_text = required_text(payload, "status")?;
    let status = JobStatus::parse(&status_text, "status")
        .map_err(|_| IwError::internal("job payload contains an unknown status"))?;
    Ok(BackgroundJob {
        id: required_text(payload, "id")?,
        item_id: payload
            .get("item_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        item_title: optional_text(payload, "item_title"),
        job_type: required_text(payload, "type")?,
        status,
        progress: u8::try_from(
            payload
                .get("progress")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(100),
        )
        .unwrap_or(100),
        attempts: u32::try_from(payload.get("attempts").and_then(Value::as_u64).unwrap_or(0))
            .unwrap_or(u32::MAX),
        max_attempts: u32::try_from(
            payload
                .get("max_attempts")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        )
        .unwrap_or(u32::MAX),
        error_code: optional_text(payload, "error_code"),
        error_message: optional_text(payload, "error_message"),
        created_at: required_text(payload, "created_at")?,
        updated_at: required_text(payload, "updated_at")?,
        started_at: optional_text(payload, "started_at"),
        finished_at: optional_text(payload, "finished_at"),
        next_attempt_at: optional_text(payload, "next_attempt_at"),
    })
}

fn required_text(payload: &Value, key: &str) -> Result<String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| IwError::internal(format!("job payload is missing {key}")))
}

fn optional_text(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The snake_case provider object accepted by `save_model_providers`.
fn model_provider_value(provider: &ModelProviderInput) -> Value {
    json!({
        "id": provider.id,
        "label": provider.label,
        "kind": provider.kind.as_str(),
        "model": provider.model,
        "enabled_models": provider.enabled_models,
        "base_url": provider.base_url,
        "api_key_env": provider.api_key_env,
    })
}

/// The write-only key patch; `api_key` never leaves this request object.
fn model_key_patch_value(input: &ModelProviderKeyInput) -> Value {
    let mut fields = Map::new();
    fields.insert(
        "provider_id".to_owned(),
        Value::String(input.provider_id.clone()),
    );
    if let Some(api_key) = &input.api_key {
        fields.insert("api_key".to_owned(), Value::String(api_key.clone()));
    }
    if let Some(clear) = input.clear_api_key {
        fields.insert("clear_api_key".to_owned(), Value::Bool(clear));
    }
    Value::Object(fields)
}

/// The read-only model discovery options; present fields only.
fn model_list_options(input: &ModelListInput) -> Value {
    let mut fields = Map::new();
    insert_optional(&mut fields, "provider_id", &input.provider_id);
    insert_optional(&mut fields, "provider", &input.provider);
    insert_optional(&mut fields, "base_url", &input.base_url);
    insert_optional(&mut fields, "api_key_env", &input.api_key_env);
    insert_optional(&mut fields, "api_key", &input.api_key);
    Value::Object(fields)
}

/// The read-only connection-test options; present fields only.
fn model_probe_options(input: &ModelProbeInput) -> Value {
    let mut fields = Map::new();
    insert_optional(&mut fields, "provider_id", &input.provider_id);
    insert_optional(&mut fields, "provider", &input.provider);
    insert_optional(&mut fields, "model", &input.model);
    insert_optional(&mut fields, "base_url", &input.base_url);
    insert_optional(&mut fields, "api_key_env", &input.api_key_env);
    insert_optional(&mut fields, "api_key", &input.api_key);
    Value::Object(fields)
}

fn insert_optional(fields: &mut Map<String, Value>, key: &str, value: &Option<String>) {
    if let Some(value) = value {
        fields.insert(key.to_owned(), Value::String(value.clone()));
    }
}

/// Convert the frozen domain settings into the desktop DTO.
fn parsing_settings_dto(settings: &DomainParsingSettings) -> ParsingSettings {
    ParsingSettings {
        ocr_engine: settings.ocr_engine().to_owned(),
        tesseract_path: settings.tesseract_path().to_owned(),
        ocr_languages: settings.ocr_languages().to_owned(),
        windows_ocr_language: settings.windows_ocr_language().to_owned(),
        asr_engine: settings.asr_engine().to_owned(),
        asr_command: settings.asr_command().to_owned(),
        asr_model: settings.asr_model().to_owned(),
        asr_language: settings.asr_language().to_owned(),
        faster_whisper_model: settings.faster_whisper_model().to_owned(),
    }
}

/// Convert the desktop DTO into the snake_case settings patch.
fn parsing_settings_patch(settings: &ParsingSettings) -> JsonMap {
    let mut patch = Map::new();
    for (key, value) in [
        ("ocr_engine", &settings.ocr_engine),
        ("tesseract_path", &settings.tesseract_path),
        ("ocr_languages", &settings.ocr_languages),
        ("windows_ocr_language", &settings.windows_ocr_language),
        ("asr_engine", &settings.asr_engine),
        ("asr_command", &settings.asr_command),
        ("asr_model", &settings.asr_model),
        ("asr_language", &settings.asr_language),
        ("faster_whisper_model", &settings.faster_whisper_model),
    ] {
        patch.insert(key.to_owned(), Value::String(value.clone()));
    }
    patch
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn storage_source(source: DataDirSource) -> StorageSource {
    match source {
        DataDirSource::Explicit => StorageSource::Explicit,
        DataDirSource::Environment => StorageSource::Environment,
        DataDirSource::Settings => StorageSource::Settings,
        DataDirSource::Default => StorageSource::Default,
    }
}
