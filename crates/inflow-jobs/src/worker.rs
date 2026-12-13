//! Generic job handlers, the worker loop and the multi-threaded worker pool.
//!
//! M2 deliberately does not implement any real parse/embed/memory work: later
//! milestones inject a [`JobHandler`] per [`JobType`], while this module owns the
//! policy around them:
//!
//! * a [`HandlerRegistry`] with one handler per type (duplicates are
//!   `duplicate_tool`);
//! * [`Worker::process_job`] mapping success to `progress = 100`, a
//!   [`JobFailure`] to the queue's retry/fail state machine, and a panicking
//!   handler to a retryable `internal_error` instead of leaving the job
//!   `running` forever;
//! * [`Worker::run`] recovering expired leases before the first claim and never
//!   sleeping until a delayed retry becomes due;
//! * [`WorkerPool`] holding the `jobs.worker` [`ProcessLock`], running a fixed
//!   number of loops plus a heartbeat that renews the lock every `lease / 3`,
//!   and releasing it on stop.
//!
//! ## State authority
//!
//! [`Worker::process_job`] re-reads the job from the database before doing any
//! work. A cancellation or another worker's transition therefore always wins:
//! only a currently `running` job is executed, and a success/failure write that
//! loses its state race returns the persisted row instead of overwriting it.
//!
//! ## Panic containment
//!
//! Handler panics are caught around [`JobHandler::execute`] and mapped to a
//! retryable `internal_error`, so the job cannot stay `running` with nobody
//! owning it. The pool additionally catches panics around each loop iteration;
//! the heartbeat keeps the process lock alive, so a panicking job never turns
//! into a lock that nobody can recover before its lease (and a process kill
//! always recovers through the lease).

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::ids::JobId;
use inflow_domain::{ErrorCode, IwError, Result};

use crate::locks::ProcessLock;
use crate::models::Job;
use crate::queue::{JobQueue, MAX_LEASE_SECONDS};

/// Name of the process-wide lock a [`WorkerPool`] must own.
pub const WORKER_LOCK_NAME: &str = "jobs.worker";

/// Default idle poll interval for a [`WorkerPool`].
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Smallest accepted pool poll interval.
pub const MIN_POLL_INTERVAL: Duration = Duration::from_millis(1);

/// Largest accepted pool poll interval (one hour).
pub const MAX_POLL_INTERVAL: Duration = Duration::from_secs(3600);

/// Largest accepted number of worker threads in one pool.
pub const MAX_WORKER_COUNT: u32 = 64;

/// Default idle poll cap when event-driven wakeup is attached (30 seconds).
///
/// With event-driven wakeup via [`WorkerWakeup::notify_work`], newly enqueued
/// jobs wake the pool immediately (< 5 ms), while an idle database avoids
/// waking the CPU every 500 ms so laptop cores can enter deep C-states.
pub const DEFAULT_IDLE_POLL_CAP: Duration = Duration::from_secs(30);

/// Cloneable event-driven wakeup handle for a [`WorkerPool`].
///
/// Uses a generation counter under the condvar mutex so a `notify_work()` call
/// that lands between `claim_next() -> None` and entering `wait()` can never be
/// lost.
#[derive(Clone, Default)]
pub struct WorkerWakeup {
    inner: Arc<WakeSignal>,
}

#[derive(Default)]
struct WakeSignal {
    state: Mutex<WakeState>,
    condvar: Condvar,
}

#[derive(Default)]
struct WakeState {
    stopped: bool,
    generation: u64,
}

impl WorkerWakeup {
    /// Create a fresh wakeup handle.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Wake an idle worker immediately because new work was enqueued or unblocked.
    pub fn notify_work(&self) {
        let mut guard = self.lock_state();
        guard.generation = guard.generation.wrapping_add(1);
        self.inner.condvar.notify_all();
    }

    /// Snapshot the current wakeup generation before checking the queue.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.lock_state().generation
    }

    fn request_stop(&self) {
        let mut guard = self.lock_state();
        guard.stopped = true;
        self.inner.condvar.notify_all();
    }

    fn reset_for_start(&self) {
        let mut guard = self.lock_state();
        guard.stopped = false;
    }

    fn is_stopped(&self) -> bool {
        self.lock_state().stopped
    }

    /// Wait until `stopped`, `generation != observed_gen`, or `duration` elapses.
    /// Returns `true` when stopped.
    fn wait_for_work_or_stop(&self, duration: Duration, observed_gen: u64) -> bool {
        let guard = self.lock_state();
        if guard.stopped {
            return true;
        }
        if guard.generation != observed_gen {
            return false;
        }
        let (guard, _timeout) = self
            .inner
            .condvar
            .wait_timeout(guard, duration)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.stopped
    }

    /// Wait purely until `stopped` or `duration` elapses (used by heartbeat).
    fn wait_stop(&self, duration: Duration) -> bool {
        let guard = self.lock_state();
        if guard.stopped {
            return true;
        }
        let (guard, _timeout) = self
            .inner
            .condvar
            .wait_timeout(guard, duration)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.stopped
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, WakeState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Optional lifecycle hook injected by higher layers (such as `inflow-core`) to
/// apply OS thread power throttling (EcoQoS), interactive yield, or post-job
/// watch callbacks without coupling `inflow-jobs` to platform APIs.
pub trait JobExecutionHook: Send + Sync {
    /// If the next claimable job has `priority`, optionally return a brief
    /// yield duration before claiming it (for example yielding low-priority
    /// background refreshes while the user is actively searching).
    fn defer_before_claim(&self, _next_priority: i32) -> Option<Duration> {
        None
    }

    /// Called right before `JobHandler::execute`; the returned guard is kept
    /// alive for the duration of the handler call and dropped immediately after.
    fn before_job(&self, _job: &Job) -> Option<Box<dyn Send>> {
        None
    }

    /// Called after the job reaches a terminal/settled state in the queue.
    fn after_job(&self, _job: &Job, _succeeded: bool) {}
}

/// A handler failure: the error recorded on the job plus whether it may retry.
///
/// The error's stable code becomes `jobs.error_code`, its message (truncated by
/// the queue) becomes `jobs.error_message`, and `retryable` selects
/// `retry_wait` versus `failed` subject to the job's remaining attempts.
#[derive(Debug, Clone)]
pub struct JobFailure {
    pub error: IwError,
    pub retryable: bool,
}

impl JobFailure {
    /// Build a failure with an explicit retryability decision.
    pub fn new(error: IwError, retryable: bool) -> Self {
        Self { error, retryable }
    }

    /// A failure that may be retried while attempts remain.
    pub fn transient(error: IwError) -> Self {
        Self::new(error, true)
    }

    /// A failure that must not be retried (configuration or contract errors).
    pub fn fatal(error: IwError) -> Self {
        Self::new(error, false)
    }

    /// The stable error code that will be persisted.
    pub fn code(&self) -> ErrorCode {
        self.error.code()
    }
}

/// Result alias used by [`JobHandler::execute`].
pub type JobResult = std::result::Result<(), JobFailure>;

/// One unit of work for a [`JobType`].
///
/// Implementations must be `Send + Sync` because one handler instance may be
/// shared by every thread of a [`WorkerPool`]. Progress and cancellation are
/// reported through the supplied [`JobQueue`]; the worker records the terminal
/// state itself.
pub trait JobHandler: Send + Sync {
    /// The job type this handler owns. Registration calls it once.
    fn job_type(&self) -> JobType;

    /// Execute the job. Returning `Ok(())` marks it succeeded with progress 100;
    /// returning [`JobFailure`] records the failure via [`JobQueue::fail`].
    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult;
}

/// A set of job handlers with at most one handler per [`JobType`].
///
/// Cloning is cheap and shares the same map until a clone registers something
/// new (copy-on-write). Registries are normally built before the pool starts and
/// only read afterwards.
#[derive(Clone, Default)]
pub struct HandlerRegistry {
    handlers: Arc<HashMap<JobType, Arc<dyn JobHandler>>>,
}

impl HandlerRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one handler. A second handler for the same type is
    /// `duplicate_tool` and leaves the first one in place.
    pub fn register<H: JobHandler + 'static>(&mut self, handler: H) -> Result<()> {
        self.register_shared(Arc::new(handler))
    }

    /// Register an already shared handler (for tests or later milestones that
    /// keep a typed handle for progress inspection).
    pub fn register_shared(&mut self, handler: Arc<dyn JobHandler>) -> Result<()> {
        let job_type = handler.job_type();
        let handlers = Arc::make_mut(&mut self.handlers);
        if handlers.contains_key(&job_type) {
            return Err(IwError::new(
                ErrorCode::DuplicateTool,
                "a job handler is already registered for this job type",
            )
            .with_detail("job_type", job_type.as_str()));
        }
        handlers.insert(job_type, handler);
        Ok(())
    }

    /// The handler registered for `job_type`, if any.
    pub fn get(&self, job_type: JobType) -> Option<Arc<dyn JobHandler>> {
        self.handlers.get(&job_type).cloned()
    }

    /// Whether a handler exists for `job_type`.
    pub fn contains(&self, job_type: JobType) -> bool {
        self.handlers.contains_key(&job_type)
    }

    /// Number of registered handlers.
    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    /// Whether no handler is registered.
    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }
}

/// A single-threaded executor over a [`JobQueue`].
///
/// The worker owns no threads and no process lock: a [`WorkerPool`] runs several
/// of them, and tests/CLI can call [`Worker::process_next`] directly. All ledger
/// state lives in the queue, so a worker instance itself is stateless apart from
/// the shared handler registry.
type ActiveJobList = Arc<Mutex<Vec<(JobId, u32)>>>;

#[derive(Clone)]
pub struct Worker {
    queue: JobQueue,
    handlers: HandlerRegistry,
    hook: Option<Arc<dyn JobExecutionHook>>,
    active_jobs: Option<ActiveJobList>,
}

impl Worker {
    /// Build a worker over `queue` with `handlers`.
    pub fn new(queue: JobQueue, handlers: HandlerRegistry) -> Self {
        Self {
            queue,
            handlers,
            hook: None,
            active_jobs: None,
        }
    }

    /// Attach an optional execution hook (QoS, interactive yield, post-job notifications).
    #[must_use]
    pub fn with_hook(mut self, hook: Arc<dyn JobExecutionHook>) -> Self {
        self.hook = Some(hook);
        self
    }

    fn with_active_jobs(mut self, active_jobs: ActiveJobList) -> Self {
        self.active_jobs = Some(active_jobs);
        self
    }

    /// The queue this worker uses.
    pub fn queue(&self) -> &JobQueue {
        &self.queue
    }

    /// The handler registry this worker uses.
    pub fn handlers(&self) -> &HandlerRegistry {
        &self.handlers
    }

    /// Recover expired leases, claim at most one ready job and execute it.
    ///
    /// Returns `Ok(None)` when no job is ready. Recovery runs before the claim so
    /// a job whose worker died is retried in the same pass instead of waiting for
    /// the next poll.
    pub fn process_next(&self, now: DateTime<Utc>, lease_seconds: u32) -> Result<Option<Job>> {
        self.queue.reclaim_expired_leases(now)?;
        match self.queue.claim_next(now, lease_seconds, None)? {
            Some(job) => self.process_job(&job, now).map(Some),
            None => Ok(None),
        }
    }

    /// Execute one already-claimed job.
    ///
    /// Expired leases are recovered first, then the database is authoritative:
    /// the job is re-read and a row that is no longer `running` (including one
    /// just reclaimed because its lease expired) is returned unchanged, so a
    /// cancellation is never overwritten. Success is recorded as `succeeded`
    /// with progress 100; a handler failure is recorded through
    /// [`JobQueue::fail`]. If the terminal write loses a race with a concurrent
    /// transition, the persisted row is returned instead of the stale attempt's
    /// result.
    pub fn process_job(&self, job: &Job, now: DateTime<Utc>) -> Result<Job> {
        self.queue.reclaim_expired_leases(now)?;
        let Some(current) = self.queue.find(job.id())? else {
            return Err(IwError::job_not_found(job.id()));
        };
        if current.status() != JobStatus::Running || current.attempts() != job.attempts() {
            return Ok(current);
        }

        let Some(handler) = self.handlers.get(current.job_type()) else {
            return self.record_failure(&current, Self::missing_handler_failure(&current), now);
        };

        let _active_guard = ActiveJobGuard::enter(
            self.active_jobs.as_ref().map(Arc::clone),
            (current.id(), current.attempts()),
        );
        let _qos_guard = self
            .hook
            .as_deref()
            .and_then(|hook| hook.before_job(&current));
        let outcome = catch_unwind(AssertUnwindSafe(|| handler.execute(&current, &self.queue)));
        drop(_qos_guard);
        drop(_active_guard);
        let final_job = match outcome {
            Ok(Ok(())) => {
                match self
                    .queue
                    .succeed_for_attempt(current.id(), current.attempts(), 100, now)
                {
                    Ok(job) => Ok(job),
                    Err(error) => self.settled_or_error(error, current.id()),
                }
            }
            Ok(Err(failure)) => self.record_failure(&current, failure, now),
            Err(_) => {
                // The payload is deliberately discarded: it can contain
                // arbitrary local state and is not a stable error surface.
                let failure = JobFailure::transient(
                    IwError::internal("job handler panicked")
                        .with_detail("handler", current.job_type().as_str())
                        .with_detail("job_type", current.job_type().as_str()),
                );
                self.record_failure(&current, failure, now)
            }
        };
        if let (Ok(ref settled), Some(hook)) = (&final_job, self.hook.as_deref()) {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                hook.after_job(settled, settled.status() == JobStatus::Succeeded);
            }));
        }
        final_job
    }

    /// Run up to `max_jobs` ready jobs, recovering expired leases first.
    ///
    /// A retry that is not yet due is left in `retry_wait`; the loop returns as
    /// soon as no job is immediately claimable instead of sleeping.
    pub fn run(&self, max_jobs: usize, lease_seconds: u32) -> Result<Vec<Job>> {
        self.queue.reclaim_expired_leases(Utc::now())?;
        let mut processed = Vec::new();
        for _ in 0..max_jobs {
            let now = Utc::now();
            match self.process_next(now, lease_seconds)? {
                Some(job) => processed.push(job),
                None => break,
            }
        }
        Ok(processed)
    }

    /// The non-retryable failure used when no handler is registered.
    ///
    /// The stable code is `unsupported_operation`; `details.handler` and
    /// `details.job_type` identify the missing registration while the message
    /// names the job type for logs.
    pub fn missing_handler_failure(job: &Job) -> JobFailure {
        JobFailure::fatal(
            IwError::unsupported_operation(format!(
                "no job handler is registered for job type '{}'",
                job.job_type()
            ))
            .with_detail("handler", "missing")
            .with_detail("job_type", job.job_type().as_str()),
        )
    }

    fn record_failure(&self, job: &Job, failure: JobFailure, now: DateTime<Utc>) -> Result<Job> {
        match self.queue.fail_for_attempt(
            job.id(),
            job.attempts(),
            failure.error.code().as_str(),
            Some(failure.error.message()),
            failure.retryable,
            now,
            None,
        ) {
            Ok(job) => Ok(job),
            Err(error) => self.settled_or_error(error, job.id()),
        }
    }

    /// A conditional transition that matched no row lost a race. The database
    /// state is authoritative, so return it (cancellation must not be
    /// overwritten); genuine storage errors are propagated.
    fn settled_or_error(&self, error: IwError, job_id: inflow_domain::ids::JobId) -> Result<Job> {
        if error.code() == ErrorCode::JobStateError {
            return self
                .queue
                .find(job_id)?
                .ok_or_else(|| IwError::job_not_found(job_id));
        }
        Err(error)
    }
}

/// Knobs for a [`WorkerPool`].
#[derive(Debug, Clone)]
pub struct WorkerPoolConfig {
    worker_count: u32,
    lease_seconds: u32,
    poll_interval: Duration,
    idle_poll_cap: Option<Duration>,
}

impl WorkerPoolConfig {
    /// A config with the given worker count, a 300 s lease and a 500 ms poll.
    pub fn new(worker_count: u32) -> Self {
        Self {
            worker_count,
            lease_seconds: crate::queue::DEFAULT_LEASE_SECONDS,
            poll_interval: DEFAULT_POLL_INTERVAL,
            idle_poll_cap: None,
        }
    }

    /// Replace the process-lock / job lease (1–86400 seconds).
    pub fn with_lease_seconds(mut self, lease_seconds: u32) -> Self {
        self.lease_seconds = lease_seconds;
        self
    }

    /// Replace the idle poll interval (1 ms–1 h).
    pub fn with_poll_interval(mut self, poll_interval: Duration) -> Self {
        self.poll_interval = poll_interval;
        self
    }

    /// Enable event-driven adaptive idle sleeping up to `cap` when the queue is empty.
    ///
    /// Workers sleep until `min(next_due_retry_at, cap)` and wake immediately
    /// when [`WorkerWakeup::notify_work`] is called.
    pub fn with_idle_poll_cap(mut self, cap: Duration) -> Self {
        self.idle_poll_cap = Some(cap);
        self
    }

    /// Number of worker loops to start (1–64).
    pub fn worker_count(&self) -> u32 {
        self.worker_count
    }

    /// Lease in seconds used for the process lock and job claims.
    pub fn lease_seconds(&self) -> u32 {
        self.lease_seconds
    }

    /// Idle poll interval.
    pub fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    /// Optional adaptive idle poll cap.
    pub fn idle_poll_cap(&self) -> Option<Duration> {
        self.idle_poll_cap
    }

    /// Validate every knob. [`WorkerPool::new`] calls this.
    pub fn validate(&self) -> Result<()> {
        if self.worker_count == 0 || self.worker_count > MAX_WORKER_COUNT {
            return Err(IwError::validation(
                "worker_count",
                format!("worker_count must be between 1 and {MAX_WORKER_COUNT}"),
            ));
        }
        if self.lease_seconds == 0 || self.lease_seconds > MAX_LEASE_SECONDS {
            return Err(IwError::validation(
                "lease_seconds",
                format!("lease_seconds must be between 1 and {MAX_LEASE_SECONDS}"),
            ));
        }
        if self.poll_interval < MIN_POLL_INTERVAL || self.poll_interval > MAX_POLL_INTERVAL {
            return Err(IwError::validation(
                "poll_interval",
                "poll_interval must be between 1ms and 3600s",
            ));
        }
        if let Some(cap) = self.idle_poll_cap {
            if cap < MIN_POLL_INTERVAL || cap > MAX_POLL_INTERVAL {
                return Err(IwError::validation(
                    "idle_poll_cap",
                    "idle_poll_cap must be between 1ms and 3600s",
                ));
            }
        }
        Ok(())
    }
}

impl Default for WorkerPoolConfig {
    fn default() -> Self {
        Self::new(1)
    }
}

/// A fixed-size worker pool guarded by the `jobs.worker` process lock.
///
/// Only one pool can work against a database at a time. [`WorkerPool::start`]
/// claims [`WORKER_LOCK_NAME`] before spawning anything; a second pool (in this
/// process or another) gets `job_state_error` while the lock is unexpired. A
/// heartbeat renews the lock every `lease / 3`; each worker loop verifies the
/// owner + fencing token before doing work and stops immediately if the lock is
/// gone. [`WorkerPool::stop`] signals, joins and releases; [`Drop`] does the same
/// best-effort.
pub struct WorkerPool {
    queue: JobQueue,
    handlers: HandlerRegistry,
    config: WorkerPoolConfig,
    owner_id: String,
    wakeup: WorkerWakeup,
    hook: Option<Arc<dyn JobExecutionHook>>,
    runtime: Mutex<Option<PoolRuntime>>,
}

struct PoolRuntime {
    lock: Arc<Mutex<ProcessLock>>,
    wakeup: WorkerWakeup,
    workers: Vec<JoinHandle<()>>,
    heartbeat: JoinHandle<()>,
}

impl WorkerPool {
    /// Build a pool; validates [`WorkerPoolConfig`] and generates the owner UUID.
    pub fn new(
        queue: JobQueue,
        handlers: HandlerRegistry,
        config: WorkerPoolConfig,
    ) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            queue,
            handlers,
            config,
            owner_id: Uuid::now_v7().to_string(),
            wakeup: WorkerWakeup::new(),
            hook: None,
            runtime: Mutex::new(None),
        })
    }

    /// Supply a shared [`WorkerWakeup`] handle so external producers can wake idle workers.
    #[must_use]
    pub fn with_wakeup(mut self, wakeup: WorkerWakeup) -> Self {
        self.wakeup = wakeup;
        self
    }

    /// Attach an optional [`JobExecutionHook`] applied around every job run.
    #[must_use]
    pub fn with_hook(mut self, hook: Arc<dyn JobExecutionHook>) -> Self {
        self.hook = Some(hook);
        self
    }

    /// Clone the wakeup handle bound to this pool.
    #[must_use]
    pub fn wakeup(&self) -> WorkerWakeup {
        self.wakeup.clone()
    }

    /// Immediately wake an idle worker to check for newly enqueued work.
    pub fn notify_work(&self) {
        self.wakeup.notify_work();
    }

    /// The process UUID this pool uses as the lock owner.
    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    /// The validated configuration.
    pub fn config(&self) -> &WorkerPoolConfig {
        &self.config
    }

    /// Whether this pool owns a running runtime (threads not yet joined).
    pub fn is_running(&self) -> bool {
        self.lock_runtime().is_some()
    }

    /// Acquire the worker lock and start the worker loops plus the heartbeat.
    ///
    /// # Errors
    ///
    /// `job_state_error` when the pool is already running or another pool holds
    /// an unexpired `jobs.worker` lock, and `storage_error`/`internal_error` when
    /// the lock or a thread cannot be created. A partially started pool is
    /// stopped and its lock released before the error is returned.
    pub fn start(&mut self) -> Result<()> {
        self.start_reclaiming_owner(None)
    }

    /// Acquire the worker lock — additionally taking over an unexpired row when
    /// `dead_owner_id` matches the stored owner UUID (verified dead via OS
    /// file lock) — and start the worker loops plus the heartbeat.
    pub fn start_reclaiming_owner(&mut self, dead_owner_id: Option<&str>) -> Result<()> {
        let mut runtime = self.lock_runtime();
        if runtime.is_some() {
            return Err(IwError::new(
                ErrorCode::JobStateError,
                "worker pool is already running",
            ));
        }

        let lock = Arc::new(Mutex::new(ProcessLock::acquire_reclaiming_owner(
            self.queue.database(),
            WORKER_LOCK_NAME,
            &self.owner_id,
            dead_owner_id,
            Utc::now(),
            self.config.lease_seconds,
        )?));
        self.wakeup.reset_for_start();
        let wakeup = self.wakeup.clone();
        let worker_count = usize::try_from(self.config.worker_count)
            .map_err(|_| IwError::internal("worker_count is out of range"))?;
        let active_jobs: ActiveJobList = Arc::new(Mutex::new(Vec::new()));
        let mut workers = Vec::with_capacity(worker_count);
        for index in 0..worker_count {
            let mut worker = Worker::new(self.queue.clone(), self.handlers.clone())
                .with_active_jobs(Arc::clone(&active_jobs));
            if let Some(ref hook) = self.hook {
                worker = worker.with_hook(Arc::clone(hook));
            }
            let thread_lock = Arc::clone(&lock);
            let thread_wakeup = wakeup.clone();
            let thread_hook = self.hook.clone();
            let lease_seconds = self.config.lease_seconds;
            let poll_interval = self.config.poll_interval;
            let idle_poll_cap = self.config.idle_poll_cap;
            let spawned = thread::Builder::new()
                .name(format!("inflow-jobs-worker-{index}"))
                .spawn(move || {
                    worker_loop(
                        worker,
                        thread_lock,
                        thread_wakeup,
                        thread_hook,
                        lease_seconds,
                        poll_interval,
                        idle_poll_cap,
                    );
                });
            match spawned {
                Ok(handle) => workers.push(handle),
                Err(error) => {
                    wakeup.request_stop();
                    join_quietly(workers);
                    let _ = release_lock(&lock);
                    return Err(IwError::internal(format!(
                        "failed to spawn a worker thread: {error}"
                    )));
                }
            }
        }

        let heartbeat_lock = Arc::clone(&lock);
        let heartbeat_queue = self.queue.clone();
        let heartbeat_active_jobs = Arc::clone(&active_jobs);
        let heartbeat_wakeup = wakeup.clone();
        let heartbeat_interval = self.heartbeat_interval();
        let heartbeat_lease_seconds = self.config.lease_seconds;
        let heartbeat = thread::Builder::new()
            .name("inflow-jobs-heartbeat".to_owned())
            .spawn(move || {
                heartbeat_loop(
                    heartbeat_lock,
                    heartbeat_queue,
                    heartbeat_active_jobs,
                    heartbeat_wakeup,
                    heartbeat_lease_seconds,
                    heartbeat_interval,
                );
            });
        let heartbeat = match heartbeat {
            Ok(handle) => handle,
            Err(error) => {
                wakeup.request_stop();
                join_quietly(workers);
                let _ = release_lock(&lock);
                return Err(IwError::internal(format!(
                    "failed to spawn the worker heartbeat: {error}"
                )));
            }
        };

        *runtime = Some(PoolRuntime {
            lock,
            wakeup,
            workers,
            heartbeat,
        });
        Ok(())
    }

    /// Stop the workers, join them and release the worker lock.
    ///
    /// Idempotent: stopping a pool that is not running succeeds without doing
    /// anything. Thread panics are reported as `internal_error` after the lock is
    /// released, so a panic can never leave an unreachable lock behind.
    pub fn stop(&mut self) -> Result<()> {
        let Some(runtime) = self.lock_runtime().take() else {
            return Ok(());
        };
        runtime.wakeup.request_stop();
        let mut failure = join_quietly(runtime.workers);
        if runtime.heartbeat.join().is_err() && failure.is_none() {
            failure = Some(IwError::internal("the worker heartbeat panicked"));
        }
        match release_lock(&runtime.lock) {
            Ok(_) => {}
            Err(error) => {
                if failure.is_none() {
                    failure = Some(error);
                }
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn lock_runtime(&self) -> std::sync::MutexGuard<'_, Option<PoolRuntime>> {
        self.runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `lease / 3`, at least 1 ms.
    fn heartbeat_interval(&self) -> Duration {
        let millis = u64::from(self.config.lease_seconds).saturating_mul(1000) / 3;
        Duration::from_millis(millis.max(1))
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

// ---------------------------------------------------------------------------
// pool threads
// ---------------------------------------------------------------------------

/// One pool worker: verify ownership, claim/execute one job, then sleep cleanly
/// until notified of new work, the next delayed retry, or the idle poll cap.
fn worker_loop(
    worker: Worker,
    lock: Arc<Mutex<ProcessLock>>,
    wakeup: WorkerWakeup,
    hook: Option<Arc<dyn JobExecutionHook>>,
    lease_seconds: u32,
    poll_interval: Duration,
    idle_poll_cap: Option<Duration>,
) {
    while !wakeup.is_stopped() {
        let observed_gen = wakeup.generation();
        // Ownership is checked before every round; a lost/expired lock stops
        // every loop because another process may now own the name.
        let ownership = catch_unwind(AssertUnwindSafe(|| lock_is_current(&lock, Utc::now())));
        match ownership {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => {
                wakeup.request_stop();
                break;
            }
            Ok(Err(_)) | Err(_) => {
                wakeup.wait_for_work_or_stop(poll_interval, observed_gen);
                continue;
            }
        }

        // Optional interactive yield for low-priority background work (such as
        // watch refreshes) so foreground searches never contend on SQLite/CPU.
        if let Some(ref hook) = hook {
            let maybe_delay = catch_unwind(AssertUnwindSafe(|| {
                worker
                    .queue()
                    .peek_next_ready_priority(Utc::now())
                    .ok()
                    .flatten()
                    .and_then(|priority| hook.defer_before_claim(priority))
            }))
            .ok()
            .flatten();
            if let Some(delay) = maybe_delay {
                if wakeup.wait_for_work_or_stop(delay, observed_gen) {
                    break;
                }
                continue;
            }
        }

        // A panicking job handler is contained inside `process_job`; this
        // second boundary keeps the thread alive if anything unexpected panics
        // in the claim/lease path as well.
        let processed = catch_unwind(AssertUnwindSafe(|| {
            worker.process_next(Utc::now(), lease_seconds)
        }));
        match processed {
            Ok(Ok(Some(_))) => {}
            Ok(Ok(None)) => {
                let sleep_duration = compute_idle_sleep(&worker, poll_interval, idle_poll_cap);
                wakeup.wait_for_work_or_stop(sleep_duration, observed_gen);
            }
            Ok(Err(_)) | Err(_) => {
                // Transient database error or an unexpected panic: retry after
                // the poll interval. The heartbeat still owns the process lock.
                wakeup.wait_for_work_or_stop(poll_interval, observed_gen);
            }
        }
    }
}

/// Compute the energy-efficient idle sleep duration:
/// - when `idle_poll_cap` is configured, sleep up to `min(next_due_retry - now, cap)`
///   (waking immediately on `WorkerWakeup::notify_work`);
/// - otherwise keep the caller's exact `poll_interval`.
fn compute_idle_sleep(
    worker: &Worker,
    poll_interval: Duration,
    idle_poll_cap: Option<Duration>,
) -> Duration {
    let Some(cap) = idle_poll_cap else {
        return poll_interval;
    };
    let cap = cap.max(poll_interval);
    let next_retry = worker.queue().next_due_retry_at().ok().flatten();
    match next_retry {
        Some(due_at) => {
            let now = Utc::now();
            if due_at <= now {
                poll_interval.min(Duration::from_millis(50))
            } else {
                let remaining_ms = (due_at - now).num_milliseconds().max(1) as u64;
                Duration::from_millis(remaining_ms).min(cap)
            }
        }
        None => cap,
    }
}

/// Renew the process lock and active running job leases every `interval`;
/// a failed lock renewal stops the pool.
fn heartbeat_loop(
    lock: Arc<Mutex<ProcessLock>>,
    queue: JobQueue,
    active_jobs: ActiveJobList,
    wakeup: WorkerWakeup,
    lease_seconds: u32,
    interval: Duration,
) {
    while !wakeup.wait_stop(interval) {
        let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
            let mut guard = lock
                .lock()
                .map_err(|_| IwError::internal("process lock mutex is poisoned"))?;
            guard.renew(Utc::now(), lease_seconds)
        }));
        match outcome {
            Ok(Ok(())) => {
                let snapshot: Vec<(JobId, u32)> = active_jobs
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                for (job_id, attempts) in snapshot {
                    let _ = catch_unwind(AssertUnwindSafe(|| {
                        let _ = queue.renew_lease_for_attempt(
                            job_id,
                            attempts,
                            lease_seconds,
                            Utc::now(),
                        );
                    }));
                }
            }
            Ok(Err(_)) | Err(_) => {
                wakeup.request_stop();
                break;
            }
        }
    }
}

struct ActiveJobGuard {
    active_jobs: Option<ActiveJobList>,
    entry: (JobId, u32),
}

impl ActiveJobGuard {
    fn enter(active_jobs: Option<ActiveJobList>, entry: (JobId, u32)) -> Self {
        if let Some(ref list) = active_jobs {
            list.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(entry);
        }
        Self { active_jobs, entry }
    }
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        if let Some(ref list) = self.active_jobs {
            let mut guard = list
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(pos) = guard.iter().position(|item| *item == self.entry) {
                guard.swap_remove(pos);
            }
        }
    }
}

/// Check the live row while holding the local lock value.
fn lock_is_current(lock: &Mutex<ProcessLock>, now: DateTime<Utc>) -> Result<bool> {
    let guard = lock
        .lock()
        .map_err(|_| IwError::internal("process lock mutex is poisoned"))?;
    guard.verify(now)
}

/// Best-effort release used by the failure paths and [`WorkerPool::stop`].
fn release_lock(lock: &Mutex<ProcessLock>) -> Result<bool> {
    let guard = lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.release()
}

fn join_quietly(handles: Vec<JoinHandle<()>>) -> Option<IwError> {
    let mut failure = None;
    for handle in handles {
        if handle.join().is_err() && failure.is_none() {
            failure = Some(IwError::internal("a worker thread panicked"));
        }
    }
    failure
}
