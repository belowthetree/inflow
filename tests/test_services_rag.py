"""Tests for the service/API/MCP RAG surfaces added in iteration 3.

Covers hybrid search, synchronous local embeddings, metadata updates with
optimistic concurrency, RAG settings/status administration, vector index
rebuilds, and the permission-checked MCP tools.  All data lives under
``tmp_path`` and no network access is performed.
"""

from __future__ import annotations

import json

import pytest

from infoworld.api import ApplicationAPI
from infoworld.domain.errors import (
    InfoWorldError,
    ItemNotFoundError,
    ValidationError,
)
from infoworld.mcp_server import InfoWorldTools, McpPolicy
from infoworld.rag.embeddings import (
    LOCAL_HASHING_DIMENSIONS,
    LOCAL_HASHING_MODEL,
)
from infoworld.services import InfoService


def _service(tmp_path) -> InfoService:
    return InfoService(tmp_path / "data")


def _mapping_keys(value) -> set[str]:
    """Collect every mapping key recursively (for secret-material scans)."""

    keys: set[str] = set()
    if isinstance(value, dict):
        for key, item in value.items():
            keys.add(str(key))
            keys |= _mapping_keys(item)
    elif isinstance(value, (list, tuple)):
        for item in value:
            keys |= _mapping_keys(item)
    return keys


# ----------------------------------------------------------------------
# 1. Hybrid search payload and modes
# ----------------------------------------------------------------------
def test_search_hybrid_payload_and_modes(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        item = service.capture_text(
            "向量召回方案说明：混合检索与语义召回测试。", title="混合检索"
        )

        payload = service.search_hybrid("向量召回方案")

        assert set(payload) >= {
            "query",
            "mode",
            "hits",
            "count",
            "degraded",
            "degraded_reason",
            "channels",
            "vector",
        }
        assert payload["query"] == "向量召回方案"
        assert payload["mode"] == "hybrid"
        assert payload["count"] == len(payload["hits"]) == 1
        assert payload["degraded"] is False
        assert payload["degraded_reason"] is None
        assert payload["channels"]["fts"] >= 1
        assert payload["channels"]["vector"] >= 0
        assert payload["vector"]["usable"] is True
        assert payload["vector"]["dimensions"] == LOCAL_HASHING_DIMENSIONS

        hit = payload["hits"][0]
        assert hit["item_id"] == item.id
        assert hit["chunk_id"]
        assert hit["title"] == "混合检索"
        assert set(hit) >= {
            "item_id",
            "document_id",
            "chunk_id",
            "title",
            "snippet",
            "content",
            "score",
            "vector_similarity",
        }
        # JSON-safe at the service boundary.
        json.dumps(payload)

        fts_only = service.search_hybrid("向量召回方案", mode="fts")
        assert fts_only["mode"] == "fts"
        assert fts_only["degraded"] is True
        assert fts_only["degraded_reason"] == "mode_fts"
        assert fts_only["channels"]["vector"] == 0
        assert fts_only["count"] >= 1

        with pytest.raises(ValidationError) as caught:
            service.search_hybrid("向量召回方案", mode="bad")
        assert caught.value.field == "mode"
    finally:
        service.close()


# ----------------------------------------------------------------------
# 2. Synchronous local embeddings after capture
# ----------------------------------------------------------------------
def test_capture_embeds_locally_and_increments_vector_counts(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        fresh = service.vector_index_status()
        assert fresh["chunk_count"] == 0
        assert fresh["expected_chunk_count"] == 0

        service.capture_text("第一份：向量召回方案与语义检索。", title="第一")
        first = service.vector_index_status()

        assert first["usable"] is True
        assert first["provider_id"] == "local_hashing"
        assert first["dimensions"] == LOCAL_HASHING_DIMENSIONS
        assert first["chunk_count"] == first["expected_chunk_count"] == 1
        assert first["pending_chunks"] == 0

        service.capture_text("第二份：语义召回与混合检索说明。", title="第二")
        second = service.vector_index_status()

        assert second["usable"] is True
        assert second["chunk_count"] == second["expected_chunk_count"] == 2
        assert second["chunk_count"] > first["chunk_count"]
        assert second["pending_chunks"] == 0
    finally:
        service.close()


# ----------------------------------------------------------------------
# 3. update_item: new revision, re-index, optimistic concurrency
# ----------------------------------------------------------------------
def test_update_item_creates_revision_and_searches_by_new_metadata(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        item = service.capture_text(
            "旧标题正文 uniqueupdateword 向量召回方案说明。", title="旧标题"
        )

        updated = service.update_item(
            item.id,
            expected_revision=1,
            title="新标题向量",
            tags=["新标签"],
            summary="新摘要",
        )

        assert updated.id == item.id
        assert updated.current_revision == 2
        assert updated.title == "新标题向量"
        assert updated.tags == ("新标签",)
        assert updated.summary == "新摘要"

        detail = service.get_item(item.id)
        assert detail.item.current_revision == 2
        assert detail.item.title == "新标题向量"
        assert sorted(document.revision for document in detail.documents) == [1, 2]

        title_hits = service.search("新标题向量")
        assert [hit.item_id for hit in title_hits] == [item.id]
        hybrid = service.search_hybrid("新标题向量")
        assert hybrid["count"] == 1
        assert hybrid["hits"][0]["item_id"] == item.id
        assert hybrid["hits"][0]["title"] == "新标题向量"

        # The unchanged body is still searchable and now carries the new title.
        body_hits = service.search_hybrid("uniqueupdateword")
        assert body_hits["count"] == 1
        assert body_hits["hits"][0]["title"] == "新标题向量"

        with pytest.raises(InfoWorldError) as caught:
            service.update_item(item.id, expected_revision=1, title="另一个标题")
        assert caught.value.code == "revision_conflict"
        assert caught.value.details["expected_revision"] == 1
        assert caught.value.details["current_revision"] == 2
        # Nothing was written by the conflicting update.
        assert service.get_item(item.id).item.title == "新标题向量"

        with pytest.raises(ItemNotFoundError) as missing:
            service.update_item(
                "11111111-1111-4111-8111-111111111111",
                expected_revision=1,
                title="不存在",
            )
        assert missing.value.code == "item_not_found"

        with pytest.raises(ValidationError) as empty_patch:
            service.update_item(item.id, expected_revision=2)
        assert empty_patch.value.field == "title"
    finally:
        service.close()


# ----------------------------------------------------------------------
# 4. rag_status shape and secret hygiene
# ----------------------------------------------------------------------
def test_rag_status_shape_and_no_secret_values(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        service.capture_text("RAG 状态测试：向量召回方案。", title="状态")

        status = service.rag_status()

        assert set(status) == {
            "settings",
            "embedding",
            "vector_index",
            "chat",
            "index",
        }
        assert set(status["embedding"]) == {
            "provider",
            "model",
            "dimensions",
            "available",
        }
        assert status["embedding"]["provider"] == "local_hashing"
        assert status["embedding"]["dimensions"] == LOCAL_HASHING_DIMENSIONS
        assert status["embedding"]["available"] is True

        assert {
            "generation",
            "chunk_count",
            "expected_chunk_count",
            "pending_chunks",
            "usable",
        } <= set(status["vector_index"])
        assert status["vector_index"]["usable"] is True

        assert {"provider", "model", "available", "tools"} <= set(status["chat"])
        assert status["chat"]["provider"] == "none"
        assert "active_generation" in status["index"]

        # JSON-safe and no secret material: only env-var *names* are persisted.
        encoded = json.dumps(status)
        assert json.loads(encoded)["settings"]["embedding"]["api_key_env"] == ""
        keys = _mapping_keys(status)
        assert "api_key" not in keys
        assert "api_key_env" in keys
        assert '"api_key":' not in encoded
    finally:
        service.close()


# ----------------------------------------------------------------------
# 5. update_rag_settings switches the embedding generation dimensions
# ----------------------------------------------------------------------
def test_update_rag_settings_rebuilds_vector_generation(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        service.capture_text("维度切换测试：向量召回方案。", title="维度")
        before = service.vector_index_status()
        assert before["dimensions"] == LOCAL_HASHING_DIMENSIONS
        assert before["usable"] is True

        status = service.update_rag_settings(
            {
                "embedding": {
                    "provider": "local_hashing",
                    "model": LOCAL_HASHING_MODEL,
                    "dimensions": 128,
                }
            }
        )

        assert status["embedding"]["provider"] == "local_hashing"
        assert status["embedding"]["dimensions"] == 128
        assert service.rag_settings()["embedding"]["dimensions"] == 128

        # The update triggers ensure_current(), so the 128-dim generation is
        # ready and usable without an explicit rebuild.
        after = service.vector_index_status()
        assert after["usable"] is True
        assert after["dimensions"] == 128
        assert after["model"].endswith("-128")
        assert after["generation"] > before["generation"]
        assert after["chunk_count"] == after["expected_chunk_count"] >= 1
        assert after["pending_chunks"] == 0

        found = service.search_hybrid("向量召回方案")
        assert found["hits"]
        assert found["vector"]["dimensions"] == 128

        # Secrets are rejected before anything is persisted.
        with pytest.raises(ValidationError) as caught:
            service.update_rag_settings({"embedding": {"api_key": "sk-secret"}})
        assert caught.value.field == "embedding"
        assert service.rag_settings()["embedding"]["dimensions"] == 128
    finally:
        service.close()


# ----------------------------------------------------------------------
# 6. Explicit vector index rebuild
# ----------------------------------------------------------------------
def test_rebuild_vector_index_returns_usable_generation(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        service.capture_text("重建测试：向量召回方案说明。", title="重建")
        before = service.vector_index_status()

        rebuilt = service.rebuild_vector_index()

        assert rebuilt["generation"] > before["generation"]
        assert rebuilt["status"] == "ready"
        assert rebuilt["usable"] is True
        assert rebuilt["chunk_count"] == rebuilt["expected_chunk_count"] >= 1
        assert rebuilt["dimensions"] == before["dimensions"]
        assert rebuilt["pending_chunks"] == 0
        assert (
            service.vector_index_status()["generation"] == rebuilt["generation"]
        )
        assert service.search_hybrid("向量召回方案")["count"] >= 1
    finally:
        service.close()


# ----------------------------------------------------------------------
# 7. MCP tool layer: ask/write permissions, conflicts, job status
# ----------------------------------------------------------------------
def test_mcp_tools_ask_update_and_job_status(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_text(
            "向量召回方案问答测试：嵌入与语义检索。", title="MCP 来源"
        )
        item_id = captured["item_id"]

        # Ask is denied by default.
        denied = InfoWorldTools(api).info_ask("向量召回方案是什么")
        assert denied["ok"] is False
        assert denied["error"]["code"] == "ask_not_allowed"
        assert denied["error"]["details"]["scope"] == "ask"

        # With allow_ask, the offline extractive answer is returned.
        ask_tools = InfoWorldTools(api, policy=McpPolicy(allow_ask=True))
        answer = ask_tools.info_ask("向量召回方案是什么")
        assert answer["ok"] is True
        assert answer["status"] == "answered"
        assert answer["mode"] == "extractive"
        assert "[1]" in answer["answer"]
        assert answer["citations"]

        # LLM mode additionally requires allow_llm.
        llm_denied = ask_tools.info_ask("向量召回方案是什么", mode="llm")
        assert llm_denied["ok"] is False
        assert llm_denied["error"]["code"] == "llm_not_allowed"

        # Writes are denied by default.
        write_denied = InfoWorldTools(api).info_update(
            item_id, expected_revision=1, title="不允许"
        )
        assert write_denied["ok"] is False
        assert write_denied["error"]["code"] == "write_not_allowed"

        # Explicit write policy: the first update succeeds, the stale one is a
        # structured revision_conflict (not an exception leak).
        writer = InfoWorldTools(api, policy=McpPolicy(allow_write=True))
        updated = writer.info_update(
            item_id, expected_revision=1, title="MCP 新标题"
        )
        assert updated["ok"] is True
        assert updated["revision"] == 2
        assert updated["item"]["title"] == "MCP 新标题"

        stale = writer.info_update(item_id, expected_revision=1, title="再一次")
        assert stale["ok"] is False
        assert stale["error"]["code"] == "revision_conflict"
        assert stale["error"]["details"]["current_revision"] == 2

        # Job status is readable for an item captured through the API (the API
        # capture_file path always queues the parse job).
        note = tmp_path / "note.txt"
        note.write_text("file capture needle", encoding="utf-8")
        file_capture = api.capture_file(note)
        jobs = InfoWorldTools(api).info_job_status(
            item_id=file_capture["item_id"]
        )
        assert jobs["ok"] is True
        assert jobs["count"] >= 1
        assert jobs["jobs"][0]["item_id"] == file_capture["item_id"]
        assert jobs["jobs"][0]["type"] == "parse_document"
