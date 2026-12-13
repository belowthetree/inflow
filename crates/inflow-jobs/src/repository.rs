//! Parameterised SQL for the durable `jobs` table.
//!
//! These are stateless free functions over `rusqlite`, mirroring the layering of
//! [`inflow_storage::repositories`]: writes take a [`Transaction`] because the caller
//! owns the transaction boundary, reads take a [`Connection`].
//!
//! ## Conventions
//!
//! * **Policy lives in the queue** — this module never decides whether a state
//!   change is legal. Every transition is a conditional `UPDATE ... WHERE
//!   status = ...` that returns the re-read row, or `None` when no row matched;
//!   [`crate::queue::JobQueue`] turns `None` into `job_state_error` after reading
//!   the current state.
//! * **Timestamps** — every `*_at` column is UTC microseconds, converted only
//!   through [`ts_to_micros`] / [`ts_from_micros`] (plan §7.2).
//! * **Validation** — rows are rebuilt through [`Job::from_parts`], so a stored
//!   value is subject to exactly the same cross-field rules as a fresh job
//!   instead of bypassing them.
//! * **Explicit deletes** — [`delete_by_id`] and [`delete_all`] remove job rows
//!   directly and rely on SQLite `ON DELETE CASCADE` to clean up dependent
//!   `pipeline_runs`/`pipeline_stage_runs`/`pipeline_logs`; status transitions
//!   otherwise retain terminal rows for inspection and counters.
//! * **Determinism** — list reads are `created_at DESC, id DESC`; claims are
//!   `priority DESC, created_at ASC, id ASC` inside the caller's immediate
//!   transaction.

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, Row, Transaction};

use inflow_domain::enums::{JobStatus, JobSubjectType, JobType};
use inflow_domain::ids::{ItemId, JobId};
use inflow_domain::{IwError, Result};
use inflow_storage::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros, ts_to_micros_opt};

use crate::models::{Job, JobCounts, JobListQuery, JobParts};

const JOB_COLUMNS: &str = "id, item_id, type, status, priority, idempotency_key, attempts, \
     max_attempts, subject_type, subject_id, item_revision, index_generation, \
     embedding_generation, lease_expires_at, next_attempt_at, progress, error_code, \
     error_message, created_at, updated_at, started_at, finished_at";

/// Insert one job unless its idempotency key already exists.
///
/// `ON CONFLICT(idempotency_key) DO NOTHING` is the concurrency backstop for the
/// idempotent enqueue path: two writers that both passed the pre-insert lookup
/// still produce exactly one row. The caller re-reads by key and returns the
/// existing job with `created = false`.
pub fn insert_if_absent(tx: &Transaction<'_>, job: &Job) -> Result<bool> {
    let changed = tx
        .execute(
            "INSERT INTO jobs (id, item_id, type, status, priority, idempotency_key, attempts,
                               max_attempts, subject_type, subject_id, item_revision,
                               index_generation, embedding_generation, lease_expires_at,
                               next_attempt_at, progress, error_code, error_message,
                               created_at, updated_at, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                     ?17, ?18, ?19, ?20, ?21, ?22)
             ON CONFLICT(idempotency_key) DO NOTHING",
            params![
                job.id().to_string(),
                job.item_id().map(|item_id| item_id.to_string()),
                job.job_type().as_str(),
                job.status().as_str(),
                i64::from(job.priority()),
                job.idempotency_key(),
                i64::from(job.attempts()),
                i64::from(job.max_attempts()),
                job.subject_type().as_str(),
                job.subject_id(),
                job.item_revision().map(i64::from),
                job.index_generation(),
                job.embedding_generation(),
                ts_to_micros_opt(job.lease_expires_at()),
                ts_to_micros_opt(job.next_attempt_at()),
                i64::from(job.progress()),
                job.error_code(),
                job.error_message(),
                ts_to_micros(job.created_at()),
                ts_to_micros(job.updated_at()),
                ts_to_micros_opt(job.started_at()),
                ts_to_micros_opt(job.finished_at()),
            ],
        )
        .map_err(|error| storage("failed to insert a job", error))?;
    Ok(changed == 1)
}

/// Load one job by id.
pub fn get(conn: &Connection, job_id: JobId) -> Result<Option<Job>> {
    let sql = format!("SELECT {JOB_COLUMNS} FROM jobs WHERE id = ?1");
    query_optional(conn, &sql, [job_id.to_string()], row_to_job)
}

/// Load one job by idempotency key.
pub fn find_by_key(conn: &Connection, idempotency_key: &str) -> Result<Option<Job>> {
    let sql = format!("SELECT {JOB_COLUMNS} FROM jobs WHERE idempotency_key = ?1");
    query_optional(conn, &sql, [idempotency_key], row_to_job)
}

/// List jobs newest first (`created_at DESC, id DESC`) with combined filters.
///
/// The caller validates [`JobListQuery`]; this function binds the limit and
/// offset exactly as given.
pub fn list(conn: &Connection, query: &JobListQuery) -> Result<Vec<Job>> {
    let mut clauses: Vec<&str> = Vec::new();
    let mut values: Vec<SqlValue> = Vec::new();
    if let Some(status) = query.status {
        clauses.push("status = ?");
        values.push(SqlValue::Text(status.as_str().to_owned()));
    }
    if let Some(item_id) = query.item_id {
        clauses.push("item_id = ?");
        values.push(SqlValue::Text(item_id.to_string()));
    }
    if let Some(job_type) = query.job_type {
        clauses.push("type = ?");
        values.push(SqlValue::Text(job_type.as_str().to_owned()));
    }
    if let Some(subject_type) = query.subject_type {
        clauses.push("subject_type = ?");
        values.push(SqlValue::Text(subject_type.as_str().to_owned()));
    }
    values.push(SqlValue::Integer(i64::from(query.limit)));
    values.push(SqlValue::Integer(i64::from(query.offset)));

    let sql = format!(
        "SELECT {JOB_COLUMNS} FROM jobs {} ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
        where_clause(&clauses)
    );
    collect_rows(conn, &sql, params_from_iter(values), row_to_job)
}

/// Exact counts for every persisted status, absent statuses counted as zero.
pub fn count_by_status(conn: &Connection) -> Result<JobCounts> {
    let mut statement = conn
        .prepare("SELECT status, COUNT(*) FROM jobs GROUP BY status")
        .map_err(|error| storage("failed to prepare the job count", error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| storage("failed to count jobs by status", error))?;
    let mut counts = JobCounts::default();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage("failed to read a job count", error))?
    {
        let raw = row
            .get::<_, String>(0)
            .map_err(|error| storage("failed to read the job status count", error))?;
        let status = JobStatus::parse(&raw, "status")
            .map_err(|_| IwError::storage("stored jobs.status is not a valid status"))?;
        let total = row
            .get::<_, i64>(1)
            .map_err(|error| storage("failed to read the job status count", error))?;
        let total = count_to_u64(total)?;
        match status {
            JobStatus::Queued => counts.queued = total,
            JobStatus::Running => counts.running = total,
            JobStatus::RetryWait => counts.retry_wait = total,
            JobStatus::Succeeded => counts.succeeded = total,
            JobStatus::Failed => counts.failed = total,
            JobStatus::Cancelled => counts.cancelled = total,
        }
    }
    Ok(counts)
}

/// Earliest `next_attempt_at` among delayed `retry_wait` jobs, if any.
///
/// Used by an event-driven [`crate::worker::WorkerPool`] to compute an exact
/// idle sleep duration instead of busy-polling SQLite every 500ms.
pub fn next_due_retry_at(conn: &Connection) -> Result<Option<DateTime<Utc>>> {
    let raw: Option<i64> = conn
        .query_row(
            "SELECT MIN(next_attempt_at) FROM jobs
             WHERE status = 'retry_wait' AND next_attempt_at IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|error| storage("failed to query next retry timestamp", error))?;
    ts_from_micros_opt(raw)
        .map_err(|_| IwError::storage("stored jobs.next_attempt_at is not a valid timestamp"))
}

/// Highest priority among currently claimable (`queued` / due `retry_wait`) jobs.
pub fn peek_next_ready_priority(conn: &Connection, now: DateTime<Utc>) -> Result<Option<i32>> {
    let raw: Option<i64> = conn
        .query_row(
            "SELECT priority FROM jobs
             WHERE status IN ('queued', 'retry_wait')
               AND (next_attempt_at IS NULL OR next_attempt_at <= ?1)
             ORDER BY priority DESC, created_at ASC, id ASC
             LIMIT 1",
            [ts_to_micros(now)],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(storage("failed to peek next ready job priority", other)),
        })?;
    raw.map(|v| {
        i32::try_from(v).map_err(|_| IwError::storage("stored jobs.priority is out of range"))
    })
    .transpose()
}

/// Atomically claim the highest-priority ready job inside the caller's
/// `BEGIN IMMEDIATE` transaction.
///
/// Candidates are `queued`/`retry_wait` rows whose `next_attempt_at` is unset or
/// due, ordered `priority DESC, created_at ASC, id ASC`. The conditional update
/// is the second line of defence: if the row stopped being claimable between the
/// select and the update, `None` is returned instead of overwriting another
/// writer's state.
pub fn claim_next(
    tx: &Transaction<'_>,
    now: DateTime<Utc>,
    lease_expires_at: DateTime<Utc>,
    job_type: Option<JobType>,
) -> Result<Option<Job>> {
    let mut clauses: Vec<&str> = vec![
        "status IN ('queued', 'retry_wait')",
        "(next_attempt_at IS NULL OR next_attempt_at <= ?)",
    ];
    let mut values = vec![SqlValue::Integer(ts_to_micros(now))];
    if let Some(job_type) = job_type {
        clauses.push("type = ?");
        values.push(SqlValue::Text(job_type.as_str().to_owned()));
    }
    let sql = format!(
        "SELECT id FROM jobs WHERE {} ORDER BY priority DESC, created_at ASC, id ASC LIMIT 1",
        clauses.join(" AND ")
    );
    let candidate = query_optional(tx, &sql, params_from_iter(values), |row| text(row, "id"))?;
    let Some(raw_id) = candidate else {
        return Ok(None);
    };
    let job_id = JobId::parse(&raw_id, "job_id")
        .map_err(|_| IwError::storage("stored jobs.id is not a valid job id"))?;

    let changed = tx
        .execute(
            "UPDATE jobs SET status = 'running', attempts = attempts + 1,
                             started_at = COALESCE(started_at, ?1), lease_expires_at = ?2,
                             next_attempt_at = NULL, error_code = NULL, error_message = NULL,
                             updated_at = ?1
             WHERE id = ?3 AND status IN ('queued', 'retry_wait')",
            params![ts_to_micros(now), ts_to_micros(lease_expires_at), raw_id],
        )
        .map_err(|error| storage("failed to claim a job", error))?;
    if changed == 0 {
        return Ok(None);
    }
    get(tx, job_id)
}

/// Mark a running job as succeeded and clear its lease.
pub fn mark_succeeded(
    tx: &Transaction<'_>,
    job_id: JobId,
    now: DateTime<Utc>,
    progress: u8,
) -> Result<Option<Job>> {
    mark_succeeded_for_attempt(tx, job_id, None, now, progress)
}

/// Mark a running job as succeeded only when `attempts` matches `expected_attempts` (if given).
pub fn mark_succeeded_for_attempt(
    tx: &Transaction<'_>,
    job_id: JobId,
    expected_attempts: Option<u32>,
    now: DateTime<Utc>,
    progress: u8,
) -> Result<Option<Job>> {
    let ts = ts_to_micros(now);
    let id = job_id.to_string();
    match expected_attempts {
        Some(attempts) => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET status = 'succeeded', progress = ?1,
                             lease_expires_at = NULL, next_attempt_at = NULL,
                             error_code = NULL, error_message = NULL,
                             updated_at = ?2, finished_at = ?2
             WHERE id = ?3 AND status = 'running' AND attempts = ?4",
            params![i64::from(progress), ts, id, i64::from(attempts)],
        ),
        None => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET status = 'succeeded', progress = ?1,
                             lease_expires_at = NULL, next_attempt_at = NULL,
                             error_code = NULL, error_message = NULL,
                             updated_at = ?2, finished_at = ?2
             WHERE id = ?3 AND status = 'running'",
            params![i64::from(progress), ts, id],
        ),
    }
}

/// Mark a running job as failed and clear its lease.
pub fn mark_failed(
    tx: &Transaction<'_>,
    job_id: JobId,
    now: DateTime<Utc>,
    error_code: &str,
    error_message: Option<&str>,
) -> Result<Option<Job>> {
    mark_failed_for_attempt(tx, job_id, None, now, error_code, error_message)
}

/// Mark a running job as failed only when `attempts` matches `expected_attempts` (if given).
pub fn mark_failed_for_attempt(
    tx: &Transaction<'_>,
    job_id: JobId,
    expected_attempts: Option<u32>,
    now: DateTime<Utc>,
    error_code: &str,
    error_message: Option<&str>,
) -> Result<Option<Job>> {
    let ts = ts_to_micros(now);
    let id = job_id.to_string();
    match expected_attempts {
        Some(attempts) => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET status = 'failed', lease_expires_at = NULL,
                             next_attempt_at = NULL, error_code = ?1, error_message = ?2,
                             updated_at = ?3, finished_at = ?3
             WHERE id = ?4 AND status = 'running' AND attempts = ?5",
            params![error_code, error_message, ts, id, i64::from(attempts)],
        ),
        None => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET status = 'failed', lease_expires_at = NULL,
                             next_attempt_at = NULL, error_code = ?1, error_message = ?2,
                             updated_at = ?3, finished_at = ?3
             WHERE id = ?4 AND status = 'running'",
            params![error_code, error_message, ts, id],
        ),
    }
}

/// Schedule a running job for another attempt.
pub fn mark_retry_wait(
    tx: &Transaction<'_>,
    job_id: JobId,
    now: DateTime<Utc>,
    next_attempt_at: DateTime<Utc>,
    error_code: &str,
    error_message: Option<&str>,
) -> Result<Option<Job>> {
    mark_retry_wait_for_attempt(
        tx,
        job_id,
        None,
        now,
        next_attempt_at,
        error_code,
        error_message,
    )
}

/// Schedule a running job for another attempt only when `attempts` matches `expected_attempts`.
pub fn mark_retry_wait_for_attempt(
    tx: &Transaction<'_>,
    job_id: JobId,
    expected_attempts: Option<u32>,
    now: DateTime<Utc>,
    next_attempt_at: DateTime<Utc>,
    error_code: &str,
    error_message: Option<&str>,
) -> Result<Option<Job>> {
    let next_ts = ts_to_micros(next_attempt_at);
    let now_ts = ts_to_micros(now);
    let id = job_id.to_string();
    match expected_attempts {
        Some(attempts) => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET status = 'retry_wait', lease_expires_at = NULL,
                             next_attempt_at = ?1, error_code = ?2, error_message = ?3,
                             updated_at = ?4
             WHERE id = ?5 AND status = 'running' AND attempts = ?6",
            params![
                next_ts,
                error_code,
                error_message,
                now_ts,
                id,
                i64::from(attempts)
            ],
        ),
        None => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET status = 'retry_wait', lease_expires_at = NULL,
                             next_attempt_at = ?1, error_code = ?2, error_message = ?3,
                             updated_at = ?4
             WHERE id = ?5 AND status = 'running'",
            params![next_ts, error_code, error_message, now_ts, id],
        ),
    }
}

/// Cancel a queued, waiting or running job.
pub fn mark_cancelled(
    tx: &Transaction<'_>,
    job_id: JobId,
    now: DateTime<Utc>,
) -> Result<Option<Job>> {
    apply_transition(
        tx,
        job_id,
        "UPDATE jobs SET status = 'cancelled', lease_expires_at = NULL,
                         next_attempt_at = NULL, updated_at = ?1, finished_at = ?1
         WHERE id = ?2 AND status IN ('queued', 'retry_wait', 'running')",
        params![ts_to_micros(now), job_id.to_string()],
    )
}

/// Move a failed/cancelled/retry-wait job back to `queued`.
///
/// `reset_attempts` keeps the attempt counter when false so a retry can be
/// counted against `max_attempts`; progress, errors and the finish timestamp are
/// always cleared.
pub fn mark_queued(
    tx: &Transaction<'_>,
    job_id: JobId,
    now: DateTime<Utc>,
    reset_attempts: bool,
) -> Result<Option<Job>> {
    let attempts_clause = if reset_attempts { "attempts = 0, " } else { "" };
    let sql = format!(
        "UPDATE jobs SET status = 'queued', {attempts_clause}lease_expires_at = NULL,
                         next_attempt_at = NULL, error_code = NULL, error_message = NULL,
                         progress = 0, finished_at = NULL, updated_at = ?1
         WHERE id = ?2 AND status IN ('failed', 'cancelled', 'retry_wait')"
    );
    apply_transition(
        tx,
        job_id,
        &sql,
        params![ts_to_micros(now), job_id.to_string()],
    )
}

/// Record progress on a running job.
pub fn update_progress(
    tx: &Transaction<'_>,
    job_id: JobId,
    now: DateTime<Utc>,
    progress: u8,
) -> Result<Option<Job>> {
    update_progress_for_attempt(tx, job_id, None, now, progress)
}

/// Record progress on a running job only when `attempts` matches `expected_attempts`.
pub fn update_progress_for_attempt(
    tx: &Transaction<'_>,
    job_id: JobId,
    expected_attempts: Option<u32>,
    now: DateTime<Utc>,
    progress: u8,
) -> Result<Option<Job>> {
    let ts = ts_to_micros(now);
    let id = job_id.to_string();
    match expected_attempts {
        Some(attempts) => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET progress = ?1, updated_at = ?2
             WHERE id = ?3 AND status = 'running' AND attempts = ?4",
            params![i64::from(progress), ts, id, i64::from(attempts)],
        ),
        None => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET progress = ?1, updated_at = ?2
             WHERE id = ?3 AND status = 'running'",
            params![i64::from(progress), ts, id],
        ),
    }
}

/// Extend the lease of a running job.
pub fn renew_lease(
    tx: &Transaction<'_>,
    job_id: JobId,
    now: DateTime<Utc>,
    lease_expires_at: DateTime<Utc>,
) -> Result<Option<Job>> {
    renew_lease_for_attempt(tx, job_id, None, now, lease_expires_at)
}

/// Extend the lease of a running job only when `attempts` matches `expected_attempts`.
pub fn renew_lease_for_attempt(
    tx: &Transaction<'_>,
    job_id: JobId,
    expected_attempts: Option<u32>,
    now: DateTime<Utc>,
    lease_expires_at: DateTime<Utc>,
) -> Result<Option<Job>> {
    let expires_ts = ts_to_micros(lease_expires_at);
    let now_ts = ts_to_micros(now);
    let id = job_id.to_string();
    match expected_attempts {
        Some(attempts) => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET lease_expires_at = ?1, updated_at = ?2
             WHERE id = ?3 AND status = 'running' AND attempts = ?4",
            params![expires_ts, now_ts, id, i64::from(attempts)],
        ),
        None => apply_transition(
            tx,
            job_id,
            "UPDATE jobs SET lease_expires_at = ?1, updated_at = ?2
             WHERE id = ?3 AND status = 'running'",
            params![expires_ts, now_ts, id],
        ),
    }
}

/// Recover running jobs whose lease expired at or before `now`.
///
/// Jobs that still have attempts left return to `retry_wait` with
/// `next_attempt_at = now`; jobs that exhausted `max_attempts` become `failed`.
/// Both branches write the fixed `lease_expired` error and clear the lease.
/// Returns how many rows were recovered.
pub fn reclaim_expired(
    tx: &Transaction<'_>,
    now: DateTime<Utc>,
    error_code: &str,
    error_message: Option<&str>,
) -> Result<u64> {
    let timestamp = ts_to_micros(now);
    let exhausted = tx
        .execute(
            "UPDATE jobs SET status = 'failed', lease_expires_at = NULL,
                             next_attempt_at = NULL, error_code = ?1, error_message = ?2,
                             updated_at = ?3, finished_at = ?3
             WHERE status = 'running' AND lease_expires_at IS NOT NULL
               AND lease_expires_at <= ?3 AND attempts >= max_attempts",
            params![error_code, error_message, timestamp],
        )
        .map_err(|error| storage("failed to fail exhausted jobs", error))?;
    let recoverable = tx
        .execute(
            "UPDATE jobs SET status = 'retry_wait', lease_expires_at = NULL,
                             next_attempt_at = ?3, error_code = ?1, error_message = ?2,
                             updated_at = ?3
             WHERE status = 'running' AND lease_expires_at IS NOT NULL
               AND lease_expires_at <= ?3 AND attempts < max_attempts",
            params![error_code, error_message, timestamp],
        )
        .map_err(|error| storage("failed to requeue recoverable jobs", error))?;
    let total = u64::try_from(exhausted)
        .map_err(|_| IwError::internal("lease reclaim row count overflowed"))?
        + u64::try_from(recoverable)
            .map_err(|_| IwError::internal("lease reclaim row count overflowed"))?;
    Ok(total)
}

/// Delete one job row by id, returning whether a row was removed.
pub fn delete_by_id(tx: &Transaction<'_>, job_id: JobId) -> Result<bool> {
    let changed = tx
        .execute("DELETE FROM jobs WHERE id = ?1", [job_id.to_string()])
        .map_err(|error| storage("failed to delete a job", error))?;
    Ok(changed == 1)
}

/// Delete all job rows and return how many rows were removed.
pub fn delete_all(tx: &Transaction<'_>) -> Result<u64> {
    let changed = tx
        .execute("DELETE FROM jobs", [])
        .map_err(|error| storage("failed to clear jobs", error))?;
    u64::try_from(changed).map_err(|_| IwError::internal("deleted job count overflowed"))
}

/// Run one conditional transition and return the re-read row if it matched.
fn apply_transition(
    tx: &Transaction<'_>,
    job_id: JobId,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Option<Job>> {
    let changed = tx
        .execute(sql, params)
        .map_err(|error| storage("failed to update a job", error))?;
    if changed == 0 {
        return Ok(None);
    }
    get(tx, job_id)
}

// ---------------------------------------------------------------------------
// row mapping
// ---------------------------------------------------------------------------

fn row_to_job(row: &Row<'_>) -> Result<Job> {
    let item_id = match opt_text(row, "item_id")? {
        Some(raw) => Some(ItemId::parse(&raw, "item_id")?),
        None => None,
    };
    let item_revision = match opt_integer(row, "item_revision")? {
        Some(raw) => Some(unsigned_value(raw, "item_revision")?),
        None => None,
    };
    let progress = unsigned_value(integer(row, "progress")?, "progress")?;
    let progress = u8::try_from(progress)
        .map_err(|_| IwError::storage("stored jobs.progress is out of range"))?;
    let priority = i32::try_from(integer(row, "priority")?)
        .map_err(|_| IwError::storage("stored jobs.priority is out of range"))?;
    Job::from_parts(JobParts {
        id: JobId::parse(&text(row, "id")?, "job_id")?,
        item_id,
        job_type: JobType::parse(&text(row, "type")?, "type")?,
        status: JobStatus::parse(&text(row, "status")?, "status")?,
        idempotency_key: text(row, "idempotency_key")?,
        priority,
        attempts: unsigned_value(integer(row, "attempts")?, "attempts")?,
        max_attempts: unsigned_value(integer(row, "max_attempts")?, "max_attempts")?,
        subject_type: JobSubjectType::parse(&text(row, "subject_type")?, "subject_type")?,
        subject_id: text(row, "subject_id")?,
        item_revision,
        index_generation: opt_integer(row, "index_generation")?,
        embedding_generation: opt_integer(row, "embedding_generation")?,
        lease_expires_at: opt_timestamp(row, "lease_expires_at")?,
        next_attempt_at: opt_timestamp(row, "next_attempt_at")?,
        progress,
        error_code: opt_text(row, "error_code")?,
        error_message: opt_text(row, "error_message")?,
        created_at: timestamp(row, "created_at")?,
        updated_at: timestamp(row, "updated_at")?,
        started_at: opt_timestamp(row, "started_at")?,
        finished_at: opt_timestamp(row, "finished_at")?,
    })
}

// ---------------------------------------------------------------------------
// column helpers
// ---------------------------------------------------------------------------

fn text(row: &Row<'_>, column: &str) -> Result<String> {
    row.get::<_, String>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn opt_text(row: &Row<'_>, column: &str) -> Result<Option<String>> {
    row.get::<_, Option<String>>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn integer(row: &Row<'_>, column: &str) -> Result<i64> {
    row.get::<_, i64>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn opt_integer(row: &Row<'_>, column: &str) -> Result<Option<i64>> {
    row.get::<_, Option<i64>>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn unsigned_value(value: i64, column: &str) -> Result<u32> {
    u32::try_from(value)
        .map_err(|_| IwError::storage(format!("stored jobs.{column} is out of range: {value}")))
}

fn timestamp(row: &Row<'_>, column: &str) -> Result<DateTime<Utc>> {
    ts_from_micros(integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored jobs.{column} is not a valid timestamp")))
}

fn opt_timestamp(row: &Row<'_>, column: &str) -> Result<Option<DateTime<Utc>>> {
    ts_from_micros_opt(opt_integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored jobs.{column} is not a valid timestamp")))
}

fn count_to_u64(value: i64) -> Result<u64> {
    u64::try_from(value)
        .map_err(|_| IwError::storage(format!("stored row count is negative: {value}")))
}

// ---------------------------------------------------------------------------
// query helpers
// ---------------------------------------------------------------------------

fn query_optional<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    mapper: impl FnOnce(&Row<'_>) -> Result<T>,
) -> Result<Option<T>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage("failed to prepare a job query", error))?;
    let mut rows = statement
        .query(params)
        .map_err(|error| storage("failed to run a job query", error))?;
    match rows
        .next()
        .map_err(|error| storage("failed to read a job row", error))?
    {
        Some(row) => Ok(Some(mapper(row)?)),
        None => Ok(None),
    }
}

fn collect_rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    mapper: impl Fn(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage("failed to prepare a job query", error))?;
    let mut rows = statement
        .query(params)
        .map_err(|error| storage("failed to run a job query", error))?;
    let mut mapped = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage("failed to read a job row", error))?
    {
        mapped.push(mapper(row)?);
    }
    Ok(mapped)
}

fn where_clause(clauses: &[&str]) -> String {
    if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    }
}

/// Map one `rusqlite` failure to a storage error without leaking local paths.
fn storage(context: impl std::fmt::Display, error: rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
