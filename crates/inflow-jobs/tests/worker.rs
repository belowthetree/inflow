//! Behavioural tests for the generic worker, handler registry and worker pool.
//!
//! Every test uses a fresh database under [`inflow_testkit::TempDataDir`]. Handlers
//! here are explicit test doubles that record calls; no real parse/embed/memory
//! work is faked. Covered contract points (review-round-11 §2.4):
//! missing-handler `unsupported_operation`, success/progress, retryable and fatal
//! failures, duplicate registration, non-running jobs returned unchanged,
//! cancellation winning over success, panic mapping, `run` recovering leases
//! before the first claim without waiting for delayed retries, second-pool
//! rejection, config validation and lock release on stop.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};

use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::ids::JobId;
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::{
    HandlerRegistry, Job, JobExecutionHook, JobFailure, JobHandler, JobQueue, JobResult, Worker,
    WorkerPool, WorkerPoolConfig, DEFAULT_LEASE_SECONDS, DEFAULT_POLL_INTERVAL, MAX_LEASE_SECONDS,
    MAX_WORKER_COUNT,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

// ---------------------------------------------------------------------------
// fixtures and helpers
// ---------------------------------------------------------------------------

const JOB_TYPE: JobType = JobType::MemoryRebuild;

fn fixture() -> (TempDataDir, Arc<Db>, JobQueue) {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
    let queue = JobQueue::new(Arc::clone(&db));
    (dir, db, queue)
}

fn enqueue(queue: &JobQueue, key: &str, max_attempts: u32) -> Job {
    enqueue_at(queue, key, max_attempts, Utc::now())
}

fn enqueue_at(queue: &JobQueue, key: &str, max_attempts: u32, now: DateTime<Utc>) -> Job {
    queue
        .enqueue_memory(
            JOB_TYPE,
            "global",
            "memory-v1",
            0,
            max_attempts,
            Some(key),
            now,
        )
        .expect("enqueue memory job")
        .job
}

fn claim(queue: &JobQueue, lease_seconds: u32) -> Job {
    queue
        .claim_next(Utc::now(), lease_seconds, None)
        .expect("claim a job")
        .expect("a ready job")
}

fn registry_with<H: JobHandler + 'static>(handler: Arc<H>) -> HandlerRegistry {
    let mut registry = HandlerRegistry::new();
    let handler: Arc<dyn JobHandler> = handler;
    registry.register_shared(handler).expect("register handler");
    registry
}

fn wait_for_status(queue: &JobQueue, job_id: JobId, expected: &[JobStatus]) -> Job {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let job = queue.get(job_id).expect("read job");
        if expected.contains(&job.status()) {
            return job;
        }
        assert!(
            Instant::now() < deadline,
            "job {job_id} stayed in {} instead of {expected:?}",
            job.status()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn lock_row_count(db: &Db) -> i64 {
    db.read(|connection| {
        connection
            .query_row(
                "SELECT COUNT(*) FROM locks WHERE name = 'jobs.worker'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(format!("count locks: {error}")))
    })
    .expect("read locks")
}

// ---------------------------------------------------------------------------
// test handler
// ---------------------------------------------------------------------------

struct TestHandler {
    job_type: JobType,
    calls: AtomicUsize,
    last_attempts: AtomicU32,
    last_status: Mutex<Option<JobStatus>>,
    observed_progress: Mutex<Vec<u8>>,
    progress: Option<u8>,
    cancel: bool,
    failure: Option<JobFailure>,
    panic_message: Option<&'static str>,
    panic_on_key: Option<&'static str>,
}

impl TestHandler {
    fn new() -> Self {
        Self {
            job_type: JOB_TYPE,
            calls: AtomicUsize::new(0),
            last_attempts: AtomicU32::new(0),
            last_status: Mutex::new(None),
            observed_progress: Mutex::new(Vec::new()),
            progress: None,
            cancel: false,
            failure: None,
            panic_message: None,
            panic_on_key: None,
        }
    }

    fn with_progress(mut self, progress: u8) -> Self {
        self.progress = Some(progress);
        self
    }

    fn with_cancel(mut self) -> Self {
        self.cancel = true;
        self
    }

    fn with_failure(mut self, failure: JobFailure) -> Self {
        self.failure = Some(failure);
        self
    }

    fn with_panic(mut self, message: &'static str) -> Self {
        self.panic_message = Some(message);
        self
    }

    fn with_panic_on_key(mut self, pattern: &'static str) -> Self {
        self.panic_on_key = Some(pattern);
        self
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn observed_progress(&self) -> Vec<u8> {
        self.observed_progress
            .lock()
            .expect("progress lock")
            .clone()
    }

    fn last_status(&self) -> Option<JobStatus> {
        *self.last_status.lock().expect("status lock")
    }
}

impl JobHandler for TestHandler {
    fn job_type(&self) -> JobType {
        self.job_type
    }

    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.last_attempts.store(job.attempts(), Ordering::SeqCst);
        *self.last_status.lock().expect("status lock") = Some(job.status());

        if let Some(progress) = self.progress {
            queue
                .update_progress(job.id(), progress, Utc::now())
                .map_err(JobFailure::fatal)?;
            if let Ok(current) = queue.get(job.id()) {
                self.observed_progress
                    .lock()
                    .expect("progress lock")
                    .push(current.progress());
            }
        }
        if self.cancel {
            queue
                .cancel(job.id(), Utc::now())
                .map_err(JobFailure::fatal)?;
        }
        if let Some(pattern) = self.panic_on_key {
            if job.idempotency_key().contains(pattern) {
                panic!("test handler panic for {pattern}");
            }
        }
        if let Some(message) = self.panic_message {
            panic!("{message}");
        }
        match &self.failure {
            Some(failure) => Err(failure.clone()),
            None => Ok(()),
        }
    }
}

fn test_handler() -> Arc<TestHandler> {
    Arc::new(TestHandler::new())
}

/// Two jobs meet at this handler: each announces it started and then waits
/// until the test releases both. Two announcements therefore prove the pool
/// really runs two worker loops; a single-loop pool times out and fails instead
/// of hanging the test forever.
struct ConcurrentHandler {
    started: Mutex<mpsc::Sender<()>>,
    release: Arc<(Mutex<bool>, Condvar)>,
    calls: AtomicUsize,
}

impl JobHandler for ConcurrentHandler {
    fn job_type(&self) -> JobType {
        JOB_TYPE
    }

    fn execute(&self, _job: &Job, _queue: &JobQueue) -> JobResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self
            .started
            .lock()
            .expect("started sender")
            .send(())
            .is_err()
        {
            return Err(JobFailure::fatal(IwError::internal(
                "the concurrent test receiver is closed",
            )));
        }
        let (gate, condvar) = &*self.release;
        let guard = gate.lock().expect("release gate");
        let (_guard, timeout) = condvar
            .wait_timeout_while(guard, Duration::from_secs(5), |released| !*released)
            .expect("wait for the release gate");
        if timeout.timed_out() {
            return Err(JobFailure::fatal(IwError::internal(
                "no second worker loop executed concurrently",
            )));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// handler mapping
// ---------------------------------------------------------------------------

#[test]
fn a_missing_handler_fails_non_retryably_with_unsupported_operation() {
    let (_dir, _db, queue) = fixture();
    let job = enqueue(&queue, "missing-handler", 3);
    let worker = Worker::new(queue.clone(), HandlerRegistry::new());

    let processed = worker
        .process_next(Utc::now(), 30)
        .expect("process next")
        .expect("one job");
    assert_eq!(processed.id(), job.id());
    assert_eq!(processed.status(), JobStatus::Failed);
    assert_eq!(processed.attempts(), 1);
    assert_eq!(processed.error_code(), Some("unsupported_operation"));
    assert!(processed.error_message().is_some_and(|message| {
        message.contains("memory_rebuild") && message.contains("handler")
    }));
    assert_eq!(processed.progress(), 0);

    let failure = Worker::missing_handler_failure(&job);
    assert!(!failure.retryable);
    assert_eq!(failure.code(), ErrorCode::UnsupportedOperation);
    assert_eq!(failure.error.details()["handler"], "missing");
    assert_eq!(failure.error.details()["job_type"], "memory_rebuild");
}

#[test]
fn a_successful_handler_is_recorded_with_progress_100() {
    let (_dir, _db, queue) = fixture();
    let job = enqueue(&queue, "success", 3);
    let running = claim(&queue, 30);
    let handler = test_handler();
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));

    let processed = worker
        .process_job(&running, Utc::now())
        .expect("process job");
    assert_eq!(processed.id(), job.id());
    assert_eq!(processed.status(), JobStatus::Succeeded);
    assert_eq!(processed.progress(), 100);
    assert!(processed.finished_at().is_some());
    assert!(processed.lease_expires_at().is_none());
    assert!(processed.error_code().is_none());

    assert_eq!(handler.calls(), 1);
    assert_eq!(handler.last_status(), Some(JobStatus::Running));
    assert_eq!(handler.last_attempts.load(Ordering::SeqCst), 1);
}

#[test]
fn a_handler_can_report_progress_while_running() {
    let (_dir, _db, queue) = fixture();
    enqueue(&queue, "progress", 3);
    let running = claim(&queue, 30);
    let handler = Arc::new(TestHandler::new().with_progress(42));
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));

    let processed = worker
        .process_job(&running, Utc::now())
        .expect("process job");
    assert_eq!(handler.observed_progress(), vec![42]);
    assert_eq!(processed.progress(), 100);
    assert_eq!(handler.calls(), 1);
}

#[test]
fn a_retryable_failure_schedules_retry_wait() {
    let (_dir, _db, queue) = fixture();
    let job = enqueue(&queue, "retryable", 3);
    let running = claim(&queue, 30);
    let now = Utc::now();
    let handler = Arc::new(
        TestHandler::new().with_failure(JobFailure::transient(IwError::new(
            ErrorCode::ParseFailed,
            "temporary parser failure",
        ))),
    );
    let worker = Worker::new(queue.clone(), registry_with(handler));

    let processed = worker.process_job(&running, now).expect("process job");
    assert_eq!(processed.status(), JobStatus::RetryWait);
    assert_eq!(processed.error_code(), Some("parse_failed"));
    assert_eq!(processed.error_message(), Some("temporary parser failure"));
    assert!(processed.next_attempt_at().is_some_and(|next| next > now));
    assert!(processed.lease_expires_at().is_none());
    assert_eq!(processed.attempts(), 1);
    assert_eq!(job.id(), processed.id());
}

#[test]
fn a_fatal_failure_marks_the_job_failed() {
    let (_dir, _db, queue) = fixture();
    enqueue(&queue, "fatal", 3);
    let running = claim(&queue, 30);
    let handler = Arc::new(
        TestHandler::new().with_failure(JobFailure::fatal(IwError::new(
            ErrorCode::InvalidInput,
            "the input is not parseable",
        ))),
    );
    let worker = Worker::new(queue.clone(), registry_with(handler));

    let processed = worker
        .process_job(&running, Utc::now())
        .expect("process job");
    assert_eq!(processed.status(), JobStatus::Failed);
    assert_eq!(processed.error_code(), Some("invalid_input"));
    assert!(processed.finished_at().is_some());
    assert!(processed.next_attempt_at().is_none());
}

#[test]
fn registering_two_handlers_for_one_type_is_duplicate_tool() {
    let mut registry = HandlerRegistry::new();
    registry
        .register(TestHandler::new())
        .expect("first registration");
    let error = registry
        .register(TestHandler::new())
        .expect_err("duplicate must fail");
    assert_eq!(error.code(), ErrorCode::DuplicateTool);
    assert_eq!(error.details()["job_type"], "memory_rebuild");
    assert_eq!(registry.len(), 1);
    assert!(registry.contains(JOB_TYPE));
    assert!(!registry.is_empty());
    assert!(registry.get(JOB_TYPE).is_some());

    let mut other = TestHandler::new();
    other.job_type = JobType::ParseDocument;
    registry
        .register(other)
        .expect("different type registration");
    assert_eq!(registry.len(), 2);
}

// ---------------------------------------------------------------------------
// state authority
// ---------------------------------------------------------------------------

#[test]
fn a_non_running_job_is_returned_unchanged_without_invoking_the_handler() {
    let (_dir, _db, queue) = fixture();
    let queued = enqueue(&queue, "queued", 3);
    let handler = test_handler();
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));

    let returned = worker
        .process_job(&queued, Utc::now())
        .expect("process queued job");
    assert_eq!(returned, queued);
    assert_eq!(returned.status(), JobStatus::Queued);
    assert_eq!(handler.calls(), 0);
}

#[test]
fn a_cancelled_running_job_is_not_executed() {
    let (_dir, _db, queue) = fixture();
    let job = enqueue(&queue, "cancel-before-process", 3);
    let stale = claim(&queue, 30);
    queue.cancel(job.id(), Utc::now()).expect("cancel");
    let handler = test_handler();
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));

    let returned = worker
        .process_job(&stale, Utc::now())
        .expect("process cancelled job");
    assert_eq!(returned.status(), JobStatus::Cancelled);
    assert_eq!(handler.calls(), 0);
    assert_eq!(
        queue.get(job.id()).expect("read job").status(),
        JobStatus::Cancelled
    );
}

#[test]
fn a_handler_cancelling_its_job_is_not_overwritten_by_success() {
    let (_dir, _db, queue) = fixture();
    let job = enqueue(&queue, "cancel-inside", 3);
    let running = claim(&queue, 30);
    let handler = Arc::new(TestHandler::new().with_cancel());
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));

    let returned = worker
        .process_job(&running, Utc::now())
        .expect("process job");
    assert_eq!(handler.calls(), 1);
    assert_eq!(returned.status(), JobStatus::Cancelled);
    let stored = queue.get(job.id()).expect("read job");
    assert_eq!(stored.status(), JobStatus::Cancelled);
    assert!(stored.error_code().is_none());
    assert!(stored.finished_at().is_some());
}

#[test]
fn a_handler_failure_after_cancel_does_not_overwrite_the_cancellation() {
    let (_dir, _db, queue) = fixture();
    let job = enqueue(&queue, "cancel-then-fail", 3);
    let running = claim(&queue, 30);
    let handler = Arc::new(
        TestHandler::new()
            .with_cancel()
            .with_failure(JobFailure::transient(IwError::new(
                ErrorCode::ParseFailed,
                "fails after the cancel",
            ))),
    );
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));

    let returned = worker
        .process_job(&running, Utc::now())
        .expect("process job");
    assert_eq!(handler.calls(), 1);
    assert_eq!(returned.status(), JobStatus::Cancelled);
    assert!(returned.error_code().is_none());
    assert_eq!(
        queue.get(job.id()).expect("read job").status(),
        JobStatus::Cancelled
    );
}

#[test]
fn a_panicking_handler_is_recorded_instead_of_leaving_the_job_running() {
    let (_dir, _db, queue) = fixture();
    let retryable = enqueue(&queue, "panic-retry", 3);
    let fatal = enqueue(&queue, "panic-fail", 1);
    let handler = Arc::new(TestHandler::new().with_panic("handler exploded"));
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));

    let first = worker
        .process_next(Utc::now(), 30)
        .expect("process retryable job")
        .expect("one job");
    assert_eq!(first.id(), retryable.id());
    assert_eq!(first.status(), JobStatus::RetryWait);
    assert_eq!(first.error_code(), Some("internal_error"));
    assert!(first
        .error_message()
        .is_some_and(|message| message.contains("panicked")));

    let second = worker
        .process_next(Utc::now(), 30)
        .expect("process fatal job")
        .expect("one job");
    assert_eq!(second.id(), fatal.id());
    assert_eq!(second.status(), JobStatus::Failed);
    assert_eq!(second.error_code(), Some("internal_error"));
    assert_eq!(handler.calls(), 2);
}

// ---------------------------------------------------------------------------
// run
// ---------------------------------------------------------------------------

#[test]
fn run_recovers_expired_leases_first_and_never_waits_for_a_delayed_retry() {
    let (_dir, _db, queue) = fixture();
    // Enqueue in the past so a claim made at `base` can legitimately expire
    // while every stored `updated_at` stays >= `created_at`.
    let base = Utc::now() - ChronoDuration::seconds(120);
    let stale = enqueue_at(&queue, "stale", 3, base);
    let delayed = enqueue_at(&queue, "delayed", 3, base);
    let ready = enqueue_at(&queue, "ready", 3, base);

    // Leave `stale` running with a lease that expired long ago.
    let claimed = queue
        .claim_next(base, 1, None)
        .expect("claim stale")
        .expect("stale job");
    assert_eq!(claimed.id(), stale.id());

    // Take `delayed` out of the ready set with a one-hour retry delay.
    let delayed_claim = claim(&queue, 30);
    assert_eq!(delayed_claim.id(), delayed.id());
    let retry_wait = queue
        .fail(
            delayed.id(),
            "parse_failed",
            Some("later"),
            true,
            Utc::now(),
            Some(3600),
        )
        .expect("schedule delayed retry");
    assert_eq!(retry_wait.id(), delayed.id());
    assert_eq!(retry_wait.status(), JobStatus::RetryWait);
    let delayed_id = delayed.id();
    let ready_id = ready.id();

    let handler = test_handler();
    let worker = Worker::new(queue.clone(), registry_with(Arc::clone(&handler)));
    let started = Instant::now();
    let processed = worker.run(10, 30).expect("run worker");
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(5),
        "run waited for a delayed retry ({elapsed:?})"
    );
    let ids: Vec<JobId> = processed.iter().map(Job::id).collect();
    assert_eq!(ids.len(), 2, "only the reclaimed job and the ready job run");
    assert!(ids.contains(&stale.id()));
    assert!(ids.contains(&ready_id));
    assert!(!ids.contains(&delayed_id));

    let recovered = queue.get(stale.id()).expect("read stale job");
    assert_eq!(recovered.status(), JobStatus::Succeeded);
    assert_eq!(recovered.attempts(), 2);
    assert!(recovered.error_code().is_none());

    let untouched = queue.get(delayed_id).expect("read delayed job");
    assert_eq!(untouched.status(), JobStatus::RetryWait);
    assert!(untouched
        .next_attempt_at()
        .is_some_and(|next| next > Utc::now()));
    assert_eq!(handler.calls(), 2);
}

// ---------------------------------------------------------------------------
// worker pool
// ---------------------------------------------------------------------------

#[test]
fn pool_config_validates_worker_count_lease_and_poll() {
    let (_dir, _db, queue) = fixture();
    let registry = HandlerRegistry::new();

    let invalid = [
        WorkerPoolConfig::new(0),
        WorkerPoolConfig::new(MAX_WORKER_COUNT + 1),
        WorkerPoolConfig::new(1).with_lease_seconds(0),
        WorkerPoolConfig::new(1).with_lease_seconds(MAX_LEASE_SECONDS + 1),
        WorkerPoolConfig::new(1).with_poll_interval(Duration::ZERO),
        WorkerPoolConfig::new(1).with_poll_interval(Duration::from_secs(7200)),
    ];
    for config in invalid {
        assert!(
            WorkerPool::new(queue.clone(), registry.clone(), config).is_err(),
            "invalid config was accepted"
        );
    }

    let default = WorkerPoolConfig::default();
    assert_eq!(default.worker_count(), 1);
    assert_eq!(default.lease_seconds(), DEFAULT_LEASE_SECONDS);
    assert_eq!(default.poll_interval(), DEFAULT_POLL_INTERVAL);

    let mut pool = WorkerPool::new(
        queue.clone(),
        registry,
        WorkerPoolConfig::new(2)
            .with_lease_seconds(2)
            .with_poll_interval(Duration::from_millis(20)),
    )
    .expect("valid config");
    assert!(!pool.is_running());
    assert_eq!(pool.config().worker_count(), 2);
    assert_eq!(pool.owner_id().len(), 36);
    pool.start().expect("start pool");
    assert!(pool.is_running());
    pool.stop().expect("stop pool");
    assert!(!pool.is_running());
}

#[test]
fn a_second_pool_is_rejected_until_the_first_stops() {
    let (_dir, db, queue) = fixture();
    let mut first = WorkerPool::new(
        queue.clone(),
        HandlerRegistry::new(),
        WorkerPoolConfig::new(1)
            .with_lease_seconds(2)
            .with_poll_interval(Duration::from_millis(20)),
    )
    .expect("first pool");
    let mut second = WorkerPool::new(
        queue.clone(),
        HandlerRegistry::new(),
        WorkerPoolConfig::new(1)
            .with_lease_seconds(2)
            .with_poll_interval(Duration::from_millis(20)),
    )
    .expect("second pool");

    first.start().expect("first pool starts");
    let error = second.start().expect_err("second pool must be rejected");
    assert_eq!(error.code(), ErrorCode::JobStateError);
    assert!(error.message().contains("already held"));
    assert_eq!(lock_row_count(&db), 1);

    first.stop().expect("first pool stops");
    assert_eq!(lock_row_count(&db), 0, "stop must release the lock");
    second.start().expect("second pool starts after stop");
    second.stop().expect("second pool stops");
    assert_eq!(lock_row_count(&db), 0);
}

#[test]
fn a_pool_processes_jobs_and_survives_a_handler_panic() {
    let (_dir, db, queue) = fixture();
    let panicking = enqueue(&queue, "pool-panic", 1);
    let good = enqueue(&queue, "pool-good", 1);
    let handler = Arc::new(TestHandler::new().with_panic_on_key("pool-panic"));

    let mut pool = WorkerPool::new(
        queue.clone(),
        registry_with(Arc::clone(&handler)),
        WorkerPoolConfig::new(2)
            .with_lease_seconds(2)
            .with_poll_interval(Duration::from_millis(20)),
    )
    .expect("pool");
    pool.start().expect("start pool");

    let panicked = wait_for_status(
        &queue,
        panicking.id(),
        &[JobStatus::Failed, JobStatus::RetryWait],
    );
    let succeeded = wait_for_status(&queue, good.id(), &[JobStatus::Succeeded]);
    assert_eq!(panicked.status(), JobStatus::Failed);
    assert_eq!(panicked.error_code(), Some("internal_error"));
    assert_eq!(succeeded.progress(), 100);
    assert_eq!(handler.calls(), 2);

    // The lock is still held while the pool is alive.
    assert_eq!(lock_row_count(&db), 1);
    pool.stop().expect("stop pool");
    assert_eq!(lock_row_count(&db), 0, "stop must release the lock");

    // A new pool can take over immediately after the graceful stop.
    let mut replacement = WorkerPool::new(
        queue.clone(),
        HandlerRegistry::new(),
        WorkerPoolConfig::new(1)
            .with_lease_seconds(2)
            .with_poll_interval(Duration::from_millis(20)),
    )
    .expect("replacement pool");
    replacement.start().expect("replacement starts");
    replacement.stop().expect("replacement stops");
}

#[test]
fn a_pool_runs_the_configured_number_of_worker_loops() {
    let (_dir, _db, queue) = fixture();
    let (sender, receiver) = mpsc::channel();
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let handler = Arc::new(ConcurrentHandler {
        started: Mutex::new(sender),
        release: Arc::clone(&release),
        calls: AtomicUsize::new(0),
    });

    let mut pool = WorkerPool::new(
        queue.clone(),
        registry_with(Arc::clone(&handler)),
        WorkerPoolConfig::new(2)
            .with_lease_seconds(2)
            .with_poll_interval(Duration::from_millis(20)),
    )
    .expect("pool config");
    let first = enqueue(&queue, "worker-loop-1", 1);
    let second = enqueue(&queue, "worker-loop-2", 1);
    pool.start().expect("start the pool");

    for _ in 0..2 {
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("both configured worker loops must execute a job");
    }
    {
        let (gate, condvar) = &*release;
        *gate.lock().expect("release gate") = true;
        condvar.notify_all();
    }

    let first = wait_for_status(&queue, first.id(), &[JobStatus::Succeeded]);
    let second = wait_for_status(&queue, second.id(), &[JobStatus::Succeeded]);
    assert_eq!(first.attempts(), 1);
    assert_eq!(second.attempts(), 1);
    assert_eq!(handler.calls.load(Ordering::SeqCst), 2);
    pool.stop().expect("stop the pool");
}

struct RecordingHook {
    before: AtomicUsize,
    after_ok: AtomicUsize,
    dropped: Arc<AtomicUsize>,
}

struct DropCounter(Arc<AtomicUsize>);

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl JobExecutionHook for RecordingHook {
    fn before_job(&self, _job: &Job) -> Option<Box<dyn Send>> {
        self.before.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(DropCounter(Arc::clone(&self.dropped))))
    }

    fn after_job(&self, _job: &Job, succeeded: bool) {
        if succeeded {
            self.after_ok.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[test]
fn event_driven_wakeup_executes_job_immediately_during_long_idle_sleep() {
    let (_dir, _db, queue) = fixture();
    let handler = Arc::new(TestHandler::new());
    let hook = Arc::new(RecordingHook {
        before: AtomicUsize::new(0),
        after_ok: AtomicUsize::new(0),
        dropped: Arc::new(AtomicUsize::new(0)),
    });

    // Long 30 s idle cap: without event-driven wakeup this test would time out
    // waiting for a poll tick.
    let mut pool = WorkerPool::new(
        queue.clone(),
        registry_with(Arc::clone(&handler)),
        WorkerPoolConfig::new(1)
            .with_lease_seconds(10)
            .with_poll_interval(Duration::from_millis(200))
            .with_idle_poll_cap(Duration::from_secs(30)),
    )
    .expect("pool config")
    .with_hook(Arc::clone(&hook) as Arc<dyn JobExecutionHook>);

    pool.start().expect("start pool");
    // Let the worker enter its 30s idle sleep.
    thread::sleep(Duration::from_millis(80));

    let started = Instant::now();
    let job = enqueue(&queue, "wakeup-fast-1", 1);
    pool.notify_work();

    let settled = wait_for_status(&queue, job.id(), &[JobStatus::Succeeded]);
    let elapsed = started.elapsed();
    assert_eq!(settled.status(), JobStatus::Succeeded);
    assert!(
        elapsed < Duration::from_secs(2),
        "wakeup must interrupt long idle sleep quickly (took {elapsed:?})"
    );
    pool.stop().expect("stop pool");

    assert_eq!(hook.before.load(Ordering::SeqCst), 1);
    assert_eq!(hook.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(hook.after_ok.load(Ordering::SeqCst), 1);
}

#[test]
fn stale_attempt_completion_or_failure_never_overwrites_a_newer_running_attempt() {
    for failure_mode in [
        None,
        Some(JobFailure::fatal(IwError::new(
            ErrorCode::JobStateError,
            "stale",
        ))),
    ] {
        let (_dir, _db, queue) = fixture();
        let job = enqueue(&queue, "stale-worker-attempt", 3);
        let attempt1 = claim(&queue, 10);
        assert_eq!(attempt1.attempts(), 1);

        struct TakeoverHandler {
            failure: Option<JobFailure>,
        }
        impl JobHandler for TakeoverHandler {
            fn job_type(&self) -> JobType {
                JOB_TYPE
            }
            fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
                queue
                    .fail_for_attempt(
                        job.id(),
                        job.attempts(),
                        "lease_expired",
                        Some("simulated takeover"),
                        true,
                        Utc::now(),
                        Some(0),
                    )
                    .expect("fail attempt 1");
                let attempt2 = queue
                    .claim_next(Utc::now(), 60, None)
                    .expect("claim attempt 2")
                    .expect("attempt 2 ready");
                assert_eq!(attempt2.attempts(), 2);
                match &self.failure {
                    Some(failure) => Err(failure.clone()),
                    None => Ok(()),
                }
            }
        }

        let handler = Arc::new(TakeoverHandler {
            failure: failure_mode,
        });
        let worker = Worker::new(queue.clone(), registry_with(handler));
        let returned = worker
            .process_job(&attempt1, Utc::now())
            .expect("worker resolves against authoritative db");
        assert_eq!(returned.status(), JobStatus::Running);
        assert_eq!(returned.attempts(), 2);

        let stored = queue.get(job.id()).expect("read job");
        assert_eq!(stored.status(), JobStatus::Running);
        assert_eq!(stored.attempts(), 2);
    }
}

#[test]
fn pool_heartbeat_renews_active_job_leases_past_short_lease_window() {
    let (_dir, _db, queue) = fixture();
    let job = enqueue(&queue, "long-running-heartbeat", 2);

    struct SlowHandler {
        calls: AtomicUsize,
        duration: Duration,
    }
    impl JobHandler for SlowHandler {
        fn job_type(&self) -> JobType {
            JOB_TYPE
        }
        fn execute(&self, _job: &Job, _queue: &JobQueue) -> JobResult {
            self.calls.fetch_add(1, Ordering::SeqCst);
            thread::sleep(self.duration);
            Ok(())
        }
    }

    let handler = Arc::new(SlowHandler {
        calls: AtomicUsize::new(0),
        duration: Duration::from_millis(1500),
    });
    let mut pool = WorkerPool::new(
        queue.clone(),
        registry_with(Arc::clone(&handler)),
        WorkerPoolConfig::new(2)
            .with_lease_seconds(1)
            .with_poll_interval(Duration::from_millis(20)),
    )
    .expect("pool config");
    pool.start().expect("start pool");

    let settled = wait_for_status(&queue, job.id(), &[JobStatus::Succeeded, JobStatus::Failed]);
    pool.stop().expect("stop pool");

    assert_eq!(settled.status(), JobStatus::Succeeded);
    assert_eq!(
        settled.attempts(),
        1,
        "heartbeat must keep the lease alive so the second worker never reclaims it"
    );
    assert_eq!(handler.calls.load(Ordering::SeqCst), 1);
}
