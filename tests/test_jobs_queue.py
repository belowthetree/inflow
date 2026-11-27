"""Tests for the durable job model, schema, idempotency, and state machine."""

from __future__ import annotations

import uuid
from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.enums import SecurityLevel
from infoworld.domain.errors import ItemNotFoundError, ValidationError
from infoworld.domain.models import Item
from infoworld.jobs import (
    JOB_SCHEMA_VERSION,
    JobNotFoundError,
    JobQueue,
    JobStateError,
    JobStatus,
    JobType,
)
from infoworld.storage import Database, ItemRepository, SCHEMA_VERSION

NOW = datetime(2026, 6, 1, 12, 0, 0, tzinfo=timezone.utc)


@pytest.fixture
def database(tmp_path):
    db = Database(tmp_path / "infoworld.db")
    try:
        yield db
    finally:
        db.close()


@pytest.fixture
def queue(database):
    return JobQueue(database, retry_base_seconds=10, max_retry_seconds=100)


def make_item(
    database: Database,
    *,
    security_level: SecurityLevel = SecurityLevel.NORMAL,
    deleted: bool = False,
    revision: int = 1,
) -> Item:
    item = Item(
        id=str(uuid.uuid4()),
        title="Queue test item",
        security_level=security_level,
        current_revision=revision,
        deleted_at=NOW if deleted else None,
    )
    with database.transaction() as conn:
        ItemRepository().insert(conn, item)
    return item


def test_jobs_schema_is_independent_and_idempotent(database) -> None:
    queue = JobQueue(database)
    assert database.schema_version == SCHEMA_VERSION
    assert queue.job_schema_version == JOB_SCHEMA_VERSION

    with database.read() as conn:
        tables = {
            row["name"]
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            )
        }
        version = conn.execute(
            "SELECT value FROM job_metadata WHERE key = 'schema_version'"
        ).fetchone()["value"]
    assert {"items", "documents", "jobs", "job_metadata"} <= tables
    assert version == str(JOB_SCHEMA_VERSION)

    reopened = JobQueue(database)
    assert reopened.job_schema_version == JOB_SCHEMA_VERSION
    with database.read() as conn:
        assert conn.execute("SELECT COUNT(*) FROM job_metadata").fetchone()[0] == 2


def test_enqueue_is_idempotent(database, queue) -> None:
    item = make_item(database)
    first = queue.enqueue(item.id, now=NOW)
    second = queue.enqueue(item.id, now=NOW + timedelta(minutes=1))

    assert first.created is True
    assert second.created is False
    assert first.job.id == second.job.id
    assert second.job.status is JobStatus.QUEUED
    assert queue.count() == 1
    assert queue.count(status=JobStatus.QUEUED) == 1
    assert queue.list_jobs(item_id=item.id)[0].id == first.job.id


def test_default_key_records_item_type_and_revision(database, queue) -> None:
    item = make_item(database, revision=3)
    job = queue.enqueue_item(item.id, now=NOW)
    assert job.idempotency_key == f"parse_document:{item.id}:r3"
    assert job.type is JobType.PARSE_DOCUMENT
    assert job.max_attempts == 3
    assert job.progress == 0


def test_enqueue_requires_a_registered_live_item(database, queue) -> None:
    with pytest.raises(ItemNotFoundError):
        queue.enqueue_item(str(uuid.uuid4()), now=NOW)
    deleted = make_item(database, deleted=True)
    with pytest.raises(ItemNotFoundError):
        queue.enqueue_item(deleted.id, now=NOW)


def test_idempotency_key_collision_across_items_is_rejected(database, queue) -> None:
    first = make_item(database)
    second = make_item(database)
    queue.enqueue(first.id, idempotency_key="shared", now=NOW)
    with pytest.raises(JobStateError) as caught:
        queue.enqueue(second.id, idempotency_key="shared", now=NOW)
    assert caught.value.code == "job_state_error"
    assert caught.value.details["existing_item_id"] == first.id


def test_claim_priority_order_and_attempt_accounting(database, queue) -> None:
    item = make_item(database)
    low = queue.enqueue(item.id, priority=0, idempotency_key="low", now=NOW).job
    high = queue.enqueue(item.id, priority=50, idempotency_key="high", now=NOW).job
    middle = queue.enqueue(
        item.id, priority=10, idempotency_key="middle", now=NOW
    ).job

    claimed = queue.claim_next(now=NOW, lease_seconds=30)
    assert claimed is not None and claimed.id == high.id
    assert claimed.status is JobStatus.RUNNING
    assert claimed.attempts == 1
    assert claimed.started_at == NOW
    assert claimed.lease_expires_at == NOW + timedelta(seconds=30)

    assert queue.claim_next(now=NOW).id == middle.id
    assert queue.claim_next(now=NOW).id == low.id
    assert queue.claim_next(now=NOW) is None


def test_claim_respects_retry_schedule(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    claimed = queue.claim_next(now=NOW)
    assert claimed is not None
    waiting = queue.fail(
        job.id,
        error_code="transient_failure",
        message="try later",
        retryable=True,
        retry_delay_seconds=100,
        now=NOW,
    )
    assert waiting.status is JobStatus.RETRY_WAIT
    assert waiting.next_attempt_at == NOW + timedelta(seconds=100)
    assert waiting.lease_expires_at is None
    assert waiting.error_code == "transient_failure"
    assert queue.claim_next(now=NOW + timedelta(seconds=99)) is None

    reclaimed = queue.claim_next(now=NOW + timedelta(seconds=100))
    assert reclaimed is not None
    assert reclaimed.id == job.id
    assert reclaimed.status is JobStatus.RUNNING
    assert reclaimed.attempts == 2
    assert reclaimed.error_code is None


def test_retry_then_exhaustion_marks_failed(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    with database.transaction() as conn:
        conn.execute("UPDATE jobs SET max_attempts = 2 WHERE id = ?", (job.id,))

    queue.claim_next(now=NOW)
    first = queue.fail(
        job.id,
        error_code="transient_failure",
        retryable=True,
        retry_delay_seconds=0,
        now=NOW,
    )
    assert first.status is JobStatus.RETRY_WAIT
    assert first.attempts == 1

    queue.claim_next(now=NOW)
    final = queue.fail(
        job.id,
        error_code="transient_failure",
        retryable=True,
        retry_delay_seconds=0,
        now=NOW,
    )
    assert final.status is JobStatus.FAILED
    assert final.attempts == 2
    assert final.lease_expires_at is None
    assert final.finished_at is not None
    assert queue.claim_next(now=NOW) is None


def test_non_retryable_failure_is_terminal(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    queue.claim_next(now=NOW)
    failed = queue.fail(
        job.id, error_code="unsupported_format", retryable=False, now=NOW
    )
    assert failed.status is JobStatus.FAILED
    assert failed.finished_at == NOW
    assert failed.progress == 0


def test_state_transition_guards(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)

    with pytest.raises(JobStateError):
        queue.succeed(job.id, now=NOW)
    with pytest.raises(JobStateError):
        queue.fail(job.id, error_code="nope", now=NOW)
    with pytest.raises(JobStateError):
        queue.update_progress(job.id, 10, now=NOW)
    with pytest.raises(JobStateError):
        queue.renew_lease(job.id, now=NOW)

    queue.claim_next(now=NOW)
    assert queue.succeed(job.id, now=NOW).status is JobStatus.SUCCEEDED
    assert queue.succeed(job.id, now=NOW).status is JobStatus.SUCCEEDED
    with pytest.raises(JobStateError):
        queue.fail(job.id, error_code="late", now=NOW)
    with pytest.raises(JobStateError):
        queue.cancel(job.id, now=NOW)
    with pytest.raises(JobStateError):
        queue.retry(job.id, now=NOW)


def test_cancel_and_retry_cancelled_job(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)

    cancelled = queue.cancel(job.id, now=NOW)
    assert cancelled.status is JobStatus.CANCELLED
    assert cancelled.finished_at == NOW
    assert queue.claim_next(now=NOW) is None
    assert queue.cancel(job.id, now=NOW).status is JobStatus.CANCELLED

    retried = queue.retry(job.id, now=NOW)
    assert retried.status is JobStatus.QUEUED
    assert retried.attempts == 0
    assert retried.finished_at is None
    assert queue.claim_next(now=NOW).id == job.id


def test_cancel_running_job(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    queue.claim_next(now=NOW)
    cancelled = queue.cancel(job.id, now=NOW)
    assert cancelled.status is JobStatus.CANCELLED
    assert cancelled.lease_expires_at is None
    with pytest.raises(JobStateError):
        queue.succeed(job.id, now=NOW)


def test_retry_resets_attempts_and_errors(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    queue.claim_next(now=NOW)
    failed = queue.fail(
        job.id, error_code="permanent", message="bad", retryable=False, now=NOW
    )
    assert failed.attempts == 1
    retried = queue.retry(job.id, now=NOW)
    assert retried.status is JobStatus.QUEUED
    assert retried.attempts == 0
    assert retried.error_code is None
    assert retried.error_message is None
    assert retried.progress == 0
    assert queue.claim_next(now=NOW).attempts == 1


def test_expired_lease_is_recovered_then_exhausted(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue(item.id, max_attempts=2, now=NOW).job
    claimed = queue.claim_next(now=NOW, lease_seconds=10)
    assert claimed is not None

    assert queue.reclaim_expired_leases(now=NOW + timedelta(seconds=9)) == 0
    assert queue.reclaim_expired_leases(now=NOW + timedelta(seconds=10)) == 1
    waiting = queue.get(job.id)
    assert waiting.status is JobStatus.RETRY_WAIT
    assert waiting.error_code == "lease_expired"
    assert waiting.lease_expires_at is None
    assert waiting.next_attempt_at == NOW + timedelta(seconds=10)

    reclaimed = queue.claim_next(now=NOW + timedelta(seconds=10), lease_seconds=10)
    assert reclaimed is not None and reclaimed.attempts == 2
    assert queue.reclaim_expired_leases(now=NOW + timedelta(seconds=20)) == 1
    failed = queue.get(job.id)
    assert failed.status is JobStatus.FAILED
    assert failed.finished_at is not None
    assert queue.claim_next(now=NOW + timedelta(seconds=31)) is None


def test_reclaim_ignores_live_and_terminal_jobs(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    queue.claim_next(now=NOW, lease_seconds=60)
    assert queue.reclaim_expired_leases(now=NOW + timedelta(seconds=10)) == 0
    assert queue.get(job.id).status is JobStatus.RUNNING

    queue.succeed(job.id, now=NOW + timedelta(seconds=11))
    assert queue.reclaim_expired_leases(now=NOW + timedelta(days=1)) == 0
    assert queue.get(job.id).status is JobStatus.SUCCEEDED


def test_progress_and_lease_renewal(database, queue) -> None:
    item = make_item(database)
    job = queue.enqueue_item(item.id, now=NOW)
    queue.claim_next(now=NOW, lease_seconds=10)

    progressed = queue.update_progress(job.id, 40, now=NOW + timedelta(seconds=1))
    assert progressed.progress == 40
    renewed = queue.renew_lease(
        job.id, lease_seconds=120, now=NOW + timedelta(seconds=2)
    )
    assert renewed.lease_expires_at == NOW + timedelta(seconds=122)
    assert queue.reclaim_expired_leases(now=NOW + timedelta(seconds=100)) == 0

    with pytest.raises(ValidationError):
        queue.update_progress(job.id, 101, now=NOW)
    with pytest.raises(ValidationError):
        queue.update_progress(job.id, -1, now=NOW)


def test_list_count_and_job_lookup(database, queue) -> None:
    item = make_item(database)
    first = queue.enqueue(
        item.id, priority=10, idempotency_key="a", now=NOW
    ).job
    second = queue.enqueue(item.id, idempotency_key="b", now=NOW).job
    queue.claim_next(now=NOW)

    running = queue.list_jobs(status=JobStatus.RUNNING)
    assert [job.id for job in running] == [first.id]
    assert {job.id for job in queue.list_jobs(item_id=item.id)} == {
        first.id,
        second.id,
    }
    assert queue.count(status=JobStatus.RUNNING) == 1
    assert queue.count(item_id=item.id) == 2
    assert queue.get(first.id).id == first.id
    assert queue.find(second.id).id == second.id
    with pytest.raises(JobNotFoundError):
        queue.get(str(uuid.uuid4()))
    assert queue.find(str(uuid.uuid4())) is None


def test_invalid_arguments_are_rejected(database, queue) -> None:
    item = make_item(database)
    with pytest.raises(ValidationError):
        queue.enqueue(item.id, priority=5000)
    with pytest.raises(ValidationError):
        queue.enqueue(item.id, max_attempts=0)
    with pytest.raises(ValidationError):
        queue.claim_next(lease_seconds=0)
    with pytest.raises(ValidationError):
        queue.enqueue(item.id, idempotency_key="   ")
    job = queue.enqueue_item(item.id, now=NOW)
    queue.claim_next(now=NOW)
    with pytest.raises(ValidationError):
        queue.fail(job.id, error_code="Bad Code", now=NOW)


def test_enqueue_participates_in_an_outer_capture_transaction(database) -> None:
    """The main service can enqueue in the same transaction that inserts an item."""

    queue = JobQueue(database)
    item = Item(id=str(uuid.uuid4()), title="Outbox item")
    with database.transaction() as conn:
        ItemRepository().insert(conn, item)
        result = queue.enqueue(item.id, now=NOW)
    assert result.created is True
    assert queue.get(result.job.id).status is JobStatus.QUEUED

    rolled_back = Item(id=str(uuid.uuid4()), title="Rolled back item")
    with pytest.raises(RuntimeError):
        with database.transaction() as conn:
            ItemRepository().insert(conn, rolled_back)
            queue.enqueue(rolled_back.id, now=NOW)
            raise RuntimeError("capture failed")
    assert queue.count(item_id=rolled_back.id) == 0
    with database.read() as conn:
        assert ItemRepository().get(conn, rolled_back.id) is None


def test_jobs_persist_across_connection_reopen(tmp_path) -> None:
    path = tmp_path / "infoworld.db"
    database = Database(path)
    try:
        item = make_item(database)
        queue = JobQueue(database)
        job = queue.enqueue_item(item.id, now=NOW)
    finally:
        database.close()

    reopened = Database(path)
    try:
        queue = JobQueue(reopened)
        loaded = queue.get(job.id)
        assert loaded.idempotency_key == job.idempotency_key
        assert loaded.status is JobStatus.QUEUED
        assert queue.claim_next(now=NOW).id == job.id
    finally:
        reopened.close()
