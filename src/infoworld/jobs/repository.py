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
from .models import MAX_SUBJECT_ID_LENGTH, Job, JobStatus, JobType

JOB_SCHEMA_VERSION = 2

#: v1 column order, kept so the table rebuild can copy every legacy row verbatim.
_V1_COLUMN_NAMES: tuple[str, ...] = (
    "id",
    "item_id",
    "type",
    "status",
    "priority",
    "idempotency_key",
    "attempts",
    "max_attempts",
    "lease_expires_at",
    "next_attempt_at",
    "progress",
    "error_code",
    "error_message",
    "created_at",
    "updated_at",
    "started_at",
    "finished_at",
)
_V1_COLUMNS = ", ".join(_V1_COLUMN_NAMES)

#: v2 column order; also the copy order used by the v1→v2 table rebuild.
_JOB_COLUMN_NAMES: tuple[str, ...] = (
    "id",
    "item_id",
    "type",
    "status",
    "priority",
    "idempotency_key",
    "attempts",
    "max_attempts",
    "subject_type",
    "subject_id",
    "item_revision",
    "index_generation",
    "embedding_generation",
    "lease_expires_at",
    "next_attempt_at",
    "progress",
    "error_code",
    "error_message",
    "created_at",
    "updated_at",
    "started_at",
    "finished_at",
)
_JOB_COLUMNS = ", ".join(_JOB_COLUMN_NAMES)
_JOB_PLACEHOLDERS = ", ".join("?" for _ in _JOB_COLUMN_NAMES)

_METADATA_TABLE_STATEMENT = """
    CREATE TABLE IF NOT EXISTS job_metadata (
        key TEXT PRIMARY KEY NOT NULL,
        value TEXT NOT NULL
    )
    """

_JOBS_INDEX_STATEMENTS: tuple[str, ...] = (
    "CREATE INDEX IF NOT EXISTS idx_jobs_claim "
    "ON jobs(status, priority DESC, created_at ASC)",
    "CREATE INDEX IF NOT EXISTS idx_jobs_item "
    "ON jobs(item_id, type, created_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_jobs_status "
    "ON jobs(status, updated_at DESC)",
    "CREATE INDEX IF NOT EXISTS idx_jobs_subject "
    "ON jobs(subject_type, subject_id, created_at DESC)",
)


def _jobs_table_ddl(table: str) -> str:
    """Return the jobs v2 ``CREATE TABLE`` statement for ``table``."""

    return f"""
    CREATE TABLE IF NOT EXISTS {table} (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT REFERENCES items(id) ON DELETE CASCADE,
        type TEXT NOT NULL,
        status TEXT NOT NULL,
        priority INTEGER NOT NULL DEFAULT 0,
        idempotency_key TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        max_attempts INTEGER NOT NULL DEFAULT 3,
        subject_type TEXT NOT NULL,
        subject_id TEXT NOT NULL,
        item_revision INTEGER,
        index_generation INTEGER,
        embedding_generation INTEGER,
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
        CHECK (item_id IS NULL OR length(item_id) = 36),
        CHECK (subject_type IN ('item', 'memory_global')),
        CHECK (length(subject_id) BETWEEN 1 AND {MAX_SUBJECT_ID_LENGTH}),
        CHECK (item_revision IS NULL OR item_revision > 0),
        CHECK (index_generation IS NULL OR index_generation > 0),
        CHECK (embedding_generation IS NULL OR embedding_generation > 0),
        -- parse/embed jobs name an item subject and its item foreign key
        CHECK (
            type NOT IN ('parse_document', 'embed_document')
            OR (
                subject_type = 'item'
                AND item_id IS NOT NULL
                AND subject_id = item_id
            )
        ),
        -- memory_* jobs are global: no item foreign key, no item versions
        CHECK (
            type NOT IN (
                'memory_bootstrap', 'memory_rebuild',
                'memory_verify', 'memory_cleanup'
            )
            OR (
                subject_type = 'memory_global'
                AND item_id IS NULL
                AND item_revision IS NULL
                AND index_generation IS NULL
                AND embedding_generation IS NULL
            )
        ),
        -- a row can never claim a global subject and an item foreign key
        CHECK (NOT (subject_type = 'memory_global' AND item_id IS NOT NULL)),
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
    """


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
        subject_type=row["subject_type"],
        subject_id=row["subject_id"],
        item_revision=row["item_revision"],
        index_generation=row["index_generation"],
        embedding_generation=row["embedding_generation"],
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


def _table_exists(conn: sqlite3.Connection, name: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
        (name,),
    ).fetchone()
    return row is not None


def _read_metadata(conn: sqlite3.Connection, key: str) -> str | None:
    row = conn.execute(
        "SELECT value FROM job_metadata WHERE key = ?", (key,)
    ).fetchone()
    return None if row is None else str(row["value"])


def _write_metadata(conn: sqlite3.Connection, key: str, value: str) -> None:
    conn.execute(
        "INSERT INTO job_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (key, value),
    )


def _read_metadata_version(conn: sqlite3.Connection) -> int | None:
    raw = _read_metadata(conn, "schema_version")
    if raw is None:
        return None
    try:
        return int(raw)
    except (TypeError, ValueError) as exc:
        raise SchemaError("job schema version metadata is invalid") from exc


def _is_v2_table(conn: sqlite3.Connection) -> bool:
    columns = {
        str(row["name"]) for row in conn.execute("PRAGMA table_info(jobs)")
    }
    return {"subject_type", "subject_id"} <= columns


def _provable_item_revision(
    job_type: str, item_id: str, idempotency_key: str
) -> int | None:
    """Return the item revision encoded in a legacy default idempotency key.

    Only the documented ``<type>:<item_id>:r<revision>`` form proves a version;
    anything else stays ``NULL`` and is later reported as ``unknown`` instead of
    being guessed.
    """

    prefix = f"{job_type}:{item_id}:r"
    if not idempotency_key.startswith(prefix):
        return None
    suffix = idempotency_key[len(prefix) :]
    if not (suffix.isascii() and suffix.isdigit()):
        return None
    revision = int(suffix)
    return revision if revision > 0 else None


def _migrated_params(row: sqlite3.Row) -> tuple[Any, ...]:
    """Map one v1 row onto the v2 column order (``_JOB_COLUMNS``)."""

    item_id = str(row["item_id"])
    job_type = str(row["type"])
    item_revision = _provable_item_revision(
        job_type, item_id, str(row["idempotency_key"])
    )
    return (
        row["id"],
        item_id,
        job_type,
        row["status"],
        row["priority"],
        row["idempotency_key"],
        row["attempts"],
        row["max_attempts"],
        "item",
        item_id,
        item_revision,
        None,
        None,
        row["lease_expires_at"],
        row["next_attempt_at"],
        row["progress"],
        row["error_code"],
        row["error_message"],
        row["created_at"],
        row["updated_at"],
        row["started_at"],
        row["finished_at"],
    )


class JobRepository:
    """Low-level SQL operations for jobs (no domain policy decisions)."""

    def ensure_schema(self, database: Database) -> int:
        """Create or upgrade the jobs schema and return its version.

        The persisted table shape, not only ``job_metadata``, is authoritative:
        a table without the v2 subject columns is rebuilt as ``jobs_v2`` so the
        old rows are copied (never dropped and re-created empty) inside one
        immediate transaction.  A failure while copying rolls the whole rebuild
        back and leaves the v1 table untouched.
        """

        with database.transaction() as conn:
            conn.execute(_METADATA_TABLE_STATEMENT)
            version = _read_metadata_version(conn)
            if version is not None and version > JOB_SCHEMA_VERSION:
                raise SchemaError(
                    f"job schema version {version} is newer than supported "
                    f"version {JOB_SCHEMA_VERSION}",
                    details={
                        "job_schema_version": version,
                        "supported": JOB_SCHEMA_VERSION,
                    },
                )
            if not _table_exists(conn, "jobs"):
                self._create_v2(conn)
                _write_metadata(conn, "schema_version", str(JOB_SCHEMA_VERSION))
                if _read_metadata(conn, "initialized_at") is None:
                    _write_metadata(
                        conn, "initialized_at", format_timestamp(utc_now())
                    )
                return JOB_SCHEMA_VERSION
            if _is_v2_table(conn):
                for statement in _JOBS_INDEX_STATEMENTS:
                    conn.execute(statement)
                if version is None:
                    _write_metadata(
                        conn, "schema_version", str(JOB_SCHEMA_VERSION)
                    )
                    if _read_metadata(conn, "initialized_at") is None:
                        _write_metadata(
                            conn, "initialized_at", format_timestamp(utc_now())
                        )
                elif version < JOB_SCHEMA_VERSION:
                    # The table already has the v2 shape; only metadata lagged.
                    _write_metadata(
                        conn, "schema_version", str(JOB_SCHEMA_VERSION)
                    )
                    _write_metadata(
                        conn, "migrated_at", format_timestamp(utc_now())
                    )
                return JOB_SCHEMA_VERSION
            self._migrate_v1_to_v2(
                conn, source_version=version if version is not None else 1
            )
            return JOB_SCHEMA_VERSION

    def _create_v2(self, conn: sqlite3.Connection) -> None:
        conn.execute(_jobs_table_ddl("jobs"))
        for statement in _JOBS_INDEX_STATEMENTS:
            conn.execute(statement)

    def _migrate_v1_to_v2(
        self, conn: sqlite3.Connection, *, source_version: int
    ) -> None:
        """Rebuild ``jobs`` as v2 in the current transaction, keeping every row.

        Steps: count and read the old rows, create ``jobs_v2``, copy them with
        ``subject_type='item'``/``subject_id=item_id`` and any version that the
        legacy idempotency key proves, verify the row count, drop the old table,
        rename, and recreate the indexes.  Anything else (a duplicate key, an
        out-of-range legacy value) raises before the drop and rolls back.
        """

        rows = conn.execute(f"SELECT {_V1_COLUMNS} FROM jobs").fetchall()
        expected = len(rows)
        conn.execute("DROP TABLE IF EXISTS jobs_v2")
        conn.execute(_jobs_table_ddl("jobs_v2"))
        if rows:
            conn.executemany(
                f"INSERT INTO jobs_v2 ({_JOB_COLUMNS}) "
                f"VALUES ({_JOB_PLACEHOLDERS})",
                [_migrated_params(row) for row in rows],
            )
        copied_row = conn.execute(
            "SELECT COUNT(*) AS total FROM jobs_v2"
        ).fetchone()
        copied = int(copied_row["total"]) if copied_row is not None else -1
        if copied != expected:
            raise SchemaError(
                "jobs v1→v2 migration copied a different number of rows",
                details={
                    "source_rows": expected,
                    "copied_rows": copied,
                    "job_schema_version": JOB_SCHEMA_VERSION,
                },
            )
        conn.execute("DROP TABLE jobs")
        conn.execute("ALTER TABLE jobs_v2 RENAME TO jobs")
        for statement in _JOBS_INDEX_STATEMENTS:
            conn.execute(statement)
        now = format_timestamp(utc_now())
        _write_metadata(conn, "schema_version", str(JOB_SCHEMA_VERSION))
        _write_metadata(conn, "migrated_at", now)
        _write_metadata(conn, "migrated_from", str(source_version))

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
            f"VALUES ({_JOB_PLACEHOLDERS}) "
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
        subject_type: str | None = None,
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
        if subject_type is not None:
            clauses.append("subject_type = ?")
            params.append(subject_type)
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
        subject_type: str | None = None,
    ) -> int:
        clauses: list[str] = []
        params: list[Any] = []
        if status is not None:
            clauses.append("status = ?")
            params.append(status.value)
        if item_id is not None:
            clauses.append("item_id = ?")
            params.append(item_id)
        if subject_type is not None:
            clauses.append("subject_type = ?")
            params.append(subject_type)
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
        job.subject_type,
        job.subject_id,
        job.item_revision,
        job.index_generation,
        job.embedding_generation,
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
