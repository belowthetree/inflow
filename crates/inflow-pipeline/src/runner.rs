//! Transactional pipeline runner (T1).
//!
//! [`PipelineRunner`] executes one already claimed `process_pipeline` job. Every
//! write is committed in its own short `BEGIN IMMEDIATE` transaction that first
//! re-reads the row from `jobs` and refuses to write unless the job is still
//! `running` with exactly the attempt number this runner was given. That is the
//! guard against two workers — or a worker whose lease was reclaimed — writing
//! an old result over a newer attempt.
//!
//! ## Projection
//!
//! * one `pipeline_runs` row per job, moved `running -> succeeded|failed` with
//!   `outcome = completed|stopped|no_work|failed`;
//! * one `pipeline_stage_runs` row per `(stage, attempt)`, moved
//!   `running -> succeeded|skipped|failed|interrupted`;
//! * `pipeline_logs` entries for every stage result and for attempt recovery.
//!
//! A stage's `Continue` succeeds and proceeds, `Skip` records a skipped stage
//! and proceeds, `Stop` succeeds the current stage, marks every later stage
//! `skipped(upstream_stop)` and finishes the run as `stopped`. A
//! [`StageFailure`] records `failed` for the current stage, marks later stages
//! `skipped(upstream_failure)` and finishes the run as `failed` before the
//! failure is returned unchanged (so `retryable` reaches the queue). Stages
//! disabled in settings produce `skipped` rows instead of running.
//!
//! ## Recovery
//!
//! Before a new attempt runs it marks every leftover `running` stage row as
//! `interrupted` and writes one `stage_interrupted` warning per row. If the run
//! already finished `succeeded` (the projection is ahead of the job row), the
//! runner converges without repeating any stage side effect. On retry
//! attempts (`attempt > 1`), stages with [`StageCheckpointPolicy::Reusable`]
//! reuse a prior-attempt (`attempt < current_attempt`) `succeeded`/`continue`
//! row when the SHA-256 `input_fingerprint` matches the current stage version,
//! revision, upstream output chain, config and inputs, and
//! [`PipelineStage::can_reuse_checkpoint`] confirms; same-attempt rows and
//! `AlwaysRun` stages still re-execute.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, Transaction};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::models::JsonMap;
use inflow_domain::validate::utc_now;
use inflow_domain::Result as IwResult;
use inflow_domain::{AiOutputLanguage, ErrorCode, IwError, Locale};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_rag::ChatProvider;
use inflow_storage::db::Db;

use crate::contracts::{
    PipelineLogDraft, PipelineRun, PipelineStageRun, PipelineStageSetting, StageCheckpointPolicy,
    StageContext, StageDecision, StageDefinition, StageFailure, StageOutcome,
};
use crate::registry::PipelineRegistry;
use crate::store;

const RUN_RUNNING: &str = "running";
const RUN_SUCCEEDED: &str = "succeeded";
const RUN_FAILED: &str = "failed";

const STAGE_RUNNING: &str = "running";
const STAGE_SUCCEEDED: &str = "succeeded";
const STAGE_SKIPPED: &str = "skipped";
const STAGE_FAILED: &str = "failed";

const REASON_PIPELINE_DISABLED: &str = "pipeline_disabled";
const REASON_NO_STAGES: &str = "no_stages";
const REASON_STAGE_DISABLED: &str = "stage_disabled";
const REASON_NOT_CONFIGURED: &str = "not_configured";
const REASON_UPSTREAM_STOP: &str = "upstream_stop";
const REASON_UPSTREAM_FAILURE: &str = "upstream_failure";

/// How a completed runner pass ended. The persisted `pipeline_runs.outcome`
/// carries the same information; this value is convenient for callers/tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineOutcome {
    /// At least one stage ran (or had already run) and the pipeline converged.
    Completed,
    /// A stage stopped the pipeline; later stages were skipped.
    Stopped,
    /// There was nothing to execute: the pipeline is disabled, the registry is
    /// empty, or every registered stage is disabled/not configured.
    NoWork,
}

/// Executes `process_pipeline` jobs against one registry/settings snapshot.
#[derive(Clone)]
pub struct PipelineRunner {
    db: Arc<Db>,
    queue: JobQueue,
    registry: PipelineRegistry,
    settings: crate::contracts::PipelineSettings,
    provider: Option<Arc<dyn ChatProvider>>,
    embedder: Option<Arc<dyn inflow_rag::EmbeddingProvider>>,
    remote_provider: bool,
    ai_output_language: AiOutputLanguage,
    ui_locale: Locale,
}

impl PipelineRunner {
    /// Build a runner over `db`.
    ///
    /// Settings are expected to be a validated or fail-closed value (for example
    /// from [`crate::settings::load_settings`]); the runner's tolerance is
    /// limited to a stage missing from the settings snapshot (recorded as
    /// `skipped(not_configured)`, never executed with guessed options).
    #[must_use]
    pub fn new(
        db: Arc<Db>,
        registry: PipelineRegistry,
        settings: crate::contracts::PipelineSettings,
        provider: Option<Arc<dyn ChatProvider>>,
        remote_provider: bool,
    ) -> Self {
        let queue = JobQueue::new(Arc::clone(&db));
        Self::with_queue(db, queue, registry, settings, provider, remote_provider)
    }

    /// Build a runner that reports progress through `queue` (the queue that
    /// claimed the job) instead of a fresh handle over the same database.
    ///
    /// [`PipelineHandler`](crate::handler::PipelineHandler) uses this so
    /// `update_progress` always targets the job's own ledger connection.
    #[must_use]
    pub fn with_queue(
        db: Arc<Db>,
        queue: JobQueue,
        registry: PipelineRegistry,
        settings: crate::contracts::PipelineSettings,
        provider: Option<Arc<dyn ChatProvider>>,
        remote_provider: bool,
    ) -> Self {
        Self {
            db,
            queue,
            registry,
            settings,
            provider,
            embedder: None,
            remote_provider,
            ai_output_language: AiOutputLanguage::default(),
            ui_locale: Locale::default(),
        }
    }

    /// Inject the embedding provider used by stages that derive vectors.
    ///
    /// This is a builder instead of a constructor argument so the existing
    /// pipeline call sites (and tests that do not need vectors) stay source
    /// compatible. A `None` embedder makes `semantic_index` skip cleanly.
    #[must_use]
    pub fn with_embedder(
        mut self,
        embedder: Option<Arc<dyn inflow_rag::EmbeddingProvider>>,
    ) -> Self {
        self.embedder = embedder;
        self
    }

    /// Configure the AI output language policy and fallback interface locale.
    #[must_use]
    pub fn with_language(
        mut self,
        ai_output_language: AiOutputLanguage,
        ui_locale: Locale,
    ) -> Self {
        self.ai_output_language = ai_output_language;
        self.ui_locale = ui_locale;
        self
    }

    /// Execute one claimed job and persist its pipeline projection.
    ///
    /// # Errors
    ///
    /// Returns the [`StageFailure`] of the first failing stage unchanged (the
    /// stage row and run already record the safe code/message). Infrastructure
    /// failures are returned as retryable failures, while a lost attempt or a
    /// no-longer-running job is a fatal `job_state_error` and nothing from the
    /// stale attempt is committed.
    pub fn execute(&self, job: &Job) -> std::result::Result<PipelineOutcome, StageFailure> {
        let (item_id, input_revision) = job_context(job)?;
        let job_id = job.id().to_string();
        let attempt = job.attempts();
        let definitions = self.registry.definitions();

        // Convergence: a finished run means this job's side effects already
        // happened. Do not execute a stage again.
        if let Some(run) = self.read_run(&job_id)? {
            if run.status == RUN_SUCCEEDED {
                return Ok(outcome_from_run(&run));
            }
        }

        if let Some(outcome) = self.begin_attempt(job, &job_id, &item_id, input_revision)? {
            return Ok(outcome);
        }

        if !self.settings.enabled {
            self.finish_no_work(
                job,
                &job_id,
                &definitions,
                attempt,
                REASON_PIPELINE_DISABLED,
            )?;
            return Ok(PipelineOutcome::NoWork);
        }
        if definitions.is_empty() {
            self.finish_no_work(job, &job_id, &definitions, attempt, REASON_NO_STAGES)?;
            return Ok(PipelineOutcome::NoWork);
        }

        let total = definitions.len();
        let mut did_work = false;
        let mut upstream_chain = checkpoint_hash(&serde_json::json!({
            "job_id": job_id,
            "input_revision": input_revision,
        }))
        .map_err(infrastructure_failure)?;

        for (index, definition) in definitions.iter().enumerate() {
            let Some(setting) = self.setting_for(&definition.id) else {
                self.record_skipped(job, &job_id, definition, attempt, REASON_NOT_CONFIGURED)?;
                upstream_chain = next_upstream_chain(
                    &upstream_chain,
                    &definition.id,
                    REASON_NOT_CONFIGURED,
                    &Value::Object(JsonMap::new()),
                )
                .map_err(infrastructure_failure)?;
                continue;
            };
            if !setting.enabled {
                self.record_skipped(job, &job_id, definition, attempt, REASON_STAGE_DISABLED)?;
                upstream_chain = next_upstream_chain(
                    &upstream_chain,
                    &definition.id,
                    REASON_STAGE_DISABLED,
                    &Value::Object(JsonMap::new()),
                )
                .map_err(infrastructure_failure)?;
                continue;
            }

            let Some(stage) = self.registry.stage(&definition.id) else {
                // The definition came from this registry, so this is a
                // programming error rather than user input; fail closed.
                return Err(StageFailure::fatal(IwError::internal(
                    "pipeline registry lost a stage definition",
                )));
            };

            let mut probe_ctx = StageContext::new(
                self.db.as_ref(),
                job,
                "",
                input_revision,
                setting,
                self.provider.clone(),
                self.remote_provider,
            );
            probe_ctx.embedder = self.embedder.clone();
            probe_ctx.ai_output_language = self.ai_output_language;
            probe_ctx.ui_locale = self.ui_locale;
            let checkpoint_fingerprint = match stage.checkpoint_policy(&probe_ctx) {
                StageCheckpointPolicy::AlwaysRun => None,
                StageCheckpointPolicy::Reusable {
                    stage_version,
                    config_hash,
                    input_hash,
                } => Some(
                    compute_stage_fingerprint(
                        &definition.id,
                        stage_version,
                        input_revision,
                        &upstream_chain,
                        &config_hash,
                        &input_hash,
                    )
                    .map_err(infrastructure_failure)?,
                ),
            };

            if attempt > 1 {
                if let Some(fingerprint) = checkpoint_fingerprint.as_deref() {
                    let prior = self
                        .db
                        .read(|connection| {
                            store::find_reusable_stage_run(
                                connection,
                                &job_id,
                                &definition.id,
                                attempt,
                                fingerprint,
                            )
                        })
                        .map_err(infrastructure_failure)?;
                    if let Some(prior) = prior {
                        if stage
                            .can_reuse_checkpoint(&probe_ctx, &prior)
                            .map_err(infrastructure_failure)?
                        {
                            self.persist_stage_reused(
                                job,
                                &job_id,
                                definition,
                                attempt,
                                &prior,
                                fingerprint,
                            )?;
                            did_work = true;
                            let projected = stage.upstream_checkpoint_output(&prior.result);
                            upstream_chain = next_upstream_chain(
                                &upstream_chain,
                                &definition.id,
                                StageDecision::Continue.as_str(),
                                &projected,
                            )
                            .map_err(infrastructure_failure)?;
                            self.report_progress(job, index + 1, total)?;
                            continue;
                        }
                    }
                }
            }

            let stage_run = self.start_stage(job, &job_id, definition, attempt)?;
            let mut context = StageContext::new(
                self.db.as_ref(),
                job,
                &stage_run.id,
                input_revision,
                setting,
                self.provider.clone(),
                self.remote_provider,
            );
            context.embedder = self.embedder.clone();
            context.ai_output_language = self.ai_output_language;
            context.ui_locale = self.ui_locale;
            let outcome = stage.execute(&mut context);
            match outcome {
                Ok(outcome) => {
                    did_work = true;
                    match outcome.decision {
                        StageDecision::Continue => {
                            self.persist_stage_completed(
                                job,
                                &job_id,
                                &stage_run,
                                attempt,
                                &outcome,
                                checkpoint_fingerprint.as_deref(),
                                &context.logs,
                            )?;
                            let projected = stage.upstream_checkpoint_output(&outcome.result);
                            upstream_chain = next_upstream_chain(
                                &upstream_chain,
                                &definition.id,
                                StageDecision::Continue.as_str(),
                                &projected,
                            )
                            .map_err(infrastructure_failure)?;
                        }
                        StageDecision::Skip => {
                            self.persist_stage_skipped(
                                job,
                                &job_id,
                                &stage_run,
                                attempt,
                                &outcome,
                                &context.logs,
                            )?;
                            let projected = stage.upstream_checkpoint_output(&outcome.result);
                            upstream_chain = next_upstream_chain(
                                &upstream_chain,
                                &definition.id,
                                StageDecision::Skip.as_str(),
                                &projected,
                            )
                            .map_err(infrastructure_failure)?;
                        }
                        StageDecision::Stop => {
                            self.stop_pipeline(
                                job,
                                &job_id,
                                &definitions[index + 1..],
                                &stage_run,
                                attempt,
                                &outcome,
                                &context.logs,
                            )?;
                            return Ok(PipelineOutcome::Stopped);
                        }
                    }
                }
                Err(failure) => {
                    let safe_failure = self.fail_pipeline(
                        job,
                        &job_id,
                        &definitions[index + 1..],
                        &stage_run,
                        attempt,
                        &failure,
                        &context.logs,
                    )?;
                    return Err(safe_failure);
                }
            }

            self.report_progress(job, index + 1, total)?;
        }

        let outcome = if did_work {
            PipelineOutcome::Completed
        } else {
            PipelineOutcome::NoWork
        };
        self.finish_converged(job, &job_id, attempt, outcome)?;
        Ok(outcome)
    }

    // ------------------------------------------------------------------
    // reads and attempt lifecycle
    // ------------------------------------------------------------------

    fn read_run(&self, job_id: &str) -> std::result::Result<Option<PipelineRun>, StageFailure> {
        self.db
            .read(|connection| store::get_run(connection, job_id))
            .map_err(infrastructure_failure)
    }

    fn find_stage_run(
        &self,
        job_id: &str,
        stage_id: &str,
        attempt: u32,
    ) -> std::result::Result<Option<PipelineStageRun>, StageFailure> {
        self.db
            .read(|connection| store::find_stage_run(connection, job_id, stage_id, attempt))
            .map_err(infrastructure_failure)
    }

    fn setting_for(&self, stage_id: &str) -> Option<&PipelineStageSetting> {
        self.settings
            .stages
            .iter()
            .find(|stage| stage.id == stage_id)
    }

    /// Create or reopen the run and reconcile leftover `running` stage rows.
    ///
    /// Returns `Some(outcome)` when the stored run had already succeeded, in
    /// which case the method performed no writes.
    fn begin_attempt(
        &self,
        job: &Job,
        job_id: &str,
        item_id: &str,
        input_revision: u32,
    ) -> std::result::Result<Option<PipelineOutcome>, StageFailure> {
        let now = utc_now();
        let settings_json = serde_json::to_string(&self.settings).map_err(|error| {
            infrastructure_failure(IwError::internal(format!(
                "failed to encode the pipeline settings snapshot: {error}"
            )))
        })?;

        self.db
            .write(|transaction| -> IwResult<Option<PipelineOutcome>> {
                verify_current_attempt(transaction, job)?;
                if let Some(existing) = store::get_run(transaction, job_id)? {
                    if existing.status == RUN_SUCCEEDED {
                        return Ok(Some(outcome_from_run(&existing)));
                    }
                    let mut run = existing;
                    run.item_id = item_id.to_owned();
                    run.input_revision = input_revision;
                    run.status = RUN_RUNNING.to_owned();
                    run.current_stage = None;
                    run.outcome = None;
                    run.settings_json = settings_json.clone();
                    run.error_code = None;
                    run.error_message = None;
                    run.updated_at = now;
                    run.finished_at = None;
                    if run.started_at.is_none() {
                        run.started_at = Some(now);
                    }
                    store::update_run(transaction, &run)?;
                } else {
                    let run = PipelineRun {
                        job_id: job_id.to_owned(),
                        item_id: item_id.to_owned(),
                        input_revision,
                        status: RUN_RUNNING.to_owned(),
                        current_stage: None,
                        outcome: None,
                        settings_json,
                        error_code: None,
                        error_message: None,
                        created_at: now,
                        updated_at: now,
                        started_at: Some(now),
                        finished_at: None,
                    };
                    store::insert_run(transaction, &run)?;
                }

                let interrupted = store::interrupt_running_stage_runs(transaction, job_id, now)?;
                for run in &interrupted {
                    let mut data = JsonMap::new();
                    data.insert(
                        "stage_id".to_owned(),
                        serde_json::Value::String(run.stage_id.clone()),
                    );
                    data.insert("attempt".to_owned(), serde_json::Value::from(run.attempt));
                    let draft = PipelineLogDraft {
                        level: "warning".to_owned(),
                        event: "stage_interrupted".to_owned(),
                        message: "a leftover running stage attempt was marked interrupted"
                            .to_owned(),
                        data,
                    };
                    store::insert_log(
                        transaction,
                        job_id,
                        Some(&run.id),
                        run.attempt,
                        &draft,
                        now,
                    )?;
                }
                Ok(None)
            })
            .map_err(infrastructure_failure)
    }

    fn start_stage(
        &self,
        job: &Job,
        job_id: &str,
        definition: &StageDefinition,
        attempt: u32,
    ) -> std::result::Result<PipelineStageRun, StageFailure> {
        let now = utc_now();
        let existing = self.find_stage_run(job_id, &definition.id, attempt)?;
        self.db
            .write(|transaction| -> IwResult<PipelineStageRun> {
                verify_current_attempt(transaction, job)?;
                let run = match existing {
                    Some(mut run) => {
                        run.ordinal = definition.ordinal;
                        run.status = STAGE_RUNNING.to_owned();
                        run.decision = None;
                        run.result = JsonMap::new();
                        run.error_code = None;
                        run.error_message = None;
                        run.started_at = Some(now);
                        run.finished_at = None;
                        run.duration_ms = None;
                        run.input_fingerprint = None;
                        store::update_stage_run(transaction, &run)?;
                        run
                    }
                    None => {
                        let run = PipelineStageRun {
                            id: Uuid::now_v7().to_string(),
                            job_id: job_id.to_owned(),
                            stage_id: definition.id.clone(),
                            attempt,
                            ordinal: definition.ordinal,
                            status: STAGE_RUNNING.to_owned(),
                            decision: None,
                            result: JsonMap::new(),
                            error_code: None,
                            error_message: None,
                            started_at: Some(now),
                            finished_at: None,
                            duration_ms: None,
                            input_fingerprint: None,
                            created_at: now,
                        };
                        store::insert_stage_run(transaction, &run)?;
                        run
                    }
                };
                store::set_current_stage(transaction, job_id, Some(&definition.id), now)?;
                Ok(run)
            })
            .map_err(infrastructure_failure)
    }

    // ------------------------------------------------------------------
    // stage outcomes
    // ------------------------------------------------------------------

    fn persist_stage_reused(
        &self,
        job: &Job,
        job_id: &str,
        definition: &StageDefinition,
        attempt: u32,
        prior: &PipelineStageRun,
        fingerprint: &str,
    ) -> std::result::Result<(), StageFailure> {
        let now = utc_now();
        let existing = self.find_stage_run(job_id, &definition.id, attempt)?;
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                let has_existing = existing.is_some();
                let mut run = match existing {
                    Some(existing) => existing,
                    None => PipelineStageRun {
                        id: Uuid::now_v7().to_string(),
                        job_id: job_id.to_owned(),
                        stage_id: definition.id.clone(),
                        attempt,
                        ordinal: definition.ordinal,
                        status: STAGE_SUCCEEDED.to_owned(),
                        decision: Some(StageDecision::Continue.as_str().to_owned()),
                        result: prior.result.clone(),
                        error_code: None,
                        error_message: None,
                        started_at: Some(now),
                        finished_at: Some(now),
                        duration_ms: Some(0),
                        input_fingerprint: Some(fingerprint.to_owned()),
                        created_at: now,
                    },
                };
                run.ordinal = definition.ordinal;
                run.status = STAGE_SUCCEEDED.to_owned();
                run.decision = Some(StageDecision::Continue.as_str().to_owned());
                run.result = prior.result.clone();
                run.error_code = None;
                run.error_message = None;
                run.started_at = Some(now);
                run.finished_at = Some(now);
                run.duration_ms = Some(0);
                run.input_fingerprint = Some(fingerprint.to_owned());
                if has_existing {
                    store::update_stage_run(transaction, &run)?;
                } else {
                    store::insert_stage_run(transaction, &run)?;
                }
                store::set_current_stage(transaction, job_id, Some(&definition.id), now)?;
                let mut data = stage_log_data(&run, STAGE_SUCCEEDED);
                data.insert("source_attempt".to_owned(), Value::from(prior.attempt));
                append_stage_log(
                    transaction,
                    job_id,
                    Some(&run.id),
                    attempt,
                    log_draft(
                        "info",
                        "stage_reused",
                        "reused prior stage checkpoint",
                        data,
                    ),
                    now,
                )?;
                Ok(())
            })
            .map_err(infrastructure_failure)
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_stage_completed(
        &self,
        job: &Job,
        job_id: &str,
        stage_run: &PipelineStageRun,
        attempt: u32,
        outcome: &StageOutcome,
        input_fingerprint: Option<&str>,
        logs: &[PipelineLogDraft],
    ) -> std::result::Result<(), StageFailure> {
        let now = utc_now();
        let mut run = stage_run.clone();
        run.status = STAGE_SUCCEEDED.to_owned();
        run.decision = Some(outcome.decision.as_str().to_owned());
        run.result = outcome.result.clone();
        run.finished_at = Some(now);
        run.duration_ms = duration_ms(run.started_at, now);
        run.input_fingerprint = input_fingerprint.map(str::to_owned);
        let data = stage_log_data(&run, STAGE_SUCCEEDED);
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                store::update_stage_run(transaction, &run)?;
                store::insert_logs(transaction, job_id, Some(&run.id), attempt, logs, now)?;
                append_stage_log(
                    transaction,
                    job_id,
                    Some(&run.id),
                    attempt,
                    log_draft("info", "stage_completed", "stage completed", data),
                    now,
                )?;
                Ok(())
            })
            .map_err(infrastructure_failure)
    }

    fn persist_stage_skipped(
        &self,
        job: &Job,
        job_id: &str,
        stage_run: &PipelineStageRun,
        attempt: u32,
        outcome: &StageOutcome,
        logs: &[PipelineLogDraft],
    ) -> std::result::Result<(), StageFailure> {
        let now = utc_now();
        let mut run = stage_run.clone();
        run.status = STAGE_SKIPPED.to_owned();
        run.decision = Some(StageDecision::Skip.as_str().to_owned());
        run.result = outcome.result.clone();
        run.finished_at = Some(now);
        run.duration_ms = duration_ms(run.started_at, now);
        run.input_fingerprint = None;
        let data = stage_log_data(&run, STAGE_SKIPPED);
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                store::update_stage_run(transaction, &run)?;
                store::insert_logs(transaction, job_id, Some(&run.id), attempt, logs, now)?;
                append_stage_log(
                    transaction,
                    job_id,
                    Some(&run.id),
                    attempt,
                    log_draft("info", "stage_skipped", "stage skipped itself", data),
                    now,
                )?;
                Ok(())
            })
            .map_err(infrastructure_failure)
    }

    fn stop_pipeline(
        &self,
        job: &Job,
        job_id: &str,
        remaining: &[StageDefinition],
        stage_run: &PipelineStageRun,
        attempt: u32,
        outcome: &StageOutcome,
        logs: &[PipelineLogDraft],
    ) -> std::result::Result<(), StageFailure> {
        let now = utc_now();
        let mut run = stage_run.clone();
        run.status = STAGE_SUCCEEDED.to_owned();
        run.decision = Some(StageDecision::Stop.as_str().to_owned());
        run.result = outcome.result.clone();
        run.finished_at = Some(now);
        run.duration_ms = duration_ms(run.started_at, now);
        run.input_fingerprint = None;
        let data = stage_log_data(&run, STAGE_SUCCEEDED);
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                store::update_stage_run(transaction, &run)?;
                store::insert_logs(transaction, job_id, Some(&run.id), attempt, logs, now)?;
                append_stage_log(
                    transaction,
                    job_id,
                    Some(&run.id),
                    attempt,
                    log_draft(
                        "info",
                        "stage_completed",
                        "stage stopped the pipeline",
                        data,
                    ),
                    now,
                )?;
                for definition in remaining {
                    skip_stage_in(
                        transaction,
                        job_id,
                        definition,
                        attempt,
                        REASON_UPSTREAM_STOP,
                        now,
                    )?;
                }
                store::set_current_stage(transaction, job_id, None, now)?;
                store::finish_run(
                    transaction,
                    job_id,
                    RUN_SUCCEEDED,
                    Some("stopped"),
                    None,
                    now,
                )?;
                append_pipeline_log(
                    transaction,
                    job_id,
                    attempt,
                    log_draft(
                        "info",
                        "pipeline_stopped",
                        "pipeline stopped after a stage decision",
                        outcome_data("stopped"),
                    ),
                    now,
                )
            })
            .map_err(infrastructure_failure)
    }

    /// Persist a stage failure and return the sanitized failure the job should
    /// record.
    ///
    /// The pipeline rows and logs receive the redacted/bounded message; the
    /// returned [`StageFailure`] uses the same safe message so the worker's
    /// `jobs.error_message` cannot reintroduce the original diagnostic. The
    /// stable code and `retryable` decision are preserved.
    fn fail_pipeline(
        &self,
        job: &Job,
        job_id: &str,
        remaining: &[StageDefinition],
        stage_run: &PipelineStageRun,
        attempt: u32,
        failure: &StageFailure,
        logs: &[PipelineLogDraft],
    ) -> std::result::Result<StageFailure, StageFailure> {
        let now = utc_now();
        let code = failure.error.code();
        let message = safe_message(failure.error.message());
        let mut run = stage_run.clone();
        run.status = STAGE_FAILED.to_owned();
        run.decision = None;
        run.result = JsonMap::new();
        run.error_code = Some(code.as_str().to_owned());
        run.error_message = Some(message.clone());
        run.finished_at = Some(now);
        run.duration_ms = duration_ms(run.started_at, now);
        run.input_fingerprint = None;
        let mut data = stage_log_data(&run, STAGE_FAILED);
        data.insert(
            "retryable".to_owned(),
            serde_json::Value::Bool(failure.retryable),
        );
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                store::update_stage_run(transaction, &run)?;
                store::insert_logs(transaction, job_id, Some(&run.id), attempt, logs, now)?;
                append_stage_log(
                    transaction,
                    job_id,
                    Some(&run.id),
                    attempt,
                    log_draft("error", "stage_failed", "stage failed", data),
                    now,
                )?;
                for definition in remaining {
                    skip_stage_in(
                        transaction,
                        job_id,
                        definition,
                        attempt,
                        REASON_UPSTREAM_FAILURE,
                        now,
                    )?;
                }
                store::set_current_stage(transaction, job_id, None, now)?;
                store::finish_run(
                    transaction,
                    job_id,
                    RUN_FAILED,
                    Some("failed"),
                    Some((code.as_str(), message.as_str())),
                    now,
                )?;
                append_pipeline_log(
                    transaction,
                    job_id,
                    attempt,
                    log_draft(
                        "error",
                        "pipeline_failed",
                        "pipeline failed in a stage",
                        outcome_data("failed"),
                    ),
                    now,
                )
            })
            .map_err(infrastructure_failure)?;
        Ok(StageFailure {
            error: IwError::new(code, message).with_detail("stage_id", run.stage_id.clone()),
            retryable: failure.retryable,
        })
    }

    fn record_skipped(
        &self,
        job: &Job,
        job_id: &str,
        definition: &StageDefinition,
        attempt: u32,
        reason: &str,
    ) -> std::result::Result<(), StageFailure> {
        let now = utc_now();
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                skip_stage_in(transaction, job_id, definition, attempt, reason, now)?;
                Ok(())
            })
            .map_err(infrastructure_failure)
    }

    fn finish_no_work(
        &self,
        job: &Job,
        job_id: &str,
        definitions: &[StageDefinition],
        attempt: u32,
        reason: &str,
    ) -> std::result::Result<(), StageFailure> {
        let now = utc_now();
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                for definition in definitions {
                    skip_stage_in(transaction, job_id, definition, attempt, reason, now)?;
                }
                store::set_current_stage(transaction, job_id, None, now)?;
                store::finish_run(
                    transaction,
                    job_id,
                    RUN_SUCCEEDED,
                    Some("no_work"),
                    None,
                    now,
                )?;
                append_pipeline_log(
                    transaction,
                    job_id,
                    attempt,
                    log_draft(
                        "info",
                        "pipeline_no_work",
                        "pipeline had no runnable stage",
                        outcome_data("no_work"),
                    ),
                    now,
                )
            })
            .map_err(infrastructure_failure)
    }

    fn finish_converged(
        &self,
        job: &Job,
        job_id: &str,
        attempt: u32,
        outcome: PipelineOutcome,
    ) -> std::result::Result<(), StageFailure> {
        let now = utc_now();
        let (name, event, message) = match outcome {
            PipelineOutcome::Completed => ("completed", "pipeline_completed", "pipeline completed"),
            PipelineOutcome::Stopped => ("stopped", "pipeline_stopped", "pipeline stopped"),
            PipelineOutcome::NoWork => (
                "no_work",
                "pipeline_no_work",
                "pipeline had no runnable stage",
            ),
        };
        self.db
            .write(|transaction| -> IwResult<()> {
                verify_current_attempt(transaction, job)?;
                store::set_current_stage(transaction, job_id, None, now)?;
                store::finish_run(transaction, job_id, RUN_SUCCEEDED, Some(name), None, now)?;
                append_pipeline_log(
                    transaction,
                    job_id,
                    attempt,
                    log_draft("info", event, message, outcome_data(name)),
                    now,
                )
            })
            .map_err(infrastructure_failure)
    }

    /// Best-effort progress reporting; a cancellation must never become success.
    fn report_progress(
        &self,
        job: &Job,
        completed: usize,
        total: usize,
    ) -> std::result::Result<(), StageFailure> {
        if total == 0 {
            return Ok(());
        }
        let percent = u8::try_from((completed.saturating_mul(100) / total).min(99)).unwrap_or(99);
        match self
            .queue
            .update_progress_for_attempt(job.id(), job.attempts(), percent, utc_now())
        {
            Ok(_) => Ok(()),
            Err(error) if error.code() == ErrorCode::JobStateError => {
                Err(StageFailure::fatal(error))
            }
            Err(error) => Err(infrastructure_failure(error)),
        }
    }
}

// ---------------------------------------------------------------------------
// free helpers
// ---------------------------------------------------------------------------

fn job_context(job: &Job) -> std::result::Result<(String, u32), StageFailure> {
    if job.job_type() != JobType::ProcessPipeline {
        return Err(StageFailure::fatal(
            IwError::unsupported_operation(
                "the pipeline runner only executes process_pipeline jobs",
            )
            .with_detail("job_type", job.job_type().as_str()),
        ));
    }
    let item_id = job.item_id().ok_or_else(|| {
        StageFailure::fatal(IwError::validation(
            "item_id",
            "process_pipeline jobs require an item",
        ))
    })?;
    let revision = job.item_revision().ok_or_else(|| {
        StageFailure::fatal(IwError::validation(
            "item_revision",
            "process_pipeline jobs require an item revision",
        ))
    })?;
    Ok((item_id.to_string(), revision))
}

/// Refuse to write unless the job row still belongs to this attempt.
fn verify_current_attempt(connection: &Connection, job: &Job) -> IwResult<()> {
    let Some(current) = inflow_jobs::repository::get(connection, job.id())? else {
        return Err(IwError::job_not_found(job.id()));
    };
    if current.status() != JobStatus::Running || current.attempts() != job.attempts() {
        return Err(IwError::new(
            ErrorCode::JobStateError,
            "the pipeline job attempt is no longer current; no result was committed",
        )
        .with_detail("job_id", job.id().to_string())
        .with_detail("expected_attempts", job.attempts())
        .with_detail("actual_attempts", current.attempts())
        .with_detail("status", current.status().as_str()));
    }
    Ok(())
}

/// Map the persisted `pipeline_runs.outcome` back to the runner's value.
fn outcome_from_run(run: &PipelineRun) -> PipelineOutcome {
    match run.outcome.as_deref() {
        Some("stopped") => PipelineOutcome::Stopped,
        Some("no_work") => PipelineOutcome::NoWork,
        _ => PipelineOutcome::Completed,
    }
}

/// Write one `skipped` stage row for this attempt, reusing an existing row when
/// the unique `(job, stage, attempt)` key already exists.
fn skip_stage_in(
    transaction: &Transaction<'_>,
    job_id: &str,
    definition: &StageDefinition,
    attempt: u32,
    reason: &str,
    now: DateTime<Utc>,
) -> IwResult<PipelineStageRun> {
    let mut result = JsonMap::new();
    result.insert(
        "reason".to_owned(),
        serde_json::Value::String(reason.to_owned()),
    );
    let existing = store::find_stage_run(transaction, job_id, &definition.id, attempt)?;
    let mut run = match &existing {
        Some(existing) => existing.clone(),
        None => PipelineStageRun {
            id: Uuid::now_v7().to_string(),
            job_id: job_id.to_owned(),
            stage_id: definition.id.clone(),
            attempt,
            ordinal: definition.ordinal,
            status: STAGE_RUNNING.to_owned(),
            decision: None,
            result: JsonMap::new(),
            error_code: None,
            error_message: None,
            started_at: None,
            finished_at: None,
            duration_ms: None,
            input_fingerprint: None,
            created_at: now,
        },
    };
    run.status = STAGE_SKIPPED.to_owned();
    run.ordinal = definition.ordinal;
    run.decision = None;
    run.result = result;
    run.error_code = None;
    run.error_message = None;
    run.finished_at = Some(now);
    run.duration_ms = duration_ms(run.started_at, now);
    run.input_fingerprint = None;
    if existing.is_some() {
        store::update_stage_run(transaction, &run)?;
    } else {
        store::insert_stage_run(transaction, &run)?;
    }

    let data = stage_log_data(&run, STAGE_SKIPPED);
    let level = if reason == REASON_NOT_CONFIGURED {
        "warning"
    } else {
        "info"
    };
    append_stage_log(
        transaction,
        job_id,
        Some(&run.id),
        attempt,
        log_draft(level, "stage_skipped", "stage was skipped", data),
        now,
    )?;
    Ok(run)
}

fn append_stage_log(
    transaction: &Transaction<'_>,
    job_id: &str,
    stage_run_id: Option<&str>,
    attempt: u32,
    draft: PipelineLogDraft,
    now: DateTime<Utc>,
) -> IwResult<()> {
    store::insert_log(transaction, job_id, stage_run_id, attempt, &draft, now)
}

fn append_pipeline_log(
    transaction: &Transaction<'_>,
    job_id: &str,
    attempt: u32,
    draft: PipelineLogDraft,
    now: DateTime<Utc>,
) -> IwResult<()> {
    append_stage_log(transaction, job_id, None, attempt, draft, now)
}

fn log_draft(level: &str, event: &str, message: &str, data: JsonMap) -> PipelineLogDraft {
    PipelineLogDraft {
        level: level.to_owned(),
        event: event.to_owned(),
        message: message.to_owned(),
        data,
    }
}

fn stage_log_data(run: &PipelineStageRun, status: &str) -> JsonMap {
    let mut data = JsonMap::new();
    data.insert(
        "stage_id".to_owned(),
        serde_json::Value::String(run.stage_id.clone()),
    );
    data.insert("ordinal".to_owned(), serde_json::Value::from(run.ordinal));
    data.insert("attempt".to_owned(), serde_json::Value::from(run.attempt));
    data.insert(
        "status".to_owned(),
        serde_json::Value::String(status.to_owned()),
    );
    if let Some(decision) = &run.decision {
        data.insert(
            "decision".to_owned(),
            serde_json::Value::String(decision.clone()),
        );
    }
    if let Some(code) = &run.error_code {
        data.insert(
            "error_code".to_owned(),
            serde_json::Value::String(code.clone()),
        );
    }
    if let Some(reason) = run.result.get("reason").and_then(|value| value.as_str()) {
        data.insert(
            "reason".to_owned(),
            serde_json::Value::String(reason.to_owned()),
        );
    }
    data
}

fn outcome_data(outcome: &str) -> JsonMap {
    let mut data = JsonMap::new();
    data.insert(
        "outcome".to_owned(),
        serde_json::Value::String(outcome.to_owned()),
    );
    data
}

fn duration_ms(started_at: Option<DateTime<Utc>>, finished_at: DateTime<Utc>) -> Option<u64> {
    started_at.map(|start| {
        u64::try_from((finished_at - start).num_milliseconds().max(0)).unwrap_or_default()
    })
}

/// Keep a stage failure message log-safe before it is persisted.
///
/// Untrusted diagnostics can contain local absolute paths or credential-shaped
/// text, so the domain redactor runs first (replacing the whole value with
/// `<path>` / `<secret>` when needed); only then are NUL bytes neutralised and
/// the result bounded.
fn safe_message(message: &str) -> String {
    let redacted = inflow_domain::redact_sensitive(message, 1000);
    let replaced = redacted.replace('\u{0}', " ");
    let trimmed = replaced.trim();
    if trimmed.is_empty() {
        return "stage failed".to_owned();
    }
    if trimmed.chars().count() <= 1000 {
        return trimmed.to_owned();
    }
    trimmed.chars().take(1000).collect()
}

/// A lost attempt is final for this runner pass; anything else is retryable.
fn infrastructure_failure(error: IwError) -> StageFailure {
    if error.code() == ErrorCode::JobStateError {
        StageFailure::fatal(error)
    } else {
        StageFailure::retryable(error)
    }
}

/// Canonical SHA-256 hex digest of any serializable value (object keys sorted recursively).
pub(crate) fn checkpoint_hash<T: Serialize>(value: &T) -> IwResult<String> {
    let encoded = serde_json::to_value(value).map_err(|error| {
        IwError::internal(format!("failed to encode checkpoint input: {error}"))
    })?;
    let canonical = canonicalize_json(encoded);
    let bytes = serde_json::to_vec(&canonical).map_err(|error| {
        IwError::internal(format!(
            "failed to serialize canonical checkpoint input: {error}"
        ))
    })?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(format!("{:x}", hasher.finalize()))
}

fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_json(v)))
                .collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json).collect()),
        other => other,
    }
}

fn compute_stage_fingerprint(
    stage_id: &str,
    stage_version: u32,
    input_revision: u32,
    upstream_chain: &str,
    config_hash: &str,
    input_hash: &str,
) -> IwResult<String> {
    checkpoint_hash(&serde_json::json!({
        "stage_id": stage_id,
        "stage_version": stage_version,
        "input_revision": input_revision,
        "upstream_chain": upstream_chain,
        "config_hash": config_hash,
        "input_hash": input_hash,
    }))
}

fn next_upstream_chain(
    previous_chain: &str,
    stage_id: &str,
    outcome_tag: &str,
    result: &Value,
) -> IwResult<String> {
    checkpoint_hash(&serde_json::json!({
        "previous_chain": previous_chain,
        "stage_id": stage_id,
        "outcome": outcome_tag,
        "result": result,
    }))
}
