"""Tests for hybrid FTS + vector retrieval, RRF fusion, and citations.

These tests use a real :class:`InfoService` backed by ``tmp_path`` so the FTS
channels, chunk generations, and vector generations exercised here are the same
ones the service exposes in production.  ``service._db`` is only touched to
build the vector index and (once) to attach a source locator to a captured
document; no real user data is read or written.
"""

from __future__ import annotations

import json
from datetime import datetime, timezone

import pytest

from infoworld.domain.errors import InvalidQueryError, ValidationError
from infoworld.domain.retrieval import SearchFilters
from infoworld.rag.embeddings import EmbeddingError, HashingEmbedding
from infoworld.rag.hybrid import HybridHit, HybridSearcher
from infoworld.services import InfoService
from infoworld.storage import VectorIndexManager

EMBEDDING_DIMENSIONS = 128
_FIXED_UPDATED_AT = datetime(2024, 1, 1, 12, 0, tzinfo=timezone.utc)


def _build_vector_index(service: InfoService) -> HashingEmbedding:
    """Rebuild the vector generation with a deterministic local embedder."""

    embedder = HashingEmbedding(dimensions=EMBEDDING_DIMENSIONS)
    status = VectorIndexManager(
        service._db, embedder=embedder  # noqa: SLF001 - test-only wiring
    ).rebuild()
    assert status.status == "ready"
    assert status.usable is True
    return embedder


def _searcher(
    service: InfoService, *, embedder: HashingEmbedding | None = None
) -> HybridSearcher:
    return HybridSearcher(service._db, embedder=embedder)  # noqa: SLF001


class _NeverEmbed:
    """Embedding provider that records any embed call and fails loudly."""

    provider_id = "local_hashing"
    model = f"hashing-v2-{EMBEDDING_DIMENSIONS}"
    dimensions = EMBEDDING_DIMENSIONS

    def __init__(self) -> None:
        self.embed_calls = 0

    def available(self) -> bool:
        return True

    def embed_documents(self, texts):
        self.embed_calls += 1
        raise AssertionError("fts mode must not embed documents")

    def embed_query(self, text):
        self.embed_calls += 1
        raise AssertionError("fts mode must not embed the query")


class _FakeVectorManager:
    """Minimal vector manager used to pin status/error degradation branches."""

    def __init__(self, status: dict, *, error: Exception | None = None) -> None:
        self._status = dict(status)
        self._error = error

    def status(self) -> dict:
        return dict(self._status)

    def search_text(self, query, *, limit=20, filters=None):
        if self._error is not None:
            raise self._error
        return []


def _healthy_status(**overrides) -> dict:
    status = {
        "generation": 1,
        "index_generation": 1,
        "provider_id": "local_hashing",
        "model": f"hashing-v2-{EMBEDDING_DIMENSIONS}",
        "dimensions": EMBEDDING_DIMENSIONS,
        "status": "ready",
        "chunk_count": 1,
        "expected_chunk_count": 1,
        "pending_chunks": 0,
        "usable": True,
        "provider_available": True,
        "last_error": None,
    }
    status.update(overrides)
    return status


def _make_hit(
    item_id: str,
    chunk_id: str,
    *,
    title: str = "Source title",
    snippet: str = "snippet body",
) -> HybridHit:
    return HybridHit(
        item_id=item_id,
        document_id=f"doc-{chunk_id}",
        chunk_id=chunk_id,
        title=title,
        primary_type="note",
        category="笔记",
        tags=("tag",),
        snippet=snippet,
        content=f"{snippet} content",
        score=1.0,
        updated_at=_FIXED_UPDATED_AT,
        source_locator=None,
        cloud_policy="local_only",
        security_level="normal",
        fts_rank=1,
        vector_rank=None,
        vector_similarity=None,
    )


# ----------------------------------------------------------------------
# 1. Keyword hit + metadata + JSON safety
# ----------------------------------------------------------------------
def test_hybrid_finds_keyword_hit_with_metadata(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        item = service.capture_text(
            "budgetneedle quarterly planning notes for the local team",
            title="Budget planning",
        )
        locator = "file:///notes/budget.md"
        with service._db.transaction() as conn:  # noqa: SLF001 - test fixture
            conn.execute(
                "UPDATE documents SET source_locator = ? WHERE item_id = ?",
                (locator, item.id),
            )
        document_id = service.get_item(item.id).documents[0].id
        embedder = _build_vector_index(service)
        searcher = _searcher(service, embedder=embedder)

        result = searcher.search("budgetneedle", limit=5)

        assert result.mode == "hybrid"
        assert result.degraded is False
        assert result.degraded_reason is None
        assert result.channels["fts"] == 1
        assert len(result.hits) == 1

        hit = result.hits[0]
        assert hit.item_id == item.id
        assert hit.document_id == document_id
        assert hit.primary_type == "note"
        assert hit.category == item.category == "笔记"
        assert hit.tags == item.tags
        assert hit.source_locator == locator
        assert hit.cloud_policy == "local_only"
        assert hit.security_level == "normal"
        assert "budgetneedle" in hit.snippet
        assert "budgetneedle" in hit.content
        assert hit.fts_rank == 1
        assert "budgetneedle" in hit.to_dict()["content"]
        assert isinstance(hit.updated_at, datetime)

        payload = result.to_dict()
        assert json.loads(json.dumps(payload)) == payload
        assert payload["count"] == 1
        assert payload["mode"] == "hybrid"
        assert payload["degraded"] is False
        assert payload["hits"][0]["tags"] == list(item.tags)
        assert isinstance(payload["hits"][0]["updated_at"], str)
        assert payload["hits"][0]["content"] == hit.content
        assert payload["channels"] == {"fts": 1, "vector": 1}
    finally:
        service.close()


# ----------------------------------------------------------------------
# 2. RRF fusion over both channels
# ----------------------------------------------------------------------
def test_rrf_fusion_mixes_fts_and_vector_candidates(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        literal = service.capture_text(
            "fusion ranking guide: fusion ranking combines lexical and "
            "semantic retrieval.",
            title="Fusion ranking guide",
        )
        vector_only = service.capture_text("ranking " * 20, title="Ranking notes")
        embedder = _build_vector_index(service)
        searcher = _searcher(service, embedder=embedder)

        result = searcher.search("fusion ranking", limit=10)

        assert result.degraded is False
        assert result.degraded_reason is None
        assert result.channels["fts"] >= 1
        assert result.channels["vector"] >= 2

        by_item = {hit.item_id: hit for hit in result.hits}
        assert set(by_item) == {literal.id, vector_only.id}
        literal_hit = by_item[literal.id]
        vector_hit = by_item[vector_only.id]
        # The literal document is found by both channels...
        assert literal_hit.fts_rank is not None
        assert literal_hit.vector_rank is not None
        assert literal_hit.vector_similarity is not None
        # ...while the second document only has vector evidence.
        assert vector_hit.fts_rank is None
        assert vector_hit.vector_rank is not None
        assert vector_hit.vector_similarity is not None
        assert vector_hit.vector_similarity > 0.0
        assert "ranking" in vector_hit.snippet
        assert literal_hit.fts_rank == 1
        assert literal_hit.score > vector_hit.score
        assert result.hits[0].item_id == literal.id

        vector_mode = searcher.search("fusion ranking", mode="vector", limit=10)
        assert vector_mode.channels == {"fts": 0, "vector": 2}
        assert {hit.item_id for hit in vector_mode.hits} == {
            literal.id,
            vector_only.id,
        }
        assert all(hit.fts_rank is None for hit in vector_mode.hits)
        assert all(hit.vector_rank is not None for hit in vector_mode.hits)
    finally:
        service.close()


# ----------------------------------------------------------------------
# 3. FTS mode never touches the embedder
# ----------------------------------------------------------------------
def test_fts_mode_never_invokes_the_embedder(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        item = service.capture_text(
            "ftsmodeneedle full-text only content", title="Mode note"
        )
        embedder = _NeverEmbed()
        manager = VectorIndexManager(
            service._db, embedder=embedder  # noqa: SLF001 - test-only wiring
        )
        searcher = HybridSearcher(
            service._db, vector_manager=manager  # noqa: SLF001
        )

        result = searcher.search("ftsmodeneedle", mode="fts")

        assert embedder.embed_calls == 0
        assert result.mode == "fts"
        assert result.degraded is True
        assert result.degraded_reason == "mode_fts"
        assert result.channels == {"fts": 1, "vector": 0}
        assert [hit.item_id for hit in result.hits] == [item.id]
        assert result.hits[0].vector_rank is None
        assert result.hits[0].fts_rank == 1
        json.dumps(result.to_dict())
    finally:
        service.close()


# ----------------------------------------------------------------------
# 4. Unavailable / incomplete vector index degrades instead of failing
# ----------------------------------------------------------------------
def test_unavailable_vector_index_degrades_but_keeps_fts_hits(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        item = service.capture_text("degradeneedle notes", title="Degrade note")
        _build_vector_index(service)
        # A searcher whose embedder no longer matches the active generation:
        # the index exists but is unusable for this configuration.
        mismatched = _searcher(
            service, embedder=HashingEmbedding(dimensions=EMBEDDING_DIMENSIONS // 2)
        )

        result = mismatched.search("degradeneedle")

        assert result.degraded is True
        assert result.degraded_reason == "vector_index_unavailable"
        assert result.channels == {"fts": 1, "vector": 0}
        assert [hit.item_id for hit in result.hits] == [item.id]
        assert result.vector["usable"] is False
        json.dumps(result.to_dict())

        vector_only = mismatched.search("degradeneedle", mode="vector")
        assert vector_only.hits == ()
        assert vector_only.degraded is True
        assert vector_only.degraded_reason == "vector_index_unavailable"
        assert vector_only.channels == {"fts": 0, "vector": 0}

        # Disabled vector channel (no embedder configured at all).
        disabled = HybridSearcher(
            service._db,  # noqa: SLF001
            vector_manager=_FakeVectorManager(
                _healthy_status(
                    generation=0,
                    index_generation=0,
                    provider_id="",
                    model="",
                    dimensions=0,
                    status="disabled",
                    chunk_count=0,
                    usable=False,
                    provider_available=False,
                )
            ),
        )
        disabled_hybrid = disabled.search("degradeneedle")
        assert disabled_hybrid.degraded is True
        assert disabled_hybrid.degraded_reason == "vector_disabled"
        assert disabled_hybrid.vector["status"] == "disabled"
        assert [hit.item_id for hit in disabled_hybrid.hits] == [item.id]
        disabled_vector = disabled.search("degradeneedle", mode="vector")
        assert disabled_vector.hits == ()
        assert disabled_vector.degraded_reason == "vector_disabled"

        # A usable but partially built generation must be reported honestly.
        incomplete = HybridSearcher(
            service._db,  # noqa: SLF001
            vector_manager=_FakeVectorManager(
                _healthy_status(pending_chunks=1, expected_chunk_count=2)
            ),
        )
        incomplete_result = incomplete.search("degradeneedle")
        assert incomplete_result.degraded is True
        assert incomplete_result.degraded_reason == "vector_index_incomplete"
        assert [hit.item_id for hit in incomplete_result.hits] == [item.id]
    finally:
        service.close()


def test_vector_search_errors_are_reported_not_raised(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        item = service.capture_text("errorneedle notes", title="Error note")

        crashed = HybridSearcher(
            service._db,  # noqa: SLF001
            vector_manager=_FakeVectorManager(
                _healthy_status(), error=RuntimeError("boom")
            ),
        )
        result = crashed.search("errorneedle")
        assert result.degraded is True
        assert result.degraded_reason == "vector_search_error"
        assert result.channels == {"fts": 1, "vector": 0}
        assert [hit.item_id for hit in result.hits] == [item.id]

        provider_down = HybridSearcher(
            service._db,  # noqa: SLF001
            vector_manager=_FakeVectorManager(
                _healthy_status(), error=EmbeddingError("provider down")
            ),
        )
        degraded = provider_down.search("errorneedle")
        assert degraded.degraded is True
        assert degraded.degraded_reason == "embedding_provider_unavailable"
        assert [hit.item_id for hit in degraded.hits] == [item.id]
    finally:
        service.close()


# ----------------------------------------------------------------------
# 5. Filters restrict both channels
# ----------------------------------------------------------------------
def test_filters_restrict_both_channels(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        note = service.capture_text(
            "filterneedle filterneedle meeting minutes for the launch project",
            title="会议纪要",
            item_type="note",
        )
        document = service.capture_text(
            "filterneedle filterneedle design document describing the architecture",
            title="设计文档",
            item_type="document",
        )
        assert note.category == "笔记"
        assert document.category == "文档"
        assert note.tags and document.tags
        assert not set(note.tags) & set(document.tags)
        embedder = _build_vector_index(service)
        searcher = _searcher(service, embedder=embedder)

        everything = searcher.search("filterneedle")
        assert {hit.item_id for hit in everything.hits} == {note.id, document.id}

        by_category = searcher.search(
            "filterneedle", filters=SearchFilters(category=note.category)
        )
        assert [hit.item_id for hit in by_category.hits] == [note.id]
        assert by_category.channels["fts"] == 1
        assert by_category.channels["vector"] == 1

        by_tag = searcher.search(
            "filterneedle", filters=SearchFilters(tags=(note.tags[0],))
        )
        assert [hit.item_id for hit in by_tag.hits] == [note.id]

        by_type = searcher.search(
            "filterneedle", filters=SearchFilters(item_type="document")
        )
        assert [hit.item_id for hit in by_type.hits] == [document.id]
        assert by_type.hits[0].category == "文档"
    finally:
        service.close()


# ----------------------------------------------------------------------
# 6. Document-level dedupe
# ----------------------------------------------------------------------
def test_document_level_dedupe_keeps_one_hit_per_document(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        paragraph = (
            "dedupeneedle repeated filler sentence for the long note. " * 14
        ).strip()
        long_item = service.capture_text(
            "\n\n".join([paragraph] * 8), title="Long dedupe note"
        )
        other_item = service.capture_text(
            "dedupeneedle appears once in this short note.",
            title="Short dedupe note",
        )
        assert service.index_status()["chunk_count"] >= 2

        searcher = _searcher(service)
        result = searcher.search("dedupeneedle", limit=10)

        # Many chunks matched, but only one hit per document survives fusion.
        assert result.channels["fts"] >= 2
        document_ids = [hit.document_id for hit in result.hits]
        assert len(document_ids) == len(set(document_ids))
        item_ids = [hit.item_id for hit in result.hits]
        assert set(item_ids) == {long_item.id, other_item.id}
        assert item_ids.count(long_item.id) == 1
        assert item_ids.count(other_item.id) == 1
    finally:
        service.close()


# ----------------------------------------------------------------------
# 7. collect_context budgets and citation numbering
# ----------------------------------------------------------------------
def test_collect_context_caps_items_and_characters(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        searcher = _searcher(service)
        hits = (
            _make_hit("item-a", "a1", snippet="alpha snippet"),
            _make_hit("item-a", "a2", snippet="beta snippet"),
            _make_hit("item-a", "a3", snippet="gamma snippet"),
            _make_hit("item-b", "b1", snippet="delta snippet"),
        )

        context = searcher.collect_context(
            hits, max_chars=10_000, max_chunks_per_item=2
        )
        assert [citation.index for citation in context] == [1, 2, 3]
        assert [citation.chunk_id for citation in context] == ["a1", "a2", "b1"]

        single = searcher.collect_context(
            hits, max_chars=10_000, max_chunks_per_item=1
        )
        assert [citation.chunk_id for citation in single] == ["a1", "b1"]
        assert [citation.index for citation in single] == [1, 2]

        first_cost = len("Source title") + len("alpha snippet")
        budget = searcher.collect_context(
            hits, max_chars=first_cost + 1, max_chunks_per_item=2
        )
        assert [citation.chunk_id for citation in budget] == ["a1"]
        assert [citation.index for citation in budget] == [1]

        truncated = searcher.collect_context(
            hits, max_chars=20, max_chunks_per_item=2
        )
        assert len(truncated) == 1
        assert truncated[0].index == 1
        assert len(truncated[0].title) + len(truncated[0].snippet) <= 20
        assert len(truncated[0].snippet) < len("alpha snippet")
        assert truncated[0].to_dict()["index"] == 1

        assert searcher.collect_context(()) == ()
    finally:
        service.close()


# ----------------------------------------------------------------------
# 8. Limit + deterministic ordering
# ----------------------------------------------------------------------
def test_limit_and_deterministic_ordering(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        items = [
            service.capture_text(
                f"determinismneedle note number {index} about topic{index}",
                title=f"Note {index}",
            )
            for index in range(5)
        ]
        embedder = _build_vector_index(service)
        searcher = _searcher(service, embedder=embedder)

        first = searcher.search("determinismneedle", limit=3)
        second = searcher.search("determinismneedle", limit=3)

        assert len(first.hits) == 3
        assert first.hits == second.hits
        assert first.to_dict() == second.to_dict()
        scores = [hit.score for hit in first.hits]
        assert scores == sorted(scores, reverse=True)
        known_ids = {item.id for item in items}
        assert {hit.item_id for hit in first.hits} <= known_ids

        everything = searcher.search("determinismneedle", limit=10)
        assert len(everything.hits) == 5
        assert len({hit.document_id for hit in everything.hits}) == 5
    finally:
        service.close()


# ----------------------------------------------------------------------
# Validation contract
# ----------------------------------------------------------------------
def test_search_validates_mode_limits_and_query(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        searcher = _searcher(service)

        with pytest.raises(InvalidQueryError):
            searcher.search("   ")
        with pytest.raises(ValidationError):
            searcher.search("text", mode="semantic")
        with pytest.raises(ValidationError):
            searcher.search("text", mode=42)  # type: ignore[arg-type]
        with pytest.raises(ValidationError):
            searcher.search("text", limit=0)
        with pytest.raises(ValidationError):
            searcher.search("text", candidate_limit=-1)
        with pytest.raises(ValidationError):
            searcher.search(
                "text", filters={"category": "笔记"}  # type: ignore[arg-type]
            )
        with pytest.raises(ValidationError):
            HybridSearcher(service._db, rrf_k=0)  # noqa: SLF001
        with pytest.raises(ValidationError):
            HybridSearcher(service._db, fts_candidate_limit=0)  # noqa: SLF001
        with pytest.raises(ValidationError):
            HybridSearcher(
                service._db, vector_candidate_limit="many"  # noqa: SLF001
            )
        with pytest.raises(ValidationError):
            searcher.collect_context((), max_chars=0)
        with pytest.raises(ValidationError):
            searcher.collect_context((), max_chunks_per_item=0)
    finally:
        service.close()
