"""Structured search-index generations.

The canonical ``documents`` table is the durable source of truth.  Chunks are a
derived search layer tagged with an index *generation*: when the chunker or the
supported parser set changes, a new generation is built from canonical text and
atomically becomes active.  Queries only ever read the active generation, so a
half-built rebuild can never pollute search results.

Keeping the previous generation allows an operator to inspect or roll back a
rebuild; generations older than that are removed together with their FTS rows.
"""

from __future__ import annotations

import sqlite3
import uuid
from dataclasses import dataclass
from datetime import datetime
from typing import Any

from ..domain.models import Document, DocumentChunk
from ..domain.validation import format_timestamp, utc_now
from ..parsing.chunking import (
    CHUNKER_VERSION,
    DEFAULT_MAX_CHARS,
    TextChunk,
    chunk_text,
)
from .database import Database
from .repositories import ChunkRepository

__all__ = [
    "ACTIVE_GENERATION_KEY",
    "CHUNKER_VERSION_KEY",
    "IndexManager",
    "IndexStatus",
]

ACTIVE_GENERATION_KEY = "active_index_generation"
CHUNKER_VERSION_KEY = "chunker_version"

_READY = "ready"
_BUILDING = "building"
_FAILED = "failed"


@dataclass(frozen=True, slots=True)
class IndexStatus:
    active_generation: int
    chunker_version: str
    status: str
    document_count: int
    chunk_count: int

    def to_dict(self) -> dict[str, Any]:
        return {
            "active_generation": self.active_generation,
            "chunker_version": self.chunker_version,
            "status": self.status,
            "document_count": self.document_count,
            "chunk_count": self.chunk_count,
        }


class IndexManager:
    """Own chunk persistence and generation rebuilds for one database."""

    def __init__(
        self,
        database: Database,
        *,
        chunker_version: str = CHUNKER_VERSION,
        max_chars: int = DEFAULT_MAX_CHARS,
    ) -> None:
        if not isinstance(database, Database):
            raise TypeError("database must be a Database")
        if not isinstance(chunker_version, str) or not chunker_version.strip():
            raise ValueError("chunker_version must be non-empty text")
        self._db = database
        self._chunker_version = chunker_version.strip()
        self._max_chars = max_chars
        self._chunks = ChunkRepository()

    @property
    def chunker_version(self) -> str:
        return self._chunker_version

    @property
    def active_generation(self) -> int:
        with self._db.read() as conn:
            return self._active_generation(conn)

    # ------------------------------------------------------------------
    # Public lifecycle
    # ------------------------------------------------------------------
    def ensure_current(self) -> IndexStatus:
        """Build or rebuild the active generation when it is missing/stale."""

        with self._db.read() as conn:
            status = self._status(conn)
        if (
            status.active_generation > 0
            and status.status == _READY
            and status.chunker_version == self._chunker_version
        ):
            return status
        return self.rebuild()

    def status(self) -> IndexStatus:
        with self._db.read() as conn:
            return self._status(conn)

    def rebuild(self) -> IndexStatus:
        """Build a fresh generation from every canonical document.

        The whole build is one transaction: either the new generation becomes
        active with complete counts, or the previous active generation remains
        untouched.  Documents processed concurrently keep their chunks in the
        old generation and will be re-chunked after the next parse or rebuild.
        """

        now = utc_now()
        with self._db.transaction() as conn:
            conn.execute(
                "UPDATE index_generations SET status = ?, completed_at = ? "
                "WHERE status = ?",
                (_FAILED, format_timestamp(now), _BUILDING),
            )
            generation = self._next_generation(conn)
            conn.execute(
                "INSERT INTO index_generations("
                "generation, chunker_version, status, document_count, "
                "chunk_count, created_at) VALUES (?, ?, ?, 0, 0, ?)",
                (
                    generation,
                    self._chunker_version,
                    _BUILDING,
                    format_timestamp(now),
                ),
            )

            rows = conn.execute(
                "SELECT d.id AS document_id, d.item_id AS item_id, "
                "d.revision AS revision, d.canonical_text AS canonical_text, "
                "i.title AS title "
                "FROM documents d JOIN items i ON i.id = d.item_id "
                "ORDER BY d.item_id ASC, d.revision ASC"
            ).fetchall()
            document_count = 0
            for row in rows:
                self._insert_chunks(
                    conn,
                    document_id=str(row["document_id"]),
                    item_id=str(row["item_id"]),
                    revision=int(row["revision"]),
                    canonical_text=str(row["canonical_text"]),
                    item_title=str(row["title"]),
                    generation=generation,
                    created_at=now,
                )
                document_count += 1

            chunk_count = self._chunks.count_for_generation(conn, generation)
            conn.execute(
                "UPDATE index_generations SET status = ?, document_count = ?, "
                "chunk_count = ?, completed_at = ? WHERE generation = ?",
                (
                    _READY,
                    document_count,
                    chunk_count,
                    format_timestamp(now),
                    generation,
                ),
            )
            self._set_metadata(conn, ACTIVE_GENERATION_KEY, str(generation))
            self._set_metadata(
                conn, CHUNKER_VERSION_KEY, self._chunker_version
            )
            self._prune_old_generations(conn, keep_from=generation - 1)
            return IndexStatus(
                active_generation=generation,
                chunker_version=self._chunker_version,
                status=_READY,
                document_count=document_count,
                chunk_count=chunk_count,
            )

    # ------------------------------------------------------------------
    # Per-document indexing (capture and worker transactions)
    # ------------------------------------------------------------------
    def chunk_document(
        self,
        conn: sqlite3.Connection,
        document: Document,
        *,
        item_title: str,
        generation: int | None = None,
        created_at: datetime | None = None,
    ) -> int:
        """Replace the document's chunks in the active generation."""

        target = generation if generation is not None else self._active_generation(conn)
        if target <= 0:
            return 0
        self._chunks.delete_for_document(
            conn, document.id, generation=target
        )
        inserted = self._insert_chunks(
            conn,
            document_id=document.id,
            item_id=document.item_id,
            revision=document.revision,
            canonical_text=document.canonical_text,
            item_title=item_title,
            generation=target,
            created_at=created_at or utc_now(),
        )
        self._refresh_generation_counts(conn, target)
        return inserted

    # ------------------------------------------------------------------
    # Internals
    # ------------------------------------------------------------------
    def _insert_chunks(
        self,
        conn: sqlite3.Connection,
        *,
        document_id: str,
        item_id: str,
        revision: int,
        canonical_text: str,
        item_title: str,
        generation: int,
        created_at: datetime,
    ) -> int:
        pieces = chunk_text(canonical_text, max_chars=self._max_chars)
        for piece in pieces:
            chunk = _to_domain_chunk(
                piece,
                document_id=document_id,
                item_id=item_id,
                revision=revision,
                generation=generation,
                chunker_version=self._chunker_version,
                created_at=created_at,
            )
            self._chunks.add(conn, chunk, item_title=item_title)
        return len(pieces)

    def _status(self, conn: sqlite3.Connection) -> IndexStatus:
        generation = self._active_generation(conn)
        if generation <= 0:
            return IndexStatus(0, self._chunker_version, "empty", 0, 0)
        row = conn.execute(
            "SELECT chunker_version, status, document_count, chunk_count "
            "FROM index_generations WHERE generation = ?",
            (generation,),
        ).fetchone()
        if row is None:
            return IndexStatus(0, self._chunker_version, "empty", 0, 0)
        return IndexStatus(
            active_generation=generation,
            chunker_version=str(row["chunker_version"]),
            status=str(row["status"]),
            document_count=int(row["document_count"]),
            chunk_count=int(row["chunk_count"]),
        )

    @staticmethod
    def _active_generation(conn: sqlite3.Connection) -> int:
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
    def _next_generation(conn: sqlite3.Connection) -> int:
        row = conn.execute(
            "SELECT COALESCE(MAX(generation), 0) AS maximum "
            "FROM index_generations"
        ).fetchone()
        return int(row["maximum"]) + 1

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
    def _refresh_generation_counts(
        conn: sqlite3.Connection, generation: int
    ) -> None:
        conn.execute(
            "UPDATE index_generations SET "
            "document_count = ("
            "  SELECT COUNT(DISTINCT document_id) FROM chunks "
            "  WHERE generation = ?"
            "), chunk_count = ("
            "  SELECT COUNT(*) FROM chunks WHERE generation = ?"
            ") WHERE generation = ?",
            (generation, generation, generation),
        )

    def _prune_old_generations(
        self, conn: sqlite3.Connection, *, keep_from: int
    ) -> None:
        if keep_from < 1:
            return
        rows = conn.execute(
            "SELECT generation FROM index_generations WHERE generation < ?",
            (keep_from,),
        ).fetchall()
        for row in rows:
            self._chunks.delete_generation(conn, int(row["generation"]))
            conn.execute(
                "DELETE FROM index_generations WHERE generation = ?",
                (int(row["generation"]),),
            )


def _to_domain_chunk(
    piece: TextChunk,
    *,
    document_id: str,
    item_id: str,
    revision: int,
    generation: int,
    chunker_version: str,
    created_at: datetime,
) -> DocumentChunk:
    return DocumentChunk(
        id=str(uuid.uuid4()),
        document_id=document_id,
        item_id=item_id,
        revision=revision,
        generation=generation,
        ordinal=piece.ordinal,
        heading=piece.heading,
        content=piece.text,
        content_hash=piece.content_hash,
        char_start=piece.char_start,
        char_end=piece.char_end,
        chunker_version=chunker_version,
        created_at=created_at,
    )
