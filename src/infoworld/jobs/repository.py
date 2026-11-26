"""SQLite persistence for background jobs.

The repository creates its own ``jobs``/``job_metadata`` tables with
``CREATE TABLE IF NOT EXISTS`` and tracks ``JOB_SCHEMA_VERSION`` separately
from the core schema.  All statements are parameterised; callers pass an open
:class:`~infoworld.storage.database.Database` connection from ``read()`` or
``transaction()``.
"""

from __future__ import annotations

import sqlite3
from datetime import datetime
from typing import Any

from ..domain.errors import SchemaError
from ..domain.validation import format_timestamp, parse_timestamp, utc_now
from ..storage.database import Database
from .models import Job, JobStatus, JobType

JOB_SCHEMA_VERSION = 1

_JOB_COLUMNS = (
    "id, item_id, type, status, priority, idempotency_key, attempts, "
    "max_attempts, lease_expires_at, next_attempt_at, progress, error_code, "
    "error_message, created_at, updated_at, started_at, finished_at"
)

_JOB_SCHEMA_STATEMENTS: tuple[str, ...] = (
    """
    CREATE TABLE IF NOT EXISTS jobs (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        type TEXT NOT NULL,
        status TEXT NOT NULL,
        priority INTEGER NOT NULL DEFAULT 0,
        idempotency_key TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        max_attempts INTEGER NOT NULL DEFAULT 3,
        lease_expires_at TEXT,
        next_attempt_at TEXT,
        progress INTEGER NOT NULL DEFAULT 0,
        error_code TEXT,
        error_message TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        started_at TEXT,
        finished_at TEXT,
        UNIQUE (idempotency_key),
        CHECK (length(id) = 36),
        CHECK (length(item_id) = 36),
        CHECK (status IN (
            'queued', 'running', 'retry_wait',
            'succeeded', 'failed', 'cancelled'
        )),
        CHECK (priority BETWEEN -1000 AND 1000),
        CHECK (attempts >= 0),
        CHECK (max_attempts >= 1),
        CHECK (attempts <= max_attempts),
        CHECK (progress BETWEEN 0 AND 100)
    )
    """,
    "CREATE INDEX IF NOT EXISTS idx_jobs_claim "
    "ON jobs(status, priority DESC, created_at ASC)",
    "CREATE INDEX IF NOT EXISTS idx_jobs_item "
    "ON jobs(item_id, type, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_jobs_status "
    "ON jobs(status, updated_at DESC)",
    """
    CREATE TABLE IF NOT EXISTS job_metadata (
        key TEXT PRIMARY KEY NOT NULL,
        value TEXT NOT NULL
    )
    """,
)


def _row_to_job(row: sqlite3.Row) -> Job:
    return Job(
        id=row["id"],
        item_id=row["item_id"],
        type=row["type"],
        status=row["status"],
        priority=row["priority"],
        idempotency_key=row["idempotency_key"],
        attempts=row["attempts"],
        max_attempts=row["max_attempts"],
        lease_expires_at=(
            parse_timestamp(
                row["lease_expires_at"], field="jobs.lease_expires_at"
            )
            if row["lease_expires_at"] is not None
            else None
        ),
        next_attempt_at=(
            parse_timestamp(
                row["next_attempt_at"], field="jobs.next_attempt_at"
            )
            if row["next_attempt_at"] is not None
            else None
        ),
        progress=row["progress"],
        error_code=row["error_code"],
        error_message=row["error_message"],
        created_at=parse_timestamp(row["created_at"], field="jobs.created_at"),
        updated_at=parse_timestamp(row["updated_at"], field="jobs.updated_at"),
        started_at=(
            parse_timestamp(row["started_at"], field="jobs.started_at")
            if row["started_at"] is not None
            else None
        ),
        finished_at=(
            parse_timestamp(row["finished_at"], field="jobs.finished_at")
            if row["finished_at"] is not None
            else None
        ),
    )


class JobRepository:
    """Low-level SQL operations for jobs (no domain policy decisions)."""

    def ensure_schema(self, database: Database) -> int:
        """Create/upgrade the jobs schema and return its version."""

        with database.transaction() as conn:
            for statement in _JOB_SCHEMA_STATEMENTS:
                conn.execute(statement)
            row = conn.execute(
                "SELECT value FROM job_metadata WHERE key = ?",
                ("schema_version",),
            ).fetchone()
            if row is None:
                conn.execute(
                    "INSERT INTO job_metadata(key, value) VALUES (?, ?)",
                    ("schema_version", str(JOB_SCHEMA_VERSION)),
                )
                conn.execute(
                    "INSERT INTO job_metadata(key, value) VALUES (?, ?)",
                    ("initialized_at", format_timestamp(utc_now())),
                )
                version = JOB_SCHEMA_VERSION
            else:
                try:
                    version = int(str(row["value"]))
                except (TypeError, ValueError) as exc:
                    raise SchemaError(
                        "job schema version metadata is invalid"
                    ) from exc
                if version > JOB_SCHEMA_VERSION:
                    raise SchemaError(
                        f"job schema version {version} is newer than supported "
                        f"version {JOB_SCHEMA_VERSION}",
                        details={
                            "job_schema_version": version,
                            "supported": JOB_SCHEMA_VERSION,
                        },
                    )
                if version < JOB_SCHEMA_VERSION:
                    conn.execute(
                        "UPDATE job_metadata SET value = ? WHERE key = ?",
                        (str(JOB_SCHEMA_VERSION), "schema_version"),
                    )
                    version = JOB_SCHEMA_VERSION
        return version

    def read_schema_version(self, conn: sqlite3.Connection) -> int:
        row = conn.execute(
            "SELECT value FROM job_metadata WHERE key = ?",
            ("schema_version",),
        ).fetchone()
        if row is None:
            raise SchemaError("job schema metadata is missing")
        try:
            return int(str(row["value"]))
        except (TypeError, ValueError) as exc:
            raise SchemaError("job schema version metadata is invalid") from exc

    def insert_if_absent(self, conn: sqlite3.Connection, job: Job) -> bool:
        """Insert ``job`` unless its idempotency key already exists."""

        cursor = conn.execute(
            f"INSERT INTO jobs ({_JOB_COLUMNS}) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) "
            "ON CONFLICT(idempotency_key) DO NOTHING",
            _job_params(job),
        )
        return cursor.rowcount > 0

    def get(self, conn: sqlite3.Connection, job_id: str) -> Job | None:
        row = conn.execute(
            f"SELECT {_JOB_COLUMNS} FROM jobs WHERE id = ?",
            (job_id,),
        ).fetchone()
        return _row_to_job(row) if row is not None else None

    def find_by_key(
        self, conn: sqlite3.Connection, idempotency_key: str
    ) -> Job | None:
        row = conn.execute(
            f"SELECT {_JOB_COLUMNS} FROM jobs WHERE idempotency_key = ?",
            (idempotency_key,),
        ).fetchone()
        return _row_to_job(row) if row is not None else None

    def list_jobs(
        self,
        conn: sqlite3.Connection,
        *,
        limit: int,
        offset: int = 0,
        status: JobStatus | None = None,
        item_id: str | None = None,
        job_type: JobType | None = None,
    ) -> list[Job]:
        clauses: list[str] = []
        params: list[Any] = []
        if status is not None:
            clauses.append("status = ?")
            params.append(status.value)
        if item_id is not None:
            clauses.append("item_id = ?")
            params.append(item_id)
        if job_type is not None:
            clauses.append("type = ?")
            params.append(job_type.value)
        where = f" WHERE {' AND '.join(clauses)}" if clauses else ""
        params.extend((limit, offset))
        rows = conn.execute(
            f"SELECT {_JOB_COLUMNS} FROM jobs{where} "
            "ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
            params,
        ).fetchall()
        return [_row_to_job(row) for row in rows]

    def count(
        self,
        conn: sqlite3.Connection,
        *,
        status: JobStatus | None = None,
        item_id: str | None = None,
    ) -> int:
        clauses: list[str] = []
        params: list[Any] = []
        if status is not None:
            clauses.append("status = ?")
            params.append(status.value)
        if item_id is not None:
            clauses.append("item_id = ?")
            params.append(item_id)
        where = f" WHERE {' AND '.join(clauses)}" if clauses else ""
        row = conn.execute(
            f"SELECT COUNT(*) AS total FROM jobs{where}", params
        ).fetchone()
        return int(row["total"])

    def count_by_status(self, conn: sqlite3.Connection) -> dict[str, int]:
        """Return exact job counts per status with one aggregate query."""

        rows = conn.execute(
            "SELECT status, COUNT(*) AS total FROM jobs GROUP BY status"
        ).fetchall()
        return {str(row["status"]): int(row["total"]) for row in rows}

    def claim_next(
        self,
        conn: sqlite3.Connection,
        *,
        now: datetime,
        lease_expires_at: datetime,
        job_type: JobType | None = None,
    ) -> Job | None:
        """Atomically claim the highest-priority ready job."""

        clauses = [
            "status IN ('queued', 'retry_wait')",
            "(next_attempt_at IS NULL OR next_attempt_at <= ?)",
        ]
        params: list[Any] = [format_timestamp(now)]
        if job_type is not None:
            clauses.append("type = ?")
            params.append(job_type.value)
        row = conn.execute(
            f"SELECT {_JOB_COLUMNS} FROM jobs WHERE {' AND '.join(clauses)} "
            "ORDER BY priority DESC, created_at ASC, id ASC LIMIT 1",
            params,
        ).fetchone()
        if row is None:
            return None
        job_id = row["id"]
        updated = conn.execute(
            "UPDATE jobs SET status = 'running', attempts = attempts + 1, "
            "started_at = COALESCE(started_at, ?), lease_expires_at = ?, "
            "next_attempt_at = NULL, error_code = NULL, error_message = NULL, "
            "updated_at = ? "
            "WHERE id = ? AND status IN ('queued', 'retry_wait')",
            (
                format_timestamp(now),
                format_timestamp(lease_expires_at),
                format_timestamp(now),
                job_id,
            ),
        )
        if updated.rowcount == 0:
            return None
        return self.get(conn, job_id)

    def mark_succeeded(
        self,
        conn: sqlite3.Connection,
        job_id: str,
        *,
        now: datetime,
        progress: int,
    ) -> Job | None:
        cursor = conn.execute(
            "UPDATE jobs SET status = 'succeeded', progress = ?, "
            "lease_expires_at = NULL, next_attempt_at = NULL, "
            "error_code = NULL, error_message = NULL, updated_at = ?, "
            "finished_at = ? WHERE id = ? AND status = 'running'",
            (
                progress,
                format_timestamp(now),
                format_timestamp(now),
                job_id,
            ),
        )
        return self.get(conn, job_id) if cursor.rowcount == 1 else None

    def mark_failed(
        self,
        conn: sqlite3.Connection,
        job_id: str,
        *,
        now: datetime,
        error_code: str,
        error_message: str | None,
    ) -> Job | None:
        cursor = conn.execute(
            "UPDATE jobs SET status = 'failed', lease_expires_at = NULL, "
            "next_attempt_at = NULL, error_code = ?, error_message = ?, "
            "updated_at = ?, finished_at = ? "
            "WHERE id = ? AND status = 'running'",
            (
                error_code,
                error_message,
                format_timestamp(now),
                format_timestamp(now),
                job_id,
            ),
        )
        return self.get(conn, job_id) if cursor.rowcount == 1 else None

    def mark_retry_wait(
        self,
        conn: sqlite3.Connection,
        job_id: str,
        *,
        now: datetime,
        next_attempt_at: datetime,
        error_code: str,
        error_message: str | None,
    ) -> Job | None:
        cursor = conn.execute(
            "UPDATE jobs SET status = 'retry_wait', lease_expires_at = NULL, "
            "next_attempt_at = ?, error_code = ?, error_message = ?, "
            "updated_at = ? WHERE id = ? AND status = 'running'",
            (
                format_timestamp(next_attempt_at),
                error_code,
                error_message,
                format_timestamp(now),
                job_id,
            ),
        )
        return self.get(conn, job_id) if cursor.rowcount == 1 else None

    def mark_cancelled(
        self, conn: sqlite3.Connection, job_id: str, *, now: datetime
    ) -> Job | None:
        cursor = conn.execute(
            "UPDATE jobs SET status = 'cancelled', lease_expires_at = NULL, "
            "next_attempt_at = NULL, updated_at = ?, finished_at = ? "
            "WHERE id = ? AND status IN ('queued', 'retry_wait', 'running')",
            (format_timestamp(now), format_timestamp(now), job_id),
        )
        return self.get(conn, job_id) if cursor.rowcount == 1 else None

    def mark_queued(
        self,
        conn: sqlite3.Connection,
        job_id: str,
        *,
        now: datetime,
        reset_attempts: bool,
    ) -> Job | None:
        attempts_clause = "attempts = 0, " if reset_attempts else ""
        cursor = conn.execute(
            "UPDATE jobs SET status = 'queued', "
            f"{attempts_clause}"
            "lease_expires_at = NULL, next_attempt_at = NULL, "
            "error_code = NULL, error_message = NULL, progress = 0, "
            "finished_at = NULL, updated_at = ? "
            "WHERE id = ? AND status IN ('failed', 'cancelled', 'retry_wait')",
            (format_timestamp(now), job_id),
        )
        return self.get(conn, job_id) if cursor.rowcount == 1 else None

    def update_progress(
        self,
        conn: sqlite3.Connection,
        job_id: str,
        *,
        now: datetime,
        progress: int,
    ) -> Job | None:
        cursor = conn.execute(
            "UPDATE jobs SET progress = ?, updated_at = ? "
            "WHERE id = ? AND status = 'running'",
            (progress, format_timestamp(now), job_id),
        )
        return self.get(conn, job_id) if cursor.rowcount == 1 else None

    def renew_lease(
        self,
        conn: sqlite3.Connection,
        job_id: str,
        *,
        now: datetime,
        lease_expires_at: datetime,
    ) -> Job | None:
        cursor = conn.execute(
            "UPDATE jobs SET lease_expires_at = ?, updated_at = ? "
            "WHERE id = ? AND status = 'running'",
            (
                format_timestamp(lease_expires_at),
                format_timestamp(now),
                job_id,
            ),
        )
        return self.get(conn, job_id) if cursor.rowcount == 1 else None

    def reclaim_expired(
        self,
        conn: sqlite3.Connection,
        *,
        now: datetime,
        error_code: str,
        error_message: str | None,
    ) -> int:
        """Recover running jobs whose lease has expired.

        Expired jobs that still have attempts left return to ``retry_wait``
        immediately; those that exhausted ``max_attempts`` become ``failed``.
        """

        timestamp = format_timestamp(now)
        exhausted = conn.execute(
            "UPDATE jobs SET status = 'failed', lease_expires_at = NULL, "
            "next_attempt_at = NULL, error_code = ?, error_message = ?, "
            "updated_at = ?, finished_at = ? "
            "WHERE status = 'running' AND lease_expires_at IS NOT NULL "
            "AND lease_expires_at <= ? AND attempts >= max_attempts",
            (error_code, error_message, timestamp, timestamp, timestamp),
        ).rowcount
        recoverable = conn.execute(
            "UPDATE jobs SET status = 'retry_wait', lease_expires_at = NULL, "
            "next_attempt_at = ?, error_code = ?, error_message = ?, "
            "updated_at = ? "
            "WHERE status = 'running' AND lease_expires_at IS NOT NULL "
            "AND lease_expires_at <= ? AND attempts < max_attempts",
            (timestamp, error_code, error_message, timestamp, timestamp),
        ).rowcount
        return int(exhausted) + int(recoverable)


def _job_params(job: Job) -> tuple[Any, ...]:
    return (
        job.id,
        job.item_id,
        job.type.value,
        job.status.value,
        job.priority,
        job.idempotency_key,
        job.attempts,
        job.max_attempts,
        (
            format_timestamp(job.lease_expires_at)
            if job.lease_expires_at is not None
            else None
        ),
        (
            format_timestamp(job.next_attempt_at)
            if job.next_attempt_at is not None
            else None
        ),
        job.progress,
        job.error_code,
        job.error_message,
        format_timestamp(job.created_at),
        format_timestamp(job.updated_at),
        (
            format_timestamp(job.started_at)
            if job.started_at is not None
            else None
        ),
        (
            format_timestamp(job.finished_at)
            if job.finished_at is not None
            else None
        ),
    )
