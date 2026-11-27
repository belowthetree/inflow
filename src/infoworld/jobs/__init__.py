"""Reliable local background jobs and document parsing for InfoWorld.

The queue lives in the same ``infoworld.db`` as core metadata but owns its own
schema version (the core ``SCHEMA_VERSION`` is untouched).  Parsing is a pure,
size-limited plugin operation; derived canonical text is stored against the
item's current revision without creating a new item revision.

Integration point for the application service/CLI::

    queue = JobQueue(service_database)
    queue.enqueue_item(item_id)          # idempotent per item/type/revision
    queue.enqueue_memory("memory_bootstrap")  # global, no fabricated item id

    processing = ProcessingService(
        service_database, object_store, memory_runner=memory_service.run_job
    )
    processing.run()                      # or process_next() in a loop
"""

from .errors import JobError, JobNotFoundError, JobStateError
from .models import (
    ACTIVE_JOB_STATUSES,
    DEFAULT_MAX_ATTEMPTS,
    ITEM_JOB_TYPES,
    MEMORY_JOB_TYPES,
    SUBJECT_ITEM,
    SUBJECT_MEMORY_GLOBAL,
    SUBJECT_TYPES,
    TERMINAL_JOB_STATUSES,
    EnqueueResult,
    Job,
    JobStatus,
    JobType,
)
from .queue import (
    DEFAULT_LEASE_EXPIRED_CODE,
    DEFAULT_LEASE_SECONDS,
    DEFAULT_MEMORY_ALGORITHM_VERSION,
    DEFAULT_MEMORY_SUBJECT_ID,
    DEFAULT_RETRY_BASE_SECONDS,
    JobQueue,
)
from .repository import JOB_SCHEMA_VERSION, JobRepository
from .worker import ProcessingService, Worker

__all__ = [
    "ACTIVE_JOB_STATUSES",
    "DEFAULT_LEASE_EXPIRED_CODE",
    "DEFAULT_LEASE_SECONDS",
    "DEFAULT_MAX_ATTEMPTS",
    "DEFAULT_MEMORY_ALGORITHM_VERSION",
    "DEFAULT_MEMORY_SUBJECT_ID",
    "DEFAULT_RETRY_BASE_SECONDS",
    "EnqueueResult",
    "ITEM_JOB_TYPES",
    "JOB_SCHEMA_VERSION",
    "Job",
    "JobError",
    "JobNotFoundError",
    "JobQueue",
    "JobRepository",
    "JobStateError",
    "JobStatus",
    "JobType",
    "MEMORY_JOB_TYPES",
    "ProcessingService",
    "SUBJECT_ITEM",
    "SUBJECT_MEMORY_GLOBAL",
    "SUBJECT_TYPES",
    "TERMINAL_JOB_STATUSES",
    "Worker",
]
