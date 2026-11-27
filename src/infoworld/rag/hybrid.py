"""Hybrid retrieval: FTS5 chunk matches fused with vector neighbours by RRF.

The two retrieval channels answer different questions about relevance: FTS5
BM25 finds literal term matches, while the vector channel finds chunks whose
embedding is close to the query embedding.  Their raw scores are not
comparable, so this module fuses them at the *document* level with reciprocal
rank fusion (RRF)::

    score(document) = sum over channels of 1 / (rrf_k + rank)

Only the best chunk per channel per document contributes, and the fused result
keeps exactly one representative chunk per document.  This module owns no SQL,
performs no network access, and never embeds content itself: it composes
:class:`~infoworld.storage.repositories.SearchRepository` and
:class:`~infoworld.storage.vectors.VectorIndexManager`, both of which already
apply the visibility and metadata filters.

A missing, disabled, incomplete, or failing vector channel must not make the
library look empty.  Search therefore keeps returning full-text results and
reports the degradation explicitly through ``degraded`` / ``degraded_reason``
instead of silently pretending that nothing was found.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime
from typing import TYPE_CHECKING, Any

from ..domain.errors import ValidationError
from ..domain.retrieval import ChunkSearchHit, SearchFilters, VectorHit
from ..domain.validation import ensure_utc
from ..storage.database import Database
from ..storage.index import IndexManager
from ..storage.repositories import SearchRepository
from ..storage.search import make_snippet, tokenize_search_query
from ..storage.vectors import VectorIndexManager
from .embeddings import EmbeddingError

if TYPE_CHECKING:  # pragma: no cover - typing only
    from .embeddings import EmbeddingProvider

__all__ = [
    "Citation",
    "HybridHit",
    "HybridSearchResult",
    "HybridSearcher",
]

_MODE_HYBRID = "hybrid"
_MODE_FTS = "fts"
_MODE_VECTOR = "vector"
_MODES = (_MODE_HYBRID, _MODE_FTS, _MODE_VECTOR)

# Stable machine-readable degradation reasons (consumed by services/API/CLI).
_DEGRADED_MODE_FTS = "mode_fts"
_DEGRADED_VECTOR_DISABLED = "vector_disabled"
_DEGRADED_PROVIDER_UNAVAILABLE = "embedding_provider_unavailable"
_DEGRADED_INDEX_UNAVAILABLE = "vector_index_unavailable"
_DEGRADED_INDEX_INCOMPLETE = "vector_index_incomplete"
_DEGRADED_SEARCH_ERROR = "vector_search_error"


@dataclass(frozen=True, slots=True)
class HybridHit:
    """One fused document-level hit produced by :class:`HybridSearcher`.

    ``content`` is the full text of the representative chunk (needed for
    grounded answers and extractive quotes); ``snippet`` is the short
    human-facing highlight.  ``fts_rank`` / ``vector_rank`` are 1-based
    positions inside their channel candidate lists, or ``None`` when the
    document was not found by that channel.  ``vector_similarity`` is the
    cosine similarity of the best vector candidate for the document.
    """

    item_id: str
    document_id: str
    chunk_id: str
    title: str
    primary_type: str
    category: str | None
    tags: tuple[str, ...]
    snippet: str
    content: str
    score: float
    updated_at: datetime
    source_locator: str | None
    cloud_policy: str
    security_level: str
    fts_rank: int | None
    vector_rank: int | None
    vector_similarity: float | None

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "updated_at", ensure_utc(self.updated_at, field="updated_at")
        )

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-safe representation for API/CLI/MCP payloads."""

        return {
            "item_id": self.item_id,
            "document_id": self.document_id,
            "chunk_id": self.chunk_id,
            "title": self.title,
            "primary_type": self.primary_type,
            "category": self.category,
            "tags": list(self.tags),
            "snippet": self.snippet,
            "content": self.content,
            "score": self.score,
            "updated_at": self.updated_at.isoformat(),
            "source_locator": self.source_locator,
            "cloud_policy": self.cloud_policy,
            "security_level": self.security_level,
            "fts_rank": self.fts_rank,
            "vector_rank": self.vector_rank,
            "vector_similarity": self.vector_similarity,
        }


@dataclass(frozen=True, slots=True)
class Citation:
    """One numbered source reference for an answer built from hybrid hits."""

    index: int
    item_id: str
    document_id: str
    chunk_id: str
    title: str
    source_locator: str | None
    snippet: str

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-safe representation for API/CLI/MCP payloads."""

        return {
            "index": self.index,
            "item_id": self.item_id,
            "document_id": self.document_id,
            "chunk_id": self.chunk_id,
            "title": self.title,
            "source_locator": self.source_locator,
            "snippet": self.snippet,
        }


@dataclass(frozen=True, slots=True)
class HybridSearchResult:
    """Result of one hybrid search, including channel and vector diagnostics."""

    query: str
    mode: str
    hits: tuple[HybridHit, ...]
    degraded: bool
    degraded_reason: str | None
    vector: dict[str, Any]
    channels: dict[str, int]

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-safe representation for API/CLI/MCP payloads."""

        return {
            "query": self.query,
            "mode": self.mode,
            "hits": [hit.to_dict() for hit in self.hits],
            "count": len(self.hits),
            "degraded": self.degraded,
            "degraded_reason": self.degraded_reason,
            "vector": dict(self.vector),
            "channels": dict(self.channels),
        }


class HybridSearcher:
    """Fuse the FTS5 and vector channels into ranked document-level hits."""

    def __init__(
        self,
        database: Database,
        *,
        embedder: EmbeddingProvider | None = None,
        vector_manager: VectorIndexManager | None = None,
        rrf_k: int = 60,
        fts_candidate_limit: int = 60,
        vector_candidate_limit: int = 60,
    ) -> None:
        self._database = database
        self._embedder = embedder
        self._vector_manager = (
            vector_manager
            if vector_manager is not None
            else VectorIndexManager(database, embedder=embedder)
        )
        self._search = SearchRepository()
        self._index = IndexManager(database)
        self._rrf_k = _positive_int(rrf_k, field="rrf_k")
        self._fts_candidate_limit = _positive_int(
            fts_candidate_limit, field="fts_candidate_limit"
        )
        self._vector_candidate_limit = _positive_int(
            vector_candidate_limit, field="vector_candidate_limit"
        )

    # ------------------------------------------------------------------
    # Search
    # ------------------------------------------------------------------
    def search(
        self,
        query: str,
        *,
        limit: int = 10,
        mode: str = _MODE_HYBRID,
        filters: SearchFilters | None = None,
        candidate_limit: int | None = None,
    ) -> HybridSearchResult:
        """Run the requested channel(s) and fuse them with RRF.

        ``mode`` is ``hybrid`` (both channels), ``fts`` (full-text only), or
        ``vector`` (vector only).  Invalid queries raise
        :class:`~infoworld.domain.errors.InvalidQueryError` and invalid
        arguments raise :class:`~infoworld.domain.errors.ValidationError`.
        A vector failure never raises: it degrades to full-text results.
        """

        tokens = tokenize_search_query(query)
        resolved_mode = _resolve_mode(mode)
        checked_limit = _positive_int(limit, field="limit")
        checked_filters = _resolve_filters(filters)
        if candidate_limit is None:
            fts_limit = self._fts_candidate_limit
            vector_limit = self._vector_candidate_limit
        else:
            fts_limit = _positive_int(candidate_limit, field="candidate_limit")
            vector_limit = fts_limit

        vector_payload = self._vector_status()
        vector_reason = _vector_degraded_reason(vector_payload)

        fts_hits: list[ChunkSearchHit] = []
        if resolved_mode != _MODE_VECTOR:
            fts_hits = self._fts_channel(
                tokens, limit=fts_limit, filters=checked_filters
            )

        vector_hits: list[VectorHit] = []
        vector_error: str | None = None
        if resolved_mode != _MODE_FTS:
            if bool(vector_payload.get("usable", False)):
                try:
                    vector_hits = list(
                        self._vector_manager.search_text(
                            query,
                            limit=vector_limit,
                            filters=checked_filters,
                        )
                    )
                except EmbeddingError:
                    # The provider is configured but failed at query time; the
                    # full-text channel is still valid, so degrade explicitly.
                    vector_hits = []
                    vector_error = _DEGRADED_PROVIDER_UNAVAILABLE
                except Exception:  # noqa: BLE001 - retrieval must not crash here
                    vector_hits = []
                    vector_error = _DEGRADED_SEARCH_ERROR
                if len(vector_hits) > vector_limit:
                    vector_hits = vector_hits[:vector_limit]

        if resolved_mode == _MODE_FTS:
            degraded = True
            degraded_reason = _DEGRADED_MODE_FTS
        else:
            degraded_reason = vector_error or vector_reason
            degraded = degraded_reason is not None

        fused = self._fuse(fts_hits, vector_hits, tokens)[:checked_limit]
        return HybridSearchResult(
            query=query,
            mode=resolved_mode,
            hits=tuple(fused),
            degraded=degraded,
            degraded_reason=degraded_reason,
            vector=vector_payload,
            channels={"fts": len(fts_hits), "vector": len(vector_hits)},
        )

    # ------------------------------------------------------------------
    # Context building
    # ------------------------------------------------------------------
    def collect_context(
        self,
        hits: Sequence[HybridHit],
        *,
        max_chars: int = 6000,
        max_chunks_per_item: int = 2,
    ) -> tuple[Citation, ...]:
        """Turn ranked hits into numbered citations under a character budget.

        Hits are visited in order; at most ``max_chunks_per_item`` chunks per
        ``item_id`` are kept, and the budget counts titles plus snippets.  The
        first citation is always returned (its snippet is truncated when it
        cannot fit alone); iteration stops at the first citation that would
        exceed ``max_chars``.  Citation indexes start at 1 and are contiguous.
        """

        checked_chars = _positive_int(max_chars, field="max_chars")
        checked_per_item = _positive_int(
            max_chunks_per_item, field="max_chunks_per_item"
        )
        citations: list[Citation] = []
        per_item: dict[str, int] = {}
        used_chars = 0
        for hit in hits:
            if per_item.get(hit.item_id, 0) >= checked_per_item:
                continue
            title = hit.title
            snippet = hit.snippet
            cost = len(title) + len(snippet)
            if citations:
                if used_chars + cost > checked_chars:
                    break
            elif cost > checked_chars:
                # The very first source is still worth citing: keep the title
                # and truncate the snippet so the budget can never go negative.
                allowance = checked_chars - len(title)
                snippet = snippet[:allowance] if allowance > 0 else ""
                cost = len(title) + len(snippet)
            citations.append(
                Citation(
                    index=len(citations) + 1,
                    item_id=hit.item_id,
                    document_id=hit.document_id,
                    chunk_id=hit.chunk_id,
                    title=title,
                    source_locator=hit.source_locator,
                    snippet=snippet,
                )
            )
            per_item[hit.item_id] = per_item.get(hit.item_id, 0) + 1
            used_chars += cost
        return tuple(citations)

    # ------------------------------------------------------------------
    # Channel internals
    # ------------------------------------------------------------------
    def _fts_channel(
        self,
        tokens: tuple[str, ...],
        *,
        limit: int,
        filters: SearchFilters | None,
    ) -> list[ChunkSearchHit]:
        generation = self._index.active_generation
        with self._database.read() as conn:
            hits = self._search.search_chunks(
                conn,
                tokens,
                tokenizer=self._database.fts_tokenizer,
                limit=limit,
                generation=generation,
                filters=filters,
            )
        # Repository queries add headroom for document-level dedupe; the
        # hybrid channel uses its candidate limit as the ranking cutoff.
        return list(hits)[:limit]

    def _vector_status(self) -> dict[str, Any]:
        return _status_payload(self._vector_manager.status())

    # ------------------------------------------------------------------
    # Fusion
    # ------------------------------------------------------------------
    def _fuse(
        self,
        fts_hits: Sequence[ChunkSearchHit],
        vector_hits: Sequence[VectorHit],
        tokens: tuple[str, ...],
    ) -> list[HybridHit]:
        best_fts: dict[str, tuple[int, ChunkSearchHit]] = {}
        for rank, hit in enumerate(fts_hits, start=1):
            best_fts.setdefault(hit.document_id, (rank, hit))
        best_vector: dict[str, tuple[int, VectorHit]] = {}
        for rank, hit in enumerate(vector_hits, start=1):
            best_vector.setdefault(hit.document_id, (rank, hit))

        fused: list[HybridHit] = []
        for document_id in sorted(best_fts.keys() | best_vector.keys()):
            fts_entry = best_fts.get(document_id)
            vector_entry = best_vector.get(document_id)
            fts_rank = fts_entry[0] if fts_entry is not None else None
            vector_rank = vector_entry[0] if vector_entry is not None else None
            score = 0.0
            if fts_rank is not None:
                score += 1.0 / (self._rrf_k + fts_rank)
            if vector_rank is not None:
                score += 1.0 / (self._rrf_k + vector_rank)

            # Keep the candidate that contributes most as representative; on a
            # tie prefer the full-text order, then the vector order.
            if fts_entry is not None and (
                vector_entry is None or fts_rank <= vector_rank
            ):
                representative = fts_entry[1]
                snippet = representative.snippet
            elif vector_entry is not None:
                representative = vector_entry[1]
                snippet = make_snippet(representative.content, tokens)
            else:  # pragma: no cover - a document always has at least one entry
                continue
            fused.append(
                HybridHit(
                    item_id=representative.item_id,
                    document_id=representative.document_id,
                    chunk_id=representative.chunk_id,
                    title=representative.title,
                    primary_type=representative.primary_type,
                    category=representative.category,
                    tags=representative.tags,
                    snippet=snippet,
                    content=representative.content,
                    score=score,
                    updated_at=representative.updated_at,
                    source_locator=representative.source_locator,
                    cloud_policy=representative.cloud_policy,
                    security_level=representative.security_level,
                    fts_rank=fts_rank,
                    vector_rank=vector_rank,
                    vector_similarity=(
                        vector_entry[1].similarity
                        if vector_entry is not None
                        else None
                    ),
                )
            )

        fused.sort(
            key=lambda hit: (
                -hit.score,
                -hit.updated_at.timestamp(),
                hit.chunk_id,
            )
        )
        return fused


# ----------------------------------------------------------------------
# Validation and payload helpers
# ----------------------------------------------------------------------
def _positive_int(value: Any, *, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{field} must be an integer", field=field)
    if value < 1:
        raise ValidationError(f"{field} must be at least 1", field=field)
    return value


def _resolve_mode(mode: Any) -> str:
    if not isinstance(mode, str):
        raise ValidationError("mode must be text", field="mode")
    resolved = mode.strip().lower()
    if resolved not in _MODES:
        raise ValidationError(
            "mode must be one of: hybrid, fts, vector",
            field="mode",
            details={"allowed": list(_MODES)},
        )
    return resolved


def _resolve_filters(filters: Any) -> SearchFilters | None:
    if filters is None:
        return None
    if not isinstance(filters, SearchFilters):
        raise ValidationError(
            "filters must be a SearchFilters instance", field="filters"
        )
    return filters


def _status_payload(status: Any) -> dict[str, Any]:
    """Normalise a vector-index status into a JSON-safe mapping."""

    to_dict = getattr(status, "to_dict", None)
    if callable(to_dict):
        raw: Any = to_dict()
    elif isinstance(status, Mapping):
        raw = status
    else:
        raise ValidationError(
            "vector_manager.status() returned an unsupported value",
            field="vector_manager",
        )
    if not isinstance(raw, Mapping):
        raise ValidationError(
            "vector index status must be a mapping",
            field="vector_manager",
        )
    return {str(key): _json_safe_value(value) for key, value in raw.items()}


def _json_safe_value(value: Any) -> Any:
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, datetime):
        return value.isoformat()
    if isinstance(value, Mapping):
        return {str(key): _json_safe_value(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [_json_safe_value(item) for item in value]
    return str(value)


def _vector_degraded_reason(payload: Mapping[str, Any]) -> str | None:
    """Map vector-index state to a stable degradation reason (or ``None``)."""

    state = str(payload.get("status", ""))
    if state == "disabled":
        return _DEGRADED_VECTOR_DISABLED
    if bool(payload.get("usable", False)):
        pending = _safe_count(payload.get("pending_chunks"))
        chunk_count = _safe_count(payload.get("chunk_count"))
        expected = _safe_count(payload.get("expected_chunk_count"))
        if pending > 0 or chunk_count < expected:
            return _DEGRADED_INDEX_INCOMPLETE
        return None
    if not bool(payload.get("provider_available", False)):
        return _DEGRADED_PROVIDER_UNAVAILABLE
    return _DEGRADED_INDEX_UNAVAILABLE


def _safe_count(value: Any) -> int:
    if isinstance(value, bool):
        return int(value)
    try:
        return int(value)
    except (TypeError, ValueError):
        return 0
