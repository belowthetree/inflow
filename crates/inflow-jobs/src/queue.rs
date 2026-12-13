//! Idempotent, lease-based background job queue.
//!
//! Policy lives here: validation, transaction boundaries, state transitions,
//! retry scheduling and lease recovery. SQL lives in [`crate::repository`].
//!
//! Jobs are claimed with a lease, which makes a crashed process recoverable:
//! once the lease expires [`JobQueue::reclaim_expired_leases`] either re-queues
//! the job (`retry_wait`, due immediately) or marks it `failed` when
//! `max_attempts` is exhausted. Safe re-execution comes from the idempotency key
//! and the database uniqueness constraints, not from the worker.
//!
//! ## Transaction boundaries
//!
//! Like every other repository in the workspace there is **no nested
//! transaction support** (`Db::write` takes the writer mutex). The public state
//! transitions open their own `BEGIN IMMEDIATE` transaction; the two enqueue
//! paths additionally expose in-transaction variants
//! ([`JobQueue::enqueue_in`], [`JobQueue::enqueue_memory_in`]) so a caller can
//! insert an item/source and its job in one `Db::write` closure (the legacy
//! "outbox" capture guarantee).
//!
//! ## Idempotency
//!
//! * item work — key `<type>:<item>:r<current_revision>` unless an explicit key
//!   is supplied; re-enqueueing the same revision returns the stored job with
//!   `created = false`;
//! * memory work — key `<type>:memory_global:<subject>:<algorithm>`; a new
//!   algorithm version naturally queues a new pass while a retry of the same
//!   pass collapses onto the existing job.
//!
//! A key already owned by another item/type (or, for memory jobs, another
//! subject) is a `job_state_error` instead of a silent overwrite.
//!
//! ## Retry policy
//!
//! `fail(retryable = true)` with attempts left schedules
//! `retry_wait` at `now + base * 2^(attempts - 1)`; the exponent is capped at 16
//! and the delay at `max_retry_seconds` (defaults 30 s / 3600 s), matching the
//! legacy queue. An explicit `retry_delay_seconds` overrides the backoff.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, Transaction};

use inflow_domain::enums::{JobStatus, JobSubjectType, JobType, JOB_TYPE_SPECS};
use inflow_domain::ids::{ItemId, JobId};
use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::Db;
use inflow_storage::repositories::get_item;

use crate::models::{EnqueueResult, Job, JobCounts, JobListQuery};
use crate::repository;

/// Retry backoff base used by [`JobQueue::new`] (seconds).
pub const DEFAULT_RETRY_BASE_SECONDS: i64 = 30;

/// Retry backoff ceiling used by [`JobQueue::new`] (seconds).
pub const DEFAULT_MAX_RETRY_SECONDS: i64 = 3600;

/// Default worker lease (seconds), matching the legacy queue.
pub const DEFAULT_LEASE_SECONDS: u32 = 300;

/// Largest accepted lease (seconds), matching the legacy `_lease_seconds`.
pub const MAX_LEASE_SECONDS: u32 = 86_400;

/// Fixed subject id for whole-vault memory maintenance jobs.
pub const DEFAULT_MEMORY_SUBJECT_ID: &str = "global";

/// Default algorithm version embedded in the memory job idempotency key.
pub const DEFAULT_MEMORY_ALGORITHM_VERSION: &str = "memory-v1";

/// Stable error code written when a worker's lease expired.
pub const LEASE_EXPIRED_CODE: &str = "lease_expired";

/// Fixed error message written when a worker's lease expired.
pub const LEASE_EXPIRED_MESSAGE: &str = "worker lease expired before the job completed";

/// Durable queue backed by the shared `infoworld.db` handle.
///
/// Holds an [`Arc<Db>`] so a worker pool can share one database handle with the
/// service layer, and is `Clone` so each worker thread can own its queue value.
#[derive(Debug, Clone)]
pub struct JobQueue {
    db: Arc<Db>,
    retry_base_seconds: i64,
    max_retry_seconds: i64,
}

impl JobQueue {
    /// Wrap `db` with the default retry policy (30 s base, 3600 s ceiling).
    #[must_use]
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
            retry_base_seconds: DEFAULT_RETRY_BASE_SECONDS,
            max_retry_seconds: DEFAULT_MAX_RETRY_SECONDS,
        }
    }

    /// Wrap `db` with an explicit retry policy.
    ///
    /// Both values must be non-negative and `max_retry_seconds` must be at least
    /// `retry_base_seconds`, otherwise this is a `validation_error` naming the
    /// offending field.
    pub fn with_retry_policy(
        db: Arc<Db>,
        retry_base_seconds: i64,
        max_retry_seconds: i64,
    ) -> Result<Self> {
        let retry_base_seconds = non_negative_int(retry_base_seconds, "retry_base_seconds")?;
        let max_retry_seconds = non_negative_int(max_retry_seconds, "max_retry_seconds")?;
        if max_retry_seconds < retry_base_seconds {
            return Err(IwError::validation(
                "max_retry_seconds",
                "max_retry_seconds must be at least retry_base_seconds",
            ));
        }
        Ok(Self {
            db,
            retry_base_seconds,
            max_retry_seconds,
        })
    }

    /// The shared database handle (same allocation, not a reopen).
    #[must_use]
    pub fn database(&self) -> Arc<Db> {
        Arc::clone(&self.db)
    }

    /// The configured retry backoff base (seconds).
    #[must_use]
    pub fn retry_base_seconds(&self) -> i64 {
        self.retry_base_seconds
    }

    /// The configured retry backoff ceiling (seconds).
    #[must_use]
    pub fn max_retry_seconds(&self) -> i64 {
        self.max_retry_seconds
    }

    // ------------------------------------------------------------------
    // Enqueue
    // ------------------------------------------------------------------

    /// Insert one item job once per idempotency key.
    ///
    /// The item must exist and not be soft-deleted; its current revision is read
    /// in the same transaction and recorded as `item_revision`. With
    /// `idempotency_key = None` the key is `<type>:<item>:r<revision>`.
    ///
    /// # Errors
    ///
    /// `item_not_found` for a missing/soft-deleted item, `validation_error` for
    /// an out-of-range argument, and `job_state_error` when an explicit key is
    /// already owned by another item or job type.
    pub fn enqueue(
        &self,
        item_id: ItemId,
        job_type: JobType,
        priority: i32,
        max_attempts: u32,
        idempotency_key: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<EnqueueResult> {
        self.db.write(|tx| {
            Self::enqueue_in(
                tx,
                item_id,
                job_type,
                priority,
                max_attempts,
                idempotency_key,
                now,
            )
        })
    }

    /// [`JobQueue::enqueue`] inside an existing `Db::write` transaction.
    ///
    /// This is the outbox entry point: the caller can insert the item and its
    /// parse job in the same transaction so a failed capture rolls both back.
    pub fn enqueue_in(
        tx: &Transaction<'_>,
        item_id: ItemId,
        job_type: JobType,
        priority: i32,
        max_attempts: u32,
        idempotency_key: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<EnqueueResult> {
        if !job_type.is_item_job() {
            return Err(IwError::validation(
                "job_type",
                "enqueue() only accepts item job types; use enqueue_memory() for memory jobs",
            )
            .with_detail("allowed", allowed_job_types(JobSubjectType::Item)));
        }
        let priority = checked_priority(priority)?;
        let max_attempts = checked_max_attempts(max_attempts)?;
        let now = micros(now);

        let item = get_item(tx, item_id, false)?.ok_or_else(|| IwError::item_not_found(item_id))?;
        let key = match idempotency_key {
            Some(raw) => checked_idempotency_key(raw)?,
            None => default_item_key(job_type, item_id, item.current_revision()),
        };
        if let Some(existing) = repository::find_by_key(tx, &key)? {
            if existing.item_id() != Some(item_id) || existing.job_type() != job_type {
                return Err(item_key_conflict(&existing, &key, item_id, job_type));
            }
            return Ok(EnqueueResult {
                job: existing,
                created: false,
            });
        }

        let job = Job::new(
            Some(item_id),
            job_type,
            &item_id.to_string(),
            &key,
            priority,
            max_attempts,
            Some(item.current_revision()),
            now,
        )?;
        let created = repository::insert_if_absent(tx, &job)?;
        let stored = repository::find_by_key(tx, &key)?
            .ok_or_else(|| IwError::new(ErrorCode::JobStateError, "failed to persist job"))?;
        Ok(EnqueueResult {
            job: stored,
            created,
        })
    }

    /// Idempotently enqueue document parsing for one registered item.
    pub fn enqueue_item(&self, item_id: ItemId, priority: i32, now: DateTime<Utc>) -> Result<Job> {
        self.enqueue(
            item_id,
            JobType::ParseDocument,
            priority,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            now,
        )
        .map(|result| result.job)
    }

    /// Insert one global memory maintenance job once per idempotency key.
    ///
    /// Only the four `memory_*` job types are accepted. No item is looked up and
    /// no item UUID is fabricated: the row has `item_id = NULL`,
    /// `subject_type = 'memory_global'` and no capability versions. The default
    /// key is `<type>:memory_global:<subject>:<algorithm>`.
    ///
    /// # Errors
    ///
    /// `validation_error` for a non-memory type, an empty/oversized subject, a
    /// malformed algorithm version or an out-of-range numeric argument;
    /// `job_state_error` when the key is owned by another type or subject.
    pub fn enqueue_memory(
        &self,
        job_type: JobType,
        subject_id: &str,
        algorithm_version: &str,
        priority: i32,
        max_attempts: u32,
        idempotency_key: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<EnqueueResult> {
        self.db.write(|tx| {
            Self::enqueue_memory_in(
                tx,
                job_type,
                subject_id,
                algorithm_version,
                priority,
                max_attempts,
                idempotency_key,
                now,
            )
        })
    }

    /// [`JobQueue::enqueue_memory`] inside an existing `Db::write` transaction.
    pub fn enqueue_memory_in(
        tx: &Transaction<'_>,
        job_type: JobType,
        subject_id: &str,
        algorithm_version: &str,
        priority: i32,
        max_attempts: u32,
        idempotency_key: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<EnqueueResult> {
        if !job_type.is_memory_job() {
            return Err(IwError::validation(
                "job_type",
                "enqueue_memory() only accepts memory job types",
            )
            .with_detail("allowed", allowed_job_types(JobSubjectType::MemoryGlobal)));
        }
        let subject_id = checked_memory_subject_id(subject_id)?;
        let algorithm_version = checked_algorithm_version(algorithm_version)?;
        let priority = checked_priority(priority)?;
        let max_attempts = checked_max_attempts(max_attempts)?;
        let now = micros(now);
        let key = match idempotency_key {
            Some(raw) => checked_idempotency_key(raw)?,
            None => default_memory_key(job_type, &subject_id, &algorithm_version),
        };

        if let Some(existing) = repository::find_by_key(tx, &key)? {
            if existing.job_type() != job_type
                || existing.subject_type() != JobSubjectType::MemoryGlobal
                || existing.subject_id() != subject_id
            {
                return Err(memory_key_conflict(&existing, &key, &subject_id, job_type));
            }
            return Ok(EnqueueResult {
                job: existing,
                created: false,
            });
        }

        let job = Job::new(
            None,
            job_type,
            &subject_id,
            &key,
            priority,
            max_attempts,
            None,
            now,
        )?;
        let created = repository::insert_if_absent(tx, &job)?;
        let stored = repository::find_by_key(tx, &key)?
            .ok_or_else(|| IwError::new(ErrorCode::JobStateError, "failed to persist job"))?;
        Ok(EnqueueResult {
            job: stored,
            created,
        })
    }

    // ------------------------------------------------------------------
    // Inspection
    // ------------------------------------------------------------------

    /// Whether `item_id` already has an active job of `job_type`.
    ///
    /// Active means `queued`, `running` or `retry_wait`; a terminal job
    /// (`succeeded`, `failed`, `cancelled`) never blocks a new enqueue. Runs in
    /// the caller's transaction so a decision and its follow-up enqueue commit
    /// atomically.
    ///
    /// # Errors
    ///
    /// `storage_error` when the job ledger cannot be read.
    pub fn has_active_item_job(
        tx: &Transaction<'_>,
        item_id: ItemId,
        job_type: JobType,
    ) -> Result<bool> {
        let count: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM jobs
                 WHERE item_id = ?1 AND type = ?2
                   AND status IN ('queued', 'running', 'retry_wait')",
                (item_id.to_string(), job_type.as_str()),
                |row| row.get(0),
            )
            .map_err(|error| {
                IwError::storage(format!("failed to inspect active item jobs: {error}"))
            })?;
        Ok(count > 0)
    }

    /// Load one job or fail with `job_not_found`.
    pub fn get(&self, job_id: JobId) -> Result<Job> {
        self.db
            .read(|conn| repository::get(conn, job_id))?
            .ok_or_else(|| IwError::job_not_found(job_id))
    }

    /// Load one job, returning `None` when it does not exist.
    pub fn find(&self, job_id: JobId) -> Result<Option<Job>> {
        self.db.read(|conn| repository::get(conn, job_id))
    }

    /// List jobs newest first with the combined filters of `query`.
    ///
    /// `query.limit` must be 1–500 and `offset` is applied after the ordering.
    pub fn list(&self, query: &JobListQuery) -> Result<Vec<Job>> {
        query.validate()?;
        self.db.read(|conn| repository::list(conn, query))
    }

    /// Exact counts for all six persisted statuses.
    pub fn count_by_status(&self) -> Result<JobCounts> {
        self.db.read(repository::count_by_status)
    }

    // ------------------------------------------------------------------
    // Worker lifecycle
    // ------------------------------------------------------------------

    /// Claim one ready job, increasing its attempt counter.
    ///
    /// Runs in one `BEGIN IMMEDIATE` transaction: the candidate select and the
    /// conditional `UPDATE ... WHERE status IN ('queued','retry_wait')` cannot
    /// interleave with another writer, so two workers on the same file never
    /// receive the same job. `lease_seconds` must be 1–86400.
    pub fn claim_next(
        &self,
        now: DateTime<Utc>,
        lease_seconds: u32,
        job_type: Option<JobType>,
    ) -> Result<Option<Job>> {
        let lease_seconds = checked_lease_seconds(lease_seconds)?;
        let now = micros(now);
        let lease_expires_at = add_seconds(now, i64::from(lease_seconds), "lease_seconds")?;
        self.db
            .write(|tx| repository::claim_next(tx, now, lease_expires_at, job_type))
    }

    /// Extend the lease of a running job.
    pub fn renew_lease(
        &self,
        job_id: JobId,
        lease_seconds: u32,
        now: DateTime<Utc>,
    ) -> Result<Job> {
        self.renew_lease_inner(job_id, None, lease_seconds, now)
    }

    /// Extend the lease of a running job only when `attempts == expected_attempts`.
    pub fn renew_lease_for_attempt(
        &self,
        job_id: JobId,
        expected_attempts: u32,
        lease_seconds: u32,
        now: DateTime<Utc>,
    ) -> Result<Job> {
        self.renew_lease_inner(job_id, Some(expected_attempts), lease_seconds, now)
    }

    fn renew_lease_inner(
        &self,
        job_id: JobId,
        expected_attempts: Option<u32>,
        lease_seconds: u32,
        now: DateTime<Utc>,
    ) -> Result<Job> {
        let lease_seconds = checked_lease_seconds(lease_seconds)?;
        let now = micros(now);
        let lease_expires_at = add_seconds(now, i64::from(lease_seconds), "lease_seconds")?;
        self.db.write(|tx| {
            let job = require_job(tx, job_id)?;
            if job.status() != JobStatus::Running {
                return Err(job_state_error(
                    "only a running job can renew its lease",
                    job_id,
                    Some(job.status()),
                    Some(JobStatus::Running),
                ));
            }
            if let Some(expected) = expected_attempts {
                if job.attempts() != expected {
                    return Err(attempt_mismatch_error(
                        "only the current attempt can renew its lease",
                        &job,
                        expected,
                        Some(JobStatus::Running),
                    ));
                }
            }
            repository::renew_lease_for_attempt(
                tx,
                job_id,
                expected_attempts,
                now,
                lease_expires_at,
            )?
            .ok_or_else(|| state_conflict(tx, job_id, "job is no longer running", None))
        })
    }

    /// Record progress (0–100) on a running job.
    pub fn update_progress(&self, job_id: JobId, progress: u8, now: DateTime<Utc>) -> Result<Job> {
        self.update_progress_inner(job_id, None, progress, now)
    }

    /// Record progress (0–100) on a running job only when `attempts == expected_attempts`.
    pub fn update_progress_for_attempt(
        &self,
        job_id: JobId,
        expected_attempts: u32,
        progress: u8,
        now: DateTime<Utc>,
    ) -> Result<Job> {
        self.update_progress_inner(job_id, Some(expected_attempts), progress, now)
    }

    fn update_progress_inner(
        &self,
        job_id: JobId,
        expected_attempts: Option<u32>,
        progress: u8,
        now: DateTime<Utc>,
    ) -> Result<Job> {
        let progress = checked_progress(progress)?;
        let now = micros(now);
        self.db.write(|tx| {
            let job = require_job(tx, job_id)?;
            if job.status() != JobStatus::Running {
                return Err(job_state_error(
                    "only a running job can report progress",
                    job_id,
                    Some(job.status()),
                    Some(JobStatus::Running),
                ));
            }
            if let Some(expected) = expected_attempts {
                if job.attempts() != expected {
                    return Err(attempt_mismatch_error(
                        "only the current attempt can report progress",
                        &job,
                        expected,
                        Some(JobStatus::Running),
                    ));
                }
            }
            repository::update_progress_for_attempt(tx, job_id, expected_attempts, now, progress)?
                .ok_or_else(|| state_conflict(tx, job_id, "job is no longer running", None))
        })
    }

    /// Mark a running job as succeeded. Succeeded jobs are idempotent.
    pub fn succeed(&self, job_id: JobId, progress: u8, now: DateTime<Utc>) -> Result<Job> {
        self.succeed_inner(job_id, None, progress, now)
    }

    /// Mark a running job as succeeded only when `attempts == expected_attempts`.
    ///
    /// A job that already succeeded on `expected_attempts` returns `Ok(job)`.
    pub fn succeed_for_attempt(
        &self,
        job_id: JobId,
        expected_attempts: u32,
        progress: u8,
        now: DateTime<Utc>,
    ) -> Result<Job> {
        self.succeed_inner(job_id, Some(expected_attempts), progress, now)
    }

    fn succeed_inner(
        &self,
        job_id: JobId,
        expected_attempts: Option<u32>,
        progress: u8,
        now: DateTime<Utc>,
    ) -> Result<Job> {
        let progress = checked_progress(progress)?;
        let now = micros(now);
        self.db.write(|tx| {
            let job = require_job(tx, job_id)?;
            if let Some(expected) = expected_attempts {
                if job.attempts() != expected {
                    return Err(attempt_mismatch_error(
                        "only the current attempt can succeed",
                        &job,
                        expected,
                        Some(JobStatus::Succeeded),
                    ));
                }
            }
            if job.status() == JobStatus::Succeeded {
                return Ok(job);
            }
            if job.status() != JobStatus::Running {
                return Err(job_state_error(
                    "only a running job can succeed",
                    job_id,
                    Some(job.status()),
                    Some(JobStatus::Succeeded),
                ));
            }
            repository::mark_succeeded_for_attempt(tx, job_id, expected_attempts, now, progress)?
                .ok_or_else(|| state_conflict(tx, job_id, "job is no longer running", None))
        })
    }

    /// Record a running job's failure, scheduling a retry when allowed.
    ///
    /// The retry delay is `retry_base_seconds * 2^(attempts - 1)` (exponent
    /// capped at 16, delay capped at `max_retry_seconds`) unless
    /// `retry_delay_seconds` is given. A retryable job with attempts left goes to
    /// `retry_wait`; otherwise it becomes `failed`.
    ///
    /// `error_code` must match `^[a-z0-9][a-z0-9_.:-]{0,99}$`. `message` has NUL
    /// bytes replaced with spaces, is trimmed (blank becomes `None`) and is
    /// truncated to 1000 characters ending in `…` when longer.
    pub fn fail(
        &self,
        job_id: JobId,
        error_code: &str,
        message: Option<&str>,
        retryable: bool,
        now: DateTime<Utc>,
        retry_delay_seconds: Option<i64>,
    ) -> Result<Job> {
        self.fail_inner(
            job_id,
            None,
            error_code,
            message,
            retryable,
            now,
            retry_delay_seconds,
        )
    }

    /// Record a running job's failure only when `attempts == expected_attempts`.
    #[allow(clippy::too_many_arguments)]
    pub fn fail_for_attempt(
        &self,
        job_id: JobId,
        expected_attempts: u32,
        error_code: &str,
        message: Option<&str>,
        retryable: bool,
        now: DateTime<Utc>,
        retry_delay_seconds: Option<i64>,
    ) -> Result<Job> {
        self.fail_inner(
            job_id,
            Some(expected_attempts),
            error_code,
            message,
            retryable,
            now,
            retry_delay_seconds,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn fail_inner(
        &self,
        job_id: JobId,
        expected_attempts: Option<u32>,
        error_code: &str,
        message: Option<&str>,
        retryable: bool,
        now: DateTime<Utc>,
        retry_delay_seconds: Option<i64>,
    ) -> Result<Job> {
        let error_code = checked_error_code(error_code)?;
        let message = normalize_error_message(message);
        let explicit_delay = match retry_delay_seconds {
            Some(value) => Some(non_negative_int(value, "retry_delay_seconds")?),
            None => None,
        };
        let now = micros(now);
        self.db.write(|tx| {
            let job = require_job(tx, job_id)?;
            let target = if retryable {
                JobStatus::RetryWait
            } else {
                JobStatus::Failed
            };
            if job.status() != JobStatus::Running {
                return Err(job_state_error(
                    "only a running job can fail",
                    job_id,
                    Some(job.status()),
                    Some(target),
                ));
            }
            if let Some(expected) = expected_attempts {
                if job.attempts() != expected {
                    return Err(attempt_mismatch_error(
                        "only the current attempt can fail",
                        &job,
                        expected,
                        Some(target),
                    ));
                }
            }
            let delay = match explicit_delay {
                Some(delay) => delay,
                None => self.retry_delay(job.attempts()),
            };
            if retryable && job.attempts() < job.max_attempts() {
                let next_attempt_at = add_seconds(now, delay, "retry_delay_seconds")?;
                return repository::mark_retry_wait_for_attempt(
                    tx,
                    job_id,
                    expected_attempts,
                    now,
                    next_attempt_at,
                    &error_code,
                    message.as_deref(),
                )?
                .ok_or_else(|| {
                    state_conflict(
                        tx,
                        job_id,
                        "job is no longer running",
                        Some(JobStatus::RetryWait),
                    )
                });
            }
            repository::mark_failed_for_attempt(
                tx,
                job_id,
                expected_attempts,
                now,
                &error_code,
                message.as_deref(),
            )?
            .ok_or_else(|| {
                state_conflict(
                    tx,
                    job_id,
                    "job is no longer running",
                    Some(JobStatus::Failed),
                )
            })
        })
    }

    /// Cancel a queued, waiting or running job. Cancelling twice is idempotent.
    pub fn cancel(&self, job_id: JobId, now: DateTime<Utc>) -> Result<Job> {
        let now = micros(now);
        self.db.write(|tx| {
            let job = require_job(tx, job_id)?;
            if job.status() == JobStatus::Cancelled {
                return Ok(job);
            }
            if !matches!(
                job.status(),
                JobStatus::Queued | JobStatus::RetryWait | JobStatus::Running
            ) {
                return Err(job_state_error(
                    "job cannot be cancelled from its current state",
                    job_id,
                    Some(job.status()),
                    Some(JobStatus::Cancelled),
                ));
            }
            repository::mark_cancelled(tx, job_id, now)?.ok_or_else(|| {
                state_conflict(
                    tx,
                    job_id,
                    "job is no longer cancellable",
                    Some(JobStatus::Cancelled),
                )
            })
        })
    }

    /// Move a failed/cancelled/retry-wait job back to the queue.
    ///
    /// Progress, errors and the finish timestamp are always cleared. With
    /// `reset_attempts = true` the attempt counter restarts at zero; with
    /// `false` it is preserved so the retry still counts against
    /// `max_attempts`. A job that is already `queued` is returned unchanged.
    pub fn retry(&self, job_id: JobId, reset_attempts: bool, now: DateTime<Utc>) -> Result<Job> {
        let now = micros(now);
        self.db.write(|tx| {
            let job = require_job(tx, job_id)?;
            if job.status() == JobStatus::Queued {
                return Ok(job);
            }
            if !matches!(
                job.status(),
                JobStatus::Failed | JobStatus::Cancelled | JobStatus::RetryWait
            ) {
                return Err(job_state_error(
                    "job cannot be retried from its current state",
                    job_id,
                    Some(job.status()),
                    Some(JobStatus::Queued),
                ));
            }
            repository::mark_queued(tx, job_id, now, reset_attempts)?.ok_or_else(|| {
                state_conflict(
                    tx,
                    job_id,
                    "job is no longer retryable",
                    Some(JobStatus::Queued),
                )
            })
        })
    }

    /// Delete one job row regardless of its current status.
    ///
    /// Dependent `pipeline_runs`, `pipeline_stage_runs` and `pipeline_logs` rows
    /// are cleaned up via SQLite `ON DELETE CASCADE`. Returns `job_not_found`
    /// when no row exists for `job_id`.
    pub fn delete(&self, job_id: JobId) -> Result<()> {
        self.db.write(|tx| {
            if repository::delete_by_id(tx, job_id)? {
                Ok(())
            } else {
                Err(IwError::job_not_found(job_id))
            }
        })
    }

    /// Delete every job row across all statuses and return the cleared row count.
    ///
    /// Dependent `pipeline_runs`, `pipeline_stage_runs` and `pipeline_logs` rows
    /// are cleaned up via SQLite `ON DELETE CASCADE`; items, documents, chunks
    /// and persistent memory remain untouched.
    pub fn clear_all(&self) -> Result<u64> {
        self.db.write(repository::delete_all)
    }

    /// Recover jobs whose worker lease expired, returning how many were handled.
    ///
    /// Only `running` jobs whose lease is due are touched: exhausted jobs become
    /// `failed`, the rest return to `retry_wait` due at `now`. Both write the
    /// fixed `lease_expired` error code/message.
    pub fn reclaim_expired_leases(&self, now: DateTime<Utc>) -> Result<u64> {
        let now = micros(now);
        self.db.write(|tx| {
            repository::reclaim_expired(tx, now, LEASE_EXPIRED_CODE, Some(LEASE_EXPIRED_MESSAGE))
        })
    }

    /// Earliest `next_attempt_at` among delayed `retry_wait` jobs, if any.
    pub fn next_due_retry_at(&self) -> Result<Option<DateTime<Utc>>> {
        self.db.read(repository::next_due_retry_at)
    }

    /// Highest priority among currently claimable jobs at `now`, if any.
    pub fn peek_next_ready_priority(&self, now: DateTime<Utc>) -> Result<Option<i32>> {
        self.db
            .read(|conn| repository::peek_next_ready_priority(conn, now))
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    /// Exponential backoff with the legacy exponent and ceiling caps.
    fn retry_delay(&self, attempts: u32) -> i64 {
        let exponent = attempts.saturating_sub(1).min(16);
        let factor = 1_i64 << exponent;
        self.retry_base_seconds
            .saturating_mul(factor)
            .min(self.max_retry_seconds)
    }
}

// ---------------------------------------------------------------------------
// policy helpers
// ---------------------------------------------------------------------------

/// The stored timestamp granularity is microseconds; normalise before writing.
fn micros(value: DateTime<Utc>) -> DateTime<Utc> {
    Utc.timestamp_micros(value.timestamp_micros())
        .single()
        .unwrap_or(value)
}

fn add_seconds(now: DateTime<Utc>, seconds: i64, field: &str) -> Result<DateTime<Utc>> {
    let delta = chrono::TimeDelta::try_seconds(seconds)
        .ok_or_else(|| IwError::validation(field, format!("{field} is out of range")))?;
    now.checked_add_signed(delta)
        .ok_or_else(|| IwError::validation(field, format!("{field} is out of range")))
}

fn bounded_int(value: i64, field: &str, minimum: i64, maximum: i64) -> Result<i64> {
    if value < minimum || value > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be between {minimum} and {maximum}"),
        ));
    }
    Ok(value)
}

fn non_negative_int(value: i64, field: &str) -> Result<i64> {
    if value < 0 {
        return Err(IwError::validation(
            field,
            format!("{field} must be at least 0"),
        ));
    }
    Ok(value)
}

fn checked_priority(value: i32) -> Result<i32> {
    i32::try_from(bounded_int(
        i64::from(value),
        "priority",
        i64::from(limits::MIN_PRIORITY),
        i64::from(limits::MAX_PRIORITY),
    )?)
    .map_err(|_| IwError::internal("priority is out of range"))
}

fn checked_max_attempts(value: u32) -> Result<u32> {
    u32::try_from(bounded_int(
        i64::from(value),
        "max_attempts",
        1,
        i64::from(limits::MAX_ATTEMPTS),
    )?)
    .map_err(|_| IwError::internal("max_attempts is out of range"))
}

fn checked_lease_seconds(value: u32) -> Result<u32> {
    u32::try_from(bounded_int(
        i64::from(value),
        "lease_seconds",
        1,
        i64::from(MAX_LEASE_SECONDS),
    )?)
    .map_err(|_| IwError::internal("lease_seconds is out of range"))
}

fn checked_progress(value: u8) -> Result<u8> {
    u8::try_from(bounded_int(i64::from(value), "progress", 0, 100)?)
        .map_err(|_| IwError::internal("progress is out of range"))
}

fn checked_idempotency_key(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            "idempotency_key",
            "idempotency_key must be non-empty text",
        ));
    }
    if cleaned.chars().count() > limits::MAX_IDEMPOTENCY_KEY_LENGTH {
        return Err(IwError::validation(
            "idempotency_key",
            format!(
                "idempotency_key must be at most {} characters",
                limits::MAX_IDEMPOTENCY_KEY_LENGTH
            ),
        ));
    }
    Ok(cleaned.to_owned())
}

fn checked_memory_subject_id(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            "subject_id",
            "subject_id must be non-empty text",
        ));
    }
    if cleaned.chars().count() > limits::MAX_SUBJECT_ID_LENGTH {
        return Err(IwError::validation(
            "subject_id",
            format!(
                "subject_id must be at most {} characters",
                limits::MAX_SUBJECT_ID_LENGTH
            ),
        ));
    }
    Ok(cleaned.to_owned())
}

/// The legacy algorithm-version check: `^[a-z0-9][a-z0-9_.:-]{0,99}$`.
fn is_lower_identifier(value: &str) -> bool {
    let count = value.chars().count();
    if count == 0 || count > 100 {
        return false;
    }
    let starts_correctly = value
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit());
    starts_correctly
        && value.chars().all(|ch| {
            ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '.' | ':' | '-')
        })
}

fn checked_algorithm_version(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if !is_lower_identifier(cleaned) {
        return Err(IwError::validation(
            "algorithm_version",
            "algorithm_version must be a short lower-case identifier",
        ));
    }
    Ok(cleaned.to_owned())
}

fn checked_error_code(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if !is_lower_identifier(cleaned) {
        return Err(IwError::validation(
            "error_code",
            "error_code must be a short lower-case identifier",
        ));
    }
    Ok(cleaned.to_owned())
}

/// Normalise a failure message the way the legacy queue did.
///
/// NUL bytes become spaces, the result is trimmed (blank ⇒ `None`), and a value
/// longer than [`limits::MAX_ERROR_MESSAGE_LENGTH`] is truncated to the first
/// 999 characters (trailing whitespace removed) plus `…`.
fn normalize_error_message(message: Option<&str>) -> Option<String> {
    let message = message?;
    let replaced = message.replace('\u{0}', " ");
    let trimmed = replaced.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= limits::MAX_ERROR_MESSAGE_LENGTH {
        return Some(trimmed.to_owned());
    }
    let head: String = trimmed
        .chars()
        .take(limits::MAX_ERROR_MESSAGE_LENGTH - 1)
        .collect();
    let mut truncated = head.trim_end().to_owned();
    truncated.push('…');
    Some(truncated)
}

/// Wire names of every job type bound to `subject`, sorted the way the previous
/// hand-written `allowed` lists were.
///
/// The list is read from [`JOB_TYPE_SPECS`] (sorted) so a rejection message
/// cannot list a set that drifted from the domain table; the sort preserves the
/// exact detail value callers already receive.
fn allowed_job_types(subject: JobSubjectType) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = JOB_TYPE_SPECS
        .iter()
        .filter(|spec| spec.subject == subject)
        .map(|spec| spec.job_type.as_str())
        .collect();
    names.sort_unstable();
    names
}

fn default_item_key(job_type: JobType, item_id: ItemId, revision: u32) -> String {
    format!("{}:{item_id}:r{revision}", job_type.as_str())
}

fn default_memory_key(job_type: JobType, subject_id: &str, algorithm_version: &str) -> String {
    format!(
        "{}:{}:{subject_id}:{algorithm_version}",
        job_type.as_str(),
        JobSubjectType::MemoryGlobal.as_str()
    )
}

fn item_key_conflict(existing: &Job, key: &str, item_id: ItemId, job_type: JobType) -> IwError {
    IwError::new(
        ErrorCode::JobStateError,
        "idempotency key is already used by another job",
    )
    .with_detail("job_id", existing.id().to_string())
    .with_detail("idempotency_key", key.to_owned())
    .with_detail(
        "existing_item_id",
        existing.item_id().map(|id| id.to_string()),
    )
    .with_detail("requested_item_id", item_id.to_string())
    .with_detail("existing_type", existing.job_type().as_str())
    .with_detail("requested_type", job_type.as_str())
}

fn memory_key_conflict(existing: &Job, key: &str, subject_id: &str, job_type: JobType) -> IwError {
    IwError::new(
        ErrorCode::JobStateError,
        "idempotency key is already used by another job",
    )
    .with_detail("job_id", existing.id().to_string())
    .with_detail("idempotency_key", key.to_owned())
    .with_detail("existing_type", existing.job_type().as_str())
    .with_detail("existing_subject_id", existing.subject_id().to_owned())
    .with_detail("requested_type", job_type.as_str())
    .with_detail("requested_subject_id", subject_id.to_owned())
}

fn job_state_error(
    message: &str,
    job_id: JobId,
    current_status: Option<JobStatus>,
    target_status: Option<JobStatus>,
) -> IwError {
    let mut error =
        IwError::new(ErrorCode::JobStateError, message).with_detail("job_id", job_id.to_string());
    if let Some(status) = current_status {
        error = error.with_detail("current_status", status.as_str());
    }
    if let Some(status) = target_status {
        error = error.with_detail("target_status", status.as_str());
    }
    error
}

fn attempt_mismatch_error(
    message: &str,
    job: &Job,
    expected_attempts: u32,
    target_status: Option<JobStatus>,
) -> IwError {
    job_state_error(message, job.id(), Some(job.status()), target_status)
        .with_detail("expected_attempts", expected_attempts)
        .with_detail("actual_attempts", job.attempts())
}

fn require_job(conn: &Connection, job_id: JobId) -> Result<Job> {
    repository::get(conn, job_id)?.ok_or_else(|| IwError::job_not_found(job_id))
}

/// Build the `job_state_error` for a conditional update that matched no row,
/// reading the current status so the caller sees what really happened.
fn state_conflict(
    tx: &Transaction<'_>,
    job_id: JobId,
    message: &str,
    target_status: Option<JobStatus>,
) -> IwError {
    match repository::get(tx, job_id) {
        Ok(Some(job)) => job_state_error(message, job_id, Some(job.status()), target_status),
        Ok(None) => IwError::job_not_found(job_id),
        Err(error) => error,
    }
}
