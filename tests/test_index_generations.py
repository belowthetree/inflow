"""Integration tests for structured chunks and index generations."""

from __future__ import annotations

import hashlib
import sqlite3

from infoworld.domain import Document, Item
from infoworld.domain.validation import format_timestamp, utc_now
from infoworld.services import InfoService
from infoworld.storage import Database, DocumentRepository, ItemRepository
from infoworld.storage.database import (
    _FTS_TRIGRAM,
    _FTS_UNICODE61,
    _SCHEMA_V1_TABLES,
)


def test_capture_creates_chunks_and_search_uses_them(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        text = (
            "# 第一章\n\n"
            + "背景介绍。" * 100
            + "\n\n# 第二章\n\n"
            + "重要结论 uniquechunkneedle 出现在后续分块。"
        )
        item = service.capture_text(text, title="分块测试")

        status = service.index_status()
        assert status["active_generation"] == 1
        assert status["status"] == "ready"
        assert status["chunker_version"] == "1"
        assert status["document_count"] == 1
        assert status["chunk_count"] >= 2

        hits = service.search("uniquechunkneedle")
        assert [hit.item_id for hit in hits] == [item.id]
        assert "uniquechunkneedle" in hits[0].snippet

        # Short CJK terms use the bound LIKE fallback over chunks.
        chinese = service.search("结论")
        assert [hit.item_id for hit in chinese] == [item.id]
        assert "结论" in chinese[0].snippet
    finally:
        service.close()


def test_classification_is_refreshed_after_file_parsing(tmp_path) -> None:
    source = tmp_path / "会议纪要.txt"
    source.write_text("会议纪要\n\n预算与合同需要确认。", encoding="utf-8")
    service = InfoService(tmp_path / "data")
    try:
        item = service.capture_file(source)
        assert item.category == "文档"
        assert "会议" in item.tags

        service.enqueue_item(item.id)
        processed = service.process_jobs()
        assert processed[0].status.value == "succeeded"

        detail = service.get_item(item.id)
        assert "会议" in detail.item.tags
        assert "预算" in detail.item.tags
        assert "合同" in detail.item.tags
        assert service.index_status()["chunk_count"] >= 1
        assert [hit.item_id for hit in service.search("预算")] == [item.id]
    finally:
        service.close()


def test_chunker_version_change_rebuilds_a_new_generation(tmp_path) -> None:
    data_dir = tmp_path / "data"
    first = InfoService(data_dir)
    item = first.capture_text("generationneedle 第一代索引", title="代际")
    first_generation = first.index_status()["active_generation"]
    first.close()

    second = InfoService(data_dir, chunker_version="2")
    try:
        status = second.index_status()
        assert status["chunker_version"] == "2"
        assert status["active_generation"] > first_generation
        assert status["status"] == "ready"
        assert status["document_count"] == 1
        assert [hit.item_id for hit in second.search("generationneedle")] == [
            item.id
        ]

        rebuilt = second.rebuild_index()
        assert rebuilt["active_generation"] > status["active_generation"]
        assert rebuilt["status"] == "ready"
        assert [hit.item_id for hit in second.search("generationneedle")] == [
            item.id
        ]
    finally:
        second.close()


def test_search_ignores_chunks_from_an_older_item_revision(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        item = service.capture_text("oldrevisionneedle 旧正文", title="修订")
        assert [hit.item_id for hit in service.search("oldrevisionneedle")] == [
            item.id
        ]

        now = utc_now()
        with service._db.transaction() as conn:  # noqa: SLF001 - targeted migration test
            conn.execute(
                "UPDATE items SET current_revision = 2, updated_at = ? WHERE id = ?",
                (format_timestamp(now), item.id),
            )
        assert service.search("oldrevisionneedle") == []
    finally:
        service.close()


def test_v1_database_migrates_and_backfills_chunks(tmp_path) -> None:
    path = tmp_path / "infoworld.db"
    item_id = "123e4567-e89b-42d3-a456-426614174111"
    document_id = "123e4567-e89b-42d3-a456-426614174112"
    text = "migrationneedle 迁移后的正文"
    now_text = format_timestamp(utc_now())

    connection = sqlite3.connect(path)
    try:
        for statement in _SCHEMA_V1_TABLES:
            connection.execute(statement)
        try:
            connection.execute(_FTS_TRIGRAM)
            tokenizer = "trigram"
        except sqlite3.OperationalError:
            connection.execute(_FTS_UNICODE61)
            tokenizer = "unicode61"
        connection.execute(
            "INSERT INTO app_metadata(key, value) VALUES (?, ?)",
            ("fts_tokenizer", tokenizer),
        )
        connection.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?, ?)",
            (1, now_text),
        )
        connection.execute(
            "INSERT INTO items("
            "id, title, primary_type, security_level, cloud_policy, "
            "current_revision, created_at, updated_at, summary, deleted_at"
            ") VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                item_id,
                "迁移条目",
                "note",
                "normal",
                "local_only",
                1,
                now_text,
                now_text,
                None,
                None,
            ),
        )
        connection.execute(
            "INSERT INTO documents("
            "id, item_id, revision, canonical_text, parser_id, parser_version, "
            "content_hash, created_at, source_locator"
            ") VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                document_id,
                item_id,
                1,
                text,
                "core.text",
                "1",
                hashlib.sha256(text.encode("utf-8")).hexdigest(),
                now_text,
                None,
            ),
        )
        connection.execute(
            "INSERT INTO documents_fts(document_id, item_id, title, body) "
            "VALUES (?, ?, ?, ?)",
            (document_id, item_id, "迁移条目", text),
        )
        connection.execute("PRAGMA user_version = 1")
        connection.commit()
    finally:
        connection.close()

    service = InfoService(tmp_path)
    try:
        assert service.schema_version == 2
        status = service.index_status()
        assert status["active_generation"] == 1
        assert status["chunk_count"] >= 1
        hits = service.search("migrationneedle")
        assert [hit.item_id for hit in hits] == [item_id]
    finally:
        service.close()

    # Direct repository access still works after migration.
    db = Database(path)
    try:
        with db.read() as conn:
            assert ItemRepository().get(conn, item_id) is not None
            assert DocumentRepository().list_for_item(conn, item_id)
    finally:
        db.close()
