"""Integration tests: parse registered files into documents, FTS, and jobs."""

from __future__ import annotations

import hashlib
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest

from infoworld import InfoService
from infoworld.domain.enums import StorageMode
from infoworld.domain.models import Document
from infoworld.jobs import JobQueue, JobStatus, ProcessingService
from infoworld.parsing import (
    ParserCapabilities,
    ParserInput,
    ParserPlugin,
    ParserResult,
    ParsingError,
    build_default_registry,
)
from infoworld.storage import (
    Database,
    DocumentRepository,
    ObjectStore,
)

NOW = datetime(2026, 6, 1, 12, 0, 0, tzinfo=timezone.utc)


@dataclass
class Env:
    data_dir: Path
    service: InfoService
    database: Database
    store: ObjectStore
    queue: JobQueue
    processing: ProcessingService


@pytest.fixture
def env(tmp_path):
    data_dir = tmp_path / "data"
    service = InfoService(data_dir)
    database = Database(data_dir / "infoworld.db")
    store = ObjectStore(data_dir / "objects")
    queue = JobQueue(database)
    processing = ProcessingService(database, store, queue=queue)
    environment = Env(
        data_dir=data_dir,
        service=service,
        database=database,
        store=store,
        queue=queue,
        processing=processing,
    )
    try:
        yield environment
    finally:
        database.close()
        service.close()


def _write(path: Path, content: bytes | str) -> Path:
    if isinstance(content, str):
        content = content.encode("utf-8")
    path.write_bytes(content)
    return path


def _object_path(env: Env, item_id: str) -> Path:
    asset = env.service.get_item(item_id, include_deleted=True).assets[0]
    assert asset.object_key is not None
    return env.store.path_for(asset.object_key)


def _documents(env: Env, item_id: str):
    return list(env.service.get_item(item_id, include_deleted=True).documents)


def test_managed_text_file_is_parsed_and_searchable(env: Env, tmp_path) -> None:
    content = "InfoWorld managed needle 内容\nsecond line\n"
    source = _write(tmp_path / "note.txt", content)
    item = env.service.capture_file(source)
    job = env.processing.enqueue_item(item.id)
    assert job.status is JobStatus.QUEUED

    processed = env.processing.process_next()
    assert processed is not None
    assert processed.id == job.id
    assert processed.status is JobStatus.SUCCEEDED
    assert processed.progress == 100
    assert processed.attempts == 1
    assert processed.error_code is None
    assert processed.lease_expires_at is None

    detail = env.service.get_item(item.id)
    assert len(detail.documents) == 1
    document = detail.documents[0]
    assert document.revision == item.current_revision == 1
    assert document.parser_id == "builtin.text"
    assert document.parser_version == "1"
    assert document.canonical_text == content
    assert document.content_hash == hashlib.sha256(
        content.encode("utf-8")
    ).hexdigest()
    assert document.source_locator.startswith("object:")
    assert len(detail.revisions) == 1
    assert detail.sources[0].uri == str(source.resolve())

    hits = env.service.search("needle")
    assert [hit.item_id for hit in hits] == [item.id]
    assert env.processing.process_next() is None


def test_reference_text_file_is_read_without_modifying_source(
    env: Env, tmp_path
) -> None:
    content = "reference mode uniqueword\n"
    source = _write(tmp_path / "linked.txt", content)
    before = source.stat()
    item = env.service.capture_file(source, storage_mode=StorageMode.REFERENCE)

    env.processing.enqueue_item(item.id)
    processed = env.processing.process_next()

    assert processed is not None and processed.status is JobStatus.SUCCEEDED
    document = _documents(env, item.id)[0]
    assert document.canonical_text == content
    assert document.source_locator == "reference:linked.txt"
    assert env.service.get_item(item.id).assets[0].object_key is None
    assert source.read_bytes() == content.encode("utf-8")
    assert source.stat().st_mtime_ns == before.st_mtime_ns
    assert [hit.item_id for hit in env.service.search("uniqueword")] == [item.id]


def test_markdown_and_json_are_parsed_by_specific_plugins(
    env: Env, tmp_path
) -> None:
    markdown = _write(
        tmp_path / "plan.md",
        "# Roadmap\n\n## Phase one\n\nstrawberry milestone\n",
    )
    json_source = _write(
        tmp_path / "invoice.json",
        '{"total": 42, "vendor": "acme-unique"}\n',
    )
    markdown_item = env.service.capture_file(markdown)
    json_item = env.service.capture_file(json_source)
    env.processing.enqueue_item(markdown_item.id)
    env.processing.enqueue_item(json_item.id)

    processed = env.processing.run()
    assert len(processed) == 2
    assert all(job.status is JobStatus.SUCCEEDED for job in processed)

    markdown_document = _documents(env, markdown_item.id)[0]
    assert markdown_document.parser_id == "builtin.markdown"
    assert markdown_document.canonical_text.startswith("# Roadmap")

    json_document = _documents(env, json_item.id)[0]
    assert json_document.parser_id == "builtin.json"
    assert '"vendor": "acme-unique"' in json_document.canonical_text

    assert [hit.item_id for hit in env.service.search("strawberry")] == [
        markdown_item.id
    ]
    assert [hit.item_id for hit in env.service.search("acme-unique")] == [
        json_item.id
    ]
    assert env.processing.run() == []


def test_existing_core_text_is_skipped_without_duplicate_document(
    env: Env,
) -> None:
    item = env.service.capture_text("inline core text existingword")
    original_document = _documents(env, item.id)[0]
    assert original_document.parser_id == "core.text"

    job = env.processing.enqueue_item(item.id)
    processed = env.processing.process_next()
    assert processed is not None and processed.status is JobStatus.SUCCEEDED
    documents = _documents(env, item.id)
    assert len(documents) == 1
    assert documents[0].id == original_document.id
    assert len(env.service.get_item(item.id).revisions) == 1

    again = env.processing.enqueue_item(item.id)
    assert again.id == job.id
    assert env.processing.process_next() is None
    assert len(_documents(env, item.id)) == 1


def test_unsupported_binary_keeps_original_and_records_error(
    env: Env, tmp_path
) -> None:
    payload = b"\x00\x01\x02binary-needle\xff"
    source = _write(tmp_path / "blob.bin", payload)
    item = env.service.capture_file(source)
    env.processing.enqueue_item(item.id)

    processed = env.processing.process_next()
    assert processed is not None
    assert processed.status is JobStatus.FAILED
    assert processed.error_code == "unsupported_format"
    assert processed.error_message
    assert _documents(env, item.id) == []
    assert _object_path(env, item.id).read_bytes() == payload
    assert env.service.get_item(item.id).assets[0].size_bytes == len(payload)
    assert env.service.search("binary-needle") == []


def test_invalid_utf8_records_error_and_preserves_bytes(env: Env, tmp_path) -> None:
    payload = b"valid prefix \xc3\x28 broken"
    source = _write(tmp_path / "broken.txt", payload)
    item = env.service.capture_file(source)
    env.processing.enqueue_item(item.id)

    processed = env.processing.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "text_encoding_error"
    assert _documents(env, item.id) == []
    assert _object_path(env, item.id).read_bytes() == payload


def test_input_size_limit_keeps_original(env: Env, tmp_path) -> None:
    payload = b"x" * 64
    source = _write(tmp_path / "large.txt", payload)
    item = env.service.capture_file(source)
    small = ProcessingService(
        env.database, env.store, queue=env.queue, max_input_bytes=16
    )
    small.enqueue_item(item.id)

    processed = small.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "input_too_large"
    assert _documents(env, item.id) == []
    assert _object_path(env, item.id).read_bytes() == payload


def test_canonical_text_limit_keeps_original(env: Env, tmp_path) -> None:
    payload = b"0123456789"
    source = _write(tmp_path / "short.txt", payload)
    item = env.service.capture_file(source)
    tiny = ProcessingService(
        env.database, env.store, queue=env.queue, max_text_chars=5
    )
    tiny.enqueue_item(item.id)

    processed = tiny.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "text_too_large"
    assert _documents(env, item.id) == []
    assert _object_path(env, item.id).read_bytes() == payload


def test_crash_recovery_reclaims_lease_and_creates_one_document(
    env: Env, tmp_path
) -> None:
    source = _write(tmp_path / "crash.txt", "crashneedle survives\n")
    item = env.service.capture_file(source)
    job = env.queue.enqueue_item(item.id, now=NOW)

    claimed = env.queue.claim_next(now=NOW, lease_seconds=5)
    assert claimed is not None and claimed.id == job.id
    assert claimed.status is JobStatus.RUNNING

    assert env.processing.recover_expired_leases(now=NOW + timedelta(seconds=6)) == 1
    waiting = env.queue.get(job.id)
    assert waiting.status is JobStatus.RETRY_WAIT
    assert waiting.error_code == "lease_expired"

    recovered = env.processing.process_next(now=NOW + timedelta(seconds=7))
    assert recovered is not None and recovered.status is JobStatus.SUCCEEDED
    assert recovered.attempts == 2
    assert len(_documents(env, item.id)) == 1
    assert len(env.service.search("crashneedle")) == 1

    duplicate = env.processing.enqueue_item(item.id)
    assert duplicate.id == job.id
    assert env.processing.process_next(now=NOW + timedelta(seconds=8)) is None
    assert len(_documents(env, item.id)) == 1


def test_crash_after_document_commit_does_not_duplicate_or_overwrite(
    env: Env, tmp_path
) -> None:
    source = _write(tmp_path / "committed.txt", "new parse would overwrite\n")
    item = env.service.capture_file(source)
    job = env.queue.enqueue_item(item.id, now=NOW)
    claimed = env.queue.claim_next(now=NOW, lease_seconds=5)
    assert claimed is not None

    committed_text = "already committed derived text"
    document = Document(
        id="11111111-1111-1111-1111-111111111111",
        item_id=item.id,
        revision=1,
        canonical_text=committed_text,
        parser_id="core.text",
        parser_version="1",
        content_hash=hashlib.sha256(committed_text.encode("utf-8")).hexdigest(),
        created_at=NOW,
    )
    with env.database.transaction() as conn:
        DocumentRepository().add(conn, document, item_title=item.title)

    assert env.processing.recover_expired_leases(now=NOW + timedelta(seconds=6)) == 1
    recovered = env.processing.process_next(now=NOW + timedelta(seconds=7))
    assert recovered is not None and recovered.status is JobStatus.SUCCEEDED
    documents = _documents(env, item.id)
    assert len(documents) == 1
    assert documents[0].id == document.id
    assert documents[0].canonical_text == committed_text


def test_cancelled_job_is_not_processed(env: Env, tmp_path) -> None:
    source = _write(tmp_path / "cancelled.txt", "should not be indexed\n")
    item = env.service.capture_file(source)
    job = env.processing.enqueue_item(item.id)
    env.queue.cancel(job.id)

    assert env.processing.process_next() is None
    assert env.queue.get(job.id).status is JobStatus.CANCELLED
    assert _documents(env, item.id) == []


def test_cancelled_running_job_stops_before_document_commit(
    env: Env, tmp_path
) -> None:
    source = _write(tmp_path / "running.txt", "cancel before commit\n")
    item = env.service.capture_file(source)
    job = env.processing.enqueue_item(item.id)
    claimed = env.queue.claim_next()
    assert claimed is not None
    env.queue.cancel(job.id)

    result = env.processing.process_job(claimed)
    assert result.status is JobStatus.CANCELLED
    assert _documents(env, item.id) == []


def test_missing_reference_source_keeps_item(env: Env, tmp_path) -> None:
    source = _write(tmp_path / "gone.txt", "temporary\n")
    item = env.service.capture_file(source, storage_mode=StorageMode.REFERENCE)
    env.processing.enqueue_item(item.id)
    source.unlink()

    processed = env.processing.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "source_not_found"
    assert _documents(env, item.id) == []
    detail = env.service.get_item(item.id)
    assert detail.assets[0].storage_mode is StorageMode.REFERENCE


def test_secret_items_are_not_processed(env: Env, tmp_path) -> None:
    payload = b"super secret bytes"
    source = _write(tmp_path / "secret.txt", payload)
    item = env.service.capture_file(source)
    with env.database.transaction() as conn:
        conn.execute(
            "UPDATE items SET security_level = 'secret' WHERE id = ?",
            (item.id,),
        )
    env.processing.enqueue_item(item.id)

    processed = env.processing.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "secret_item_skipped"
    assert _documents(env, item.id) == []
    assert _object_path(env, item.id).read_bytes() == payload


def test_deleted_item_fails_without_losing_asset(env: Env, tmp_path) -> None:
    payload = b"deleted later"
    source = _write(tmp_path / "deleted.txt", payload)
    item = env.service.capture_file(source)
    env.processing.enqueue_item(item.id)
    with env.database.transaction() as conn:
        conn.execute(
            "UPDATE items SET deleted_at = ? WHERE id = ?",
            ("2026-06-01T12:00:00.000000+00:00", item.id),
        )

    processed = env.processing.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "item_deleted"
    assert _documents(env, item.id) == []
    assert _object_path(env, item.id).read_bytes() == payload
    assert (
        env.service.get_item(item.id, include_deleted=True).deleted_at is not None
    )


def test_missing_managed_object_is_diagnosed(env: Env, tmp_path) -> None:
    source = _write(tmp_path / "missing-object.txt", "bytes about to vanish")
    item = env.service.capture_file(source)
    object_path = _object_path(env, item.id)
    object_path.unlink()
    env.processing.enqueue_item(item.id)

    processed = env.processing.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "object_missing"
    assert _documents(env, item.id) == []


def test_reference_parsing_uses_only_that_items_recorded_source(
    env: Env, tmp_path
) -> None:
    source_a = _write(tmp_path / "a.txt", "alpha-only-token\n")
    source_b = _write(tmp_path / "b.txt", "beta-only-token\n")
    item_a = env.service.capture_file(
        source_a, storage_mode=StorageMode.REFERENCE
    )
    item_b = env.service.capture_file(
        source_b, storage_mode=StorageMode.REFERENCE
    )

    env.processing.enqueue_item(item_a.id)
    processed = env.processing.process_next()

    assert processed is not None and processed.status is JobStatus.SUCCEEDED
    assert "alpha-only-token" in _documents(env, item_a.id)[0].canonical_text
    assert _documents(env, item_b.id) == []
    assert env.service.search("beta-only-token") == []


def test_url_item_without_asset_fails_cleanly(env: Env) -> None:
    item = env.service.capture_url("https://example.com/article")
    env.processing.enqueue_item(item.id)

    processed = env.processing.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "no_source"
    # The failure happened after the job reported its first stage.
    assert processed.progress == 20
    assert _documents(env, item.id) == []
    assert env.service.get_item(item.id).sources[0].uri == (
        "https://example.com/article"
    )


def test_run_processes_high_priority_first(env: Env, tmp_path) -> None:
    low_path = _write(tmp_path / "low.txt", "low\n")
    high_path = _write(tmp_path / "high.txt", "high\n")
    low_item = env.service.capture_file(low_path)
    high_item = env.service.capture_file(high_path)
    low_job = env.processing.enqueue_item(low_item.id, priority=0)
    high_job = env.processing.enqueue_item(high_item.id, priority=100)

    processed = env.processing.run()
    assert [job.id for job in processed] == [high_job.id, low_job.id]
    assert all(job.status is JobStatus.SUCCEEDED for job in processed)


class _BadCodeParser(ParserPlugin):
    id = "test.bad-code"
    version = "1"
    capabilities = ParserCapabilities(
        extensions=frozenset({".bad"}), priority=100
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        raise ParsingError("plugin reported an invalid code", code="Bad Code")


def test_worker_records_a_failure_even_with_unconventional_error_code(
    env: Env, tmp_path
) -> None:
    source = _write(tmp_path / "input.bad", "content")
    item = env.service.capture_file(source)
    registry = build_default_registry()
    registry.register(_BadCodeParser())
    processing = ProcessingService(
        env.database, env.store, queue=env.queue, registry=registry
    )
    processing.enqueue_item(item.id)

    processed = processing.process_next()
    assert processed is not None and processed.status is JobStatus.FAILED
    assert processed.error_code == "processing_error"
    assert _documents(env, item.id) == []
