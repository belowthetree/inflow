"""Tests for vector generations, exact cosine search, and visibility rules.

These tests are deliberately offline and deterministic.  ``InfoService`` is
used to create realistic chunked documents; vector generations are then built
with explicit :class:`VectorIndexManager` instances so provider identity and
generation lifecycle can be asserted precisely.

Iteration-3 wiring note: ``InfoService`` now builds an embedding generation on
startup and ``InfoService.rebuild_index()`` also refreshes the service's own
vector generation.  Tests therefore drive generations through explicit
managers on ``service._db`` and change the chunk generation through
``IndexManager`` when they need to observe staleness, instead of relying on the
service's automatic refresh.
"""

from __future__ import annotations

import pytest

from infoworld.domain.errors import SecurityViolationError
from infoworld.domain.retrieval import SearchFilters
from infoworld.domain.validation import format_timestamp, utc_now
from infoworld.rag.embeddings import EmbeddingError, HashingEmbedding
from infoworld.services import InfoService
from infoworld.storage import (
    EMBEDDING_ACTIVE_KEY,
    SCHEMA_VERSION,
    Database,
    IndexManager,
    visibility_clauses,
)
from infoworld.storage.vectors import VectorIndexManager, VectorRepository

DIMENSIONS = 128
QUERY = "向量召回方案"


def _manager(service: InfoService, dimensions: int = DIMENSIONS) -> VectorIndexManager:
    return VectorIndexManager(
        service._db, embedder=HashingEmbedding(dimensions=dimensions)
    )


def _embedding_generations(service: InfoService) -> dict[int, tuple]:
    with service._db.read() as conn:
        rows = conn.execute(
            "SELECT generation, index_generation, provider_id, model, "
            "dimensions, status, chunk_count FROM embedding_generations "
            "ORDER BY generation"
        ).fetchall()
    return {int(row["generation"]): tuple(row) for row in rows}


def _active_generation(service: InfoService) -> int:
    with service._db.read() as conn:
        row = conn.execute(
            "SELECT value FROM app_metadata WHERE key = ?", (EMBEDDING_ACTIVE_KEY,)
        ).fetchone()
    return int(row["value"]) if row is not None else 0


# ----------------------------------------------------------------------
# Status and rebuild
# ----------------------------------------------------------------------
def test_empty_database_reports_empty_vector_status(tmp_path) -> None:
    db = Database(tmp_path / "vectors.db")
    try:
        manager = VectorIndexManager(
            db, embedder=HashingEmbedding(dimensions=DIMENSIONS)
        )
        status = manager.status()

        assert status.status == "empty"
        assert status.generation == 0
        assert status.chunk_count == 0
        assert status.expected_chunk_count == 0
        assert status.usable is False
        assert status.provider_available is True
        assert manager.search_text(QUERY) == []
    finally:
        db.close()


def test_rebuild_embeds_chunks_and_records_provider_identity(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = _manager(service)

        # A 128-dim manager cannot use the service's default 384-dim
        # generation, so the vector channel is not usable before its rebuild.
        before = manager.status()
        assert before.usable is False
        assert before.expected_chunk_count == 0
        assert before.chunk_count == 0

        item = service.capture_text(
            "向量召回方案：使用嵌入向量进行语义召回与相似度排序。",
            title="向量召回方案",
        )
        rebuilt = manager.rebuild()

        assert rebuilt.status == "ready"
        assert rebuilt.usable is True
        assert rebuilt.generation >= 1
        assert rebuilt.index_generation == service.index_status()["active_generation"]
        assert rebuilt.provider_id == "local_hashing"
        assert rebuilt.model == "hashing-v2-128"
        assert rebuilt.dimensions == DIMENSIONS
        assert rebuilt.chunk_count >= 1
        assert rebuilt.chunk_count == rebuilt.expected_chunk_count
        assert rebuilt.chunk_count == service.index_status()["chunk_count"]
        assert _active_generation(service) == rebuilt.generation

        with service._db.read() as conn:
            vector_count = conn.execute(
                "SELECT COUNT(*) FROM chunk_embeddings WHERE generation = ?",
                (rebuilt.generation,),
            ).fetchone()[0]
        assert vector_count == rebuilt.chunk_count

        # Search is now available and points at the captured item.
        hits = manager.search_text(QUERY)
        assert hits
        assert hits[0].item_id == item.id
    finally:
        service.close()


# ----------------------------------------------------------------------
# Search behaviour and filters
# ----------------------------------------------------------------------
def test_search_text_ranks_the_topical_chunk_first(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = _manager(service)
        vector_item = service.capture_text(
            "向量召回方案：使用嵌入向量进行语义召回与相似度排序。",
            title="向量召回方案",
        )
        weather_item = service.capture_text(
            "今天天气很好，适合出门散步和晒太阳。", title="天气记录"
        )
        status = manager.rebuild()
        assert status.usable is True

        hits = manager.search_text(QUERY, limit=10)

        assert hits
        assert hits[0].item_id == vector_item.id
        assert "向量召回" in hits[0].content
        assert hits[0].similarity > 0.0
        assert {hit.item_id for hit in hits} <= {vector_item.id, weather_item.id}
        assert hits[0].security_level == "normal"
        # An unrelated query must not invent matches.
        assert manager.search_text("今天天气很好")[0].item_id == weather_item.id
    finally:
        service.close()


def test_search_text_returns_empty_without_a_usable_generation(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = _manager(service)
        service.capture_text("向量召回方案说明文档。", title="说明")

        # Provider identity mismatch: no usable generation for this manager.
        assert manager.status().usable is False
        assert manager.search_text(QUERY) == []

        manager.rebuild()
        assert manager.search_text(QUERY)

        # Removing the embedder disables the vector channel explicitly.
        manager.set_embedder(None)
        assert manager.status().usable is False
        assert manager.search_text(QUERY) == []
        # Blank and invalid limits degrade to an empty result set.
        manager.set_embedder(HashingEmbedding(dimensions=DIMENSIONS))
        assert manager.search_text("   ") == []
        assert manager.search_text(QUERY, limit=0) == []
    finally:
        service.close()


def test_search_text_applies_category_tag_and_type_filters(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = _manager(service)
        meeting = service.capture_text(
            "会议纪要：向量召回方案的评审要点与下一步计划。",
            title="会议纪要：向量召回方案",
        )
        service.capture_text("旅游日记：周末去山里徒步。", title="旅游日记")
        status = manager.rebuild()
        assert status.usable is True

        assert meeting.category == "笔记"
        assert "会议" in meeting.tags

        def ids(filters: SearchFilters) -> set[str]:
            return {
                hit.item_id
                for hit in manager.search_text(QUERY, filters=filters)
            }

        assert meeting.id in ids(SearchFilters(category=meeting.category))
        assert meeting.id in ids(SearchFilters(tags=("会议",)))
        assert meeting.id in ids(SearchFilters(item_type="note"))

        assert ids(SearchFilters(category="文档")) == set()
        assert ids(SearchFilters(tags=("不存在的标签",))) == set()
        assert ids(SearchFilters(item_type="webpage")) == set()
    finally:
        service.close()


# ----------------------------------------------------------------------
# Incremental indexing
# ----------------------------------------------------------------------
def test_incremental_indexing_tracks_pending_items(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = _manager(service)
        first = service.capture_text(
            "第一份文档：向量召回与嵌入索引。", title="第一份"
        )
        manager.rebuild()
        assert manager.pending_item_ids(limit=10) == []

        second = service.capture_text(
            "第二份文档：增量写入与待办扫描。", title="第二份"
        )
        pending = manager.pending_item_ids(limit=10)
        assert second.id in pending
        assert first.id not in pending
        assert manager.status().pending_chunks >= 1

        before = manager.status().chunk_count
        written = manager.index_item(second.id)

        assert written >= 1
        after = manager.status()
        assert after.chunk_count == before + written
        assert after.pending_chunks == 0
        assert manager.pending_item_ids(limit=10) == []
        with service._db.read() as conn:
            vector_count = conn.execute(
                "SELECT COUNT(*) FROM chunk_embeddings WHERE generation = ?",
                (after.generation,),
            ).fetchone()[0]
        assert vector_count == after.chunk_count

        # Indexing an unknown item is a no-op rather than an error.
        assert manager.index_item("00000000-0000-4000-8000-000000000000") == 0
    finally:
        service.close()


# ----------------------------------------------------------------------
# Chunk generation changes
# ----------------------------------------------------------------------
def test_chunk_generation_change_requires_ensure_current_and_prunes(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = _manager(service)
        service.capture_text(
            "代际切换：向量召回与分块重建。", title="代际"
        )
        first = manager.rebuild()
        assert first.usable is True

        # Change the active chunk generation without going through
        # InfoService.rebuild_index() (which also refreshes the service's own
        # vector generation); this exposes the staleness detection itself.
        IndexManager(service._db).rebuild()

        stale = manager.status()
        assert stale.usable is False
        # The stored generation is bound to the old chunk generation.
        assert stale.index_generation == first.index_generation
        assert stale.index_generation != service.index_status()["active_generation"]
        assert stale.generation == first.generation

        current = manager.ensure_current()

        assert current.usable is True
        assert current.generation > first.generation
        assert current.index_generation == service.index_status()["active_generation"]
        assert current.chunk_count == current.expected_chunk_count >= 1
        # Only the active generation plus at most one previous one is kept.
        generations = _embedding_generations(service)
        assert len(generations) <= 2
        assert current.generation in generations
        assert _active_generation(service) == current.generation
    finally:
        service.close()


# ----------------------------------------------------------------------
# Provider swaps
# ----------------------------------------------------------------------
def test_provider_swap_rebuilds_vectors_and_keeps_previous_generation(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager_128 = _manager(service, dimensions=128)
        service.capture_text(
            "维度切换：向量召回与嵌入模型替换。", title="维度切换"
        )
        old = manager_128.rebuild()
        assert old.usable is True
        assert old.dimensions == 128

        manager_64 = _manager(service, dimensions=64)
        stale = manager_64.status()
        assert stale.usable is False
        # The status still describes the stored (old) generation.
        assert stale.dimensions == 128
        assert stale.model == "hashing-v2-128"

        current = manager_64.ensure_current()

        assert current.usable is True
        assert current.dimensions == 64
        assert current.model == "hashing-v2-64"
        assert current.generation > old.generation
        assert _active_generation(service) == current.generation

        generations = _embedding_generations(service)
        # The previous generation is retained for rollback, older ones pruned.
        assert len(generations) <= 2
        assert generations[old.generation][4] == 128  # dimensions column
        assert generations[current.generation][4] == 64

        hits = manager_64.search_text(QUERY)
        assert hits
        assert manager_64.search_text(QUERY, filters=SearchFilters(category="文档")) == []
    finally:
        service.close()


# ----------------------------------------------------------------------
# Failure semantics
# ----------------------------------------------------------------------
class _UnavailableEmbedder:
    provider_id = "unavailable"
    model = "unavailable-v1"
    dimensions = 16

    def available(self) -> bool:
        return False

    def embed_documents(self, texts):  # pragma: no cover - must not be called
        raise AssertionError("unavailable provider must not be invoked")

    def embed_query(self, text):  # pragma: no cover - must not be called
        raise AssertionError("unavailable provider must not be invoked")


class _RaisingEmbedder:
    provider_id = "raising"
    model = "raising-v1"
    dimensions = 16

    def available(self) -> bool:
        return True

    def embed_documents(self, texts):
        raise RuntimeError("provider exploded")

    def embed_query(self, text):
        raise RuntimeError("provider exploded")


def test_unavailable_provider_degrades_without_raising(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = VectorIndexManager(
            service._db, embedder=_UnavailableEmbedder()
        )

        status = manager.ensure_current()

        # NOTE: ensure_current() short-circuits for an unavailable provider, so
        # `last_error` is not recorded on this path (it stays None); only the
        # explicit rebuild() below surfaces embedding_unavailable.
        assert status.usable is False
        assert status.provider_available is False
        assert manager.is_usable() is False
        assert manager.search_text(QUERY) == []
        with pytest.raises(EmbeddingError) as caught:
            manager.rebuild()
        assert caught.value.code == "embedding_unavailable"
        assert caught.value.details["provider"] == "unavailable"
    finally:
        service.close()


def test_embedding_failure_is_recorded_in_status(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        service.capture_text("失败语义：嵌入提供方异常处理。", title="失败语义")
        manager = VectorIndexManager(service._db, embedder=_RaisingEmbedder())

        status = manager.ensure_current()

        assert status.usable is False
        assert status.last_error is not None
        assert "embedding_provider_error" in status.last_error
        assert manager.search_text(QUERY) == []
    finally:
        service.close()


# ----------------------------------------------------------------------
# Visibility (deleted / secret items)
# ----------------------------------------------------------------------
def test_vector_search_excludes_deleted_and_secret_items(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        manager = _manager(service)
        visible = service.capture_text(
            "向量召回方案：嵌入向量语义召回说明。", title="可见性甲"
        )
        removed = service.capture_text(
            "向量召回策略：删除与安全过滤验证。", title="可见性乙"
        )
        status = manager.rebuild()
        assert status.usable is True

        repository = VectorRepository()
        query_vector = HashingEmbedding(dimensions=DIMENSIONS).embed_query(QUERY)

        def search_ids() -> set[str]:
            with service._db.read() as conn:
                hits = repository.search(
                    conn,
                    query_vector,
                    generation=status.generation,
                    index_generation=status.index_generation,
                    limit=20,
                )
            return {hit.item_id for hit in hits}

        assert {visible.id, removed.id} <= search_ids()

        with service._db.transaction() as conn:
            conn.execute(
                "UPDATE items SET deleted_at = ? WHERE id = ?",
                (format_timestamp(utc_now()), removed.id),
            )
        after_delete = search_ids()
        assert removed.id not in after_delete
        assert visible.id in after_delete

        with service._db.transaction() as conn:
            conn.execute(
                "UPDATE items SET security_level = 'secret' WHERE id = ?",
                (visible.id,),
            )
        after_secret = search_ids()
        assert visible.id not in after_secret
        assert after_secret == set()

        clauses = visibility_clauses()
        assert any("deleted_at IS NULL" in clause for clause in clauses)
        assert any("security_level <> 'secret'" in clause for clause in clauses)

        # Secret items cannot even be captured through the service.
        with pytest.raises(SecurityViolationError):
            service.capture_text("秘密内容", security_level="secret")
    finally:
        service.close()


# ----------------------------------------------------------------------
# Schema regression
# ----------------------------------------------------------------------
def test_fresh_database_has_vector_tables_and_current_schema_version(tmp_path) -> None:
    db = Database(tmp_path / "fresh" / "infoworld.db")
    try:
        assert db.schema_version == SCHEMA_VERSION == 6

        with db.read() as conn:
            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'table'"
                )
            }
            user_version = conn.execute("PRAGMA user_version").fetchone()[0]
            migration = conn.execute(
                "SELECT version FROM schema_migrations"
            ).fetchone()[0]

        assert {"embedding_generations", "chunk_embeddings", "agent_audit"} <= tables
        assert {"agent_sessions", "agent_messages"} <= tables
        assert user_version == SCHEMA_VERSION
        assert migration == SCHEMA_VERSION
    finally:
        db.close()
