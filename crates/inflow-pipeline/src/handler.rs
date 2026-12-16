//! `process_pipeline` job adapter (T1).
//!
//! The handler is deliberately thin: it owns the database handle, the stage
//! registry, one validated settings snapshot and the optional chat provider,
//! and delegates all transaction/attempt policy to [`PipelineRunner`]. `inflow-core`
//! is expected to construct a fresh handler per claimed job (or per worker pass)
//! so a settings change is picked up without restarting the worker process.
//!
//! Only [`JobType::ProcessPipeline`] is accepted. Any other job type handed to
//! this handler directly is a non-retryable `unsupported_operation`, matching
//! the worker's missing-handler policy instead of silently doing nothing.

use std::sync::Arc;

use inflow_domain::enums::JobType;
use inflow_domain::{AiOutputLanguage, IwError, Locale};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_jobs::worker::{JobFailure, JobHandler, JobResult};
use inflow_rag::ChatProvider;
use inflow_storage::db::Db;

use crate::contracts::PipelineSettings;
use crate::registry::PipelineRegistry;
use crate::runner::{PipelineOutcome, PipelineRunner};

/// Executes `process_pipeline` jobs through a [`PipelineRunner`].
#[derive(Clone)]
pub struct PipelineHandler {
    db: Arc<Db>,
    registry: PipelineRegistry,
    settings: PipelineSettings,
    provider: Option<Arc<dyn ChatProvider>>,
    embedder: Option<Arc<dyn inflow_rag::EmbeddingProvider>>,
    remote_provider: bool,
    ai_output_language: AiOutputLanguage,
    ui_locale: Locale,
}

impl PipelineHandler {
    /// Build a handler.
    ///
    /// `settings` must be the validated or fail-closed value for `registry`'s
    /// definitions (normally from [`crate::settings::load_settings`]). A stage
    /// missing from the snapshot is skipped as `not_configured`, never executed
    /// with guessed options.
    #[must_use]
    pub fn new(
        db: Arc<Db>,
        registry: PipelineRegistry,
        settings: PipelineSettings,
        provider: Option<Arc<dyn ChatProvider>>,
        remote_provider: bool,
    ) -> Self {
        Self {
            db,
            registry,
            settings,
            provider,
            embedder: None,
            remote_provider,
            ai_output_language: AiOutputLanguage::default(),
            ui_locale: Locale::default(),
        }
    }

    /// Inject the embedding provider used by [`SemanticIndexStage`](crate::semantic_index::SemanticIndexStage).
    ///
    /// A `None` embedder is not an error: the stage records a skip so the
    /// classification/relation/narrative results of the run are preserved.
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

    /// The registry this handler executes.
    #[must_use]
    pub fn registry(&self) -> &PipelineRegistry {
        &self.registry
    }

    /// The settings snapshot this handler uses.
    #[must_use]
    pub fn settings(&self) -> &PipelineSettings {
        &self.settings
    }

    fn execute_pipeline(&self, job: &Job, queue: &JobQueue) -> PipelineResult {
        let runner = PipelineRunner::with_queue(
            Arc::clone(&self.db),
            queue.clone(),
            self.registry.clone(),
            self.settings.clone(),
            self.provider.clone(),
            self.remote_provider,
        )
        .with_embedder(self.embedder.clone())
        .with_language(self.ai_output_language, self.ui_locale);
        runner.execute(job)
    }
}

type PipelineResult = std::result::Result<PipelineOutcome, crate::contracts::StageFailure>;

impl JobHandler for PipelineHandler {
    fn job_type(&self) -> JobType {
        JobType::ProcessPipeline
    }

    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
        if job.job_type() != JobType::ProcessPipeline {
            return Err(JobFailure::fatal(
                IwError::unsupported_operation(
                    "the pipeline handler only executes process_pipeline jobs",
                )
                .with_detail("job_type", job.job_type().as_str())
                .with_detail("handler_job_type", JobType::ProcessPipeline.as_str()),
            ));
        }
        self.execute_pipeline(job, queue)
            .map(|_outcome| ())
            .map_err(|failure| JobFailure::new(failure.error, failure.retryable))
    }
}
