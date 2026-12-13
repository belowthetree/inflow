//! End-to-end runner, handler and store behaviour against a real SQLite
//! database.
//!
//! Every fixture lives under `inflow_testkit::TempDataDir`; jobs are created through
//! the real queue (`enqueue` + `claim_next`) so attempts/status match production
//! rows. Stages are explicit test doubles: no model is called and no document is
//! read.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::Utc;

use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::ids::ItemId;
use inflow_domain::models::{Item, JsonMap};
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::{HandlerRegistry, Job, JobHandler, JobQueue, Worker};
use inflow_pipeline::contracts::{
    PipelineLogDraft, PipelineRun, PipelineSettingValue, PipelineSettings, PipelineStage,
    PipelineStageRun, StageCheckpointPolicy, StageContext, StageDefinition, StageFailure,
    StageOutcome,
};
use inflow_pipeline::handler::PipelineHandler;
use inflow_pipeline::registry::PipelineRegistry;
use inflow_pipeline::runner::{PipelineOutcome, PipelineRunner};
use inflow_pipeline::settings::default_settings;
use inflow_pipeline::store::{self, PipelineRunSnapshot};
use inflow_storage::db::Db;
use inflow_storage::repositories::insert_item;
use inflow_testkit::TempDataDir;

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

struct Fixture {
    _dir: TempDataDir,
    path: PathBuf,
    db: Arc<Db>,
    queue: JobQueue,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let path = dir.path().join("infoworld.db");
        let db = Arc::new(Db::open(&path).expect("open fresh database"));
        let queue = JobQueue::new(Arc::clone(&db));
        Self {
            _dir: dir,
            path,
            db,
            queue,
        }
    }

    fn item(&self) -> ItemId {
        let item = Item::new(ItemId::new_v7(), "pipeline test item").expect("valid item");
        let item_id = item.id();
        self.db
            .write(|transaction| insert_item(transaction, &item))
            .expect("insert item");
        item_id
    }

    fn queued_pipeline(&self, item: ItemId) -> Job {
        self.queue
            .enqueue(item, JobType::ProcessPipeline, 0, 3, None, Utc::now())
            .expect("enqueue process_pipeline")
            .job
    }

    fn claimed_pipeline(&self, item: ItemId) -> Job {
        self.queued_pipeline(item);
        self.claim()
    }

    fn claim(&self) -> Job {
        self.queue
            .claim_next(Utc::now(), 300, None)
            .expect("claim a job")
            .expect("a ready job")
    }

    fn job_now(&self, job: &Job) -> Job {
        self.queue.get(job.id()).expect("read job")
    }

    fn snapshot(&self, job: &Job) -> PipelineRunSnapshot {
        self.snapshot_for(&job.id().to_string())
            .expect("pipeline snapshot")
    }

    fn snapshot_for(&self, job_id: &str) -> Option<PipelineRunSnapshot> {
        self.db
            .read(|connection| store::load_snapshot(connection, job_id))
            .expect("read pipeline snapshot")
    }
}

// ---------------------------------------------------------------------------
// fake stage
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Continue,
    Skip(&'static str),
    Stop(&'static str),
    Fatal(ErrorCode),
    FatalMessage(&'static str),
    Retryable(ErrorCode),
    /// Simulate a worker takeover while the stage is executing: fail the claim,
    /// then claim the next attempt from another connection-level queue.
    TakeAttempt,
    /// Cancel the job mid-stage; the stage result must not be committed.
    CancelJob,
}

struct FakeStage {
    definition: StageDefinition,
    behavior: Mutex<Behavior>,
    calls: Arc<AtomicUsize>,
    queue: Option<JobQueue>,
    checkpoint_version: Option<u32>,
    checkpoint_input: Mutex<String>,
    dynamic_marker: Mutex<Option<String>>,
}

impl FakeStage {
    fn new(id: &str, ordinal: u32, behavior: Behavior) -> Self {
        Self {
            definition: StageDefinition {
                id: id.to_owned(),
                name: format!("Fake {id}"),
                description: "fake pipeline stage".to_owned(),
                ordinal,
                options: Vec::new(),
            },
            behavior: Mutex::new(behavior),
            calls: Arc::new(AtomicUsize::new(0)),
            queue: None,
            checkpoint_version: None,
            checkpoint_input: Mutex::new("initial".to_owned()),
            dynamic_marker: Mutex::new(None),
        }
    }

    fn reusable(id: &str, ordinal: u32, behavior: Behavior, version: u32) -> Self {
        let mut stage = Self::new(id, ordinal, behavior);
        stage.checkpoint_version = Some(version);
        stage
    }

    fn with_queue(mut self, queue: JobQueue) -> Self {
        self.queue = Some(queue);
        self
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn set_behavior(&self, behavior: Behavior) {
        *self.behavior.lock().expect("behavior lock") = behavior;
    }

    fn set_dynamic_marker(&self, marker: &str) {
        *self.dynamic_marker.lock().expect("marker lock") = Some(marker.to_owned());
    }

    fn result(&self, context: &StageContext<'_>) -> JsonMap {
        let dynamic = self.dynamic_marker.lock().expect("marker lock").clone();
        let handled = dynamic.unwrap_or_else(|| match context.settings.options.get("marker") {
            Some(PipelineSettingValue::Text(marker)) => marker.clone(),
            _ => self.definition.id.clone(),
        });
        JsonMap::from_iter([("handled".to_owned(), serde_json::Value::String(handled))])
    }
}

impl PipelineStage for FakeStage {
    fn definition(&self) -> &StageDefinition {
        &self.definition
    }

    fn checkpoint_policy(&self, context: &StageContext<'_>) -> StageCheckpointPolicy {
        let Some(stage_version) = self.checkpoint_version else {
            return StageCheckpointPolicy::AlwaysRun;
        };
        let config_hash = serde_json::to_string(&context.settings.options).expect("config json");
        let input_hash = self.checkpoint_input.lock().expect("input lock").clone();
        StageCheckpointPolicy::Reusable {
            stage_version,
            config_hash,
            input_hash,
        }
    }

    fn execute(
        &self,
        context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut data = JsonMap::new();
        data.insert(
            "stage_id".to_owned(),
            serde_json::Value::String(self.definition.id.clone()),
        );
        context.log("info", "fake_stage_ran", "fake stage ran", data);

        let behavior = *self.behavior.lock().expect("behavior lock");
        match behavior {
            Behavior::Continue => Ok(StageOutcome::completed(self.result(context))),
            Behavior::Skip(reason) => Ok(StageOutcome::skipped(reason)),
            Behavior::Stop(reason) => Ok(StageOutcome::stop(reason, self.result(context))),
            Behavior::Fatal(code) => Err(StageFailure::fatal(
                IwError::new(code, "fake stage fatal failure")
                    .with_detail("stage_id", self.definition.id.clone()),
            )),
            Behavior::FatalMessage(message) => Err(StageFailure::fatal(
                IwError::new(ErrorCode::InternalError, message)
                    .with_detail("stage_id", self.definition.id.clone()),
            )),
            Behavior::Retryable(code) => Err(StageFailure::retryable(
                IwError::new(code, "fake stage transient failure")
                    .with_detail("stage_id", self.definition.id.clone()),
            )),
            Behavior::TakeAttempt => {
                let queue = self
                    .queue
                    .as_ref()
                    .expect("TakeAttempt stages must be built with a queue");
                queue
                    .fail(
                        context.job.id(),
                        "internal_error",
                        Some("simulated worker takeover"),
                        true,
                        Utc::now(),
                        Some(0),
                    )
                    .expect("simulate lease takeover");
                let claimed = queue
                    .claim_next(Utc::now(), 300, None)
                    .expect("claim the next attempt")
                    .expect("a ready next attempt");
                assert_eq!(claimed.attempts(), context.job.attempts() + 1);
                Ok(StageOutcome::completed(self.result(context)))
            }
            Behavior::CancelJob => {
                let queue = self
                    .queue
                    .as_ref()
                    .expect("CancelJob stages must be built with a queue");
                queue
                    .cancel(context.job.id(), Utc::now())
                    .expect("cancel the running job");
                Ok(StageOutcome::completed(self.result(context)))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn registry_of(stages: &[Arc<FakeStage>]) -> PipelineRegistry {
    let mut registry = PipelineRegistry::new();
    for stage in stages {
        let concrete: Arc<FakeStage> = Arc::clone(stage);
        let shared: Arc<dyn PipelineStage> = concrete;
        registry
            .register_shared(shared)
            .expect("register fake stage");
    }
    registry
}

fn settings_for(registry: &PipelineRegistry) -> PipelineSettings {
    default_settings(&registry.definitions())
}

fn runner(
    fixture: &Fixture,
    registry: &PipelineRegistry,
    settings: PipelineSettings,
) -> PipelineRunner {
    PipelineRunner::new(
        Arc::clone(&fixture.db),
        registry.clone(),
        settings,
        None,
        false,
    )
}

fn settings_with_marker(registry: &PipelineRegistry, marker: &str) -> PipelineSettings {
    let mut settings = settings_for(registry);
    settings.stages[0].options.insert(
        "marker".to_owned(),
        PipelineSettingValue::Text(marker.to_owned()),
    );
    settings
}

fn set_stage_enabled(settings: &mut PipelineSettings, stage_id: &str, enabled: bool) {
    let stage = settings
        .stages
        .iter_mut()
        .find(|stage| stage.id == stage_id)
        .expect("declared stage");
    stage.enabled = enabled;
}

fn stage_row<'a>(
    snapshot: &'a PipelineRunSnapshot,
    stage_id: &str,
    attempt: u32,
) -> &'a PipelineStageRun {
    snapshot
        .stage_runs
        .iter()
        .find(|run| run.stage_id == stage_id && run.attempt == attempt)
        .expect("stage run row")
}

fn has_event(snapshot: &PipelineRunSnapshot, event: &str) -> bool {
    snapshot.logs.iter().any(|log| log.event == event)
}

fn manual_run(
    fixture: &Fixture,
    job: &Job,
    input_revision: u32,
    settings_json: &str,
) -> PipelineRun {
    let now = Utc::now();
    let run = PipelineRun {
        job_id: job.id().to_string(),
        item_id: job.item_id().expect("item job").to_string(),
        input_revision,
        status: "running".to_owned(),
        current_stage: None,
        outcome: None,
        settings_json: settings_json.to_owned(),
        error_code: None,
        error_message: None,
        created_at: now,
        updated_at: now,
        started_at: Some(now),
        finished_at: None,
    };
    fixture
        .db
        .write(|transaction| store::insert_run(transaction, &run))
        .expect("insert manual run");
    run
}

fn manual_stage(
    run: &PipelineRun,
    id: &str,
    stage_id: &str,
    attempt: u32,
    ordinal: u32,
) -> PipelineStageRun {
    PipelineStageRun {
        id: id.to_owned(),
        job_id: run.job_id.clone(),
        stage_id: stage_id.to_owned(),
        attempt,
        ordinal,
        status: "succeeded".to_owned(),
        decision: Some("continue".to_owned()),
        result: JsonMap::new(),
        error_code: None,
        error_message: None,
        started_at: Some(Utc::now()),
        finished_at: Some(Utc::now()),
        duration_ms: Some(1),
        input_fingerprint: None,
        created_at: Utc::now(),
    }
}

// ---------------------------------------------------------------------------
// Continue / Skip / Stop / disabled
// ---------------------------------------------------------------------------

#[test]
fn continue_runs_stages_in_order_and_logs_results() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    let beta = Arc::new(FakeStage::new("beta", 20, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let settings = settings_for(&registry);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings);

    let outcome = runner.execute(&job).expect("pipeline completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(alpha.calls(), 1);
    assert_eq!(beta.calls(), 1);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    assert!(snapshot.run.finished_at.is_some());
    assert_eq!(snapshot.stage_runs.len(), 2);
    let order: Vec<&str> = snapshot
        .stage_runs
        .iter()
        .map(|row| row.stage_id.as_str())
        .collect();
    assert_eq!(order, ["alpha", "beta"]);
    for row in &snapshot.stage_runs {
        assert_eq!(row.status, "succeeded");
        assert_eq!(row.decision.as_deref(), Some("continue"));
        assert_eq!(
            row.result.get("handled").and_then(|value| value.as_str()),
            Some(row.stage_id.as_str())
        );
        assert!(row.duration_ms.is_some());
    }

    let executed: Vec<&str> = snapshot
        .logs
        .iter()
        .filter(|log| log.event == "fake_stage_ran")
        .filter_map(|log| log.data.get("stage_id").and_then(|value| value.as_str()))
        .collect();
    assert_eq!(executed, ["alpha", "beta"]);
    assert_eq!(
        snapshot
            .logs
            .iter()
            .filter(|log| log.event == "stage_completed")
            .count(),
        2
    );
    assert!(has_event(&snapshot, "pipeline_completed"));
    // The runner is not the worker: only the worker may succeed the job.
    assert_eq!(fixture.job_now(&job).status(), JobStatus::Running);
}

#[test]
fn skip_records_a_skipped_stage_and_continues() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Skip("no_model")));
    let beta = Arc::new(FakeStage::new("beta", 20, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings_for(&registry));

    let outcome = runner.execute(&job).expect("pipeline completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(alpha.calls(), 1);
    assert_eq!(beta.calls(), 1);

    let snapshot = fixture.snapshot(&job);
    let skipped = stage_row(&snapshot, "alpha", 1);
    assert_eq!(skipped.status, "skipped");
    assert_eq!(skipped.decision.as_deref(), Some("skip"));
    assert_eq!(
        skipped
            .result
            .get("reason")
            .and_then(|value| value.as_str()),
        Some("no_model")
    );
    assert_eq!(stage_row(&snapshot, "beta", 1).status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    assert!(has_event(&snapshot, "stage_skipped"));
}

#[test]
fn stop_skips_later_stages_and_finishes_the_run_as_stopped() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Stop("superseded")));
    let beta = Arc::new(FakeStage::new("beta", 20, Behavior::Continue));
    let gamma = Arc::new(FakeStage::new("gamma", 30, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta), Arc::clone(&gamma)]);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings_for(&registry));

    let outcome = runner.execute(&job).expect("pipeline stops");
    assert_eq!(outcome, PipelineOutcome::Stopped);
    assert_eq!(alpha.calls(), 1);
    assert_eq!(beta.calls(), 0);
    assert_eq!(gamma.calls(), 0);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("stopped"));
    let stopped = stage_row(&snapshot, "alpha", 1);
    assert_eq!(stopped.status, "succeeded");
    assert_eq!(stopped.decision.as_deref(), Some("stop"));
    for later in ["beta", "gamma"] {
        let row = stage_row(&snapshot, later, 1);
        assert_eq!(row.status, "skipped");
        assert_eq!(row.decision, None);
        assert_eq!(
            row.result.get("reason").and_then(|value| value.as_str()),
            Some("upstream_stop")
        );
    }
    assert!(has_event(&snapshot, "pipeline_stopped"));
}

#[test]
fn a_disabled_stage_is_skipped_without_executing() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    let beta = Arc::new(FakeStage::new("beta", 20, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let mut settings = settings_for(&registry);
    set_stage_enabled(&mut settings, "alpha", false);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings);

    let outcome = runner.execute(&job).expect("pipeline completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(alpha.calls(), 0);
    assert_eq!(beta.calls(), 1);

    let snapshot = fixture.snapshot(&job);
    let disabled = stage_row(&snapshot, "alpha", 1);
    assert_eq!(disabled.status, "skipped");
    assert_eq!(disabled.decision, None);
    assert_eq!(
        disabled
            .result
            .get("reason")
            .and_then(|value| value.as_str()),
        Some("stage_disabled")
    );
    assert_eq!(stage_row(&snapshot, "beta", 1).status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
}

// ---------------------------------------------------------------------------
// NoWork
// ---------------------------------------------------------------------------

#[test]
fn globally_disabled_pipeline_is_no_work() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    let beta = Arc::new(FakeStage::new("beta", 20, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let mut settings = settings_for(&registry);
    settings.enabled = false;
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings);

    let outcome = runner.execute(&job).expect("disabled pipeline converges");
    assert_eq!(outcome, PipelineOutcome::NoWork);
    assert_eq!(alpha.calls(), 0);
    assert_eq!(beta.calls(), 0);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("no_work"));
    assert_eq!(snapshot.stage_runs.len(), 2);
    for row in &snapshot.stage_runs {
        assert_eq!(row.status, "skipped");
        assert_eq!(row.decision, None);
        assert_eq!(
            row.result.get("reason").and_then(|value| value.as_str()),
            Some("pipeline_disabled")
        );
    }
    assert!(has_event(&snapshot, "pipeline_no_work"));
}

#[test]
fn an_empty_registry_is_no_work() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let registry = PipelineRegistry::new();
    let settings = default_settings(&[]);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings);

    let outcome = runner.execute(&job).expect("empty pipeline converges");
    assert_eq!(outcome, PipelineOutcome::NoWork);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("no_work"));
    assert!(snapshot.stage_runs.is_empty());
    assert!(has_event(&snapshot, "pipeline_no_work"));
}

// ---------------------------------------------------------------------------
// failures
// ---------------------------------------------------------------------------

#[test]
fn fatal_stage_failure_is_persisted_and_not_retryable() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new(
        "alpha",
        10,
        Behavior::Fatal(ErrorCode::InvalidInput),
    ));
    let beta = Arc::new(FakeStage::new("beta", 20, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings_for(&registry));

    let failure = runner.execute(&job).expect_err("fatal failure");
    assert!(!failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::InvalidInput);
    assert_eq!(beta.calls(), 0);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "failed");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("failed"));
    assert_eq!(snapshot.run.error_code.as_deref(), Some("invalid_input"));
    assert!(snapshot.run.finished_at.is_some());

    let failed = stage_row(&snapshot, "alpha", 1);
    assert_eq!(failed.status, "failed");
    assert_eq!(failed.decision, None);
    assert_eq!(failed.error_code.as_deref(), Some("invalid_input"));
    assert!(failed
        .error_message
        .as_deref()
        .is_some_and(|message| message.contains("fake stage fatal failure")));

    let later = stage_row(&snapshot, "beta", 1);
    assert_eq!(later.status, "skipped");
    assert_eq!(
        later.result.get("reason").and_then(|value| value.as_str()),
        Some("upstream_failure")
    );
    assert!(has_event(&snapshot, "stage_failed"));
    assert!(has_event(&snapshot, "pipeline_failed"));
}

#[test]
fn retryable_stage_failure_keeps_retryable_true() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new(
        "alpha",
        10,
        Behavior::Retryable(ErrorCode::InternalError),
    ));
    let registry = registry_of(&[Arc::clone(&alpha)]);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings_for(&registry));

    let failure = runner.execute(&job).expect_err("retryable failure");
    assert!(failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::InternalError);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "failed");
    assert_eq!(snapshot.run.error_code.as_deref(), Some("internal_error"));
    let failed = stage_row(&snapshot, "alpha", 1);
    assert_eq!(failed.status, "failed");
    assert_eq!(failed.error_code.as_deref(), Some("internal_error"));
}

// ---------------------------------------------------------------------------
// recovery and idempotency
// ---------------------------------------------------------------------------

#[test]
fn a_converged_run_is_not_executed_again() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha)]);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings_for(&registry));

    assert_eq!(
        runner.execute(&job).expect("first pass"),
        PipelineOutcome::Completed
    );
    let first = fixture.snapshot(&job);
    assert_eq!(alpha.calls(), 1);

    assert_eq!(
        runner.execute(&job).expect("re-entry converges"),
        PipelineOutcome::Completed
    );
    assert_eq!(
        alpha.calls(),
        1,
        "a converged run must not re-execute stages"
    );
    let second = fixture.snapshot(&job);
    assert_eq!(second, first, "re-entry must not add rows or logs");
}

#[test]
fn a_stale_attempt_cannot_commit_and_the_next_attempt_recovers() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(
        FakeStage::new("alpha", 10, Behavior::TakeAttempt).with_queue(fixture.queue.clone()),
    );
    let registry = registry_of(&[Arc::clone(&alpha)]);
    let job = fixture.claimed_pipeline(item);
    assert_eq!(job.attempts(), 1);
    let runner = runner(&fixture, &registry, settings_for(&registry));

    let failure = runner.execute(&job).expect_err("stale attempt must fail");
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);
    assert!(!failure.retryable);

    let stale = fixture.snapshot(&job);
    assert_eq!(stale.run.status, "running");
    let first_attempt = stage_row(&stale, "alpha", 1);
    assert_eq!(first_attempt.status, "running");
    assert!(
        first_attempt.result.is_empty(),
        "the stale stage result must not be committed"
    );

    // The fake stage already moved the job to attempt 2.
    let job2 = fixture.job_now(&job);
    assert_eq!(job2.attempts(), 2);
    assert_eq!(job2.status(), JobStatus::Running);
    alpha.set_behavior(Behavior::Continue);

    let outcome = runner.execute(&job2).expect("second attempt recovers");
    assert_eq!(outcome, PipelineOutcome::Completed);

    let recovered = fixture.snapshot(&job2);
    assert_eq!(stage_row(&recovered, "alpha", 1).status, "interrupted");
    assert_eq!(stage_row(&recovered, "alpha", 2).status, "succeeded");
    assert_eq!(recovered.run.status, "succeeded");
    assert_eq!(recovered.run.outcome.as_deref(), Some("completed"));
    assert!(
        recovered
            .logs
            .iter()
            .any(|log| log.event == "stage_interrupted" && log.attempt == 1),
        "the interrupted attempt must leave a recovery log"
    );
    // Attempts are ordered before ordinals for the details view.
    let order: Vec<(u32, u32)> = recovered
        .stage_runs
        .iter()
        .map(|run| (run.attempt, run.ordinal))
        .collect();
    assert_eq!(order, [(1, 10), (2, 10)]);
}

#[test]
fn an_unfinished_run_reexecutes_same_attempt_stages_with_new_settings() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha)]);
    let job = fixture.claimed_pipeline(item);
    let old_settings = settings_with_marker(&registry, "old");
    let new_settings = settings_with_marker(&registry, "new");

    // Manufacture the state an unfinished attempt leaves behind: a failed run
    // and a succeeded stage row for the current attempt, under old settings.
    let mut run = manual_run(
        &fixture,
        &job,
        1,
        &serde_json::to_string(&old_settings).expect("encode old settings"),
    );
    run.status = "failed".to_owned();
    run.outcome = Some("failed".to_owned());
    run.error_code = Some("internal_error".to_owned());
    run.error_message = Some("simulated crash".to_owned());
    run.finished_at = Some(Utc::now());
    let mut old_stage = manual_stage(&run, "55555555-5555-5555-5555-555555555555", "alpha", 1, 10);
    old_stage.result = JsonMap::from_iter([(
        "handled".to_owned(),
        serde_json::Value::String("old".to_owned()),
    )]);
    fixture
        .db
        .write(|transaction| {
            store::update_run(transaction, &run)?;
            store::insert_stage_run(transaction, &old_stage)?;
            Ok(())
        })
        .expect("seed an unfinished run");
    assert_eq!(alpha.calls(), 0);

    let runner = runner(&fixture, &registry, new_settings);
    let outcome = runner.execute(&job).expect("re-entry completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(
        alpha.calls(),
        1,
        "an unfinished run must re-execute even a succeeded same-attempt stage"
    );

    let snapshot = fixture.snapshot(&job);
    let row = stage_row(&snapshot, "alpha", 1);
    assert_eq!(row.id, old_stage.id, "the attempt row is updated in place");
    assert_eq!(row.status, "succeeded");
    assert_eq!(
        row.result.get("handled").and_then(|value| value.as_str()),
        Some("new"),
        "the result from the new settings must replace the old one"
    );
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
}

#[test]
fn failure_messages_are_redacted_before_persistence() {
    for (raw, expected) in [
        (
            "open C:\\Users\\Alice\\secret-project\\infoworld.db failed",
            "<path>",
        ),
        ("Authorization: Bearer sk-live-abc123", "<secret>"),
    ] {
        let fixture = Fixture::new();
        let item = fixture.item();
        let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::FatalMessage(raw)));
        let registry = registry_of(&[Arc::clone(&alpha)]);
        let job = fixture.claimed_pipeline(item);
        let runner = runner(&fixture, &registry, settings_for(&registry));

        let failure = runner.execute(&job).expect_err("fatal failure");
        assert_eq!(failure.error.code(), ErrorCode::InternalError);
        assert_eq!(
            failure.error.message(),
            expected,
            "the returned failure must be sanitized for jobs.error_message"
        );

        let snapshot = fixture.snapshot(&job);
        assert_eq!(snapshot.run.error_message.as_deref(), Some(expected));
        assert_eq!(
            stage_row(&snapshot, "alpha", 1).error_message.as_deref(),
            Some(expected)
        );
        let rendered = format!("{snapshot:?}");
        for needle in ["Alice", "sk-live", "secret-project", "Authorization"] {
            assert!(
                !rendered.contains(needle),
                "persisted run/stage/log state leaked {needle}"
            );
        }
    }
}

#[test]
fn a_cancelled_job_is_not_overwritten_by_a_stage_success() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(
        FakeStage::new("alpha", 10, Behavior::CancelJob).with_queue(fixture.queue.clone()),
    );
    let registry = registry_of(&[Arc::clone(&alpha)]);
    let job = fixture.claimed_pipeline(item);
    let runner = runner(&fixture, &registry, settings_for(&registry));

    let failure = runner
        .execute(&job)
        .expect_err("a cancelled job must not accept a stage result");
    assert_eq!(failure.error.code(), ErrorCode::JobStateError);
    assert!(!failure.retryable);
    assert_eq!(fixture.job_now(&job).status(), JobStatus::Cancelled);

    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "running");
    let stage = stage_row(&snapshot, "alpha", 1);
    assert_eq!(stage.status, "running");
    assert!(
        stage.result.is_empty(),
        "the cancelled attempt's result must not be committed"
    );
    assert!(
        !snapshot
            .logs
            .iter()
            .any(|log| log.event == "stage_completed"),
        "no success log may be written after cancellation"
    );
}

#[test]
fn pipeline_projection_survives_a_database_reopen() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    let beta = Arc::new(FakeStage::new("beta", 20, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let job = fixture.claimed_pipeline(item);
    let job_id = job.id().to_string();
    let runner = runner(&fixture, &registry, settings_for(&registry));
    assert_eq!(
        runner.execute(&job).expect("pipeline completes"),
        PipelineOutcome::Completed
    );

    let Fixture {
        _dir,
        path,
        db,
        queue,
    } = fixture;
    drop(runner);
    drop(queue);
    drop(db);

    let reopened = Arc::new(Db::open(&path).expect("reopen database"));
    let snapshot = reopened
        .read(|connection| store::load_snapshot(connection, &job_id))
        .expect("read after reopen")
        .expect("pipeline snapshot after reopen");
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("completed"));
    assert_eq!(snapshot.stage_runs.len(), 2);
    assert!(!snapshot.logs.is_empty());
    assert!(snapshot.logs.windows(2).all(|pair| pair[0].id < pair[1].id));
    drop(reopened);
    drop(_dir);
}

// ---------------------------------------------------------------------------
// store reads
// ---------------------------------------------------------------------------

#[test]
fn logs_are_bounded_to_the_newest_one_thousand_rows() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let job = fixture.queued_pipeline(item);
    let run = manual_run(&fixture, &job, 1, "{}");
    fixture
        .db
        .write(|transaction| {
            for index in 0..1001 {
                let draft = PipelineLogDraft {
                    level: "info".to_owned(),
                    event: format!("probe{index}"),
                    message: "probe log".to_owned(),
                    data: JsonMap::new(),
                };
                store::insert_log(transaction, &run.job_id, None, 1, &draft, Utc::now())?;
            }
            Ok(())
        })
        .expect("insert logs");

    let logs = fixture
        .db
        .read(|connection| store::list_logs(connection, &run.job_id))
        .expect("list logs");
    assert_eq!(logs.len(), 1000);
    assert!(logs.windows(2).all(|pair| pair[0].id < pair[1].id));
    assert_eq!(
        logs.first().map(|entry| entry.event.as_str()),
        Some("probe1"),
        "the oldest log must be dropped"
    );
    assert_eq!(
        logs.last().map(|entry| entry.event.as_str()),
        Some("probe1000"),
        "the newest log must be kept"
    );
    assert!(!logs.iter().any(|entry| entry.event == "probe0"));
}

#[test]
fn large_log_ids_and_stage_durations_are_read_as_u64() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let job = fixture.queued_pipeline(item);
    let run = manual_run(&fixture, &job, 1, "{}");

    let big_duration = u64::from(u32::MAX) + 1;
    let mut stage = manual_stage(&run, "44444444-4444-4444-4444-444444444444", "alpha", 1, 10);
    stage.duration_ms = Some(big_duration);
    fixture
        .db
        .write(|transaction| store::insert_stage_run(transaction, &stage))
        .expect("insert large duration stage");

    let big_log_id = i64::from(u32::MAX) + 1;
    fixture
        .db
        .write(|transaction| {
            transaction
                .execute(
                    "INSERT INTO pipeline_logs
                     (id, job_id, stage_run_id, attempt, level, event, message, data_json,
                      created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    (
                        big_log_id,
                        run.job_id.as_str(),
                        Option::<String>::None,
                        1_i64,
                        "info",
                        "big",
                        "big id",
                        "{}",
                        inflow_storage::db::ts_to_micros(Utc::now()),
                    ),
                )
                .map_err(|error| IwError::storage(format!("insert big log id: {error}")))?;
            Ok(())
        })
        .expect("insert large log id");

    let stages = fixture
        .db
        .read(|connection| store::list_stage_runs(connection, &run.job_id))
        .expect("list stages");
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0].duration_ms, Some(big_duration));

    let logs = fixture
        .db
        .read(|connection| store::list_logs(connection, &run.job_id))
        .expect("list logs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].id, u64::try_from(big_log_id).expect("positive id"));
}

#[test]
fn stage_attempts_are_read_by_attempt_then_ordinal() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let job = fixture.queued_pipeline(item);
    let run = manual_run(&fixture, &job, 1, "{}");
    let rows = vec![
        manual_stage(&run, "11111111-1111-1111-1111-111111111111", "beta", 2, 20),
        manual_stage(&run, "22222222-2222-2222-2222-222222222222", "gamma", 1, 30),
        manual_stage(&run, "33333333-3333-3333-3333-333333333333", "alpha", 1, 10),
    ];
    fixture
        .db
        .write(|transaction| {
            for row in &rows {
                store::insert_stage_run(transaction, row)?;
            }
            Ok(())
        })
        .expect("insert stage rows");

    let listed = fixture
        .db
        .read(|connection| store::list_stage_runs(connection, &run.job_id))
        .expect("list stage rows");
    let order: Vec<(u32, u32, &str)> = listed
        .iter()
        .map(|row| (row.attempt, row.ordinal, row.stage_id.as_str()))
        .collect();
    assert_eq!(order, [(1, 10, "alpha"), (1, 30, "gamma"), (2, 20, "beta")]);
}

#[test]
fn snapshot_is_none_for_an_unknown_job() {
    let fixture = Fixture::new();
    let missing = "00000000-0000-0000-0000-000000000000";
    let snapshot = fixture
        .db
        .read(|connection| store::load_snapshot(connection, missing))
        .expect("read unknown job");
    assert!(snapshot.is_none());
}

// ---------------------------------------------------------------------------
// handler / worker integration
// ---------------------------------------------------------------------------

#[test]
fn handler_rejects_non_pipeline_job_types() {
    let fixture = Fixture::new();
    let memory = fixture
        .queue
        .enqueue_memory(
            JobType::MemoryRebuild,
            "global",
            "memory-v1",
            0,
            1,
            None,
            Utc::now(),
        )
        .expect("enqueue memory job")
        .job;
    let claimed = fixture.claim();
    assert_eq!(claimed.job_type(), JobType::MemoryRebuild);
    assert_eq!(claimed.id(), memory.id());

    let handler = PipelineHandler::new(
        Arc::clone(&fixture.db),
        PipelineRegistry::new(),
        default_settings(&[]),
        None,
        false,
    );
    let failure = handler
        .execute(&claimed, &fixture.queue)
        .expect_err("wrong job type");
    assert!(!failure.retryable);
    assert_eq!(failure.error.code(), ErrorCode::UnsupportedOperation);
    assert!(failure.error.details().contains_key("job_type"));
    assert!(fixture.snapshot_for(&claimed.id().to_string()).is_none());
}

#[test]
fn handler_runs_a_pipeline_and_the_worker_succeeds_the_job() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    let registry = registry_of(&[Arc::clone(&alpha)]);
    let job = fixture.claimed_pipeline(item);
    let settings = default_settings(&registry.definitions());
    let handler = PipelineHandler::new(Arc::clone(&fixture.db), registry, settings, None, false);
    assert_eq!(handler.registry().len(), 1);
    assert!(handler.settings().enabled);

    let mut handlers = HandlerRegistry::new();
    handlers
        .register(handler)
        .expect("register pipeline handler");
    let worker = Worker::new(fixture.queue.clone(), handlers);
    let finished = worker.process_job(&job, Utc::now()).expect("worker pass");

    assert_eq!(finished.status(), JobStatus::Succeeded);
    assert_eq!(finished.progress(), 100);
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "succeeded");
    assert_eq!(stage_row(&snapshot, "alpha", 1).status, "succeeded");
    assert_eq!(alpha.calls(), 1);
}

#[test]
fn worker_maps_a_retryable_stage_failure_to_retry_wait() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new(
        "alpha",
        10,
        Behavior::Retryable(ErrorCode::InternalError),
    ));
    let registry = registry_of(&[Arc::clone(&alpha)]);
    let job = fixture.claimed_pipeline(item);
    let settings = default_settings(&registry.definitions());
    let handler = PipelineHandler::new(Arc::clone(&fixture.db), registry, settings, None, false);
    let mut handlers = HandlerRegistry::new();
    handlers
        .register(handler)
        .expect("register pipeline handler");
    let worker = Worker::new(fixture.queue.clone(), handlers);
    let finished = worker.process_job(&job, Utc::now()).expect("worker pass");

    assert_eq!(finished.status(), JobStatus::RetryWait);
    assert_eq!(finished.error_code(), Some("internal_error"));
    let snapshot = fixture.snapshot(&job);
    assert_eq!(snapshot.run.status, "failed");
    assert_eq!(snapshot.run.outcome.as_deref(), Some("failed"));
    assert_eq!(stage_row(&snapshot, "alpha", 1).status, "failed");
}

// ---------------------------------------------------------------------------
// Fingerprinted stage checkpoints & retry resume
// ---------------------------------------------------------------------------

#[test]
fn retry_attempt_reuses_succeeded_reusable_stage_and_skips_reexecution() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::reusable("alpha", 10, Behavior::Continue, 1));
    let beta = Arc::new(FakeStage::new(
        "beta",
        20,
        Behavior::Retryable(ErrorCode::InternalError),
    ));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let settings = settings_for(&registry);
    let job_attempt_1 = fixture.claimed_pipeline(item);

    let err = runner(&fixture, &registry, settings.clone())
        .execute(&job_attempt_1)
        .expect_err("attempt 1 fails at beta");
    assert!(err.retryable);
    assert_eq!(alpha.calls(), 1);
    assert_eq!(beta.calls(), 1);

    fixture
        .queue
        .fail(
            job_attempt_1.id(),
            err.error.code().as_str(),
            Some(err.error.message()),
            true,
            Utc::now(),
            Some(0),
        )
        .expect("move job to retry_wait");
    let job_attempt_2 = fixture.claim();
    assert_eq!(job_attempt_2.attempts(), 2);

    beta.set_behavior(Behavior::Continue);
    let outcome = runner(&fixture, &registry, settings)
        .execute(&job_attempt_2)
        .expect("attempt 2 completes");
    assert_eq!(outcome, PipelineOutcome::Completed);
    assert_eq!(
        alpha.calls(),
        1,
        "reusable alpha must not re-run on attempt 2 when config and inputs are unchanged"
    );
    assert_eq!(beta.calls(), 2, "failed beta runs again on attempt 2");

    let snapshot = fixture.snapshot(&job_attempt_2);
    let alpha_1 = stage_row(&snapshot, "alpha", 1);
    let alpha_2 = stage_row(&snapshot, "alpha", 2);
    assert!(alpha_1.input_fingerprint.is_some());
    assert_eq!(alpha_2.status, "succeeded");
    assert_eq!(alpha_2.decision.as_deref(), Some("continue"));
    assert_eq!(alpha_2.input_fingerprint, alpha_1.input_fingerprint);
    assert_eq!(alpha_2.result, alpha_1.result);
    assert!(snapshot.logs.iter().any(|log| {
        log.attempt == 2 && log.event == "stage_reused" && log.stage_id.as_deref() == Some("alpha")
    }));
}

#[test]
fn changed_stage_config_invalidates_checkpoint_and_reexecutes() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::reusable("alpha", 10, Behavior::Continue, 1));
    let beta = Arc::new(FakeStage::new(
        "beta",
        20,
        Behavior::Retryable(ErrorCode::InternalError),
    ));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta)]);
    let settings_v1 = settings_for(&registry);
    let job_attempt_1 = fixture.claimed_pipeline(item);

    let err = runner(&fixture, &registry, settings_v1.clone())
        .execute(&job_attempt_1)
        .expect_err("attempt 1 fails at beta");
    fixture
        .queue
        .fail(
            job_attempt_1.id(),
            err.error.code().as_str(),
            Some(err.error.message()),
            true,
            Utc::now(),
            Some(0),
        )
        .expect("retry_wait");
    let job_attempt_2 = fixture.claim();

    let mut settings_v2 = settings_v1;
    settings_v2
        .stages
        .iter_mut()
        .find(|s| s.id == "alpha")
        .expect("alpha setting")
        .options
        .insert(
            "marker".to_owned(),
            PipelineSettingValue::Text("updated-marker".to_owned()),
        );
    beta.set_behavior(Behavior::Continue);

    runner(&fixture, &registry, settings_v2)
        .execute(&job_attempt_2)
        .expect("attempt 2 completes");
    assert_eq!(
        alpha.calls(),
        2,
        "changed stage config must invalidate alpha checkpoint"
    );
    let snapshot = fixture.snapshot(&job_attempt_2);
    let alpha_1 = stage_row(&snapshot, "alpha", 1);
    let alpha_2 = stage_row(&snapshot, "alpha", 2);
    assert_ne!(alpha_1.input_fingerprint, alpha_2.input_fingerprint);
    assert_eq!(
        alpha_2.result["handled"],
        serde_json::json!("updated-marker")
    );
}

#[test]
fn changed_upstream_output_invalidates_downstream_checkpoint() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let alpha = Arc::new(FakeStage::new("alpha", 10, Behavior::Continue));
    alpha.set_dynamic_marker("out-v1");
    let beta = Arc::new(FakeStage::reusable("beta", 20, Behavior::Continue, 1));
    let gamma = Arc::new(FakeStage::new(
        "gamma",
        30,
        Behavior::Retryable(ErrorCode::InternalError),
    ));
    let registry = registry_of(&[Arc::clone(&alpha), Arc::clone(&beta), Arc::clone(&gamma)]);
    let settings = settings_for(&registry);
    let job_attempt_1 = fixture.claimed_pipeline(item);

    let err = runner(&fixture, &registry, settings.clone())
        .execute(&job_attempt_1)
        .expect_err("attempt 1 fails at gamma");
    assert_eq!(alpha.calls(), 1);
    assert_eq!(beta.calls(), 1);
    assert_eq!(gamma.calls(), 1);

    fixture
        .queue
        .fail(
            job_attempt_1.id(),
            err.error.code().as_str(),
            Some(err.error.message()),
            true,
            Utc::now(),
            Some(0),
        )
        .expect("retry_wait");
    let job_attempt_2 = fixture.claim();

    alpha.set_dynamic_marker("out-v2");
    gamma.set_behavior(Behavior::Continue);
    runner(&fixture, &registry, settings)
        .execute(&job_attempt_2)
        .expect("attempt 2 completes");

    assert_eq!(alpha.calls(), 2, "AlwaysRun alpha runs on attempt 2");
    assert_eq!(
        beta.calls(),
        2,
        "upstream alpha output changed, so reusable beta must re-execute"
    );
}

#[test]
fn skip_decision_or_always_run_stage_is_never_reused() {
    let fixture = Fixture::new();
    let item = fixture.item();
    let always = Arc::new(FakeStage::new("always", 10, Behavior::Continue));
    let skipped = Arc::new(FakeStage::reusable(
        "skipped",
        20,
        Behavior::Skip("temporary_skip"),
        1,
    ));
    let failing = Arc::new(FakeStage::new(
        "failing",
        30,
        Behavior::Retryable(ErrorCode::InternalError),
    ));
    let registry = registry_of(&[
        Arc::clone(&always),
        Arc::clone(&skipped),
        Arc::clone(&failing),
    ]);
    let settings = settings_for(&registry);
    let job_attempt_1 = fixture.claimed_pipeline(item);

    let err = runner(&fixture, &registry, settings.clone())
        .execute(&job_attempt_1)
        .expect_err("attempt 1 fails at third stage");
    fixture
        .queue
        .fail(
            job_attempt_1.id(),
            err.error.code().as_str(),
            Some(err.error.message()),
            true,
            Utc::now(),
            Some(0),
        )
        .expect("retry_wait");
    let job_attempt_2 = fixture.claim();

    skipped.set_behavior(Behavior::Continue);
    failing.set_behavior(Behavior::Continue);
    runner(&fixture, &registry, settings)
        .execute(&job_attempt_2)
        .expect("attempt 2 completes");

    assert_eq!(always.calls(), 2, "AlwaysRun stage is never reused");
    assert_eq!(skipped.calls(), 2, "Skip outcome is never reused");

    let snapshot = fixture.snapshot(&job_attempt_2);
    assert!(stage_row(&snapshot, "always", 1)
        .input_fingerprint
        .is_none());
    assert!(stage_row(&snapshot, "skipped", 1)
        .input_fingerprint
        .is_none());
    assert!(stage_row(&snapshot, "skipped", 2)
        .input_fingerprint
        .is_some());
}
