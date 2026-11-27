"""Idempotent, lease-based background job queue.

Policy lives here: validation, transaction boundaries, state transitions, retry
scheduling, and lease recovery.  SQL lives in :class:`JobRepository`.  Workers
claim jobs with a lease, which makes a crashed process recoverable: once the
lease expires the job can be re-claimed safely because derived work is guarded
by idempotency keys and database uniqueness constraints.
"""

from __future__ import annotations

import re
from datetime import datetime, timedelta

from ..domain.errors import ItemNotFoundError, ValidationError
from ..domain.validation import coerce_uuid, ensure_utc, utc_now
from ..storage.database import Database
from ..storage.repositories import ItemRepository
from .errors import JobNotFoundError, JobStateError
from .models import (
    DEFAULT_MAX_ATTEMPTS,
    ITEM_JOB_TYPES,
    MAX_ATTEMPTS,
    MAX_ERROR_MESSAGE_LENGTH,
    MAX_PRIORITY,
    MAX_SUBJECT_ID_LENGTH,
    MEMORY_JOB_TYPES,
    MIN_PRIORITY,
    SUBJECT_ITEM,
    SUBJECT_MEMORY_GLOBAL,
    SUBJECT_TYPES,
    EnqueueResult,
    Job,
    JobStatus,
    JobType,
)
from .repository import JobRepository

DEFAULT_LEASE_SECONDS = 300
DEFAULT_RETRY_BASE_SECONDS = 30
DEFAULT_MAX_RETRY_SECONDS = 3600
DEFAULT_LEASE_EXPIRED_CODE = "lease_expired"
#: Fixed subject id for whole-vault memory maintenance jobs.
DEFAULT_MEMORY_SUBJECT_ID = "global"
#: Default algorithm version embedded in the memory job idempotency key.
DEFAULT_MEMORY_ALGORITHM_VERSION = "memory-v1"

_ALGORITHM_VERSION_RE = re.compile(r"^[a-z0-9][a-z0-9_.:-]{0,99}$")
_ERROR_CODE_RE = re.compile(r"^[a-z0-9][a-z0-9_.:-]{0,99}$")
_MAX_JOB_LIST_LIMIT = 500


class JobQueue:
    """Durable queue backed by the shared ``infoworld.db`` connection."""

    def __init__(
        self,
        database: Database,
        *,
        retry_base_seconds: int = DEFAULT_RETRY_BASE_SECONDS,
        max_retry_seconds: int = DEFAULT_MAX_RETRY_SECONDS,
        repository: JobRepository | None = None,
    ) -> None:
        if not isinstance(database, Database):
            raise ValidationError(
                "database must be a Database", field="database"
            )
        self._db = database
        self._repository = repository or JobRepository()
        self._items = ItemRepository()
        self._retry_base_seconds = _non_negative_int(
            retry_base_seconds, field="retry_base_seconds"
        )
        self._max_retry_seconds = _non_negative_int(
            max_retry_seconds, field="max_retry_seconds"
        )
        if self._max_retry_seconds < self._retry_base_seconds:
            raise ValidationError(
                "max_retry_seconds must be at least retry_base_seconds",
                field="max_retry_seconds",
            )
        self._schema_version = self._repository.ensure_schema(database)

    @property
    def database(self) -> Database:
        return self._db

    @property
    def job_schema_version(self) -> int:
        return self._schema_version

    # ------------------------------------------------------------------
    # Enqueue and inspection
    # ------------------------------------------------------------------
    def enqueue(
        self,
        item_id: str,
        *,
        job_type: JobType | str = JobType.PARSE_DOCUMENT,
        priority: int = 0,
        max_attempts: int = DEFAULT_MAX_ATTEMPTS,
        idempotency_key: str | None = None,
        now: datetime | None = None,
    ) -> EnqueueResult:
        """Insert a job once per idempotency key.

        The default key is ``<type>:<item_id>:r<current_revision>``, so
        re-capturing the same item revision never duplicates derived work.
        Returns the existing job unchanged when the key is already present.
        """

        canonical_item_id = coerce_uuid(item_id, field="item_id")
        resolved_type = JobType.parse(job_type, field="job_type")
        if resolved_type not in ITEM_JOB_TYPES:
            raise ValidationError(
                "enqueue() only accepts item job types; "
                "use enqueue_memory() for memory jobs",
                field="job_type",
                details={"allowed": sorted(t.value for t in ITEM_JOB_TYPES)},
            )
        checked_priority = _priority(priority)
        checked_max_attempts = _max_attempts(max_attempts)
        timestamp = _timestamp(now)
        with self._db.transaction() as conn:
            item = self._items.get(conn, canonical_item_id)
            if item is None:
                raise ItemNotFoundError(canonical_item_id)
            key = (
                _clean_key(idempotency_key)
                if idempotency_key is not None
                else _default_idempotency_key(
                    resolved_type, canonical_item_id, item.current_revision
                )
            )
            existing = self._repository.find_by_key(conn, key)
            if existing is not None:
                if (
                    existing.item_id != canonical_item_id
                    or existing.type is not resolved_type
                ):
                    raise JobStateError(
                        "idempotency key is already used by another job",
                        job_id=existing.id,
                        details={
                            "idempotency_key": key,
                            "existing_item_id": existing.item_id,
                            "requested_item_id": canonical_item_id,
                            "existing_type": existing.type.value,
                            "requested_type": resolved_type.value,
                        },
                    )
                return EnqueueResult(job=existing, created=False)

            job = Job(
                id=_new_job_id(),
                item_id=canonical_item_id,
                type=resolved_type,
                status=JobStatus.QUEUED,
                idempotency_key=key,
                subject_type=SUBJECT_ITEM,
                subject_id=canonical_item_id,
                priority=checked_priority,
                attempts=0,
                max_attempts=checked_max_attempts,
                progress=0,
                item_revision=item.current_revision,
                created_at=timestamp,
                updated_at=timestamp,
            )
            created = self._repository.insert_if_absent(conn, job)
            stored = self._repository.find_by_key(conn, key)
            if stored is None:  # pragma: no cover - defensive
                raise JobStateError("failed to persist job")
            return EnqueueResult(job=stored, created=created)

    def enqueue_item(
        self,
        item_id: str,
        *,
        priority: int = 0,
        now: datetime | None = None,
    ) -> Job:
        """Idempotently enqueue document parsing for one registered item.

        This is the explicit integration point for capture transactions and the
        CLI: pass the item id only.  No caller-supplied filesystem path is ever
        accepted or persisted.
        """

        return self.enqueue(
            item_id,
            job_type=JobType.PARSE_DOCUMENT,
            priority=priority,
            now=now,
        ).job

    def enqueue_memory(
        self,
        job_type: JobType | str,
        *,
        subject_id: str = DEFAULT_MEMORY_SUBJECT_ID,
        algorithm_version: str = DEFAULT_MEMORY_ALGORITHM_VERSION,
        priority: int = 0,
        max_attempts: int = DEFAULT_MAX_ATTEMPTS,
        idempotency_key: str | None = None,
        now: datetime | None = None,
    ) -> EnqueueResult:
        """Insert one global memory job once per idempotency key.

        Memory maintenance is not item work, so no item is looked up and no item
        UUID is fabricated.  The default key is
        ``<type>:memory_global:<subject_id>:<algorithm_version>``; a new
        algorithm version therefore queues a new pass while retries of the same
        pass collapse onto the existing job.
        """

        resolved_type = JobType.parse(job_type, field="job_type")
        if resolved_type not in MEMORY_JOB_TYPES:
            raise ValidationError(
                "enqueue_memory() only accepts memory job types",
                field="job_type",
                details={"allowed": sorted(t.value for t in MEMORY_JOB_TYPES)},
            )
        checked_subject_id = _memory_subject_id(subject_id)
        checked_algorithm = _algorithm_version(algorithm_version)
        checked_priority = _priority(priority)
        checked_max_attempts = _max_attempts(max_attempts)
        timestamp = _timestamp(now)
        key = (
            _clean_key(idempotency_key)
            if idempotency_key is not None
            else _memory_idempotency_key(
                resolved_type, checked_subject_id, checked_algorithm
            )
        )
        with self._db.transaction() as conn:
            existing = self._repository.find_by_key(conn, key)
            if existing is not None:
                if (
                    existing.type is not resolved_type
                    or existing.subject_type != SUBJECT_MEMORY_GLOBAL
                    or existing.subject_id != checked_subject_id
                ):
                    raise JobStateError(
                        "idempotency key is already used by another job",
                        job_id=existing.id,
                        details={
                            "idempotency_key": key,
                            "existing_type": existing.type.value,
                            "existing_subject_id": existing.subject_id,
                            "requested_type": resolved_type.value,
                            "requested_subject_id": checked_subject_id,
                        },
                    )
                return EnqueueResult(job=existing, created=False)
            job = Job(
                id=_new_job_id(),
                item_id=None,
                type=resolved_type,
                status=JobStatus.QUEUED,
                idempotency_key=key,
                subject_type=SUBJECT_MEMORY_GLOBAL,
                subject_id=checked_subject_id,
                priority=checked_priority,
                attempts=0,
                max_attempts=checked_max_attempts,
                progress=0,
                created_at=timestamp,
                updated_at=timestamp,
            )
            created = self._repository.insert_if_absent(conn, job)
            stored = self._repository.find_by_key(conn, key)
            if stored is None:  # pragma: no cover - defensive
                raise JobStateError("failed to persist job")
            return EnqueueResult(job=stored, created=created)

    def get(self, job_id: str) -> Job:
        canonical_id = coerce_uuid(job_id, field="job_id")
        with self._db.read() as conn:
            job = self._repository.get(conn, canonical_id)
        if job is None:
            raise JobNotFoundError(canonical_id)
        return job

    def find(self, job_id: str) -> Job | None:
        canonical_id = coerce_uuid(job_id, field="job_id")
        with self._db.read() as conn:
            return self._repository.get(conn, canonical_id)

    def list_jobs(
        self,
        *,
        status: JobStatus | str | None = None,
        item_id: str | None = None,
        job_type: JobType | str | None = None,
        subject_type: str | None = None,
        limit: int = 100,
        offset: int = 0,
    ) -> list[Job]:
        checked_limit = _bounded_int(
            limit, field="limit", minimum=1, maximum=_MAX_JOB_LIST_LIMIT
        )
        checked_offset = _bounded_int(offset, field="offset", minimum=0)
        resolved_status = (
            JobStatus.parse(status, field="status") if status is not None else None
        )
        canonical_item_id = (
            coerce_uuid(item_id, field="item_id") if item_id is not None else None
        )
        resolved_type = (
            JobType.parse(job_type, field="job_type")
            if job_type is not None
            else None
        )
        resolved_subject = (
            _subject_type(subject_type) if subject_type is not None else None
        )
        with self._db.read() as conn:
            return self._repository.list_jobs(
                conn,
                limit=checked_limit,
                offset=checked_offset,
                status=resolved_status,
                item_id=canonical_item_id,
                job_type=resolved_type,
                subject_type=resolved_subject,
            )

    def count(
        self,
        *,
        status: JobStatus | str | None = None,
        item_id: str | None = None,
        subject_type: str | None = None,
    ) -> int:
        resolved_status = (
            JobStatus.parse(status, field="status") if status is not None else None
        )
        canonical_item_id = (
            coerce_uuid(item_id, field="item_id") if item_id is not None else None
        )
        resolved_subject = (
            _subject_type(subject_type) if subject_type is not None else None
        )
        with self._db.read() as conn:
            return self._repository.count(
                conn,
                status=resolved_status,
                item_id=canonical_item_id,
                subject_type=resolved_subject,
            )

    def count_by_status(self) -> dict[str, int]:
        """Return exact counts for every job status currently in the queue."""

        with self._db.read() as conn:
            return self._repository.count_by_status(conn)

    # ------------------------------------------------------------------
    # Worker lifecycle
    # ------------------------------------------------------------------
    def claim_next(
        self,
        *,
        now: datetime | None = None,
        lease_seconds: int = DEFAULT_LEASE_SECONDS,
        job_type: JobType | str | None = None,
    ) -> Job | None:
        """Claim one ready job, increasing its attempt counter."""

        timestamp = _timestamp(now)
        lease = _lease_seconds(lease_seconds)
        resolved_type = (
            JobType.parse(job_type, field="job_type")
            if job_type is not None
            else None
        )
        with self._db.transaction() as conn:
            return self._repository.claim_next(
                conn,
                now=timestamp,
                lease_expires_at=timestamp + timedelta(seconds=lease),
                job_type=resolved_type,
            )

    def renew_lease(
        self,
        job_id: str,
        *,
        lease_seconds: int = DEFAULT_LEASE_SECONDS,
        now: datetime | None = None,
    ) -> Job:
        canonical_id = coerce_uuid(job_id, field="job_id")
        timestamp = _timestamp(now)
        lease = _lease_seconds(lease_seconds)
        with self._db.transaction() as conn:
            job = self._repository.get(conn, canonical_id)
            if job is None:
                raise JobNotFoundError(canonical_id)
            if job.status is not JobStatus.RUNNING:
                raise JobStateError(
                    "only a running job can renew its lease",
                    job_id=canonical_id,
                    current_status=job.status.value,
                    target_status=JobStatus.RUNNING.value,
                )
            updated = self._repository.renew_lease(
                conn,
                canonical_id,
                now=timestamp,
                lease_expires_at=timestamp + timedelta(seconds=lease),
            )
            if updated is None:  # pragma: no cover - guarded above
                raise JobStateError(
                    "job is no longer running",
                    job_id=canonical_id,
                    current_status=job.status.value,
                )
            return updated

    def update_progress(
        self, job_id: str, progress: int, *, now: datetime | None = None
    ) -> Job:
        canonical_id = coerce_uuid(job_id, field="job_id")
        checked_progress = _bounded_int(
            progress, field="progress", minimum=0, maximum=100
        )
        timestamp = _timestamp(now)
        with self._db.transaction() as conn:
            job = self._repository.get(conn, canonical_id)
            if job is None:
                raise JobNotFoundError(canonical_id)
            if job.status is not JobStatus.RUNNING:
                raise JobStateError(
                    "only a running job can report progress",
                    job_id=canonical_id,
                    current_status=job.status.value,
                    target_status=JobStatus.RUNNING.value,
                )
            updated = self._repository.update_progress(
                conn, canonical_id, now=timestamp, progress=checked_progress
            )
            if updated is None:  # pragma: no cover - guarded above
                raise JobStateError(
                    "job is no longer running", job_id=canonical_id
                )
            return updated

    def succeed(
        self,
        job_id: str,
        *,
        progress: int = 100,
        now: datetime | None = None,
    ) -> Job:
        """Mark a running job as succeeded.  Succeeded jobs are idempotent."""

        canonical_id = coerce_uuid(job_id, field="job_id")
        checked_progress = _bounded_int(
            progress, field="progress", minimum=0, maximum=100
        )
        timestamp = _timestamp(now)
        with self._db.transaction() as conn:
            job = self._repository.get(conn, canonical_id)
            if job is None:
                raise JobNotFoundError(canonical_id)
            if job.status is JobStatus.SUCCEEDED:
                return job
            if job.status is not JobStatus.RUNNING:
                raise JobStateError(
                    "only a running job can succeed",
                    job_id=canonical_id,
                    current_status=job.status.value,
                    target_status=JobStatus.SUCCEEDED.value,
                )
            updated = self._repository.mark_succeeded(
                conn, canonical_id, now=timestamp, progress=checked_progress
            )
            if updated is None:  # pragma: no cover - guarded above
                raise JobStateError(
                    "job is no longer running", job_id=canonical_id
                )
            return updated

    def fail(
        self,
        job_id: str,
        *,
        error_code: str,
        message: str | None = None,
        retryable: bool = False,
        now: datetime | None = None,
        retry_delay_seconds: int | None = None,
    ) -> Job:
        """Record a running job's failure, scheduling a retry when allowed."""

        canonical_id = coerce_uuid(job_id, field="job_id")
        checked_code = _error_code(error_code)
        checked_message = _error_message(message)
        if not isinstance(retryable, bool):
            raise ValidationError("retryable must be a boolean", field="retryable")
        timestamp = _timestamp(now)
        if retry_delay_seconds is not None:
            delay = _non_negative_int(
                retry_delay_seconds, field="retry_delay_seconds"
            )
        with self._db.transaction() as conn:
            job = self._repository.get(conn, canonical_id)
            if job is None:
                raise JobNotFoundError(canonical_id)
            if job.status is not JobStatus.RUNNING:
                raise JobStateError(
                    "only a running job can fail",
                    job_id=canonical_id,
                    current_status=job.status.value,
                    target_status=(
                        JobStatus.RETRY_WAIT.value
                        if retryable
                        else JobStatus.FAILED.value
                    ),
                )
            if retry_delay_seconds is None:
                delay = self._retry_delay(job.attempts)
            if retryable and job.attempts < job.max_attempts:
                updated = self._repository.mark_retry_wait(
                    conn,
                    canonical_id,
                    now=timestamp,
                    next_attempt_at=timestamp + timedelta(seconds=delay),
                    error_code=checked_code,
                    error_message=checked_message,
                )
                if updated is None:  # pragma: no cover - guarded above
                    raise JobStateError("job is no longer running", job_id=canonical_id)
                return updated
            updated = self._repository.mark_failed(
                conn,
                canonical_id,
                now=timestamp,
                error_code=checked_code,
                error_message=checked_message,
            )
            if updated is None:  # pragma: no cover - guarded above
                raise JobStateError("job is no longer running", job_id=canonical_id)
            return updated

    def cancel(self, job_id: str, *, now: datetime | None = None) -> Job:
        """Cancel a queued, waiting, or running job.

        A running job stops at its next stage boundary; already committed
        stages remain committed.  Cancelling a cancelled job is idempotent.
        """

        canonical_id = coerce_uuid(job_id, field="job_id")
        timestamp = _timestamp(now)
        with self._db.transaction() as conn:
            job = self._repository.get(conn, canonical_id)
            if job is None:
                raise JobNotFoundError(canonical_id)
            if job.status is JobStatus.CANCELLED:
                return job
            if job.status not in {
                JobStatus.QUEUED,
                JobStatus.RETRY_WAIT,
                JobStatus.RUNNING,
            }:
                raise JobStateError(
                    "job cannot be cancelled from its current state",
                    job_id=canonical_id,
                    current_status=job.status.value,
                    target_status=JobStatus.CANCELLED.value,
                )
            updated = self._repository.mark_cancelled(
                conn, canonical_id, now=timestamp
            )
            if updated is None:  # pragma: no cover - guarded above
                raise JobStateError(
                    "job is no longer cancellable", job_id=canonical_id
                )
            return updated

    def retry(
        self,
        job_id: str,
        *,
        reset_attempts: bool = True,
        now: datetime | None = None,
    ) -> Job:
        """Move a failed/cancelled/retry-wait job back to the queue."""

        canonical_id = coerce_uuid(job_id, field="job_id")
        if not isinstance(reset_attempts, bool):
            raise ValidationError(
                "reset_attempts must be a boolean", field="reset_attempts"
            )
        timestamp = _timestamp(now)
        with self._db.transaction() as conn:
            job = self._repository.get(conn, canonical_id)
            if job is None:
                raise JobNotFoundError(canonical_id)
            if job.status is JobStatus.QUEUED:
                return job
            if job.status not in {
                JobStatus.FAILED,
                JobStatus.CANCELLED,
                JobStatus.RETRY_WAIT,
            }:
                raise JobStateError(
                    "job cannot be retried from its current state",
                    job_id=canonical_id,
                    current_status=job.status.value,
                    target_status=JobStatus.QUEUED.value,
                )
            updated = self._repository.mark_queued(
                conn,
                canonical_id,
                now=timestamp,
                reset_attempts=reset_attempts,
            )
            if updated is None:  # pragma: no cover - guarded above
                raise JobStateError("job is no longer retryable", job_id=canonical_id)
            return updated

    def reclaim_expired_leases(
        self, *, now: datetime | None = None
    ) -> int:
        """Recover jobs whose worker lease expired (for example after a crash)."""

        timestamp = _timestamp(now)
        with self._db.transaction() as conn:
            return self._repository.reclaim_expired(
                conn,
                now=timestamp,
                error_code=DEFAULT_LEASE_EXPIRED_CODE,
                error_message="worker lease expired before the job completed",
            )

    # ------------------------------------------------------------------
    # Internal helpers
    # ------------------------------------------------------------------
    def _retry_delay(self, attempts: int) -> int:
        exponent = max(0, attempts - 1)
        delay = self._retry_base_seconds * (2**min(exponent, 16))
        return min(delay, self._max_retry_seconds)


def _new_job_id() -> str:
    import uuid

    return str(uuid.uuid4())


def _timestamp(now: datetime | None) -> datetime:
    return ensure_utc(now, field="now") if now is not None else utc_now()


def _default_idempotency_key(
    job_type: JobType, item_id: str, revision: int
) -> str:
    return f"{job_type.value}:{item_id}:r{revision}"


def _memory_idempotency_key(
    job_type: JobType, subject_id: str, algorithm_version: str
) -> str:
    subject = f"{SUBJECT_MEMORY_GLOBAL}:{subject_id}"
    return f"{job_type.value}:{subject}:{algorithm_version}"


def _memory_subject_id(value: str) -> str:
    if not isinstance(value, str):
        raise ValidationError("subject_id must be text", field="subject_id")
    cleaned = value.strip()
    if not cleaned:
        raise ValidationError(
            "subject_id must be non-empty text", field="subject_id"
        )
    if len(cleaned) > MAX_SUBJECT_ID_LENGTH:
        raise ValidationError(
            f"subject_id must be at most {MAX_SUBJECT_ID_LENGTH} characters",
            field="subject_id",
        )
    return cleaned


def _algorithm_version(value: str) -> str:
    if not isinstance(value, str) or not _ALGORITHM_VERSION_RE.match(
        value.strip()
    ):
        raise ValidationError(
            "algorithm_version must be a short lower-case identifier",
            field="algorithm_version",
        )
    return value.strip()


def _subject_type(value: str) -> str:
    if not isinstance(value, str):
        raise ValidationError("subject_type must be text", field="subject_type")
    cleaned = value.strip().lower()
    if cleaned not in SUBJECT_TYPES:
        raise ValidationError(
            "subject_type must be one of: item, memory_global",
            field="subject_type",
            details={"allowed": sorted(SUBJECT_TYPES)},
        )
    return cleaned


def _clean_key(value: str) -> str:
    if not isinstance(value, str) or not value.strip():
        raise ValidationError(
            "idempotency_key must be non-empty text", field="idempotency_key"
        )
    return value.strip()


def _priority(value: int) -> int:
    return _bounded_int(
        value, field="priority", minimum=MIN_PRIORITY, maximum=MAX_PRIORITY
    )


def _max_attempts(value: int) -> int:
    return _bounded_int(
        value, field="max_attempts", minimum=1, maximum=MAX_ATTEMPTS
    )


def _lease_seconds(value: int) -> int:
    return _bounded_int(
        value, field="lease_seconds", minimum=1, maximum=86_400
    )


def _error_code(value: str) -> str:
    if not isinstance(value, str) or not _ERROR_CODE_RE.match(value.strip()):
        raise ValidationError(
            "error_code must be a short lower-case identifier",
            field="error_code",
        )
    return value.strip()


def _error_message(value: str | None) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError("message must be text", field="message")
    cleaned = value.replace("\x00", " ").strip()
    if not cleaned:
        return None
    if len(cleaned) > MAX_ERROR_MESSAGE_LENGTH:
        cleaned = cleaned[: MAX_ERROR_MESSAGE_LENGTH - 1].rstrip() + "…"
    return cleaned


def _bounded_int(
    value: int,
    *,
    field: str,
    minimum: int,
    maximum: int | None = None,
) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{field} must be an integer", field=field)
    if value < minimum or (maximum is not None and value > maximum):
        if maximum is None:
            raise ValidationError(
                f"{field} must be at least {minimum}", field=field
            )
        raise ValidationError(
            f"{field} must be between {minimum} and {maximum}", field=field
        )
    return value


def _non_negative_int(value: int, *, field: str) -> int:
    return _bounded_int(value, field=field, minimum=0)


__all__ = [
    "DEFAULT_LEASE_EXPIRED_CODE",
    "DEFAULT_LEASE_SECONDS",
    "DEFAULT_MEMORY_ALGORITHM_VERSION",
    "DEFAULT_MEMORY_SUBJECT_ID",
    "DEFAULT_RETRY_BASE_SECONDS",
    "JobQueue",
]
