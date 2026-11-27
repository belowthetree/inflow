"""Vector index generations on top of SQLite.

Vectors are derived data: each :class:`~infoworld.domain.models.DocumentChunk`
of the *active* chunk generation can have one embedding per embedding
generation.  An embedding generation records the provider, model and
dimensions, and is bound to the chunk generation it was built from.  Changing
the embedder, its dimensions, or the chunk generation makes the current
generation unusable; a rebuild produces a new generation and atomically
switches the active pointer, keeping the previous one for rollback.

The default comparison is an exact cosine scan in Python.  That is
intentionally simple and deterministic: for a local personal library the
candidate set is small, and no native extension is required.  The storage
format (float32 BLOB) and repository API are the seam where an ANN index can be
added later without changing retrieval code.
"""

from __future__ import annotations

import heapq
import sqlite3
from dataclasses import dataclass
from datetime import datetime
from operator import mul
from typing import Any, Iterable, Sequence

from ..domain.errors import StorageError
from ..domain.retrieval import SearchFilters, VectorHit
from ..domain.validation import format_timestamp, utc_now
from ..rag.embeddings import EmbeddingError, blob_to_vector, vector_to_blob
from .database import Database
from .index import ACTIVE_GENERATION_KEY
from .repositories import ItemRepository
from .sql_filters import item_filter_clauses, visibility_clauses

if False:  # pragma: no cover - typing-only import without runtime cycle
    from ..rag.embeddings import EmbeddingProvider

__all__ = [
    "EMBEDDING_ACTIVE_KEY",
    "EmbeddingIndexStatus",
    "VectorIndexManager",
    "VectorRepository",
]

EMBEDDING_ACTIVE_KEY = "active_embedding_generation"
_LAST_ERROR_KEY = "embedding_last_error"
_READY = "ready"
_BUILDING = "building"
_FAILED = "failed"
_EMPTY = "empty"
_DISABLED = "disabled"
# A rebuild embeds every active chunk outside the write transaction; cap the
# in-memory batch so a pathological library cannot exhaust memory.
_MAX_REBUILD_CHUNKS = 200_000


@dataclass(frozen=True, slots=True)
class EmbeddingIndexStatus:
    """Public state of the active embedding generation."""

    generation: int
    index_generation: int
    provider_id: str
    model: str
    dimensions: int
    status: str
    chunk_count: int
    expected_chunk_count: int = 0
    pending_chunks: int = 0
    usable: bool = False
    provider_available: bool = False
    last_error: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "generation": self.generation,
            "index_generation": self.index_generation,
            "provider_id": self.provider_id,
            "model": self.model,
            "dimensions": self.dimensions,
            "status": self.status,
            "chunk_count": self.chunk_count,
            "expected_chunk_count": self.expected_chunk_count,
            "pending_chunks": self.pending_chunks,
            "usable": self.usable,
            "provider_available": self.provider_available,
            "last_error": self.last_error,
        }


class VectorRepository:
    """Persistence and exact cosine search for chunk embeddings."""

    def add_many(
        self,
        conn: sqlite3.Connection,
        generation: int,
        rows: Sequence[tuple[str, str, str, Sequence[float]]],
    ) -> int:
        """Insert ``(chunk_id, item_id, content_hash, vector)`` rows."""

        if not isinstance(generation, int) or isinstance(generation, bool):
            raise StorageError("embedding generation must be an integer")

        now = format_timestamp(utc_now())
        inserted = 0
        for chunk_id, item_id, content_hash, vector in rows:
            dimensions = len(vector)
            conn.execute(
                "INSERT INTO chunk_embeddings("
                "chunk_id, generation, item_id, dimensions, vector, "
                "content_hash, created_at) VALUES (?, ?, ?, ?, ?, ?, ?) "
                "ON CONFLICT(chunk_id, generation) DO UPDATE SET "
                "dimensions = excluded.dimensions, vector = excluded.vector, "
                "content_hash = excluded.content_hash, "
                "created_at = excluded.created_at",
                (
                    chunk_id,
                    generation,
                    item_id,
                    dimensions,
                    vector_to_blob(vector),
                    content_hash,
                    now,
                ),
            )
            inserted += 1
        return inserted

    def delete_for_item(
        self,
        conn: sqlite3.Connection,
        item_id: str,
        *,
        generation: int | None = None,
    ) -> int:
        clause = "item_id = ?"
        params: list[Any] = [item_id]
        if generation is not None:
            clause += " AND generation = ?"
            params.append(generation)
        cursor = conn.execute(
            f"DELETE FROM chunk_embeddings WHERE {clause}", params
        )
        return int(cursor.rowcount or 0)

    def count_for_generation(
        self, conn: sqlite3.Connection, generation: int
    ) -> int:
        row = conn.execute(
            "SELECT COUNT(*) AS total FROM chunk_embeddings "
            "WHERE generation = ?",
            (generation,),
        ).fetchone()
        return int(row["total"]) if row is not None else 0

    def search(
        self,
        conn: sqlite3.Connection,
        query_vector: Sequence[float],
        *,
        generation: int,
        index_generation: int,
        limit: int,
        filters: SearchFilters | None = None,
    ) -> list[VectorHit]:
        """Return the highest-cosine chunks for one query vector."""

        if not query_vector:
            raise EmbeddingError("query vector must not be empty")
        if limit <= 0:
            return []
        clauses = [
            "e.generation = ?",
            "c.generation = ?",
            "d.revision = i.current_revision",
            *visibility_clauses(),
        ]
        params: list[Any] = [generation, index_generation]
        filter_clauses, filter_params = item_filter_clauses(filters)
        clauses.extend(filter_clauses)
        params.extend(filter_params)
        rows = conn.execute(
            "SELECT e.chunk_id AS chunk_id, e.item_id AS item_id, "
            "e.vector AS vector, e.dimensions AS dimensions, "
            "c.document_id AS document_id, c.content AS content, "
            "c.content_hash AS content_hash, "
            "d.source_locator AS source_locator, "
            "i.title AS title, i.primary_type AS primary_type, "
            "i.category AS category, i.tags_json AS tags_json, "
            "i.updated_at AS updated_at, i.cloud_policy AS cloud_policy, "
            "i.security_level AS security_level "
            "FROM chunk_embeddings e "
            "JOIN chunks c ON c.id = e.chunk_id "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            f"WHERE {' AND '.join(clauses)}",
            params,
        ).fetchall()
        expected_dimensions = len(query_vector)
        scored: list[tuple[float, str, VectorHit]] = []
        for row in rows:
            if int(row["dimensions"]) != expected_dimensions:
                # A mismatched row belongs to a corrupt/foreign generation and
                # must not break retrieval for every other chunk.
                continue
            try:
                vector = blob_to_vector(row["vector"])
            except EmbeddingError:
                continue
            if len(vector) != expected_dimensions:
                continue
            similarity = float(sum(map(mul, query_vector, vector)))
            if similarity <= 0.0:
                continue
            scored.append(
                (
                    similarity,
                    str(row["chunk_id"]),
                    VectorHit(
                        chunk_id=str(row["chunk_id"]),
                        item_id=str(row["item_id"]),
                        document_id=str(row["document_id"]),
                        title=str(row["title"]),
                        primary_type=str(row["primary_type"]),
                        category=(
                            str(row["category"])
                            if row["category"] is not None
                            else None
                        ),
                        tags=_decode_tags(row["tags_json"]),
                        content=str(row["content"]),
                        updated_at=_parse_datetime(row["updated_at"]),
                        source_locator=(
                            str(row["source_locator"])
                            if row["source_locator"] is not None
                            else None
                        ),
                        cloud_policy=str(row["cloud_policy"]),
                        security_level=str(row["security_level"]),
                        similarity=similarity,
                    ),
                )
            )
        best = heapq.nlargest(
            min(limit, len(scored)),
            scored,
            key=lambda entry: (entry[0], entry[1]),
        )
        return [hit for _, _, hit in best]


class VectorIndexManager:
    """Own embedding generations, incremental embedding, and status."""

    def __init__(
        self,
        database: Database,
        *,
        embedder: Any | None = None,
        batch_size: int = 32,
    ) -> None:
        if not isinstance(database, Database):
            raise TypeError("database must be a Database")
        if isinstance(batch_size, bool) or not isinstance(batch_size, int):
            raise ValueError("batch_size must be an integer")
        if not 1 <= batch_size <= 256:
            raise ValueError("batch_size must be between 1 and 256")
        self._db = database
        self._embedder = embedder
        self._batch_size = batch_size
        self._vectors = VectorRepository()
        self._items = ItemRepository()

    @property
    def embedder(self) -> Any | None:
        return self._embedder

    def set_embedder(self, embedder: Any | None) -> None:
        """Swap the provider (for example after a RAG settings update)."""

        self._embedder = embedder

    # ------------------------------------------------------------------
    # Status
    # ------------------------------------------------------------------
    def status(self) -> EmbeddingIndexStatus:
        with self._db.read() as conn:
            return self._status(conn)

    def is_usable(self) -> bool:
        return self.status().usable

    def search_text(
        self,
        query: str,
        *,
        limit: int = 20,
        filters: SearchFilters | None = None,
    ) -> list[VectorHit]:
        """Embed ``query`` and return the nearest active-generation chunks.

        Returns an empty list when no usable vector generation exists so the
        hybrid channel can degrade explicitly instead of treating "not built"
        as "no relevant information".
        """

        if not isinstance(query, str) or not query.strip():
            return []
        if self._embedder is None:
            return []
        status = self.status()
        if not status.usable:
            return []
        if isinstance(limit, bool) or not isinstance(limit, int) or limit <= 0:
            return []
        query_vector = self._embedder.embed_query(query)
        if len(query_vector) != status.dimensions:
            raise EmbeddingError(
                "query embedding dimensions do not match the vector index",
                code="embedding_dimension_mismatch",
                details={
                    "expected": status.dimensions,
                    "actual": len(query_vector),
                },
            )
        with self._db.read() as conn:
            return self._vectors.search(
                conn,
                query_vector,
                generation=status.generation,
                index_generation=status.index_generation,
                limit=limit,
                filters=filters,
            )

    # ------------------------------------------------------------------
    # Build lifecycle
    # ------------------------------------------------------------------
    def ensure_current(self) -> EmbeddingIndexStatus:
        """Rebuild when the configured provider/generation no longer matches.

        Failures never propagate: the core must stay usable in full-text-only
        mode, so the error is recorded for ``rag status`` instead.
        """

        status = self.status()
        if status.usable:
            return status
        if self._embedder is None or not self._provider_available():
            return status
        try:
            return self.rebuild()
        except Exception as exc:  # noqa: BLE001 - degrade, never block startup
            self._record_error(exc)
            return self.status()

    def rebuild(self) -> EmbeddingIndexStatus:
        """Embed every active chunk into a fresh generation and switch to it."""

        if self._embedder is None:
            raise EmbeddingError(
                "embedding provider is not configured",
                code="embedding_unavailable",
            )
        if not self._provider_available():
            raise EmbeddingError(
                "embedding provider is not available",
                code="embedding_unavailable",
                details={"provider": str(getattr(self._embedder, "provider_id", ""))},
            )
        with self._db.read() as conn:
            index_generation = self._active_chunk_generation(conn)
            rows = self._chunk_rows_for_generation(conn, index_generation)
            next_generation = self._next_generation(conn)
        if len(rows) > _MAX_REBUILD_CHUNKS:
            raise EmbeddingError(
                "the vector index is too large to rebuild synchronously",
                code="vector_index_too_large",
                details={"chunks": len(rows), "maximum": _MAX_REBUILD_CHUNKS},
            )

        provider_id, model, dimensions = self._provider_identity()
        embedded: list[tuple[str, str, str, tuple[float, ...]]] = []
        for batch in _batched(rows, self._batch_size):
            texts = [self._embedding_text(row) for row in batch]
            try:
                vectors = self._embedder.embed_documents(texts)
            except EmbeddingError:
                raise
            except Exception as exc:  # noqa: BLE001 - normalise provider crashes
                raise EmbeddingError(
                    "embedding provider failed",
                    code="embedding_provider_error",
                    details={"provider": provider_id, "reason": type(exc).__name__},
                ) from None
            if len(vectors) != len(batch):
                raise EmbeddingError(
                    "embedding provider returned a wrong number of vectors",
                    code="embedding_provider_error",
                    details={"provider": provider_id},
                )
            for row, vector in zip(batch, vectors):
                if len(vector) != dimensions:
                    raise EmbeddingError(
                        "embedding dimensions do not match the configured value",
                        code="embedding_dimension_mismatch",
                        details={
                            "expected": dimensions,
                            "actual": len(vector),
                        },
                    )
                embedded.append(
                    (
                        str(row["chunk_id"]),
                        str(row["item_id"]),
                        str(row["content_hash"]),
                        vector,
                    )
                )

        now = utc_now()
        with self._db.transaction() as conn:
            current_index_generation = self._active_chunk_generation(conn)
            if current_index_generation != index_generation:
                raise EmbeddingError(
                    "the chunk index changed during the vector rebuild",
                    code="vector_index_generation_changed",
                    details={
                        "expected": index_generation,
                        "current": current_index_generation,
                    },
                )
            conn.execute(
                "INSERT INTO embedding_generations("
                "generation, index_generation, provider_id, model, dimensions, "
                "status, chunk_count, created_at) "
                "VALUES (?, ?, ?, ?, ?, ?, 0, ?)",
                (
                    next_generation,
                    index_generation,
                    provider_id,
                    model,
                    dimensions,
                    _BUILDING,
                    format_timestamp(now),
                ),
            )
            self._vectors.add_many(conn, next_generation, embedded)
            count = self._vectors.count_for_generation(conn, next_generation)
            conn.execute(
                "UPDATE embedding_generations SET status = ?, chunk_count = ?, "
                "completed_at = ? WHERE generation = ?",
                (_READY, count, format_timestamp(now), next_generation),
            )
            self._set_metadata(conn, EMBEDDING_ACTIVE_KEY, str(next_generation))
            self._clear_error(conn)
            self._prune_generations(conn, keep_from=next_generation - 1)
        with self._db.read() as conn:
            return self._status(conn)

    # ------------------------------------------------------------------
    # Incremental indexing (worker embed jobs)
    # ------------------------------------------------------------------
    def index_document(self, document_id: str) -> int:
        """Embed the current-revision chunks of one document.

        Returns the number of vectors written.  A stale document (an older
        revision of an item) is ignored rather than embedded, because search
        filters only read the current revision.
        """

        if self._embedder is None or not self._provider_available():
            raise EmbeddingError(
                "embedding provider is not available",
                code="embedding_unavailable",
            )
        status = self.status()
        if not status.usable:
            status = self.ensure_current()
            if not status.usable:
                raise EmbeddingError(
                    status.last_error
                    or "vector index is not ready",
                    code="vector_index_unavailable",
                )
        with self._db.read() as conn:
            item_id_row = conn.execute(
                "SELECT item_id FROM documents WHERE id = ?", (document_id,)
            ).fetchone()
            if item_id_row is None:
                return 0
            item_id = str(item_id_row["item_id"])
            rows = self._current_chunk_rows_for_item(conn, item_id)
            active_embedding_generation = self._active_embedding_generation(conn)
            active_index_generation = self._active_chunk_generation(conn)
            if not rows or active_embedding_generation <= 0:
                return 0
            row = self._generation_row(conn, active_embedding_generation)
            if row is None or str(row["status"]) != _READY:
                return 0
            if int(row["index_generation"]) != active_index_generation:
                return 0
            dimensions = int(row["dimensions"])
        embedded: list[tuple[str, str, str, tuple[float, ...]]] = []
        for batch in _batched(rows, self._batch_size):
            vectors = self._embed_documents(
                [self._embedding_text(row) for row in batch], dimensions
            )
            for row, vector in zip(batch, vectors):
                embedded.append(
                    (
                        str(row["chunk_id"]),
                        item_id,
                        str(row["content_hash"]),
                        vector,
                    )
                )
        with self._db.transaction() as conn:
            if self._active_embedding_generation(conn) != active_embedding_generation:
                # A concurrent rebuild switched generations; the job will be
                # retried/backfilled against the new generation.
                return 0
            self._vectors.delete_for_item(
                conn, item_id, generation=active_embedding_generation
            )
            self._vectors.add_many(conn, active_embedding_generation, embedded)
            self._refresh_generation_count(conn, active_embedding_generation)
        return len(embedded)

    def index_item(self, item_id: str) -> int:
        """Embed the current revision of one item."""

        with self._db.read() as conn:
            item = self._items.get(conn, item_id)
            if item is None:
                return 0
            row = conn.execute(
                "SELECT id FROM documents WHERE item_id = ? AND revision = ? "
                "ORDER BY id ASC LIMIT 1",
                (item.id, item.current_revision),
            ).fetchone()
        if row is None:
            return 0
        return self.index_document(str(row["id"]))

    def pending_item_ids(self, *, limit: int = 100) -> list[str]:
        """Items whose current-revision chunks have no vector yet."""

        status = self.status()
        if not status.usable:
            return []
        if isinstance(limit, bool) or not isinstance(limit, int) or limit <= 0:
            return []
        with self._db.read() as conn:
            rows = conn.execute(
                "SELECT DISTINCT c.item_id AS item_id FROM chunks c "
                "JOIN documents d ON d.id = c.document_id "
                "JOIN items i ON i.id = c.item_id "
                "LEFT JOIN chunk_embeddings e ON e.chunk_id = c.id "
                "AND e.generation = ? "
                "WHERE c.generation = ? AND d.revision = i.current_revision "
                "AND i.deleted_at IS NULL AND i.security_level <> 'secret' "
                "AND e.chunk_id IS NULL "
                "ORDER BY c.item_id ASC LIMIT ?",
                (status.generation, status.index_generation, limit),
            ).fetchall()
        return [str(row["item_id"]) for row in rows]

    def index_pending(self, *, limit: int = 100) -> int:
        """Backfill pending items; returns the number of vectors written."""

        written = 0
        for item_id in self.pending_item_ids(limit=limit):
            written += self.index_item(item_id)
        return written

    # ------------------------------------------------------------------
    # Internals
    # ------------------------------------------------------------------
    def _provider_available(self) -> bool:
        try:
            return bool(self._embedder is not None and self._embedder.available())
        except Exception:  # noqa: BLE001 - a broken provider means unavailable
            return False

    def _provider_identity(self) -> tuple[str, str, int]:
        provider_id = str(getattr(self._embedder, "provider_id", ""))
        model = str(getattr(self._embedder, "model", ""))
        dimensions = int(getattr(self._embedder, "dimensions", 0))
        if not provider_id or not model or dimensions <= 0:
            raise EmbeddingError(
                "embedding provider identity is incomplete",
                code="embedding_unavailable",
            )
        return provider_id, model, dimensions

    def _embed_documents(
        self, texts: Sequence[str], dimensions: int
    ) -> list[tuple[float, ...]]:
        try:
            vectors = self._embedder.embed_documents(texts)  # type: ignore[union-attr]
        except EmbeddingError:
            raise
        except Exception as exc:  # noqa: BLE001
            raise EmbeddingError(
                "embedding provider failed",
                code="embedding_provider_error",
                details={"reason": type(exc).__name__},
            ) from None
        if len(vectors) != len(texts):
            raise EmbeddingError(
                "embedding provider returned a wrong number of vectors",
                code="embedding_provider_error",
            )
        for vector in vectors:
            if len(vector) != dimensions:
                raise EmbeddingError(
                    "embedding dimensions do not match the configured value",
                    code="embedding_dimension_mismatch",
                    details={"expected": dimensions, "actual": len(vector)},
                )
        return vectors

    def _status(self, conn: sqlite3.Connection) -> EmbeddingIndexStatus:
        generation = self._active_embedding_generation(conn)
        index_generation = self._active_chunk_generation(conn)
        expected = self._expected_chunk_count(conn, index_generation)
        pending = self._pending_chunk_count(conn, generation, index_generation)
        provider_available = self._provider_available()
        if generation <= 0:
            return EmbeddingIndexStatus(
                generation=0,
                index_generation=index_generation,
                provider_id=str(getattr(self._embedder, "provider_id", "")),
                model=str(getattr(self._embedder, "model", "")),
                dimensions=int(getattr(self._embedder, "dimensions", 0) or 0),
                status=_DISABLED if self._embedder is None else _EMPTY,
                chunk_count=0,
                expected_chunk_count=expected,
                pending_chunks=pending,
                usable=False,
                provider_available=provider_available,
                last_error=self._read_error(conn),
            )
        row = self._generation_row(conn, generation)
        if row is None:
            return EmbeddingIndexStatus(
                generation=0,
                index_generation=index_generation,
                provider_id="",
                model="",
                dimensions=0,
                status=_EMPTY,
                chunk_count=0,
                expected_chunk_count=expected,
                pending_chunks=pending,
                usable=False,
                provider_available=provider_available,
                last_error=self._read_error(conn),
            )
        matches_config = False
        if self._embedder is not None:
            provider_id, model, dimensions = self._provider_identity()
            matches_config = (
                str(row["provider_id"]) == provider_id
                and str(row["model"]) == model
                and int(row["dimensions"]) == dimensions
            )
        usable = (
            str(row["status"]) == _READY
            and int(row["index_generation"]) == index_generation
            and matches_config
            and provider_available
        )
        return EmbeddingIndexStatus(
            generation=generation,
            index_generation=int(row["index_generation"]),
            provider_id=str(row["provider_id"]),
            model=str(row["model"]),
            dimensions=int(row["dimensions"]),
            status=str(row["status"]),
            chunk_count=int(row["chunk_count"]),
            expected_chunk_count=expected,
            pending_chunks=pending,
            usable=usable,
            provider_available=provider_available,
            last_error=self._read_error(conn),
        )

    def _chunk_rows_for_generation(
        self, conn: sqlite3.Connection, index_generation: int
    ) -> list[sqlite3.Row]:
        if index_generation <= 0:
            return []
        return conn.execute(
            "SELECT c.id AS chunk_id, c.item_id AS item_id, "
            "c.content AS content, c.heading AS heading, "
            "c.content_hash AS content_hash, i.title AS title "
            "FROM chunks c "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            "WHERE c.generation = ? AND d.revision = i.current_revision "
            "AND i.deleted_at IS NULL AND i.security_level <> 'secret' "
            "ORDER BY c.item_id ASC, c.document_id ASC, c.ordinal ASC",
            (index_generation,),
        ).fetchall()

    def _current_chunk_rows_for_item(
        self, conn: sqlite3.Connection, item_id: str
    ) -> list[sqlite3.Row]:
        rows = conn.execute(
            "SELECT c.id AS chunk_id, c.item_id AS item_id, c.heading AS heading, "
            "c.content AS content, c.content_hash AS content_hash, "
            "i.title AS title "
            "FROM chunks c "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            "WHERE c.item_id = ? AND c.generation = ? "
            "AND d.revision = i.current_revision "
            "AND i.deleted_at IS NULL AND i.security_level <> 'secret' "
            "ORDER BY c.document_id ASC, c.ordinal ASC",
            (item_id, self._active_chunk_generation(conn)),
        ).fetchall()
        return rows

    @staticmethod
    def _embedding_text(row: sqlite3.Row) -> str:
        title = str(row["title"] or "")
        heading = str(row["heading"] or "")
        content = str(row["content"] or "")
        parts = [part for part in (title, heading, content) if part]
        return "\n".join(parts)

    def _expected_chunk_count(
        self, conn: sqlite3.Connection, index_generation: int
    ) -> int:
        if index_generation <= 0:
            return 0
        row = conn.execute(
            "SELECT COUNT(*) AS total FROM chunks c "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            "WHERE c.generation = ? AND d.revision = i.current_revision "
            "AND i.deleted_at IS NULL AND i.security_level <> 'secret'",
            (index_generation,),
        ).fetchone()
        return int(row["total"]) if row is not None else 0

    def _pending_chunk_count(
        self,
        conn: sqlite3.Connection,
        generation: int,
        index_generation: int,
    ) -> int:
        if generation <= 0 or index_generation <= 0:
            return 0
        row = conn.execute(
            "SELECT COUNT(*) AS total FROM chunks c "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            "LEFT JOIN chunk_embeddings e ON e.chunk_id = c.id "
            "AND e.generation = ? "
            "WHERE c.generation = ? AND d.revision = i.current_revision "
            "AND i.deleted_at IS NULL AND i.security_level <> 'secret' "
            "AND e.chunk_id IS NULL",
            (generation, index_generation),
        ).fetchone()
        return int(row["total"]) if row is not None else 0

    @staticmethod
    def _active_chunk_generation(conn: sqlite3.Connection) -> int:
        row = conn.execute(
            "SELECT value FROM app_metadata WHERE key = ?",
            (ACTIVE_GENERATION_KEY,),
        ).fetchone()
        if row is None:
            return 0
        try:
            return max(0, int(str(row["value"])))
        except (TypeError, ValueError):
            return 0

    @staticmethod
    def _active_embedding_generation(conn: sqlite3.Connection) -> int:
        row = conn.execute(
            "SELECT value FROM app_metadata WHERE key = ?",
            (EMBEDDING_ACTIVE_KEY,),
        ).fetchone()
        if row is None:
            return 0
        try:
            return max(0, int(str(row["value"])))
        except (TypeError, ValueError):
            return 0

    @staticmethod
    def _generation_row(
        conn: sqlite3.Connection, generation: int
    ) -> sqlite3.Row | None:
        return conn.execute(
            "SELECT generation, index_generation, provider_id, model, "
            "dimensions, status, chunk_count FROM embedding_generations "
            "WHERE generation = ?",
            (generation,),
        ).fetchone()

    @staticmethod
    def _next_generation(conn: sqlite3.Connection) -> int:
        row = conn.execute(
            "SELECT COALESCE(MAX(generation), 0) AS maximum "
            "FROM embedding_generations"
        ).fetchone()
        return int(row["maximum"]) + 1

    @staticmethod
    def _refresh_generation_count(
        conn: sqlite3.Connection, generation: int
    ) -> None:
        conn.execute(
            "UPDATE embedding_generations SET chunk_count = ("
            "  SELECT COUNT(*) FROM chunk_embeddings WHERE generation = ?"
            ") WHERE generation = ?",
            (generation, generation),
        )

    def _prune_generations(
        self, conn: sqlite3.Connection, *, keep_from: int
    ) -> None:
        if keep_from < 1:
            return
        rows = conn.execute(
            "SELECT generation FROM embedding_generations WHERE generation < ?",
            (keep_from,),
        ).fetchall()
        for row in rows:
            conn.execute(
                "DELETE FROM embedding_generations WHERE generation = ?",
                (int(row["generation"]),),
            )

    @staticmethod
    def _set_metadata(
        conn: sqlite3.Connection, key: str, value: str
    ) -> None:
        conn.execute(
            "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
            "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (key, value),
        )

    @staticmethod
    def _clear_error(conn: sqlite3.Connection) -> None:
        conn.execute("DELETE FROM app_metadata WHERE key = ?", (_LAST_ERROR_KEY,))

    def _record_error(self, exc: BaseException) -> None:
        code = str(getattr(exc, "code", type(exc).__name__))
        message = str(getattr(exc, "message", str(exc)))
        text = f"{code}: {message}"[:500]
        try:
            with self._db.transaction() as conn:
                self._set_metadata(conn, _LAST_ERROR_KEY, text)
        except StorageError:
            return

    @staticmethod
    def _read_error(conn: sqlite3.Connection) -> str | None:
        row = conn.execute(
            "SELECT value FROM app_metadata WHERE key = ?", (_LAST_ERROR_KEY,)
        ).fetchone()
        return str(row["value"]) if row is not None else None


def _batched(
    rows: Sequence[sqlite3.Row], size: int
) -> Iterable[Sequence[sqlite3.Row]]:
    for start in range(0, len(rows), size):
        yield rows[start : start + size]


def _decode_tags(raw: Any) -> tuple[str, ...]:
    import json

    if raw is None:
        return ()
    try:
        decoded = json.loads(str(raw))
    except (TypeError, ValueError, json.JSONDecodeError):
        return ()
    if not isinstance(decoded, list):
        return ()
    return tuple(str(tag) for tag in decoded if isinstance(tag, str))


def _parse_datetime(raw: Any) -> datetime:
    from ..domain.validation import parse_timestamp

    return parse_timestamp(str(raw), field="items.updated_at")
