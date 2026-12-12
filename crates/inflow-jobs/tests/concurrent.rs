//! Real multi-process and crash-recovery tests for `inflow-jobs`.
//!
//! Two independent child processes claim the same batch of jobs and every job
//! must be executed exactly once (proved by a primary-key execution record in the
//! shared database). A child is then killed while a handler is running: after its
//! lease expires another process reclaims the job and completes it. Finally a
//! child holding the `jobs.worker` process lock is killed, a second pool is
//! rejected while it is alive, and a new pool takes the lock over once the lease
//! expires.
//!
//! Children are the same integration-test binary re-executed with
//! `--exact <test> --test-threads=1` and a mode environment variable, following
//! `crates/inflow-storage/tests/concurrent.rs`. Every child is wrapped in a `Drop`
//! guard that kills and reaps it, so a failed assertion cannot leak a process.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::Utc;
use rusqlite::OptionalExtension;

use inflow_domain::enums::{JobStatus, JobType};
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::{
    HandlerRegistry, Job, JobFailure, JobHandler, JobQueue, JobResult, ProcessLock, Worker,
    WorkerPool, WorkerPoolConfig, WORKER_LOCK_NAME,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

// ---------------------------------------------------------------------------
// harness plumbing
// ---------------------------------------------------------------------------

const CHILD_MODE: &str = "IW_JOBS_CONCURRENT_MODE";
const CHILD_DB: &str = "IW_JOBS_CONCURRENT_DB";
const CHILD_TAG: &str = "IW_JOBS_CONCURRENT_TAG";

const MODE_MULTI: &str = "multi";
const MODE_CRASH_JOB: &str = "crash-job";
const MODE_RECOVER_JOB: &str = "recover-job";
const MODE_POOL: &str = "pool";

const JOB_TYPE: JobType = JobType::MemoryRebuild;
const SUBJECT_ID: &str = "global";
const ALGORITHM_VERSION: &str = "memory-v1";

const EXECUTION_PREFIX: &str = "run:";
const STARTED_PREFIX: &str = "crash-start:";
const COMPLETED_PREFIX: &str = "crash-done:";

fn child_mode() -> Option<String> {
    std::env::var(CHILD_MODE).ok()
}

fn child_db_path() -> PathBuf {
    std::env::var_os(CHILD_DB)
        .map(PathBuf::from)
        .expect("child database path is set")
}

/// A spawned child that is killed and reaped if the test fails early.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn spawn(test_name: &str, mode: &str, db_path: &Path, tag: Option<&str>) -> Self {
        let executable = std::env::current_exe().expect("test executable path");
        let mut command = Command::new(executable);
        command
            .arg("--exact")
            .arg(test_name)
            .arg("--test-threads=1")
            .env(CHILD_MODE, mode)
            .env(CHILD_DB, db_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(tag) = tag {
            command.env(CHILD_TAG, tag);
        }
        Self {
            child: Some(command.spawn().expect("spawn a child process")),
        }
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn wait(&mut self) -> ExitStatus {
        let mut child = self.child.take().expect("child still running");
        child.wait().expect("wait for the child process")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

fn fixture() -> (TempDataDir, Arc<Db>, JobQueue) {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let db = Arc::new(Db::open(&path).expect("open fresh database"));
    let queue = JobQueue::new(Arc::clone(&db));
    (dir, db, queue)
}

fn enqueue(queue: &JobQueue, key: &str, max_attempts: u32) -> Job {
    queue
        .enqueue_memory(
            JOB_TYPE,
            SUBJECT_ID,
            ALGORITHM_VERSION,
            0,
            max_attempts,
            Some(key),
            Utc::now(),
        )
        .expect("enqueue memory job")
        .job
}

fn read_count(db: &Db, sql: &str, param: &str) -> i64 {
    db.read(|connection| {
        connection
            .query_row(sql, [param], |row| row.get(0))
            .map_err(|error| IwError::storage(format!("count rows: {error}")))
    })
    .expect("count rows")
}

fn count_prefix(db: &Db, prefix: &str) -> i64 {
    let pattern = format!("{prefix}%");
    read_count(
        db,
        "SELECT COUNT(*) FROM app_metadata WHERE key LIKE ?1",
        &pattern,
    )
}

fn count_value(db: &Db, prefix: &str, value: &str) -> i64 {
    let pattern = format!("{prefix}%");
    db.read(|connection| {
        connection
            .query_row(
                "SELECT COUNT(*) FROM app_metadata WHERE key LIKE ?1 AND value = ?2",
                rusqlite::params![pattern, value],
                |row| row.get(0),
            )
            .map_err(|error| IwError::storage(format!("count rows: {error}")))
    })
    .expect("count rows")
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Debug, PartialEq, Eq)]
struct StoredLock {
    owner_id: String,
    fencing_token: i64,
    expires_at: i64,
}

fn stored_worker_lock(db: &Db) -> Option<StoredLock> {
    db.read(|connection| {
        connection
            .query_row(
                "SELECT owner_id, fencing_token, expires_at FROM locks WHERE name = ?1",
                [WORKER_LOCK_NAME],
                |row| {
                    Ok(StoredLock {
                        owner_id: row.get(0)?,
                        fencing_token: row.get(1)?,
                        expires_at: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|error| IwError::storage(format!("read locks: {error}")))
    })
    .expect("read the locks table")
}

// ---------------------------------------------------------------------------
// handlers used by the child and parent processes
// ---------------------------------------------------------------------------

/// Records one row per job id; a duplicate execution violates the primary key
/// and fails the job, so a successful batch proves exactly-once claiming.
struct RecordingHandler {
    tag: String,
}

impl JobHandler for RecordingHandler {
    fn job_type(&self) -> JobType {
        JOB_TYPE
    }

    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
        let key = format!("{EXECUTION_PREFIX}{}", job.id());
        queue
            .database()
            .write(|transaction| {
                transaction
                    .execute(
                        "INSERT INTO app_metadata (key, value) VALUES (?1, ?2)",
                        rusqlite::params![key, self.tag],
                    )
                    .map_err(|error| {
                        IwError::storage(format!("failed to record the job execution: {error}"))
                    })?;
                Ok(())
            })
            .map_err(JobFailure::fatal)?;
        Ok(())
    }
}

/// First attempt records that it started and then blocks; the recovery attempt
/// records completion and succeeds.
struct CrashHandler {
    sleep_on_first_attempt: bool,
}

impl JobHandler for CrashHandler {
    fn job_type(&self) -> JobType {
        JOB_TYPE
    }

    fn execute(&self, job: &Job, queue: &JobQueue) -> JobResult {
        if self.sleep_on_first_attempt {
            let key = format!("{STARTED_PREFIX}{}", job.id());
            queue
                .database()
                .write(|transaction| {
                    transaction
                        .execute(
                            "INSERT INTO app_metadata (key, value) VALUES (?1, ?2)",
                            rusqlite::params![key, "started"],
                        )
                        .map_err(|error| {
                            IwError::storage(format!("failed to record the crash marker: {error}"))
                        })?;
                    Ok(())
                })
                .map_err(JobFailure::fatal)?;
            // Parent kills this process; the sleep only bounds a failed test.
            thread::sleep(Duration::from_secs(120));
            return Ok(());
        }

        let key = format!("{COMPLETED_PREFIX}{}", job.id());
        queue
            .database()
            .write(|transaction| {
                transaction
                    .execute(
                        "INSERT INTO app_metadata (key, value) VALUES (?1, ?2)",
                        rusqlite::params![key, format!("attempt-{}", job.attempts())],
                    )
                    .map_err(|error| {
                        IwError::storage(format!("failed to record the completion: {error}"))
                    })?;
                Ok(())
            })
            .map_err(JobFailure::fatal)?;
        Ok(())
    }
}

struct CountingHandler {
    calls: Arc<AtomicUsize>,
}

impl JobHandler for CountingHandler {
    fn job_type(&self) -> JobType {
        JOB_TYPE
    }

    fn execute(&self, _job: &Job, _queue: &JobQueue) -> JobResult {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn registry_with(handler: Arc<dyn JobHandler>) -> HandlerRegistry {
    let mut registry = HandlerRegistry::new();
    registry.register_shared(handler).expect("register handler");
    registry
}

// ---------------------------------------------------------------------------
// child entry points
// ---------------------------------------------------------------------------

fn run_multi_child(db_path: &Path, tag: &str) {
    let db = Arc::new(Db::open(db_path).expect("child opens the database"));
    let queue = JobQueue::new(Arc::clone(&db));
    let worker = Worker::new(
        queue,
        registry_with(Arc::new(RecordingHandler {
            tag: tag.to_owned(),
        })),
    );
    let processed = worker.run(10, 30).expect("child processes jobs");
    assert_eq!(processed.len(), 10, "each child must take exactly ten jobs");
    for job in &processed {
        assert_eq!(job.status(), JobStatus::Succeeded);
    }
}

fn run_crash_job_child(db_path: &Path) {
    let db = Arc::new(Db::open(db_path).expect("crash child opens the database"));
    let queue = JobQueue::new(Arc::clone(&db));
    let worker = Worker::new(
        queue,
        registry_with(Arc::new(CrashHandler {
            sleep_on_first_attempt: true,
        })),
    );
    // The handler blocks forever (until the parent kills this process).
    let processed = worker.process_next(Utc::now(), 1).expect("process next");
    panic!("crash child unexpectedly finished: {processed:?}");
}

fn run_recover_job_child(db_path: &Path) {
    let db = Arc::new(Db::open(db_path).expect("recovery child opens the database"));
    let queue = JobQueue::new(Arc::clone(&db));
    let reclaimed = queue
        .reclaim_expired_leases(Utc::now())
        .expect("reclaim expired lease");
    assert_eq!(reclaimed, 1, "the killed attempt must be reclaimed");
    let worker = Worker::new(
        queue,
        registry_with(Arc::new(CrashHandler {
            sleep_on_first_attempt: false,
        })),
    );
    let processed = worker
        .process_next(Utc::now(), 30)
        .expect("process the recovered job")
        .expect("one recovered job");
    assert_eq!(processed.status(), JobStatus::Succeeded);
    assert_eq!(processed.attempts(), 2);
}

fn run_pool_child(db_path: &Path) {
    let db = Arc::new(Db::open(db_path).expect("pool child opens the database"));
    let queue = JobQueue::new(Arc::clone(&db));
    let mut pool = WorkerPool::new(
        queue,
        HandlerRegistry::new(),
        WorkerPoolConfig::new(1)
            .with_lease_seconds(1)
            .with_poll_interval(Duration::from_millis(50)),
    )
    .expect("child pool config");
    pool.start().expect("child pool starts");
    // Hold the lock until the parent kills this process.
    thread::sleep(Duration::from_secs(120));
    let _ = pool.stop();
}

// ---------------------------------------------------------------------------
// 1. two processes, exactly-once execution
// ---------------------------------------------------------------------------

#[test]
fn two_processes_process_each_job_exactly_once() {
    if let Some(mode) = child_mode() {
        match mode.as_str() {
            MODE_MULTI => {
                let tag = std::env::var(CHILD_TAG).expect("child tag");
                run_multi_child(&child_db_path(), &tag);
            }
            other => panic!("unexpected child mode {other}"),
        }
        return;
    }

    let (dir, db, queue) = fixture();
    let path = dir.path().join("infoworld.db");
    let jobs: Vec<Job> = (0..20)
        .map(|index| enqueue(&queue, &format!("multi:{index:02}"), 3))
        .collect();

    let mut child_a = ChildGuard::spawn(
        "two_processes_process_each_job_exactly_once",
        MODE_MULTI,
        &path,
        Some("child-a"),
    );
    let mut child_b = ChildGuard::spawn(
        "two_processes_process_each_job_exactly_once",
        MODE_MULTI,
        &path,
        Some("child-b"),
    );
    let status_a = child_a.wait();
    let status_b = child_b.wait();
    assert!(status_a.success(), "child-a failed: {status_a:?}");
    assert!(status_b.success(), "child-b failed: {status_b:?}");

    assert_eq!(count_prefix(&db, EXECUTION_PREFIX), 20);
    assert_eq!(count_value(&db, EXECUTION_PREFIX, "child-a"), 10);
    assert_eq!(count_value(&db, EXECUTION_PREFIX, "child-b"), 10);

    let counts = queue.count_by_status().expect("count statuses");
    assert_eq!(counts.succeeded, 20);
    assert_eq!(counts.queued, 0);
    assert_eq!(counts.running, 0);
    assert_eq!(counts.retry_wait, 0);
    assert_eq!(counts.failed, 0);
    assert_eq!(counts.cancelled, 0);

    for job in jobs {
        let stored = queue.get(job.id()).expect("read job");
        assert_eq!(stored.status(), JobStatus::Succeeded, "{0}", job.id());
        assert_eq!(
            stored.attempts(),
            1,
            "{0} was claimed more than once",
            job.id()
        );
        assert_eq!(stored.progress(), 100);
    }
}

// ---------------------------------------------------------------------------
// 2. kill inside a handler, lease reclaim by another process
// ---------------------------------------------------------------------------

#[test]
fn a_killed_handler_is_recovered_by_another_process_after_the_lease() {
    if let Some(mode) = child_mode() {
        match mode.as_str() {
            MODE_CRASH_JOB => run_crash_job_child(&child_db_path()),
            MODE_RECOVER_JOB => run_recover_job_child(&child_db_path()),
            other => panic!("unexpected child mode {other}"),
        }
        return;
    }

    let (dir, db, queue) = fixture();
    let path = dir.path().join("infoworld.db");
    let job = enqueue(&queue, "crash:job:1", 3);
    assert_eq!(job.status(), JobStatus::Queued);

    let mut crashing = ChildGuard::spawn(
        "a_killed_handler_is_recovered_by_another_process_after_the_lease",
        MODE_CRASH_JOB,
        &path,
        None,
    );
    assert!(
        wait_until(Duration::from_secs(10), || count_prefix(
            &db,
            STARTED_PREFIX
        ) == 1),
        "the child never entered the handler"
    );
    crashing.kill();

    // Wait until the killed attempt's lease has demonstrably expired.
    assert!(
        wait_until(Duration::from_secs(10), || {
            queue
                .get(job.id())
                .ok()
                .and_then(|stored| stored.lease_expires_at())
                .is_some_and(|expires| expires <= Utc::now())
        }),
        "the killed job's lease never expired"
    );

    let mut recovery = ChildGuard::spawn(
        "a_killed_handler_is_recovered_by_another_process_after_the_lease",
        MODE_RECOVER_JOB,
        &path,
        None,
    );
    let status = recovery.wait();
    assert!(status.success(), "recovery child failed: {status:?}");

    let stored = queue.get(job.id()).expect("read recovered job");
    assert_eq!(stored.status(), JobStatus::Succeeded);
    assert_eq!(stored.attempts(), 2);
    assert_eq!(stored.progress(), 100);
    assert_eq!(count_prefix(&db, STARTED_PREFIX), 1);
    assert_eq!(count_prefix(&db, COMPLETED_PREFIX), 1);
    let counts = queue.count_by_status().expect("count statuses");
    assert_eq!(counts.succeeded, 1);
    assert_eq!(counts.running, 0);
    assert_eq!(counts.retry_wait, 0);
    assert_eq!(counts.cancelled, 0);
}

// ---------------------------------------------------------------------------
// 3. killed pool releases its process lock after the lease
// ---------------------------------------------------------------------------

#[test]
fn a_killed_pool_lock_is_taken_over_by_a_new_pool() {
    if let Some(mode) = child_mode() {
        match mode.as_str() {
            MODE_POOL => run_pool_child(&child_db_path()),
            other => panic!("unexpected child mode {other}"),
        }
        return;
    }

    let (dir, db, queue) = fixture();
    let path = dir.path().join("infoworld.db");

    let mut child = ChildGuard::spawn(
        "a_killed_pool_lock_is_taken_over_by_a_new_pool",
        MODE_POOL,
        &path,
        None,
    );
    assert!(
        wait_until(Duration::from_secs(10), || stored_worker_lock(&db)
            .is_some()),
        "the child pool never acquired the worker lock"
    );
    let child_lock = stored_worker_lock(&db).expect("child lock");
    assert_eq!(child_lock.fencing_token, 1);

    // The child heartbeat must keep renewing the 1 s lease: wait until the
    // stored expiry moves forward without the owner or token changing.
    assert!(
        wait_until(Duration::from_secs(5), || {
            stored_worker_lock(&db).is_some_and(|row| {
                row.owner_id == child_lock.owner_id
                    && row.fencing_token == child_lock.fencing_token
                    && row.expires_at > child_lock.expires_at
            })
        }),
        "the child heartbeat did not renew the worker lock"
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let mut pool = WorkerPool::new(
        queue.clone(),
        registry_with(Arc::new(CountingHandler {
            calls: Arc::clone(&calls),
        })),
        WorkerPoolConfig::new(1)
            .with_lease_seconds(1)
            .with_poll_interval(Duration::from_millis(25)),
    )
    .expect("parent pool config");

    let error = pool.start().expect_err("second pool must be rejected");
    assert_eq!(error.code(), ErrorCode::JobStateError);

    child.kill();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match pool.start() {
            Ok(()) => break,
            Err(error) => {
                assert_eq!(error.code(), ErrorCode::JobStateError);
                assert!(
                    Instant::now() < deadline,
                    "the new pool never took over the expired worker lock: {error}"
                );
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    let taken = stored_worker_lock(&db).expect("new pool lock");
    assert_eq!(taken.owner_id, pool.owner_id());
    assert_eq!(
        taken.fencing_token,
        child_lock.fencing_token + 1,
        "takeover must increment the fencing token"
    );
    assert!(taken.expires_at > Utc::now().timestamp_micros());

    let job = enqueue(&queue, "pool-takeover:1", 2);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let stored = queue.get(job.id()).expect("read job");
        if stored.status() == JobStatus::Succeeded {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the new pool did not finish the job; status {}",
            stored.status()
        );
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(queue.get(job.id()).expect("read job").attempts(), 1);

    pool.stop().expect("parent pool stops");
    assert_eq!(stored_worker_lock(&db), None, "stop must release the lock");
    drop(
        ProcessLock::acquire(
            queue.database(),
            WORKER_LOCK_NAME,
            "44444444-4444-4444-8444-444444444444",
            Utc::now(),
            30,
        )
        .expect("the lock is free after stop"),
    );
}
