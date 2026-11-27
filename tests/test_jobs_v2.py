"""Tests for jobs schema v2: generic subjects, v1→v2 rebuild, memory jobs.

The rebuild is exercised against a real v1 table created with raw SQL, so the
acceptance evidence is the preserved legacy data itself: ids, idempotency keys,
statuses, attempt counters, and timestamps must survive unchanged.
"""

from __future__ import annotations

import hashlib
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from infoworld.domain.enums import SourceKind, StorageMode
from infoworld.domain.errors import SchemaError, StorageError, ValidationError
from infoworld.domain.models import Asset, Item, Source
from infoworld.domain.validation import format_timestamp
from infoworld.jobs import (
    DEFAULT_MEMORY_ALGORITHM_VERSION,
    DEFAULT_MEMORY_SUBJECT_ID,
    JOB_SCHEMA_VERSION,
    MEMORY_JOB_TYPES,
    SUBJECT_ITEM,
    SUBJECT_MEMORY_GLOBAL,
    Job,
    JobQueue,
    JobRepository,
    JobStateError,
    JobStatus,
    JobType,
    ProcessingService,
)
from infoworld.storage import (
    AssetRepository,
    Database,
    ItemRepository,
    ObjectStore,
    SourceRepository,
)

NOW = datetime(2026, 6, 1, 12, 0, 0, tzinfo=timezone.utc)
INITIALIZED_AT = NOW - timedelta(days=30)

#: The exact v1 ``jobs``/``job_metadata`` DDL this delivery upgrades from.
_V1_SCHEMA_STATEMENTS: tuple[str, ...] = (
    """
    CREATE TABLE jobs (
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
    "CREATE INDEX idx_jobs_claim ON jobs(status, priority DESC, created_at ASC)",
    "CREATE INDEX idx_jobs_item ON jobs(item_id, type, created_at DESC)",
    "CREATE INDEX idx_jobs_status ON jobs(status, updated_at DESC)",
    """
    CREATE TABLE job_metadata (
        key TEXT PRIMARY KEY NOT NULL,
        value TEXT NOT NULL
    )
    """,
)


@pytest.fixture
def database(tmp_path):
    db = Database(tmp_path / "infoworld.db")
    try:
        yield db
    finally:
        db.close()


@pytest.fixture
def queue(database):
    return JobQueue(database)


@pytest.fixture
def object_store(tmp_path):
    return ObjectStore(tmp_path / "objects")


def make_item(database: Database, *, revision: int = 1) -> Item:
    item = Item(id=str(uuid.uuid4()), title="Jobs v2 item", current_revision=revision)
    with database.transaction() as conn:
        ItemRepository().insert(conn, item)
    return item


def make_reference_item(database: Database, path: Path) -> Item:
    """Insert an item whose bytes live in one recorded reference file."""

    payload = path.read_bytes()
    item = Item(id=str(uuid.uuid4()), title="Reference item")
    source = Source(
        id=str(uuid.uuid4()),
        item_id=item.id,
        kind=SourceKind.FILE,
        uri=str(path),
    )
    asset = Asset(
        id=str(uuid.uuid4()),
        item_id=item.id,
        storage_mode=StorageMode.REFERENCE,
        original_name=path.name,
        mime_type="text/plain",
        size_bytes=len(payload),
        sha256=hashlib.sha256(payload).hexdigest(),
    )
    with database.transaction() as conn:
        ItemRepository().insert(conn, item)
        SourceRepository().add(conn, source)
        AssetRepository().add(conn, asset)
    return item


def _columns(database: Database, table: str = "jobs") -> dict[str, dict[str, Any]]:
    with database.read() as conn:
        return {
            str(row["name"]): {
                "name": str(row["name"]),
                "notnull": int(row["notnull"]),
                "type": str(row["type"]),
            }
            for row in conn.execute(f"PRAGMA table_info({table})")
        }


def _object_names(database: Database, kind: str = "table") -> set[str]:
    with database.read() as conn:
        return {
            str(row["name"])
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type = ?", (kind,)
            )
        }


def _metadata(database: Database) -> dict[str, str]:
    with database.read() as conn:
        return {
            str(row["key"]): str(row["value"])
            for row in conn.execute("SELECT key, value FROM job_metadata")
        }


def _create_v1_schema(
    database: Database, *, unique_key: bool = True
) -> None:
    statements = list(_V1_SCHEMA_STATEMENTS)
    if not unique_key:
        statements[0] = statements[0].replace(
            "        UNIQUE (idempotency_key),\n", ""
        )
    with database.transaction() as conn:
        for statement in statements:
            conn.execute(statement)
        conn.execute(
            "INSERT INTO job_metadata(key, value) VALUES ('schema_version', '1')"
        )
        conn.execute(
            "INSERT INTO job_metadata(key, value) VALUES ('initialized_at', ?)",
            (format_timestamp(INITIALIZED_AT),),
        )


def _insert_v1_job(
    database: Database,
    *,
    job_id: str | None = None,
    item_id: str,
    job_type: str = "parse_document",
    status: str = "queued",
    priority: int = 0,
    idempotency_key: str,
    attempts: int = 0,
    max_attempts: int = 3,
    progress: int = 0,
    error_code: str | None = None,
    error_message: str | None = None,
    created_at: datetime = NOW,
    updated_at: datetime | None = None,
    started_at: datetime | None = None,
    finished_at: datetime | None = None,
    lease_expires_at: datetime | None = None,
    next_attempt_at: datetime | None = None,
) -> str:
    identifier = job_id or str(uuid.uuid4())
    timestamp = updated_at or created_at
    with database.transaction() as conn:
        conn.execute(
            "INSERT INTO jobs (id, item_id, type, status, priority, "
            "idempotency_key, attempts, max_attempts, progress, error_code, "
            "error_message, created_at, updated_at, started_at, finished_at, "
            "lease_expires_at, next_attempt_at) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                identifier,
                item_id,
                job_type,
                status,
                priority,
                idempotency_key,
                attempts,
                max_attempts,
                progress,
                error_code,
                error_message,
                format_timestamp(created_at),
                format_timestamp(timestamp),
                format_timestamp(started_at) if started_at else None,
                format_timestamp(finished_at) if finished_at else None,
                format_timestamp(lease_expires_at) if lease_expires_at else None,
                format_timestamp(next_attempt_at) if next_attempt_at else None,
            ),
        )
    return identifier


def _raw_insert_job(
    database: Database,
    *,
    job_id: str,
    item_id: str | None,
    job_type: str,
    subject_type: str,
    subject_id: str,
    idempotency_key: str | None = None,
    item_revision: int | None = None,
    index_generation: int | None = None,
    embedding_generation: int | None = None,
) -> None:
    with database.transaction() as conn:
        conn.execute(
            "INSERT INTO jobs (id, item_id, type, status, subject_type, "
            "subject_id, idempotency_key, attempts, max_attempts, priority, "
            "progress, item_revision, index_generation, embedding_generation, "
            "created_at, updated_at) "
            "VALUES (?, ?, ?, 'queued', ?, ?, ?, 0, 3, 0, 0, ?, ?, ?, ?, ?)",
            (
                job_id,
                item_id,
                job_type,
                subject_type,
                subject_id,
                idempotency_key or f"raw:{job_id}",
                item_revision,
                index_generation,
                embedding_generation,
                format_timestamp(NOW),
                format_timestamp(NOW),
            ),
        )


def _job_kwargs(**overrides: Any) -> dict[str, Any]:
    values: dict[str, Any] = {
        "id": str(uuid.uuid4()),
        "item_id": None,
        "type": JobType.MEMORY_VERIFY,
        "status": JobStatus.QUEUED,
        "idempotency_key": "model-job",
        "subject_type": SUBJECT_MEMORY_GLOBAL,
        "subject_id": "global",
    }
    values.update(overrides)
    return values


# ----------------------------------------------------------------------
# Fresh schema
# ----------------------------------------------------------------------
def test_new_database_is_created_as_v2(database, queue) -> None:
    assert JOB_SCHEMA_VERSION == 2
    assert queue.job_schema_version == JOB_SCHEMA_VERSION

    metadata = _metadata(database)
    assert metadata["schema_version"] == "2"
    assert "initialized_at" in metadata
    assert "migrated_at" not in metadata

    columns = _columns(database)
    for name in (
        "subject_type",
        "subject_id",
        "item_id",
        "item_revision",
        "index_generation",
        "embedding_generation",
    ):
        assert name in columns
    assert columns["item_id"]["notnull"] == 0
    assert columns["subject_type"]["notnull"] == 1
    assert columns["subject_id"]["notnull"] == 1

    indexes = _object_names(database, "index")
    assert {
        "idx_jobs_claim",
        "idx_jobs_item",
        "idx_jobs_status",
        "idx_jobs_subject",
    } <= indexes
    assert "jobs_v2" not in _object_names(database)

    with database.read() as conn:
        ddl = str(
            conn.execute(
                "SELECT sql FROM sqlite_master "
                "WHERE type = 'table' AND name = 'jobs'"
            ).fetchone()["sql"]
        )
        assert JobRepository().read_schema_version(conn) == JOB_SCHEMA_VERSION
    assert "REFERENCES items(id) ON DELETE CASCADE" in ddl
    assert "subject_type IN ('item', 'memory_global')" in ddl
    assert "subject_id = item_id" in ddl
    assert "NOT (subject_type = 'memory_global' AND item_id IS NOT NULL)" in ddl

    reopened = JobQueue(database)
    assert reopened.job_schema_version == JOB_SCHEMA_VERSION
    assert len(_metadata(database)) == 2


def test_check_constraints_reject_illegal_subject_combinations(
    database, queue
) -> None:
    item = make_item(database)
    item_id = item.id

    illegal = (
        # parse job pretending to be global
        dict(
            item_id=None,
            job_type="parse_document",
            subject_type=SUBJECT_MEMORY_GLOBAL,
            subject_id="global",
        ),
        # item job whose subject id disagrees with the foreign key
        dict(
            item_id=item_id,
            job_type="parse_document",
            subject_type=SUBJECT_ITEM,
            subject_id=str(uuid.uuid4()),
        ),
        # item job without a foreign key
        dict(
            item_id=None,
            job_type="embed_document",
            subject_type=SUBJECT_ITEM,
            subject_id=item_id,
        ),
        # memory job claiming an item subject
        dict(
            item_id=item_id,
            job_type="memory_verify",
            subject_type=SUBJECT_ITEM,
            subject_id=item_id,
        ),
        # memory job claiming a foreign key while being global
        dict(
            item_id=item_id,
            job_type="memory_bootstrap",
            subject_type=SUBJECT_MEMORY_GLOBAL,
            subject_id="global",
        ),
        # memory job claiming item capability versions
        dict(
            item_id=None,
            job_type="memory_rebuild",
            subject_type=SUBJECT_MEMORY_GLOBAL,
            subject_id="global",
            item_revision=1,
        ),
        # unknown subject kind
        dict(
            item_id=item_id,
            job_type="parse_document",
            subject_type="unknown",
            subject_id=item_id,
        ),
        # capability versions must be positive integers
        dict(
            item_id=item_id,
            job_type="parse_document",
            subject_type=SUBJECT_ITEM,
            subject_id=item_id,
            item_revision=0,
        ),
    )
    for overrides in illegal:
        with pytest.raises(StorageError):
            _raw_insert_job(
                database, job_id=str(uuid.uuid4()), **overrides
            )
    assert queue.count() == 0

    # The intended combinations are still accepted.
    legal_id = str(uuid.uuid4())
    _raw_insert_job(
        database,
        job_id=legal_id,
        item_id=None,
        job_type="memory_verify",
        subject_type=SUBJECT_MEMORY_GLOBAL,
        subject_id="global",
    )
    item_job_id = str(uuid.uuid4())
    _raw_insert_job(
        database,
        job_id=item_job_id,
        item_id=item_id,
        job_type="embed_document",
        subject_type=SUBJECT_ITEM,
        subject_id=item_id,
        item_revision=item.current_revision,
        embedding_generation=1,
    )
    assert queue.count() == 2
    assert queue.get(legal_id).item_id is None
    assert queue.get(item_job_id).item_revision == item.current_revision


# ----------------------------------------------------------------------
# v1 → v2 rebuild
# ----------------------------------------------------------------------
def test_v1_database_is_rebuilt_and_every_row_is_preserved(database) -> None:
    first = make_item(database, revision=2)
    second = make_item(database, revision=1)
    _create_v1_schema(database)

    parse_key = f"parse_document:{first.id}:r2"
    embed_key = f"embed_document:{second.id}:r1"
    manual_embed_key = f"embed_document:{second.id}:manual"
    parse_queued = _insert_v1_job(
        database,
        item_id=first.id,
        idempotency_key=parse_key,
        priority=10,
        created_at=NOW - timedelta(minutes=4),
    )
    parse_done = _insert_v1_job(
        database,
        item_id=first.id,
        job_type="parse_document",
        status="succeeded",
        idempotency_key=f"parse_document:{first.id}:r1",
        attempts=2,
        progress=100,
        created_at=NOW - timedelta(minutes=3),
        updated_at=NOW - timedelta(minutes=2),
        started_at=NOW - timedelta(minutes=3),
        finished_at=NOW - timedelta(minutes=2),
    )
    embed_failed = _insert_v1_job(
        database,
        item_id=second.id,
        job_type="embed_document",
        status="failed",
        idempotency_key=embed_key,
        attempts=3,
        error_code="embedding_unavailable",
        error_message="provider down",
        created_at=NOW - timedelta(minutes=2),
        updated_at=NOW - timedelta(minutes=1),
        finished_at=NOW - timedelta(minutes=1),
    )
    embed_waiting = _insert_v1_job(
        database,
        item_id=second.id,
        job_type="embed_document",
        status="retry_wait",
        idempotency_key=manual_embed_key,
        attempts=1,
        error_code="embedding_provider_error",
        created_at=NOW - timedelta(minutes=1),
        updated_at=NOW - timedelta(seconds=30),
        next_attempt_at=NOW + timedelta(minutes=5),
    )
    parse_cancelled = _insert_v1_job(
        database,
        item_id=second.id,
        status="cancelled",
        priority=-5,
        idempotency_key="manual-parse",
        created_at=NOW - timedelta(minutes=5),
        finished_at=NOW - timedelta(minutes=5),
    )

    upgraded = JobQueue(database)
    assert upgraded.job_schema_version == 2
    assert upgraded.count() == 5
    assert upgraded.count(subject_type=SUBJECT_ITEM) == 5
    assert upgraded.list_jobs(subject_type=SUBJECT_MEMORY_GLOBAL) == []

    metadata = _metadata(database)
    assert metadata["schema_version"] == "2"
    assert metadata["migrated_from"] == "1"
    assert metadata["migrated_at"]
    assert metadata["initialized_at"] == format_timestamp(INITIALIZED_AT)
    assert "jobs_v2" not in _object_names(database)
    assert "subject_type" in _columns(database)
    assert {
        "idx_jobs_claim",
        "idx_jobs_item",
        "idx_jobs_status",
        "idx_jobs_subject",
    } <= _object_names(database, "index")

    expected = {
        parse_queued: {
            "item_id": first.id,
            "type": JobType.PARSE_DOCUMENT,
            "status": JobStatus.QUEUED,
            "priority": 10,
            "idempotency_key": parse_key,
            "attempts": 0,
            "progress": 0,
            "item_revision": 2,
            "error_code": None,
            "created_at": NOW - timedelta(minutes=4),
            "updated_at": NOW - timedelta(minutes=4),
            "started_at": None,
            "finished_at": None,
        },
        parse_done: {
            "item_id": first.id,
            "type": JobType.PARSE_DOCUMENT,
            "status": JobStatus.SUCCEEDED,
            "attempts": 2,
            "progress": 100,
            "item_revision": 1,
            "started_at": NOW - timedelta(minutes=3),
            "finished_at": NOW - timedelta(minutes=2),
        },
        embed_failed: {
            "item_id": second.id,
            "type": JobType.EMBED_DOCUMENT,
            "status": JobStatus.FAILED,
            "attempts": 3,
            "error_code": "embedding_unavailable",
            "error_message": "provider down",
            "item_revision": 1,
            "finished_at": NOW - timedelta(minutes=1),
        },
        embed_waiting: {
            "item_id": second.id,
            "type": JobType.EMBED_DOCUMENT,
            "status": JobStatus.RETRY_WAIT,
            "attempts": 1,
            "idempotency_key": manual_embed_key,
            "item_revision": None,
            "error_code": "embedding_provider_error",
            "next_attempt_at": NOW + timedelta(minutes=5),
        },
        parse_cancelled: {
            "item_id": second.id,
            "type": JobType.PARSE_DOCUMENT,
            "status": JobStatus.CANCELLED,
            "priority": -5,
            "idempotency_key": "manual-parse",
            "item_revision": None,
            "finished_at": NOW - timedelta(minutes=5),
        },
    }
    for job_id, fields in expected.items():
        job = upgraded.get(job_id)
        assert job.subject_type == SUBJECT_ITEM
        assert job.subject_id == job.item_id
        assert job.index_generation is None
        assert job.embedding_generation is None
        for field, value in fields.items():
            assert getattr(job, field) == value, (job_id, field)

    with database.read() as conn:
        keys = {
            str(row["idempotency_key"])
            for row in conn.execute("SELECT idempotency_key FROM jobs")
        }
    assert keys == {
        parse_key,
        f"parse_document:{first.id}:r1",
        embed_key,
        manual_embed_key,
        "manual-parse",
    }

    # Claiming after the rebuild still honours priority and lease accounting.
    claimed = upgraded.claim_next(now=NOW, lease_seconds=30)
    assert claimed is not None and claimed.id == parse_queued
    assert claimed.status is JobStatus.RUNNING
    assert claimed.attempts == 1
    assert claimed.lease_expires_at == NOW + timedelta(seconds=30)
    assert claimed.item_revision == 2


def test_v1_migration_failure_rolls_back_and_keeps_the_old_table(database) -> None:
    item = make_item(database)
    # A damaged v1 table without the unique idempotency key cannot be rebuilt.
    _create_v1_schema(database, unique_key=False)
    duplicated = f"parse_document:{item.id}:r1"
    first = _insert_v1_job(
        database, item_id=item.id, idempotency_key=duplicated
    )
    second = _insert_v1_job(
        database, item_id=item.id, idempotency_key=duplicated
    )

    with pytest.raises(StorageError):
        JobQueue(database)

    assert "jobs" in _object_names(database)
    assert "jobs_v2" not in _object_names(database)
    assert "subject_type" not in _columns(database)
    assert _metadata(database)["schema_version"] == "1"
    assert _metadata(database)["initialized_at"] == format_timestamp(
        INITIALIZED_AT
    )
    with database.read() as conn:
        rows = conn.execute(
            "SELECT id, idempotency_key FROM jobs ORDER BY id"
        ).fetchall()
    assert {str(row["id"]) for row in rows} == {first, second}
    assert all(str(row["idempotency_key"]) == duplicated for row in rows)


def test_newer_metadata_version_is_rejected(database, queue) -> None:
    with database.transaction() as conn:
        conn.execute(
            "UPDATE job_metadata SET value = '3' WHERE key = 'schema_version'"
        )
    with pytest.raises(SchemaError):
        JobQueue(database)


def test_empty_v1_database_is_upgraded(database) -> None:
    _create_v1_schema(database)
    upgraded = JobQueue(database)
    assert upgraded.job_schema_version == 2
    assert upgraded.count() == 0
    metadata = _metadata(database)
    assert metadata["schema_version"] == "2"
    assert metadata["migrated_from"] == "1"
    assert metadata["initialized_at"] == format_timestamp(INITIALIZED_AT)
    assert "jobs_v2" not in _object_names(database)
    assert "subject_type" in _columns(database)


def test_v2_table_with_lagging_metadata_is_only_version_bumped(
    database, queue
) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    with database.transaction() as conn:
        conn.execute(
            "UPDATE job_metadata SET value = '1' WHERE key = 'schema_version'"
        )

    reopened = JobQueue(database)
    assert reopened.job_schema_version == 2
    metadata = _metadata(database)
    assert metadata["schema_version"] == "2"
    assert metadata["migrated_at"]
    assert metadata["initialized_at"]
    assert reopened.get(job.id).idempotency_key == job.idempotency_key


# ----------------------------------------------------------------------
# Backwards compatibility of parse/embed behaviour
# ----------------------------------------------------------------------
def test_legacy_idempotency_keys_and_item_queries_are_unchanged(
    database, queue
) -> None:
    item = make_item(database, revision=3)

    first = queue.enqueue(item.id, now=NOW)
    assert first.created is True
    assert first.job.idempotency_key == f"parse_document:{item.id}:r3"
    assert first.job.subject_type == SUBJECT_ITEM
    assert first.job.subject_id == item.id
    assert first.job.item_id == item.id
    assert first.job.item_revision == 3
    assert first.job.index_generation is None
    assert first.job.embedding_generation is None

    second = queue.enqueue(item.id, now=NOW + timedelta(minutes=1))
    assert second.created is False
    assert second.job.id == first.job.id
    assert queue.count(item_id=item.id) == 1

    embed = queue.enqueue(item.id, job_type=JobType.EMBED_DOCUMENT, now=NOW)
    assert embed.job.idempotency_key == f"embed_document:{item.id}:r3"

    payload = first.job.to_dict()
    assert payload["item_id"] == item.id
    assert payload["subject_type"] == SUBJECT_ITEM
    assert payload["subject_id"] == item.id
    assert payload["item_revision"] == 3
    assert payload["index_generation"] is None
    assert payload["embedding_generation"] is None

    # Claim order and attempt accounting are the v1 behaviour.
    high = queue.enqueue(
        item.id, priority=50, idempotency_key="high", now=NOW
    ).job
    claimed = queue.claim_next(now=NOW)
    assert claimed is not None and claimed.id == high.id
    assert claimed.attempts == 1
    assert queue.claim_next(now=NOW).id in {first.job.id, embed.job.id}

    assert {job.id for job in queue.list_jobs(item_id=item.id)} == {
        first.job.id,
        embed.job.id,
        high.id,
    }
    assert queue.count(status=JobStatus.RUNNING) == 2
    parse_only = queue.list_jobs(job_type=JobType.PARSE_DOCUMENT)
    assert {job.id for job in parse_only} == {first.job.id, high.id}


# ----------------------------------------------------------------------
# Memory jobs: global subject, own idempotency key
# ----------------------------------------------------------------------
def test_memory_jobs_are_global_and_idempotent(database, queue) -> None:
    first = queue.enqueue_memory(JobType.MEMORY_BOOTSTRAP, now=NOW)
    assert first.created is True
    job = first.job
    assert job.item_id is None
    assert job.subject_type == SUBJECT_MEMORY_GLOBAL
    assert job.subject_id == DEFAULT_MEMORY_SUBJECT_ID == "global"
    assert job.type is JobType.MEMORY_BOOTSTRAP
    assert job.status is JobStatus.QUEUED
    assert job.item_revision is None
    assert job.index_generation is None
    assert job.embedding_generation is None
    assert job.idempotency_key == (
        f"memory_bootstrap:memory_global:global:"
        f"{DEFAULT_MEMORY_ALGORITHM_VERSION}"
    )

    second = queue.enqueue_memory(
        JobType.MEMORY_BOOTSTRAP, now=NOW + timedelta(minutes=3)
    )
    assert second.created is False
    assert second.job.id == job.id
    assert queue.count() == 1
    assert queue.count(subject_type=SUBJECT_MEMORY_GLOBAL) == 1

    payload = job.to_dict()
    assert payload["item_id"] is None
    assert payload["subject_type"] == SUBJECT_MEMORY_GLOBAL
    assert payload["subject_id"] == "global"

    other = queue.enqueue_memory(
        "memory_rebuild",
        subject_id="scope:current",
        algorithm_version="memory-v2",
        priority=5,
        now=NOW,
    ).job
    assert other.idempotency_key == (
        "memory_rebuild:memory_global:scope:current:memory-v2"
    )
    assert other.subject_id == "scope:current"
    assert other.priority == 5

    listed = queue.list_jobs(subject_type=SUBJECT_MEMORY_GLOBAL)
    assert {entry.id for entry in listed} == {job.id, other.id}
    assert queue.list_jobs(subject_type=SUBJECT_ITEM) == []
    assert queue.count(subject_type=SUBJECT_ITEM) == 0

    with database.read() as conn:
        row = conn.execute(
            "SELECT item_id, subject_type, subject_id FROM jobs WHERE id = ?",
            (job.id,),
        ).fetchone()
    assert row["item_id"] is None
    assert str(row["subject_type"]) == SUBJECT_MEMORY_GLOBAL

    # The NULL item foreign key and the subject survive a connection reopen.
    reopened = JobQueue(database)
    stored = reopened.get(job.id)
    assert stored.item_id is None
    assert stored.subject_id == "global"
    assert reopened.enqueue_memory(JobType.MEMORY_BOOTSTRAP, now=NOW).created is False


def test_memory_enqueue_validates_arguments(database, queue) -> None:
    item = make_item(database)

    with pytest.raises(ValidationError):
        queue.enqueue(item.id, job_type=JobType.MEMORY_BOOTSTRAP, now=NOW)
    with pytest.raises(ValidationError):
        queue.enqueue_memory(JobType.PARSE_DOCUMENT, now=NOW)
    with pytest.raises(ValidationError):
        queue.enqueue_memory(JobType.MEMORY_VERIFY, subject_id="   ", now=NOW)
    with pytest.raises(ValidationError):
        queue.enqueue_memory(
            JobType.MEMORY_VERIFY, algorithm_version="Bad Version", now=NOW
        )
    with pytest.raises(ValidationError):
        queue.enqueue_memory(JobType.MEMORY_VERIFY, priority=5000, now=NOW)
    with pytest.raises(ValidationError):
        queue.list_jobs(subject_type="unknown")
    with pytest.raises(ValidationError):
        queue.count(subject_type="unknown")

    existing = queue.enqueue_memory(JobType.MEMORY_VERIFY, now=NOW).job
    with pytest.raises(JobStateError) as caught:
        queue.enqueue_memory(
            JobType.MEMORY_CLEANUP,
            idempotency_key=existing.idempotency_key,
            now=NOW,
        )
    assert caught.value.code == "job_state_error"
    assert caught.value.details["existing_type"] == "memory_verify"


def test_memory_job_lease_and_retry_behaviour_is_unchanged(database, queue) -> None:
    job = queue.enqueue_memory(JobType.MEMORY_VERIFY, now=NOW).job
    assert queue.claim_next(now=NOW, job_type=JobType.MEMORY_VERIFY) is not None
    waiting = queue.fail(
        job.id,
        error_code="memory_busy",
        retryable=True,
        retry_delay_seconds=30,
        now=NOW,
    )
    assert waiting.status is JobStatus.RETRY_WAIT
    assert waiting.next_attempt_at == NOW + timedelta(seconds=30)
    assert queue.reclaim_expired_leases(now=NOW + timedelta(minutes=5)) == 0

    # Memory work can be claimed by type without touching item jobs.
    assert queue.claim_next(now=NOW, job_type=JobType.PARSE_DOCUMENT) is None


def test_memory_job_model_rejects_illegal_subjects() -> None:
    item_id = str(uuid.uuid4())
    with pytest.raises(ValidationError):
        Job(**_job_kwargs(item_id=None, type=JobType.PARSE_DOCUMENT))
    with pytest.raises(ValidationError):
        Job(**_job_kwargs(item_id=item_id, type=JobType.PARSE_DOCUMENT))
    with pytest.raises(ValidationError):
        Job(
            **_job_kwargs(
                item_id=item_id,
                type=JobType.PARSE_DOCUMENT,
                subject_type=SUBJECT_ITEM,
                subject_id=str(uuid.uuid4()),
            )
        )
    with pytest.raises(ValidationError):
        Job(
            **_job_kwargs(
                item_id=None,
                type=JobType.MEMORY_VERIFY,
                subject_type=SUBJECT_ITEM,
                subject_id=item_id,
            )
        )
    with pytest.raises(ValidationError):
        Job(
            **_job_kwargs(
                item_id=item_id,
                type=JobType.MEMORY_BOOTSTRAP,
                subject_type=SUBJECT_MEMORY_GLOBAL,
                subject_id="global",
            )
        )
    with pytest.raises(ValidationError):
        Job(**_job_kwargs(subject_id=""))
    with pytest.raises(ValidationError):
        Job(**_job_kwargs(item_revision=1))
    with pytest.raises(ValidationError):
        Job(
            **_job_kwargs(
                item_id=item_id,
                type=JobType.PARSE_DOCUMENT,
                subject_type=SUBJECT_ITEM,
                subject_id=item_id,
                item_revision=0,
            )
        )
    with pytest.raises(ValidationError):
        Job(**_job_kwargs(subject_type="unknown"))

    # v1-compatible construction derives the subject id from the item id.
    compatible = Job(
        id=str(uuid.uuid4()),
        item_id=item_id,
        type=JobType.PARSE_DOCUMENT,
        status=JobStatus.QUEUED,
        idempotency_key="compatible",
    )
    assert compatible.subject_type == SUBJECT_ITEM
    assert compatible.subject_id == item_id
    assert compatible.item_revision is None


# ----------------------------------------------------------------------
# Worker dispatch
# ----------------------------------------------------------------------
def test_memory_job_without_runner_fails_with_memory_unavailable(
    database, object_store
) -> None:
    queue = JobQueue(database)
    processing = ProcessingService(database, object_store, queue=queue)
    item = make_item(database)
    memory_job = queue.enqueue_memory(JobType.MEMORY_VERIFY, now=NOW).job
    parse_job = queue.enqueue_item(item.id, now=NOW + timedelta(seconds=1))
    run_at = NOW + timedelta(seconds=2)

    processed = processing.process_next(now=run_at)
    assert processed is not None and processed.id == memory_job.id
    assert processed.status is JobStatus.FAILED
    assert processed.error_code == "memory_unavailable"
    assert processed.next_attempt_at is None
    assert processed.finished_at == run_at

    # parse_document keeps its own, unchanged failure path.
    parsed = processing.process_next(now=run_at)
    assert parsed is not None and parsed.id == parse_job.id
    assert parsed.error_code == "no_source"


def test_injected_memory_runner_executes_memory_jobs(
    database, object_store
) -> None:
    queue = JobQueue(database)
    calls: list[tuple[str, JobStatus, datetime]] = []

    def runner(job: Job, now: datetime) -> Job:
        calls.append((job.id, job.status, now))
        return queue.succeed(job.id, now=now)

    processing = ProcessingService(
        database, object_store, queue=queue, memory_runner=runner
    )
    item = make_item(database)
    parse_job = queue.enqueue_item(item.id, now=NOW - timedelta(seconds=5))
    job = queue.enqueue_memory(JobType.MEMORY_BOOTSTRAP, now=NOW).job

    # ``process_next(job_type=...)`` must select the memory job even though an
    # older item job is queued, and must leave the item job alone.
    processed = processing.process_next(
        now=NOW, job_type=JobType.MEMORY_BOOTSTRAP
    )
    assert processed is not None and processed.id == job.id
    assert processed.status is JobStatus.SUCCEEDED
    assert processed.progress == 100
    assert queue.find(parse_job.id).status is JobStatus.QUEUED
    assert calls == [(job.id, JobStatus.RUNNING, NOW)]


def test_memory_runner_result_and_callable_are_validated(
    database, object_store
) -> None:
    queue = JobQueue(database)
    with pytest.raises(ValidationError):
        ProcessingService(
            database, object_store, queue=queue, memory_runner=object()
        )

    processing = ProcessingService(
        database, object_store, queue=queue, memory_runner=lambda job, now: None
    )
    job = queue.enqueue_memory(JobType.MEMORY_CLEANUP, now=NOW).job
    processed = processing.process_next(now=NOW)
    assert processed is not None and processed.id == job.id
    assert processed.status is JobStatus.FAILED
    assert processed.error_code == "memory_invalid_result"


def test_parse_jobs_are_unaffected_by_an_injected_memory_runner(
    database, object_store
) -> None:
    queue = JobQueue(database)
    calls: list[str] = []
    processing = ProcessingService(
        database,
        object_store,
        queue=queue,
        memory_runner=lambda job, now: calls.append(job.id) or job,
    )
    item = make_item(database)
    parse_job = queue.enqueue_item(item.id, now=NOW)

    processed = processing.process_next(now=NOW)
    assert processed is not None and processed.id == parse_job.id
    assert processed.status is JobStatus.FAILED
    assert processed.error_code == "no_source"
    assert calls == []


def test_real_parse_job_succeeds_on_the_v2_schema(database, object_store, tmp_path) -> None:
    """The legacy parse path still commits canonical text under jobs v2."""

    queue = JobQueue(database)
    processing = ProcessingService(database, object_store, queue=queue)
    source = tmp_path / "note.txt"
    content = "jobs v2 parse needle\n"
    source.write_bytes(content.encode("utf-8"))
    item = make_reference_item(database, source)

    job = queue.enqueue_item(item.id, now=NOW)
    assert job.item_revision == item.current_revision
    processed = processing.process_next(now=NOW + timedelta(seconds=1))

    assert processed is not None and processed.id == job.id
    assert processed.status is JobStatus.SUCCEEDED
    assert processed.progress == 100
    assert processed.error_code is None
    assert processed.item_revision == item.current_revision
    with database.read() as conn:
        document = conn.execute(
            "SELECT revision, canonical_text FROM documents WHERE item_id = ?",
            (item.id,),
        ).fetchone()
    assert document is not None
    assert int(document["revision"]) == item.current_revision
    assert str(document["canonical_text"]) == content


# ----------------------------------------------------------------------
# API boundary
# ----------------------------------------------------------------------
class _ListJobsStub:
    """Minimal ``InfoService`` surface ``ApplicationAPI.list_jobs`` uses."""

    def __init__(self, jobs: list[Job], items: dict[str, Item]) -> None:
        self._jobs = jobs
        self._items = items
        self.kwargs: dict[str, Any] = {}
        self.requested_item_ids: list[str] | None = None

    def list_jobs(self, **kwargs: Any) -> list[Job]:
        self.kwargs = kwargs
        return list(self._jobs)

    def items_by_ids(self, item_ids: list[str]) -> dict[str, Item]:
        self.requested_item_ids = list(item_ids)
        return {item_id: self._items[item_id] for item_id in item_ids}


def test_application_api_list_jobs_tolerates_global_jobs() -> None:
    """``list_jobs`` must not pass ``None`` item ids to the item lookup."""

    from infoworld.api.application import ApplicationAPI

    item = Item(
        id=str(uuid.uuid4()), title="任务中心条目", current_revision=2
    )
    item_job = Job(
        id=str(uuid.uuid4()),
        item_id=item.id,
        type=JobType.PARSE_DOCUMENT,
        status=JobStatus.QUEUED,
        idempotency_key=f"parse_document:{item.id}:r2",
        item_revision=2,
    )
    memory_job = Job(
        id=str(uuid.uuid4()),
        item_id=None,
        type=JobType.MEMORY_CLEANUP,
        status=JobStatus.QUEUED,
        idempotency_key="memory_cleanup:memory_global:global:memory-v1",
        subject_type=SUBJECT_MEMORY_GLOBAL,
        subject_id="global",
    )
    stub = _ListJobsStub([item_job, memory_job], {item.id: item})
    api = ApplicationAPI.__new__(ApplicationAPI)
    api._service = stub  # noqa: SLF001 - only the list_jobs path is exercised

    payload = ApplicationAPI.list_jobs(api, limit=10)

    assert stub.requested_item_ids == [item.id]
    assert stub.kwargs["limit"] == 10
    assert stub.kwargs["item_id"] is None
    assert payload["count"] == 2
    by_id = {entry["id"]: entry for entry in payload["jobs"]}

    global_entry = by_id[memory_job.id]
    assert global_entry["item_id"] is None
    assert global_entry["subject_type"] == SUBJECT_MEMORY_GLOBAL
    assert global_entry["subject_id"] == "global"
    assert global_entry["item_title"] is None
    assert global_entry["item_type"] is None

    item_entry = by_id[item_job.id]
    assert item_entry["item_id"] == item.id
    assert item_entry["subject_type"] == SUBJECT_ITEM
    assert item_entry["item_title"] == "任务中心条目"
    assert item_entry["item_type"] == item.primary_type.value


def test_memory_job_types_constant_covers_every_memory_type() -> None:
    assert MEMORY_JOB_TYPES == frozenset(
        {
            JobType.MEMORY_BOOTSTRAP,
            JobType.MEMORY_REBUILD,
            JobType.MEMORY_VERIFY,
            JobType.MEMORY_CLEANUP,
        }
    )
    assert JobType.PARSE_DOCUMENT not in MEMORY_JOB_TYPES
    assert JobType.EMBED_DOCUMENT not in MEMORY_JOB_TYPES
