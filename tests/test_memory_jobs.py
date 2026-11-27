"""Durable memory background jobs (bootstrap/rebuild/verify/cleanup)."""

from __future__ import annotations

import uuid
from datetime import datetime, timedelta, timezone

from infoworld.jobs import JobQueue, JobStatus
from infoworld.jobs.models import JobType
from infoworld.memory.jobs import (
    BOOTSTRAP,
    CLEANUP,
    REBUILD,
    VERIFY,
    run_memory_job,
)
from infoworld.memory.service import MemoryService
from infoworld.storage import Database, ObjectStore

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)


class _Clock:
    def __init__(self, value: datetime) -> None:
        self.value = value

    def __call__(self) -> datetime:
        return self.value


def _run_job(db, queue, memory, job_type: str):
    enqueued = queue.enqueue_memory(
        job_type, subject_id="global", algorithm_version="test-v1"
    )
    claimed = queue.claim_next()
    assert claimed is not None
    assert claimed.id == enqueued.job.id
    return run_memory_job(memory, claimed, NOW)


def _insert_item(
    db,
    *,
    title: str = "Note",
    category: str | None = "note",
    tags: str = '["work"]',
) -> str:
    item_id = str(uuid.uuid4())
    with db.transaction() as conn:
        conn.execute(
            "INSERT INTO items(id, title, primary_type, security_level, "
            "cloud_policy, current_revision, created_at, updated_at, category, "
            "tags_json) VALUES (?, ?, 'note', 'normal', 'local_only', 1, ?, ?, "
            "?, ?)",
            (item_id, title, "2026-11-01T00:00:00.000000+00:00",
             "2026-11-01T00:00:00.000000+00:00", category, tags),
        )
    return item_id


def test_bootstrap_job_builds_a_ready_snapshot(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    queue = JobQueue(db)
    memory = MemoryService(db, tmp_path, job_queue=queue, clock=_Clock(NOW))
    try:
        job = _run_job(db, queue, memory, BOOTSTRAP)
        assert job.status is JobStatus.SUCCEEDED
        assert job.error_code is None
        snapshot = memory.overview(read_mode="snapshot")
        assert snapshot["state"] == "ready"
        assert snapshot["read_mode"] == "snapshot"
    finally:
        db.close()


def test_rebuild_job_refreshes_snapshots(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    queue = JobQueue(db)
    memory = MemoryService(db, tmp_path, job_queue=queue, clock=_Clock(NOW))
    try:
        _insert_item(db)
        job = _run_job(db, queue, memory, REBUILD)
        assert job.status is JobStatus.SUCCEEDED
        status = memory.status()
        assert status["snapshots"]["ready_count"] >= 1
    finally:
        db.close()


def test_verify_job_records_existence_checks(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    queue = JobQueue(db)
    objects = ObjectStore(tmp_path / "objects")
    memory = MemoryService(
        db,
        tmp_path,
        object_store=objects,
        job_queue=queue,
        clock=_Clock(NOW),
    )
    try:
        item_id = _insert_item(db)
        stored = objects.put_bytes(b"hello world")
        missing_id = _insert_item(db, title="Missing")
        with db.transaction() as conn:
            conn.execute(
                "INSERT INTO assets(id, item_id, storage_mode, object_key, "
                "original_name, mime_type, size_bytes, sha256, created_at) "
                "VALUES (?, ?, 'managed', ?, 'a.txt', 'text/plain', ?, ?, ?)",
                (
                    str(uuid.uuid4()),
                    item_id,
                    stored.key,
                    stored.size_bytes,
                    stored.sha256,
                    "2026-11-01T00:00:00.000000+00:00",
                ),
            )
            conn.execute(
                "INSERT INTO assets(id, item_id, storage_mode, object_key, "
                "original_name, mime_type, size_bytes, sha256, created_at) "
                "VALUES (?, ?, 'managed', ?, 'b.txt', 'text/plain', 1, ?, ?)",
                (
                    str(uuid.uuid4()),
                    missing_id,
                    ObjectStore.key_for_sha256("b" * 64),
                    "b" * 64,
                    "2026-11-01T00:00:00.000000+00:00",
                ),
            )
        job = _run_job(db, queue, memory, VERIFY)
        assert job.status is JobStatus.SUCCEEDED
        with db.read() as conn:
            results = {
                str(row["item_id"]): str(row["result"])
                for row in conn.execute(
                    "SELECT item_id, result FROM memory_integrity_checks"
                ).fetchall()
            }
        assert results[item_id] == "ok"
        assert results[missing_id] == "missing"
        # Completeness consumes the fresh observations (no path probing there).
        completeness = memory.completeness(include_items=False)
        assert completeness["units"]["failed"] >= 1
    finally:
        db.close()


def test_cleanup_job_applies_retention(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    queue = JobQueue(db)
    memory = MemoryService(db, tmp_path, job_queue=queue, clock=_Clock(NOW))
    try:
        memory.update_settings(
            {"demand_collection_enabled": True, "event_retention_days": 1}
        )
        memory.record_event(
            action_id="old",
            event_type="search",
            occurred_at=NOW - timedelta(days=5),
        )
        memory.record_event(action_id="fresh", event_type="search")
        _run_job(db, queue, memory, BOOTSTRAP)
        job = _run_job(db, queue, memory, CLEANUP)
        assert job.status is JobStatus.SUCCEEDED
        with db.read() as conn:
            action_ids = {
                str(row["action_id"])
                for row in conn.execute(
                    "SELECT action_id FROM memory_events"
                ).fetchall()
            }
            audits = {
                str(row["operation"])
                for row in conn.execute(
                    "SELECT operation FROM memory_audit"
                ).fetchall()
            }
        assert action_ids == {"fresh"}
        assert "cleanup" in audits
    finally:
        db.close()


def test_verify_without_object_store_fails_closed(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    queue = JobQueue(db)
    memory = MemoryService(db, tmp_path, job_queue=queue, clock=_Clock(NOW))
    try:
        queue.enqueue_memory(VERIFY, subject_id="global", algorithm_version="x")
        claimed = queue.claim_next()
        assert claimed is not None
        job = run_memory_job(memory, claimed, NOW)
        assert job.status is JobStatus.FAILED
        assert job.error_code == "memory_disabled"
        assert job.attempts == 1
    finally:
        db.close()
