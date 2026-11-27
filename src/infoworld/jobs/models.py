"""Job domain model and state machine values.

Jobs are persisted in their own ``jobs`` table inside the same
``infoworld.db`` as the core metadata.  The core ``SCHEMA_VERSION`` is not
touched; the queue owns an independent ``job_metadata`` schema version.

Statuses::

    queued -> running -> succeeded
       |          |-> retry_wait -> queued
       |          |-> failed
       |          |-> cancelled
       |-> cancelled
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime
from typing import Any

from ..domain.enums import InfoEnum
from ..domain.errors import ValidationError
from ..domain.validation import (
    coerce_uuid,
    ensure_utc,
    format_timestamp,
    utc_now,
)

DEFAULT_MAX_ATTEMPTS = 3
MAX_ATTEMPTS = 100
MIN_PRIORITY = -1000
MAX_PRIORITY = 1000
MAX_IDEMPOTENCY_KEY_LENGTH = 300
MAX_ERROR_MESSAGE_LENGTH = 1000
MAX_ERROR_CODE_LENGTH = 100

#: Subject kinds a job can be bound to.  Item work (``parse_document``,
#: ``embed_document``) names an item foreign key; memory maintenance work is
#: global and must never fabricate an item UUID.
SUBJECT_ITEM = "item"
SUBJECT_MEMORY_GLOBAL = "memory_global"
SUBJECT_TYPES = frozenset({SUBJECT_ITEM, SUBJECT_MEMORY_GLOBAL})
MAX_SUBJECT_ID_LENGTH = 300


class JobStatus(InfoEnum):
    """Lifecycle state of a background job."""

    QUEUED = "queued"
    RUNNING = "running"
    RETRY_WAIT = "retry_wait"
    SUCCEEDED = "succeeded"
    FAILED = "failed"
    CANCELLED = "cancelled"


class JobType(InfoEnum):
    """The work a job performs."""

    PARSE_DOCUMENT = "parse_document"
    EMBED_DOCUMENT = "embed_document"
    MEMORY_BOOTSTRAP = "memory_bootstrap"
    MEMORY_REBUILD = "memory_rebuild"
    MEMORY_VERIFY = "memory_verify"
    MEMORY_CLEANUP = "memory_cleanup"


#: Job types bound to one item revision (``subject_type='item'``).
ITEM_JOB_TYPES = frozenset({JobType.PARSE_DOCUMENT, JobType.EMBED_DOCUMENT})
#: Job types bound to a global memory subject (``subject_type='memory_global'``).
MEMORY_JOB_TYPES = frozenset(
    {
        JobType.MEMORY_BOOTSTRAP,
        JobType.MEMORY_REBUILD,
        JobType.MEMORY_VERIFY,
        JobType.MEMORY_CLEANUP,
    }
)

TERMINAL_JOB_STATUSES = frozenset(
    {JobStatus.SUCCEEDED, JobStatus.FAILED, JobStatus.CANCELLED}
)
ACTIVE_JOB_STATUSES = frozenset(
    {JobStatus.QUEUED, JobStatus.RUNNING, JobStatus.RETRY_WAIT}
)


def _validate_int(
    value: int,
    *,
    field_name: str,
    minimum: int,
    maximum: int | None = None,
) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{field_name} must be an integer", field=field_name)
    if value < minimum or (maximum is not None and value > maximum):
        if maximum is None:
            raise ValidationError(
                f"{field_name} must be at least {minimum}", field=field_name
            )
        raise ValidationError(
            f"{field_name} must be between {minimum} and {maximum}",
            field=field_name,
        )
    return value


def _optional_utc(value: datetime | None, *, field_name: str) -> datetime | None:
    if value is None:
        return None
    return ensure_utc(value, field=field_name)


def _optional_text(
    value: str | None, *, field_name: str, maximum: int
) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError(f"{field_name} must be text", field=field_name)
    cleaned = value.strip()
    if not cleaned:
        return None
    if len(cleaned) > maximum:
        raise ValidationError(
            f"{field_name} must be at most {maximum} characters",
            field=field_name,
        )
    return cleaned


def _subject_type(value: str) -> str:
    """Normalise and validate a job subject kind (``item``/``memory_global``)."""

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


def _subject_id(value: str | None, *, required: bool) -> str | None:
    """Normalise an opaque subject id (item UUID or ``global``/scope key)."""

    if value is None:
        if required:
            raise ValidationError(
                "subject_id must be non-empty text", field="subject_id"
            )
        return None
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


@dataclass(frozen=True, slots=True)
class Job:
    """A durable unit of background work for one item or one global subject."""

    id: str
    item_id: str | None
    type: JobType
    status: JobStatus
    idempotency_key: str
    priority: int = 0
    attempts: int = 0
    max_attempts: int = DEFAULT_MAX_ATTEMPTS
    lease_expires_at: datetime | None = None
    next_attempt_at: datetime | None = None
    progress: int = 0
    error_code: str | None = None
    error_message: str | None = None
    created_at: datetime = field(default_factory=utc_now)
    updated_at: datetime = field(default_factory=utc_now)
    started_at: datetime | None = None
    finished_at: datetime | None = None
    subject_type: str = SUBJECT_ITEM
    subject_id: str | None = None
    item_revision: int | None = None
    index_generation: int | None = None
    embedding_generation: int | None = None

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", coerce_uuid(self.id, field="id"))
        job_type = JobType.parse(self.type, field="type")
        object.__setattr__(self, "type", job_type)
        object.__setattr__(
            self, "status", JobStatus.parse(self.status, field="status")
        )
        object.__setattr__(self, "subject_type", _subject_type(self.subject_type))
        item_id = self.item_id
        subject_id = _subject_id(self.subject_id, required=False)
        if job_type in ITEM_JOB_TYPES:
            if self.subject_type != SUBJECT_ITEM:
                raise ValidationError(
                    f"{job_type.value} jobs must use subject_type='item'",
                    field="subject_type",
                )
            if item_id is None:
                raise ValidationError(
                    "item jobs require a non-empty item_id", field="item_id"
                )
            item_id = coerce_uuid(item_id, field="item_id")
            if subject_id is None:
                # v1-compatible construction: the item id is the subject id.
                subject_id = item_id
            elif subject_id != item_id:
                raise ValidationError(
                    "subject_id must equal item_id for item jobs",
                    field="subject_id",
                )
        elif job_type in MEMORY_JOB_TYPES:
            if self.subject_type != SUBJECT_MEMORY_GLOBAL:
                raise ValidationError(
                    f"{job_type.value} jobs must use subject_type='memory_global'",
                    field="subject_type",
                )
            if item_id is not None:
                raise ValidationError(
                    "memory jobs must not claim an item_id", field="item_id"
                )
            if subject_id is None:
                raise ValidationError(
                    "memory jobs require a non-empty subject_id",
                    field="subject_id",
                )
        else:  # pragma: no cover - JobType is a closed enum
            raise ValidationError(
                f"unsupported job type: {job_type.value}", field="type"
            )
        object.__setattr__(self, "item_id", item_id)
        object.__setattr__(self, "subject_id", subject_id)
        for capability in (
            "item_revision",
            "index_generation",
            "embedding_generation",
        ):
            value = getattr(self, capability)
            if value is None:
                continue
            _validate_int(value, field_name=capability, minimum=1)
        if job_type in MEMORY_JOB_TYPES and (
            self.item_revision is not None
            or self.index_generation is not None
            or self.embedding_generation is not None
        ):
            raise ValidationError(
                "memory jobs must not claim item capability versions",
                field="item_revision",
            )
        if not isinstance(self.idempotency_key, str) or not self.idempotency_key.strip():
            raise ValidationError(
                "idempotency_key must be non-empty text",
                field="idempotency_key",
            )
        key = self.idempotency_key.strip()
        if len(key) > MAX_IDEMPOTENCY_KEY_LENGTH:
            raise ValidationError(
                f"idempotency_key must be at most {MAX_IDEMPOTENCY_KEY_LENGTH} "
                "characters",
                field="idempotency_key",
            )
        object.__setattr__(self, "idempotency_key", key)
        object.__setattr__(
            self,
            "priority",
            _validate_int(
                self.priority,
                field_name="priority",
                minimum=MIN_PRIORITY,
                maximum=MAX_PRIORITY,
            ),
        )
        attempts = _validate_int(
            self.attempts, field_name="attempts", minimum=0
        )
        max_attempts = _validate_int(
            self.max_attempts,
            field_name="max_attempts",
            minimum=1,
            maximum=MAX_ATTEMPTS,
        )
        if attempts > max_attempts:
            raise ValidationError(
                "attempts must not exceed max_attempts", field="attempts"
            )
        object.__setattr__(self, "attempts", attempts)
        object.__setattr__(self, "max_attempts", max_attempts)
        object.__setattr__(
            self,
            "progress",
            _validate_int(
                self.progress, field_name="progress", minimum=0, maximum=100
            ),
        )
        object.__setattr__(
            self,
            "error_code",
            _optional_text(
                self.error_code,
                field_name="error_code",
                maximum=MAX_ERROR_CODE_LENGTH,
            ),
        )
        object.__setattr__(
            self,
            "error_message",
            _optional_text(
                self.error_message,
                field_name="error_message",
                maximum=MAX_ERROR_MESSAGE_LENGTH,
            ),
        )
        created = ensure_utc(self.created_at, field="created_at")
        updated = ensure_utc(self.updated_at, field="updated_at")
        if updated < created:
            raise ValidationError(
                "updated_at must not be earlier than created_at",
                field="updated_at",
            )
        object.__setattr__(self, "created_at", created)
        object.__setattr__(self, "updated_at", updated)
        object.__setattr__(
            self,
            "lease_expires_at",
            _optional_utc(self.lease_expires_at, field_name="lease_expires_at"),
        )
        object.__setattr__(
            self,
            "next_attempt_at",
            _optional_utc(self.next_attempt_at, field_name="next_attempt_at"),
        )
        object.__setattr__(
            self,
            "started_at",
            _optional_utc(self.started_at, field_name="started_at"),
        )
        object.__setattr__(
            self,
            "finished_at",
            _optional_utc(self.finished_at, field_name="finished_at"),
        )

    @property
    def is_terminal(self) -> bool:
        return self.status in TERMINAL_JOB_STATUSES

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-serialisable representation for API/CLI output."""

        def timestamp(value: datetime | None) -> str | None:
            return format_timestamp(value) if value is not None else None

        return {
            "id": self.id,
            "item_id": self.item_id,
            "subject_type": self.subject_type,
            "subject_id": self.subject_id,
            "item_revision": self.item_revision,
            "index_generation": self.index_generation,
            "embedding_generation": self.embedding_generation,
            "type": self.type.value,
            "status": self.status.value,
            "priority": self.priority,
            "idempotency_key": self.idempotency_key,
            "attempts": self.attempts,
            "max_attempts": self.max_attempts,
            "lease_expires_at": timestamp(self.lease_expires_at),
            "next_attempt_at": timestamp(self.next_attempt_at),
            "progress": self.progress,
            "error_code": self.error_code,
            "error_message": self.error_message,
            "created_at": timestamp(self.created_at),
            "updated_at": timestamp(self.updated_at),
            "started_at": timestamp(self.started_at),
            "finished_at": timestamp(self.finished_at),
        }


@dataclass(frozen=True, slots=True)
class EnqueueResult:
    """Outcome of an idempotent enqueue: the job plus whether it was new."""

    job: Job
    created: bool
