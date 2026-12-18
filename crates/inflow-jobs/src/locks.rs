//! Cross-process named locks with fencing tokens.
//!
//! The `locks` table (schema v2) is the only shared mutex in the workspace: a
//! worker pool, a maintenance pass or any future process-scoped daemon claims a
//! row by name before acting. Rows carry an expiry so a killed process cannot
//! block the next one forever, and a monotonically increasing
//! [`ProcessLock::fencing_token`] so a stale owner can be detected even after the
//! name has been reused.
//!
//! ## Semantics
//!
//! * **Free name** — `acquire` inserts the row with `fencing_token = 1`.
//! * **Held by someone else, unexpired** — `job_state_error`; nothing is written.
//! * **Expired row, different owner** — a conditional `UPDATE ... WHERE
//!   expires_at <= now` takes the row over and increments the fencing token.
//! * **Held by the same owner** — treated as a renewal: the expiry moves forward
//!   and the token does not change.
//! * **Renew / release** — both are conditional on `owner_id` *and*
//!   `fencing_token`, so an old owner can never touch a successor's row. A
//!   renew that matches no row means the lock was lost.
//! * **Drop** — releases the row on a best-effort basis; a process crash never
//!   runs the destructor, which is exactly why the expiry exists.
//!
//! Timestamps are stored as UTC microseconds, matching every other table. Every
//! method takes an explicit `now` so tests can expire a lease without sleeping
//! and so a caller can make its own time source explicit.
//!
//! ## Transaction boundaries
//!
//! All writes run inside [`Db::write`], i.e. one `BEGIN IMMEDIATE` transaction.
//! The read-then-write decision in [`ProcessLock::acquire`] therefore cannot
//! interleave with another opener: SQLite serialises the writers and the
//! conditional `UPDATE` is a second line of defence. No nested transaction is
//! ever opened.

use std::sync::Arc;

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};

use inflow_domain::validate;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::{ts_from_micros, ts_to_micros, Db};

use crate::queue::{DEFAULT_LEASE_SECONDS, MAX_LEASE_SECONDS};

/// Largest accepted lock name, matching the `locks` table `CHECK`.
pub const MAX_LOCK_NAME_LENGTH: usize = 100;

/// Default lease used by callers that do not pass an explicit value.
pub const DEFAULT_LOCK_LEASE_SECONDS: u32 = DEFAULT_LEASE_SECONDS;

/// Largest accepted lease, matching the queue's `lease_seconds` range.
pub const MAX_LOCK_LEASE_SECONDS: u32 = MAX_LEASE_SECONDS;

/// Immutable lock identity used to verify ownership inside a SQLite transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockToken {
    name: String,
    owner_id: String,
    fencing_token: i64,
}

impl LockToken {
    /// Verify inside an existing SQLite transaction that this owner and fencing
    /// token still hold an unexpired lease row at `now`.
    pub fn verify_in_tx(&self, tx: &Connection, now: DateTime<Utc>) -> Result<bool> {
        let now = micros(now);
        Ok(read_lock(tx, &self.name)?.is_some_and(|row| {
            row.owner_id == self.owner_id
                && row.fencing_token == self.fencing_token
                && row.expires_at > now
        }))
    }
}

/// A held named lock.
///
/// The value is deliberately neither `Clone` nor `Copy`: exactly one value owns
/// the row, and its [`Drop`] releases it. Call [`ProcessLock::renew`] to extend
/// the lease; the fencing token never changes for a given ownership period.
#[derive(Debug)]
pub struct ProcessLock {
    db: Arc<Db>,
    name: String,
    owner_id: String,
    fencing_token: i64,
    acquired_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

impl ProcessLock {
    /// Claim (or renew) the named lock for `owner_id` until `now + lease_seconds`.
    ///
    /// `name` is 1–100 characters and `owner_id` must be a UUID string
    /// (normalised to lowercase). `lease_seconds` is 1–86400.
    ///
    /// # Errors
    ///
    /// `validation_error` for an out-of-range argument, `job_state_error` when
    /// another owner holds an unexpired lease, and `storage_error` when the row
    /// cannot be read or written.
    pub fn acquire(
        db: Arc<Db>,
        name: &str,
        owner_id: &str,
        now: DateTime<Utc>,
        lease_seconds: u32,
    ) -> Result<Self> {
        Self::acquire_reclaiming_owner(db, name, owner_id, None, now, lease_seconds)
    }

    /// Claim (or renew) the named lock, additionally taking over an unexpired row
    /// when `reclaim_dead_owner_id` matches the stored owner UUID (verified dead
    /// via an OS-level exclusive lock).
    ///
    /// Fences the previous owner by incrementing `fencing_token`. Any other live
    /// owner whose `owner_id` differs from `reclaim_dead_owner_id` still blocks
    /// with `job_state_error`.
    pub fn acquire_reclaiming_owner(
        db: Arc<Db>,
        name: &str,
        owner_id: &str,
        reclaim_dead_owner_id: Option<&str>,
        now: DateTime<Utc>,
        lease_seconds: u32,
    ) -> Result<Self> {
        let name = checked_name(name)?;
        let owner_id = checked_owner(owner_id)?;
        let reclaim_dead_owner = reclaim_dead_owner_id.map(checked_owner).transpose()?;
        let lease_seconds = checked_lease(lease_seconds)?;
        let now = micros(now);
        let candidate_expiry = add_seconds(now, i64::from(lease_seconds))?;

        let (fencing_token, acquired_at, expires_at) = db.write(|tx| {
            if let Some(existing) = read_lock(tx, &name)? {
                if existing.owner_id == owner_id {
                    // Same owner: renew in place and keep the fencing token.
                    let expires_at = existing.expires_at.max(candidate_expiry);
                    let changed = tx
                        .execute(
                            "UPDATE locks SET expires_at = ?1
                             WHERE name = ?2 AND owner_id = ?3 AND fencing_token = ?4",
                            params![
                                ts_to_micros(expires_at),
                                name,
                                owner_id,
                                existing.fencing_token
                            ],
                        )
                        .map_err(|error| storage("failed to renew a process lock", error))?;
                    if changed == 0 {
                        return Err(lost_lock(&name, &owner_id, existing.fencing_token));
                    }
                    return Ok((existing.fencing_token, existing.acquired_at, expires_at));
                }
                let matches_dead_owner =
                    reclaim_dead_owner.as_deref() == Some(existing.owner_id.as_str());
                if existing.expires_at <= now || matches_dead_owner {
                    // Expired row or OS-verified dead previous owner: take over with fencing.
                    let changed = tx
                        .execute(
                            "UPDATE locks
                             SET owner_id = ?1, fencing_token = fencing_token + 1,
                                 acquired_at = ?2, expires_at = ?3
                             WHERE name = ?4 AND (expires_at <= ?2 OR (?5 IS NOT NULL AND owner_id = ?5))",
                            params![
                                owner_id,
                                ts_to_micros(now),
                                ts_to_micros(candidate_expiry),
                                name,
                                reclaim_dead_owner.as_deref(),
                            ],
                        )
                        .map_err(|error| storage("failed to take over a stale or expired lock", error))?;
                    if changed == 0 {
                        return Err(held_by_other(&name));
                    }
                    return read_lock(tx, &name)?
                        .map(|row| (row.fencing_token, row.acquired_at, row.expires_at))
                        .ok_or_else(|| {
                            IwError::storage("process lock disappeared during acquisition")
                        });
                }
                return Err(held_by_other(&name));
            }

            tx.execute(
                "INSERT INTO locks (name, owner_id, fencing_token, acquired_at, expires_at)
                 VALUES (?1, ?2, 1, ?3, ?4)",
                params![
                    name,
                    owner_id,
                    ts_to_micros(now),
                    ts_to_micros(candidate_expiry)
                ],
            )
            .map_err(|error| storage("failed to insert a process lock", error))?;
            read_lock(tx, &name)?
                .map(|row| (row.fencing_token, row.acquired_at, row.expires_at))
                .ok_or_else(|| IwError::storage("process lock disappeared after insertion"))
        })?;

        Ok(Self {
            db,
            name,
            owner_id,
            fencing_token,
            acquired_at,
            expires_at,
        })
    }

    /// Extend this lock to at least `now + lease_seconds`.
    ///
    /// The update is conditional on the stored owner and fencing token. Zero
    /// matched rows means the lock was lost (expired and taken over, or
    /// released), reported as `job_state_error`. A successful renewal advances
    /// the local [`ProcessLock::expires_at`] snapshot, so a later renewal can
    /// never shorten the lease by comparing against a stale value.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid lease, `job_state_error` when the row is
    /// no longer owned by this token, `storage_error` on a database failure.
    pub fn renew(&mut self, now: DateTime<Utc>, lease_seconds: u32) -> Result<()> {
        let lease_seconds = checked_lease(lease_seconds)?;
        let now = micros(now);
        let candidate_expiry = add_seconds(now, i64::from(lease_seconds))?;
        let expires_at = candidate_expiry.max(self.expires_at);
        let changed = self.db.write(|tx| {
            tx.execute(
                "UPDATE locks SET expires_at = ?1
                 WHERE name = ?2 AND owner_id = ?3 AND fencing_token = ?4",
                params![
                    ts_to_micros(expires_at),
                    self.name,
                    self.owner_id,
                    self.fencing_token
                ],
            )
            .map_err(|error| storage("failed to renew a process lock", error))
        })?;
        if changed == 0 {
            return Err(lost_lock(&self.name, &self.owner_id, self.fencing_token));
        }
        self.expires_at = expires_at;
        Ok(())
    }

    /// Delete the row if (and only if) this owner and token still hold it.
    ///
    /// Returns `true` when this call removed the row and `false` when the lock
    /// had already been released or taken over. Never deletes a successor's row.
    pub fn release(&self) -> Result<bool> {
        let changed = self.db.write(|tx| {
            tx.execute(
                "DELETE FROM locks WHERE name = ?1 AND owner_id = ?2 AND fencing_token = ?3",
                params![self.name, self.owner_id, self.fencing_token],
            )
            .map_err(|error| storage("failed to release a process lock", error))
        })?;
        Ok(changed == 1)
    }

    /// Whether this owner + token still holds an unexpired row at `now`.
    ///
    /// Expired ownership is *not* current even before another process takes it
    /// over: a worker must stop as soon as its heartbeat failed to renew in
    /// time, otherwise two processes could believe they own the name.
    pub fn verify(&self, now: DateTime<Utc>) -> Result<bool> {
        let token = self.token();
        self.db.read(|conn| token.verify_in_tx(conn, now))
    }

    /// Verify inside an existing SQLite transaction that this owner and fencing
    /// token still hold an unexpired lease row at `now`.
    pub fn verify_in_tx(&self, tx: &Connection, now: DateTime<Utc>) -> Result<bool> {
        self.token().verify_in_tx(tx, now)
    }

    /// Clone the immutable lock identity token for atomic transaction checks.
    pub fn token(&self) -> LockToken {
        LockToken {
            name: self.name.clone(),
            owner_id: self.owner_id.clone(),
            fencing_token: self.fencing_token,
        }
    }

    /// The lock name as stored (trimmed).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The owning process UUID (lowercase hyphenated form).
    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    /// The fencing token issued when this ownership period started.
    pub fn fencing_token(&self) -> i64 {
        self.fencing_token
    }

    /// When this ownership period started (unchanged by renewals).
    pub fn acquired_at(&self) -> DateTime<Utc> {
        self.acquired_at
    }

    /// The expiry observed at acquisition or the last renewal through this
    /// value. [`ProcessLock::verify`] is authoritative for the live expiry.
    pub fn expires_at(&self) -> DateTime<Utc> {
        self.expires_at
    }

    /// Whether the local expiry snapshot has passed `now`.
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at <= micros(now)
    }
}

impl Drop for ProcessLock {
    /// Best-effort release: a panic or early return must not leave the lock
    /// behind for the whole lease. A killed process never runs this, which is
    /// why [`ProcessLock::verify`] and the expiry both exist.
    fn drop(&mut self) {
        let _ = self.release();
    }
}

// ---------------------------------------------------------------------------
// validation and time helpers
// ---------------------------------------------------------------------------

fn checked_name(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_LOCK_NAME_LENGTH {
        return Err(IwError::validation(
            "name",
            format!("name must be between 1 and {MAX_LOCK_NAME_LENGTH} characters"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn checked_owner(value: &str) -> Result<String> {
    validate::parse_uuid(value, "owner_id").map(|uuid| uuid.to_string())
}

fn checked_lease(value: u32) -> Result<u32> {
    if value == 0 || value > MAX_LOCK_LEASE_SECONDS {
        return Err(IwError::validation(
            "lease_seconds",
            format!("lease_seconds must be between 1 and {MAX_LOCK_LEASE_SECONDS}"),
        ));
    }
    Ok(value)
}

/// The stored granularity is microseconds; normalise before comparing.
fn micros(value: DateTime<Utc>) -> DateTime<Utc> {
    Utc.timestamp_micros(value.timestamp_micros())
        .single()
        .unwrap_or(value)
}

fn add_seconds(now: DateTime<Utc>, seconds: i64) -> Result<DateTime<Utc>> {
    let delta = TimeDelta::try_seconds(seconds)
        .ok_or_else(|| IwError::validation("lease_seconds", "lease_seconds is out of range"))?;
    now.checked_add_signed(delta)
        .ok_or_else(|| IwError::validation("lease_seconds", "lease_seconds is out of range"))
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

/// One stored lock row.
struct LockRow {
    owner_id: String,
    fencing_token: i64,
    acquired_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

fn read_lock(conn: &Connection, name: &str) -> Result<Option<LockRow>> {
    let mut statement = conn
        .prepare(
            "SELECT owner_id, fencing_token, acquired_at, expires_at
             FROM locks WHERE name = ?1",
        )
        .map_err(|error| storage("failed to prepare a process lock query", error))?;
    let row = statement
        .query_row([name], lock_from_row)
        .optional()
        .map_err(|error| storage("failed to read a process lock", error))?;
    row.transpose()
}

fn lock_from_row(row: &Row<'_>) -> rusqlite::Result<Result<LockRow>> {
    let owner_id: String = row.get(0)?;
    let fencing_token: i64 = row.get(1)?;
    let acquired_at: i64 = row.get(2)?;
    let expires_at: i64 = row.get(3)?;
    Ok((|| {
        if fencing_token <= 0 {
            return Err(IwError::storage(
                "stored locks.fencing_token must be positive",
            ));
        }
        if owner_id.chars().count() != 36 {
            return Err(IwError::storage("stored locks.owner_id is not a UUID"));
        }
        let acquired_at = ts_from_micros(acquired_at)
            .map_err(|_| IwError::storage("stored locks.acquired_at is out of range"))?;
        let expires_at = ts_from_micros(expires_at)
            .map_err(|_| IwError::storage("stored locks.expires_at is out of range"))?;
        Ok(LockRow {
            owner_id,
            fencing_token,
            acquired_at,
            expires_at,
        })
    })())
}

fn held_by_other(name: &str) -> IwError {
    IwError::new(
        ErrorCode::JobStateError,
        "process lock is already held by another owner",
    )
    .with_detail("name", name.to_owned())
}

fn lost_lock(name: &str, owner_id: &str, fencing_token: i64) -> IwError {
    IwError::new(
        ErrorCode::JobStateError,
        "process lock is no longer owned by this process",
    )
    .with_detail("name", name.to_owned())
    .with_detail("owner_id", owner_id.to_owned())
    .with_detail("fencing_token", fencing_token)
}

fn storage(context: &str, error: rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
