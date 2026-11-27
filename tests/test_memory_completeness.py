"""Tests for metric 2 (processing/availability completeness) and the
physical-integrity records it reads.

Every test builds its own ``tmp_path`` database with parameterised SQL so the
units can be mapped from authoritative rows (items/documents/chunks/jobs)
instead of from fixtures that fake the service.  The expected numbers follow
``docs/persistent-memory-design.md`` §7.
"""

from __future__ import annotations

import hashlib
import os
import struct
import uuid
from datetime import datetime, timedelta, timezone

import pytest

from infoworld.classification import CATEGORY_DOCUMENT, CATEGORY_NOTE
from infoworld.domain.errors import ValidationError
from infoworld.domain.validation import format_timestamp
from infoworld.jobs.repository import JobRepository
from infoworld.memory.completeness import (
    DEFAULT_ITEM_LIMIT,
    MAX_ITEM_LIMIT,
    CompletenessService,
)
from infoworld.memory.integrity import latest_checks, record_check
from infoworld.memory.timezones import resolve_time_zone
from infoworld.rag.settings import EmbeddingSettings, RagSettings, save_rag_settings
from infoworld.storage import Database

UTC = timezone.utc
NOW = datetime(2026, 6, 1, 12, 0, tzinfo=UTC)
TZ = resolve_time_zone("UTC")
#: An API-key env var that is never set, used to make the "remote" embedding
#: provider unavailable without any network access.
UNSET_EMBED_ENV = "INFOWORLD_TEST_SUITE_UNSET_EMBED_KEY"


@pytest.fixture(autouse=True)
def _without_embedding_key(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv(UNSET_EMBED_ENV, raising=False)
    assert os.environ.get(UNSET_EMBED_ENV) is None


# ---------------------------------------------------------------------------
# Fixtures helpers
# ---------------------------------------------------------------------------
def _new_id() -> str:
    return str(uuid.uuid4())


def _sha(text: str = "seed") -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def _ts(value: datetime) -> str:
    return format_timestamp(value)


def _open_db(tmp_path) -> Database:
    return Database(tmp_path / "db.sqlite")


def _completeness(db: Database, **kwargs) -> dict:
    service = CompletenessService(db)
    with db.read() as conn:
        return service.completeness(
            conn,
            as_of=kwargs.pop("as_of", NOW),
            time_zone=kwargs.pop("time_zone", TZ),
            **kwargs,
        )


def _items_by_id(result: dict) -> dict[str, dict]:
    return {item["item_id"]: item for item in result["items"]}


def _insert_item(
    conn,
    *,
    item_id: str | None = None,
    primary_type: str = "note",
    category: str | None = CATEGORY_NOTE,
    revision: int = 1,
    security: str = "normal",
    cloud: str = "local_only",
    created_at: datetime = NOW,
    deleted_at: str | None = None,
) -> str:
    canonical = _new_id() if item_id is None else item_id
    conn.execute(
        "INSERT INTO items("
        "id, title, primary_type, security_level, cloud_policy, "
        "current_revision, created_at, updated_at, category, tags_json, "
        "deleted_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, '[]', ?)",
        (
            canonical,
            "item",
            primary_type,
            security,
            cloud,
            revision,
            _ts(created_at),
            _ts(created_at),
            category,
            deleted_at,
        ),
    )
    return canonical


def _insert_source(conn, item_id: str, kind: str = "text") -> None:
    conn.execute(
        "INSERT INTO sources("
        "id, item_id, kind, uri_or_path, captured_at, metadata_json"
        ") VALUES (?, ?, ?, ?, ?, '{}')",
        (_new_id(), item_id, kind, f"inline:{item_id}", _ts(NOW)),
    )


def _insert_asset(conn, item_id: str, storage_mode: str = "inline") -> str:
    asset_id = _new_id()
    object_key = None
    if storage_mode == "managed":
        object_key = f"aa/bb/{_sha(item_id)}"
    conn.execute(
        "INSERT INTO assets("
        "id, item_id, storage_mode, object_key, original_name, mime_type, "
        "size_bytes, sha256, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (
            asset_id,
            item_id,
            storage_mode,
            object_key,
            "source.bin",
            "application/octet-stream",
            10,
            _sha(item_id),
            _ts(NOW),
        ),
    )
    return asset_id


def _insert_document(
    conn,
    item_id: str,
    *,
    revision: int = 1,
    text: str = "canonical text",
    with_fts: bool = True,
) -> str:
    document_id = _new_id()
    conn.execute(
        "INSERT INTO documents("
        "id, item_id, revision, canonical_text, parser_id, parser_version, "
        "content_hash, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        (
            document_id,
            item_id,
            revision,
            text,
            "test.parser",
            "1",
            _sha(text),
            _ts(NOW),
        ),
    )
    if with_fts:
        conn.execute(
            "INSERT INTO documents_fts(document_id, item_id, title, body) "
            "VALUES (?, ?, ?, ?)",
            (document_id, item_id, "item", text),
        )
    return document_id


def _insert_chunks(
    conn,
    item_id: str,
    document_id: str,
    *,
    generation: int,
    revision: int = 1,
    count: int = 2,
) -> list[str]:
    chunk_ids: list[str] = []
    for ordinal in range(count):
        chunk_id = _new_id()
        content = f"chunk {ordinal}"
        conn.execute(
            "INSERT INTO chunks("
            "id, document_id, item_id, revision, generation, ordinal, "
            "content, content_hash, char_start, char_end, chunker_version, "
            "created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                chunk_id,
                document_id,
                item_id,
                revision,
                generation,
                ordinal,
                content,
                _sha(content),
                ordinal,
                ordinal + 1,
                "test-chunker",
                _ts(NOW),
            ),
        )
        chunk_ids.append(chunk_id)
    return chunk_ids


def _insert_embedding(
    conn, chunk_id: str, item_id: str, *, generation: int
) -> None:
    vector = struct.pack("<4f", 0.1, 0.2, 0.3, 0.4)
    conn.execute(
        "INSERT INTO chunk_embeddings("
        "chunk_id, generation, item_id, dimensions, vector, content_hash, "
        "created_at) VALUES (?, ?, ?, 4, ?, ?, ?)",
        (chunk_id, generation, item_id, vector, _sha(chunk_id), _ts(NOW)),
    )


def _set_metadata(conn, key: str, value: str) -> None:
    conn.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (key, value),
    )


def _setup_index_generation(conn, *, generation: int = 1, status: str = "ready") -> int:
    conn.execute(
        "INSERT INTO index_generations("
        "generation, chunker_version, status, document_count, chunk_count, "
        "created_at, completed_at) VALUES (?, ?, ?, 0, 0, ?, ?)",
        (
            generation,
            "test-chunker",
            status,
            _ts(NOW),
            _ts(NOW) if status == "ready" else None,
        ),
    )
    _set_metadata(conn, "active_index_generation", str(generation))
    return generation


def _setup_embedding_generation(
    conn,
    *,
    generation: int = 1,
    index_generation: int = 1,
    status: str = "ready",
) -> int:
    conn.execute(
        "INSERT INTO embedding_generations("
        "generation, index_generation, provider_id, model, dimensions, status, "
        "chunk_count, created_at, completed_at) VALUES (?, ?, ?, ?, 4, ?, 0, ?, ?)",
        (
            generation,
            index_generation,
            "local_hashing",
            "test-model",
            status,
            _ts(NOW),
            _ts(NOW) if status == "ready" else None,
        ),
    )
    _set_metadata(conn, "active_embedding_generation", str(generation))
    return generation


def _disable_vector(conn) -> None:
    """Store an embedding provider that is configured but not usable."""

    save_rag_settings(
        conn,
        RagSettings(
            embedding=EmbeddingSettings(
                provider="openai_compatible",
                model="test-embed",
                dimensions=16,
                base_url="https://example.invalid/v1",
                api_key_env=UNSET_EMBED_ENV,
            )
        ),
    )


def _enable_vector(conn) -> None:
    """Store the offline default provider, which is always available."""

    save_rag_settings(
        conn, RagSettings(embedding=EmbeddingSettings(provider="local_hashing"))
    )


def _ensure_jobs_table(db: Database) -> None:
    JobRepository().ensure_schema(db)


def _insert_job(
    conn,
    *,
    item_id: str,
    job_type: str,
    status: str,
    revision: int | None = 1,
    error_code: str | None = None,
    key: str | None = None,
    created_at: datetime = NOW,
    stored_revision: int | None | str = "auto",
) -> str:
    """Insert one jobs-v2 row for an item subject.

    ``stored_revision`` defaults to ``revision``; pass ``None`` to simulate a
    legacy row that only carries the revision inside its idempotency key.
    """

    job_id = _new_id()
    idempotency_key = (
        key
        if key is not None
        else (
            f"{job_type}:{item_id}:r{revision}"
            if revision is not None
            else f"{job_type}:{item_id}:custom"
        )
    )
    if stored_revision == "auto":
        item_revision = revision
    else:
        item_revision = stored_revision
    completed = _ts(created_at + timedelta(minutes=1))
    conn.execute(
        "INSERT INTO jobs("
        "id, item_id, type, status, priority, idempotency_key, attempts, "
        "max_attempts, subject_type, subject_id, item_revision, progress, "
        "error_code, created_at, updated_at, started_at, finished_at"
        ") VALUES (?, ?, ?, ?, 0, ?, 0, 3, 'item', ?, ?, 0, ?, ?, ?, ?, ?)",
        (
            job_id,
            item_id,
            job_type,
            status,
            idempotency_key,
            item_id,
            item_revision,
            error_code,
            _ts(created_at),
            _ts(created_at),
            _ts(created_at),
            completed if status == "succeeded" else None,
        ),
    )
    return job_id


def _record_check(
    conn,
    *,
    item_id: str,
    asset_id: str | None = None,
    result: str = "ok",
    checked_at: datetime,
) -> str:
    return record_check(
        conn,
        item_id=item_id,
        asset_id=asset_id,
        result=result,
        checked_at=checked_at,
        now=NOW,
    )


# ---------------------------------------------------------------------------
# Empty / all-N/A
# ---------------------------------------------------------------------------
def test_empty_database_is_not_applicable(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        result = _completeness(db)
    finally:
        db.close()

    assert result["units"] == {
        "succeeded": 0,
        "pending": 0,
        "failed": 0,
        "unsupported": 0,
        "unknown": 0,
        "not_applicable": 0,
    }
    assert result["applicable_count"] == 0
    assert result["known_success_rate"] is None
    assert result["complete"] is False
    assert result["completion_state"] == "not_applicable"
    assert result["complete_item_count"] == 0
    assert result["eligible_item_count"] == 0
    assert result["items"] == []
    assert result["metadata_coverage"] == {
        "score": None,
        "applicable_required_fields": 0,
        "present_required_fields": 0,
        "state": "no_schema",
    }
    assert result["business_plan_completion"] is None
    assert result["expected_completion"] is None
    assert result["coverage"] == {
        "state": "full",
        "unknown_count": 0,
        "stale": False,
        "reasons": [],
    }
    assert result["algorithm_version"] == "completeness-v1"
    assert result["audience"] == "local"
    assert result["time_zone"] == "UTC"
    assert result["settings_hash"].startswith("sha256:")


# ---------------------------------------------------------------------------
# Single-item aggregates
# ---------------------------------------------------------------------------
def test_one_succeeded_and_one_unknown_is_not_complete(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "managed")
            _insert_document(conn, item_id)
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    assert result["units"] == {
        "succeeded": 3,
        "pending": 0,
        "failed": 0,
        "unsupported": 0,
        "unknown": 1,
        "not_applicable": 1,
    }
    assert result["applicable_count"] == 3
    assert result["known_success_rate"] == 1.0
    assert result["complete"] is False
    assert result["completion_state"] == "incomplete"
    assert result["coverage"] == {
        "state": "partial",
        "unknown_count": 1,
        "stale": False,
        "reasons": [{"code": "never_checked", "count": 1}],
    }
    assert result["eligible_item_count"] == 1
    assert result["complete_item_count"] == 0
    item = _items_by_id(result)[item_id]
    assert item["item_complete"] is False
    assert item["unknown_count"] == 1
    assert item["units"]["source_persisted"] == "unknown"
    detail = item["unit_details"]["source_persisted"]
    assert detail["record_exists"] is True
    assert detail["availability_state"] == "unknown"
    assert detail["checked_at"] is None
    assert detail["freshness"] == "never"


def test_unsupported_counts_in_the_semantic_denominator(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            item_id = _insert_item(conn, category=None)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            _insert_job(
                conn,
                item_id=item_id,
                job_type="parse_document",
                status="failed",
                revision=1,
                error_code="unsupported_format",
            )
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    assert result["units"]["succeeded"] == 1
    assert result["units"]["unsupported"] == 2
    assert result["units"]["unknown"] == 1
    assert result["applicable_count"] == 3
    assert result["known_success_rate"] == round(1 / 3, 6)
    item = _items_by_id(result)[item_id]
    assert item["units"]["source_persisted"] == "succeeded"
    assert item["units"]["canonical_text"] == "unsupported"
    assert item["units"]["fts"] == "unsupported"
    assert item["units"]["classification"] == "unknown"
    assert item["unit_details"]["canonical_text"]["error_code"] == "unsupported_format"
    assert item["unit_details"]["canonical_text"]["reason"] == "unsupported_format"


def test_archive_only_expectation_is_not_applicable(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            _insert_document(conn, item_id)
            _disable_vector(conn)
        result = _completeness(db, expectation="archive_only")
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["expectation"] == "archive_only"
    assert item["units"] == {
        "source_persisted": "succeeded",
        "canonical_text": "not_applicable",
        "classification": "not_applicable",
        "fts": "not_applicable",
        "vector": "not_applicable",
    }
    assert item["item_complete"] is True
    assert result["units"]["succeeded"] == 1
    assert result["units"]["not_applicable"] == 4
    assert result["applicable_count"] == 1
    assert result["known_success_rate"] == 1.0
    assert result["complete"] is True
    assert result["completion_state"] == "complete"
    assert result["complete_item_count"] == 1
    assert result["eligible_item_count"] == 1


# ---------------------------------------------------------------------------
# Design §7.6 worked example
# ---------------------------------------------------------------------------
def test_design_sample_micro_aggregation(tmp_path) -> None:
    """A/B semantic + C archive_only must give 7/8 with 2/3 complete items."""

    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            # A: inline note, fully processed, vector policy off.
            item_a = _insert_item(conn, created_at=NOW - timedelta(minutes=3))
            _insert_source(conn, item_a)
            _insert_asset(conn, item_a, "inline")
            _insert_document(conn, item_a, text="alpha")
            _insert_job(
                conn,
                item_id=item_a,
                job_type="parse_document",
                status="succeeded",
                revision=1,
            )
            # B: managed PDF whose only physical check is stale; FTS rebuild
            # is queued for the current revision.
            item_b = _insert_item(
                conn,
                primary_type="document",
                category=CATEGORY_DOCUMENT,
                created_at=NOW - timedelta(minutes=2),
            )
            _insert_source(conn, item_b, "file")
            asset_b = _insert_asset(conn, item_b, "managed")
            _insert_document(conn, item_b, text="beta", with_fts=False)
            _insert_job(
                conn,
                item_id=item_b,
                job_type="parse_document",
                status="queued",
                revision=1,
            )
            _record_check(
                conn,
                item_id=item_b,
                asset_id=asset_b,
                result="ok",
                checked_at=NOW - timedelta(days=30),
            )
            # C: unknown binary the user explicitly keeps archive_only; the
            # physical check is fresh.
            item_c = _insert_item(
                conn,
                primary_type="other",
                category=None,
                created_at=NOW - timedelta(minutes=1),
            )
            _insert_source(conn, item_c, "file")
            asset_c = _insert_asset(conn, item_c, "managed")
            _record_check(
                conn,
                item_id=item_c,
                asset_id=asset_c,
                result="ok",
                checked_at=NOW - timedelta(days=1),
            )
            _disable_vector(conn)
        result = _completeness(db, expectations={item_c: "archive_only"})
    finally:
        db.close()

    assert result["units"] == {
        "succeeded": 7,
        "pending": 1,
        "failed": 0,
        "unsupported": 0,
        "unknown": 1,
        "not_applicable": 6,
    }
    assert result["applicable_count"] == 8
    assert result["known_success_rate"] == 0.875
    assert result["complete"] is False
    assert result["completion_state"] == "incomplete"
    assert result["complete_item_count"] == 2
    assert result["eligible_item_count"] == 3
    assert result["coverage"]["state"] == "partial"
    assert result["coverage"]["unknown_count"] == 1
    assert result["coverage"]["stale"] is True
    assert result["coverage"]["reasons"] == [{"code": "stale_check", "count": 1}]

    items = _items_by_id(result)
    assert items[item_a]["item_complete"] is True
    assert items[item_b]["item_complete"] is False
    assert items[item_b]["units"]["fts"] == "pending"
    source_b = items[item_b]["unit_details"]["source_persisted"]
    assert source_b["freshness"] == "stale_check"
    assert items[item_c]["item_complete"] is True
    assert items[item_c]["expectation"] == "archive_only"
    assert items[item_c]["units"]["canonical_text"] == "not_applicable"


# ---------------------------------------------------------------------------
# Revision / capability binding
# ---------------------------------------------------------------------------
def test_historical_revision_success_does_not_mask_current_failure(
    tmp_path,
) -> None:
    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            item_id = _insert_item(conn, revision=2)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            # Revision 1 succeeded historically (document, FTS row, job).
            _insert_document(conn, item_id, revision=1, text="old text")
            _insert_job(
                conn,
                item_id=item_id,
                job_type="parse_document",
                status="succeeded",
                revision=1,
            )
            # Revision 2 failed: no document, failed parse job.
            _insert_job(
                conn,
                item_id=item_id,
                job_type="parse_document",
                status="failed",
                revision=2,
                error_code="parse_failed",
            )
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["canonical_text"] == "failed"
    assert item["units"]["fts"] == "failed"
    # Classification is independent and already recorded.
    assert item["units"]["classification"] == "succeeded"
    assert item["units"]["source_persisted"] == "succeeded"
    assert result["units"]["succeeded"] == 2
    assert result["units"]["failed"] == 2
    assert result["applicable_count"] == 4
    assert result["known_success_rate"] == 0.5
    assert item["unit_details"]["canonical_text"]["job_status"] == "failed"
    assert item["unit_details"]["canonical_text"]["reason"] == "job_failed"


def test_embed_success_does_not_mask_parse_failure(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            item_id = _insert_item(conn, category=None)
            _insert_source(conn, item_id, "file")
            asset_id = _insert_asset(conn, item_id, "managed")
            _record_check(
                conn,
                item_id=item_id,
                asset_id=asset_id,
                result="ok",
                checked_at=NOW - timedelta(hours=1),
            )
            _insert_job(
                conn,
                item_id=item_id,
                job_type="parse_document",
                status="failed",
                revision=1,
                error_code="parse_failed",
            )
            _insert_job(
                conn,
                item_id=item_id,
                job_type="embed_document",
                status="succeeded",
                revision=1,
            )
            _enable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["source_persisted"] == "succeeded"
    assert item["units"]["canonical_text"] == "failed"
    assert item["units"]["fts"] == "failed"
    assert item["units"]["classification"] == "unknown"
    # Vector evidence comes from its own job/generation, never from parse.
    assert item["units"]["vector"] == "pending"
    assert item["unit_details"]["vector"]["reason"] == "vector_index_not_built"
    assert result["units"]["succeeded"] == 1
    assert result["units"]["failed"] == 2
    assert result["units"]["pending"] == 1
    assert result["units"]["unknown"] == 1


def test_cancelled_job_is_pending_with_blocked_reason(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            item_id = _insert_item(conn, category=None)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            _insert_job(
                conn,
                item_id=item_id,
                job_type="parse_document",
                status="cancelled",
                revision=1,
            )
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["source_persisted"] == "succeeded"
    assert item["units"]["canonical_text"] == "pending"
    assert item["units"]["fts"] == "pending"
    assert item["units"]["classification"] == "unknown"
    assert item["unit_details"]["canonical_text"]["blocked_reason"] == "cancelled"
    assert item["unit_details"]["fts"]["blocked_reason"] == "cancelled"
    assert result["units"]["pending"] == 2
    assert result["units"]["succeeded"] == 1
    assert result["units"]["unknown"] == 1


def test_legacy_unbound_job_is_unknown(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            _insert_job(
                conn,
                item_id=item_id,
                job_type="parse_document",
                status="failed",
                revision=None,
                error_code="parse_failed",
                key="custom-key-without-revision",
            )
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    # An unbound legacy job cannot prove the current revision failed.
    assert item["units"]["canonical_text"] == "unknown"
    assert item["units"]["fts"] == "unknown"
    assert item["unit_details"]["canonical_text"]["reason"] == "legacy_job_unbound"
    assert result["coverage"]["state"] == "partial"


def test_default_idempotency_key_binds_a_legacy_job(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            # A row written before jobs v2 has no item_revision column value,
            # but the documented default key still proves the revision.
            _insert_job(
                conn,
                item_id=item_id,
                job_type="parse_document",
                status="queued",
                revision=1,
                stored_revision=None,
            )
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["canonical_text"] == "pending"
    assert item["units"]["fts"] == "pending"
    assert item["unit_details"]["canonical_text"]["job_status"] == "queued"


def test_unknown_category_is_unknown_not_succeeded(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn, category="not-a-known-category")
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            _insert_document(conn, item_id)
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["classification"] == "unknown"
    assert item["unit_details"]["classification"]["reason"] == "unknown_category"
    assert result["coverage"]["reasons"] == [
        {"code": "unknown_category", "count": 1}
    ]


# ---------------------------------------------------------------------------
# source_persisted freshness
# ---------------------------------------------------------------------------
def test_source_persisted_freshness_and_failures(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            fresh = _insert_item(conn, created_at=NOW - timedelta(minutes=4))
            _insert_source(conn, fresh, "file")
            fresh_asset = _insert_asset(conn, fresh, "managed")
            _insert_document(conn, fresh)
            _record_check(
                conn,
                item_id=fresh,
                asset_id=fresh_asset,
                result="ok",
                checked_at=NOW - timedelta(days=1),
            )

            stale = _insert_item(conn, created_at=NOW - timedelta(minutes=3))
            _insert_source(conn, stale, "file")
            stale_asset = _insert_asset(conn, stale, "reference")
            _insert_document(conn, stale)
            _record_check(
                conn,
                item_id=stale,
                asset_id=stale_asset,
                result="ok",
                checked_at=NOW - timedelta(days=10),
            )

            never = _insert_item(conn, created_at=NOW - timedelta(minutes=2))
            _insert_source(conn, never, "file")
            _insert_asset(conn, never, "managed")
            _insert_document(conn, never)

            missing = _insert_item(conn, created_at=NOW - timedelta(minutes=1))
            _insert_source(conn, missing, "file")
            missing_asset = _insert_asset(conn, missing, "managed")
            _insert_document(conn, missing)
            _record_check(
                conn,
                item_id=missing,
                asset_id=missing_asset,
                result="missing",
                checked_at=NOW - timedelta(hours=2),
            )
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    items = _items_by_id(result)
    assert items[fresh]["units"]["source_persisted"] == "succeeded"
    fresh_detail = items[fresh]["unit_details"]["source_persisted"]
    assert fresh_detail["freshness"] == "fresh"

    assert items[stale]["units"]["source_persisted"] == "unknown"
    stale_detail = items[stale]["unit_details"]["source_persisted"]
    assert stale_detail["freshness"] == "stale_check"
    assert stale_detail["checked_at"] is not None

    assert items[never]["units"]["source_persisted"] == "unknown"
    assert items[never]["unit_details"]["source_persisted"]["freshness"] == "never"

    assert items[missing]["units"]["source_persisted"] == "failed"
    assert (
        items[missing]["unit_details"]["source_persisted"]["availability_state"]
        == "failed"
    )
    assert items[missing]["unit_details"]["source_persisted"]["freshness"] == "fresh"

    assert result["coverage"] == {
        "state": "partial",
        "unknown_count": 2,
        "stale": True,
        "reasons": [
            {"code": "never_checked", "count": 1},
            {"code": "stale_check", "count": 1},
        ],
    }
    assert result["units"]["failed"] == 1
    assert result["units"]["unknown"] == 2


def test_verifier_error_is_unknown_but_fresh(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _insert_source(conn, item_id, "file")
            asset_id = _insert_asset(conn, item_id, "managed")
            _insert_document(conn, item_id)
            _record_check(
                conn,
                item_id=item_id,
                asset_id=asset_id,
                result="error",
                checked_at=NOW - timedelta(hours=1),
            )
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["source_persisted"] == "unknown"
    detail = item["unit_details"]["source_persisted"]
    assert detail["freshness"] == "fresh"
    assert detail["reason"] == "check_error"
    assert result["coverage"]["reasons"] == [{"code": "check_error", "count": 1}]


def test_text_capture_without_assets_is_persisted(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_document(conn, item_id, text="note body")
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["source_persisted"] == "succeeded"
    assert item["unit_details"]["source_persisted"]["record_exists"] is True
    # No parse job exists, but the canonical text is already stored.
    assert item["units"]["canonical_text"] == "succeeded"
    assert item["units"]["classification"] == "succeeded"
    assert item["units"]["fts"] == "succeeded"
    assert item["item_complete"] is True


def test_reference_asset_without_source_record_is_unknown(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            # A reference asset resolves its path through the source row, so a
            # missing source means the record cannot be claimed as persisted.
            _insert_asset(conn, item_id, "reference")
            _insert_document(conn, item_id)
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["source_persisted"] == "unknown"
    detail = item["unit_details"]["source_persisted"]
    assert detail["record_exists"] is False
    assert detail["reason"] == "no_source_record"
    assert detail["freshness"] == "never"


def test_item_without_source_record_is_unknown(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["source_persisted"] == "unknown"
    detail = item["unit_details"]["source_persisted"]
    assert detail["record_exists"] is False
    assert detail["reason"] == "no_source_record"


# ---------------------------------------------------------------------------
# Vector capability
# ---------------------------------------------------------------------------
def test_vector_disabled_is_not_applicable(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            _insert_document(conn, item_id)
            _disable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["vector"] == "not_applicable"
    assert item["unit_details"]["vector"]["reason"] == "vector_disabled"
    assert item["unit_details"]["vector"]["provider_available"] is False
    assert result["units"]["succeeded"] == 4
    assert result["units"]["not_applicable"] == 1
    assert result["known_success_rate"] == 1.0
    assert result["complete"] is True


def test_vector_enabled_requires_full_chunk_coverage(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        _ensure_jobs_table(db)
        with db.transaction() as conn:
            generation = _setup_index_generation(conn)
            _setup_embedding_generation(conn, index_generation=generation)

            partial_failed = _insert_item(conn, created_at=NOW - timedelta(minutes=3))
            _insert_source(conn, partial_failed)
            _insert_asset(conn, partial_failed, "inline")
            document_a = _insert_document(conn, partial_failed, text="a")
            chunks_a = _insert_chunks(
                conn, partial_failed, document_a, generation=generation
            )
            _insert_embedding(conn, chunks_a[0], partial_failed, generation=1)
            _insert_job(
                conn,
                item_id=partial_failed,
                job_type="embed_document",
                status="failed",
                revision=1,
                error_code="embedding_provider_error",
            )

            pending = _insert_item(conn, created_at=NOW - timedelta(minutes=2))
            _insert_source(conn, pending)
            _insert_asset(conn, pending, "inline")
            document_b = _insert_document(conn, pending, text="b")
            _insert_chunks(conn, pending, document_b, generation=generation)
            _insert_job(
                conn,
                item_id=pending,
                job_type="embed_document",
                status="queued",
                revision=1,
            )

            covered = _insert_item(conn, created_at=NOW - timedelta(minutes=1))
            _insert_source(conn, covered)
            _insert_asset(conn, covered, "inline")
            document_c = _insert_document(conn, covered, text="c")
            chunks_c = _insert_chunks(
                conn, covered, document_c, generation=generation
            )
            for chunk_id in chunks_c:
                _insert_embedding(conn, chunk_id, covered, generation=1)

            _enable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    items = _items_by_id(result)
    assert items[partial_failed]["units"]["vector"] == "failed"
    assert items[partial_failed]["unit_details"]["vector"]["chunk_count"] == 2
    assert items[partial_failed]["unit_details"]["vector"]["embedded_chunk_count"] == 1
    assert items[pending]["units"]["vector"] == "pending"
    assert items[covered]["units"]["vector"] == "succeeded"
    assert items[covered]["item_complete"] is True
    assert result["units"]["succeeded"] == 13
    assert result["units"]["failed"] == 1
    assert result["units"]["pending"] == 1
    assert result["applicable_count"] == 15
    assert result["known_success_rate"] == round(13 / 15, 6)
    assert result["complete"] is False
    assert result["complete_item_count"] == 1
    assert result["eligible_item_count"] == 3


def test_vector_generation_from_old_chunk_generation_is_pending(
    tmp_path,
) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            _setup_index_generation(conn, generation=2)
            _setup_embedding_generation(
                conn, generation=1, index_generation=1
            )
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            _insert_document(conn, item_id)
            _enable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["vector"] == "pending"
    assert item["unit_details"]["vector"]["reason"] == "embedding_generation_stale"


def test_failed_embedding_generation_marks_vector_failed(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            generation = _setup_index_generation(conn)
            _setup_embedding_generation(
                conn, index_generation=generation, status="failed"
            )
            item_id = _insert_item(conn)
            _insert_source(conn, item_id)
            _insert_asset(conn, item_id, "inline")
            document_id = _insert_document(conn, item_id)
            _insert_chunks(conn, item_id, document_id, generation=generation)
            _enable_vector(conn)
        result = _completeness(db)
    finally:
        db.close()

    item = _items_by_id(result)[item_id]
    assert item["units"]["vector"] == "failed"
    detail = item["unit_details"]["vector"]
    assert detail["reason"] == "embedding_generation_failed"
    assert detail["embedding_generation_status"] == "failed"


# ---------------------------------------------------------------------------
# Scope, detail limit and validation
# ---------------------------------------------------------------------------
def test_limit_only_bounds_details_not_aggregates(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            item_ids = []
            for index in range(5):
                item_id = _insert_item(
                    conn, created_at=NOW - timedelta(minutes=5 - index)
                )
                _insert_source(conn, item_id)
                _insert_asset(conn, item_id, "inline")
                _insert_document(conn, item_id, text=f"note {index}")
                item_ids.append(item_id)
            _disable_vector(conn)
        limited = _completeness(db, limit=2)
        disabled_items = _completeness(db, include_items=False)
        zero = _completeness(db, limit=0)
        default_limit = _completeness(db)
    finally:
        db.close()

    assert [item["item_id"] for item in limited["items"]] == list(
        reversed(item_ids)
    )[:2]
    for result in (limited, disabled_items, zero):
        assert result["units"]["succeeded"] == 20
        assert result["units"]["not_applicable"] == 5
        assert result["applicable_count"] == 20
        assert result["known_success_rate"] == 1.0
        assert result["complete"] is True
        assert result["complete_item_count"] == 5
        assert result["eligible_item_count"] == 5
    assert disabled_items["items"] == []
    assert zero["items"] == []
    assert len(default_limit["items"]) == 5


def test_cloud_audience_recomputes_scope(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            normal_local = _insert_item(conn, created_at=NOW - timedelta(minutes=5))
            cloud_allowed = _insert_item(
                conn, cloud="cloud_allowed", created_at=NOW - timedelta(minutes=4)
            )
            private_local = _insert_item(
                conn, security="private", created_at=NOW - timedelta(minutes=3)
            )
            secret = _insert_item(
                conn, security="secret", created_at=NOW - timedelta(minutes=2)
            )
            deleted = _insert_item(
                conn,
                created_at=NOW - timedelta(minutes=1),
                deleted_at=_ts(NOW),
            )
            for item_id in (
                normal_local,
                cloud_allowed,
                private_local,
                secret,
                deleted,
            ):
                _insert_source(conn, item_id)
                _insert_asset(conn, item_id, "inline")
                _insert_document(conn, item_id, text=f"note {item_id}")
            _disable_vector(conn)
        local = _completeness(db)
        cloud = _completeness(db, audience="cloud")
    finally:
        db.close()

    local_ids = {item["item_id"] for item in local["items"]}
    assert local_ids == {normal_local, cloud_allowed, private_local}
    assert local["audience"] == "local"
    assert local["units"]["succeeded"] == 12
    assert local["complete_item_count"] == 3

    cloud_ids = {item["item_id"] for item in cloud["items"]}
    assert cloud_ids == {cloud_allowed}
    assert cloud["audience"] == "cloud"
    assert cloud["units"]["succeeded"] == 4
    assert cloud["complete_item_count"] == 1


def test_arguments_are_validated(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        service = CompletenessService(db)
        with db.read() as conn:
            with pytest.raises(ValidationError):
                service.completeness(
                    conn, as_of=NOW, time_zone=TZ, expectation="everything"
                )
            with pytest.raises(ValidationError):
                service.completeness(
                    conn, as_of=NOW, time_zone=TZ, limit=MAX_ITEM_LIMIT + 1
                )
            with pytest.raises(ValidationError):
                service.completeness(conn, as_of=NOW, time_zone=TZ, limit=True)
            with pytest.raises(ValidationError):
                service.completeness(
                    conn, as_of=NOW, time_zone=TZ, audience="everyone"
                )
            with pytest.raises(ValidationError):
                service.completeness(
                    conn, as_of=NOW, time_zone=TZ, include_items="yes"
                )
            with pytest.raises(ValidationError):
                service.completeness(
                    conn,
                    as_of=NOW,
                    time_zone=TZ,
                    expectations={"not-a-uuid": "semantic"},
                )
            with pytest.raises(TypeError):
                service.completeness(conn, as_of=NOW, time_zone="UTC")
            with pytest.raises(ValidationError):
                service.completeness(conn, as_of=NOW.replace(tzinfo=None), time_zone=TZ)
            with pytest.raises(TypeError):
                CompletenessService("not-a-database")
            with pytest.raises(TypeError):
                service.completeness("not-a-connection", as_of=NOW, time_zone=TZ)
    finally:
        db.close()
    assert DEFAULT_ITEM_LIMIT == 200
    assert MAX_ITEM_LIMIT == 1000


# ---------------------------------------------------------------------------
# Integrity record helpers
# ---------------------------------------------------------------------------
def test_record_check_and_latest_checks(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            first = _insert_item(conn)
            second = _insert_item(conn)
            first_asset = _insert_asset(conn, first, "managed")
            newer_asset = _insert_asset(conn, first, "reference")
            record_check(
                conn,
                item_id=first,
                asset_id=first_asset,
                result="ok",
                checked_at=NOW - timedelta(days=2),
                now=NOW,
            )
            newest = record_check(
                conn,
                item_id=first,
                asset_id=newer_asset,
                result="missing",
                checked_at=NOW - timedelta(hours=1),
                now=NOW,
            )
            checks = latest_checks(conn, [first, second, first])
        assert set(checks) == {first}
        assert checks[first]["result"] == "missing"
        assert checks[first]["asset_id"] == newer_asset
        assert checks[first]["checked_at"] == NOW - timedelta(hours=1)
        assert latest_checks(conn, []) == {}
        # The row was actually persisted with the caller's observation time.
        with db.read() as conn:
            row = conn.execute(
                "SELECT result, checked_at FROM memory_integrity_checks "
                "WHERE id = ?",
                (newest,),
            ).fetchone()
        assert row is not None
        assert row["result"] == "missing"
        assert row["checked_at"] == _ts(NOW - timedelta(hours=1))
    finally:
        db.close()


def test_record_check_rejects_invalid_input(tmp_path) -> None:
    db = _open_db(tmp_path)
    try:
        with db.transaction() as conn:
            first = _insert_item(conn)
            second = _insert_item(conn)
            other_asset = _insert_asset(conn, second, "managed")
            with pytest.raises(ValidationError):
                record_check(
                    conn,
                    item_id=first,
                    result="perfect",
                    checked_at=NOW,
                )
            with pytest.raises(ValidationError):
                record_check(
                    conn,
                    item_id=first,
                    asset_id=other_asset,
                    result="ok",
                    checked_at=NOW,
                )
            with pytest.raises(ValidationError):
                record_check(
                    conn,
                    item_id=first,
                    result="ok",
                    checked_at=NOW.replace(tzinfo=None),
                )
            with pytest.raises(ValidationError):
                latest_checks(conn, ["not-a-uuid"])
    finally:
        db.close()
