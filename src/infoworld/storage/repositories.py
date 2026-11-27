"""Parameterised SQL repositories for M1 entities and full-text search."""

from __future__ import annotations

import json
import sqlite3
from collections.abc import Sequence
from typing import Any, Mapping

from ..domain.enums import ItemType, SecurityLevel
from ..domain.errors import InvalidQueryError, StorageError
from ..domain.models import (
    Asset,
    Document,
    DocumentChunk,
    Item,
    Revision,
    SearchResult,
    Source,
)
from ..domain.retrieval import ChunkSearchHit, SearchFilters
from ..domain.validation import format_timestamp, parse_timestamp
from .search import (
    build_fts_match,
    like_pattern,
    make_snippet,
    should_use_fts,
)
from .sql_filters import item_filter_clauses, visibility_clauses

_ITEM_COLUMNS = (
    "id, title, primary_type, security_level, cloud_policy, "
    "current_revision, created_at, updated_at, summary, deleted_at, "
    "category, tags_json, format"
)
_SOURCE_COLUMNS = (
    "id, item_id, kind, uri_or_path, captured_at, source_app, metadata_json"
)
_ASSET_COLUMNS = (
    "id, item_id, storage_mode, object_key, original_name, mime_type, "
    "size_bytes, sha256, created_at"
)
_DOCUMENT_COLUMNS = (
    "id, item_id, revision, canonical_text, parser_id, parser_version, "
    "content_hash, created_at, source_locator"
)
_REVISION_COLUMNS = (
    "id, item_id, revision, patch_json, actor, created_at"
)
_CHUNK_COLUMNS = (
    "id, document_id, item_id, revision, generation, ordinal, heading, "
    "content, content_hash, char_start, char_end, chunker_version, created_at"
)


def _load_tags(value: str, *, field: str) -> tuple[str, ...]:
    try:
        decoded = json.loads(value)
    except (TypeError, json.JSONDecodeError) as exc:
        raise StorageError(
            f"stored {field} is not valid JSON", details={"field": field}
        ) from exc
    if not isinstance(decoded, list):
        raise StorageError(
            f"stored {field} is not a JSON array", details={"field": field}
        )
    return tuple(str(tag) for tag in decoded)


def _dump_tags(value: tuple[str, ...], *, field: str) -> str:
    try:
        return json.dumps(
            list(value),
            ensure_ascii=False,
            allow_nan=False,
            separators=(",", ":"),
        )
    except (TypeError, ValueError) as exc:
        raise StorageError(
            f"{field} is not JSON-serialisable", details={"field": field}
        ) from exc


def _dump_mapping(value: Mapping[str, Any], *, field: str) -> str:
    try:
        return json.dumps(
            dict(value),
            ensure_ascii=False,
            allow_nan=False,
            sort_keys=True,
            separators=(",", ":"),
        )
    except (TypeError, ValueError) as exc:
        raise StorageError(
            f"{field} is not JSON-serialisable", details={"field": field}
        ) from exc


def _load_mapping(value: str, *, field: str) -> dict[str, Any]:
    try:
        decoded = json.loads(value)
    except (TypeError, json.JSONDecodeError) as exc:
        raise StorageError(
            f"stored {field} is not valid JSON", details={"field": field}
        ) from exc
    if not isinstance(decoded, dict):
        raise StorageError(
            f"stored {field} is not a JSON object", details={"field": field}
        )
    return decoded


def _placeholders(values: Sequence[str]) -> str:
    return ",".join("?" for _ in values)


def _row_to_item(row: sqlite3.Row) -> Item:
    return Item(
        id=row["id"],
        title=row["title"],
        primary_type=row["primary_type"],
        security_level=row["security_level"],
        cloud_policy=row["cloud_policy"],
        current_revision=row["current_revision"],
        created_at=parse_timestamp(row["created_at"], field="items.created_at"),
        updated_at=parse_timestamp(row["updated_at"], field="items.updated_at"),
        summary=row["summary"],
        deleted_at=(
            parse_timestamp(row["deleted_at"], field="items.deleted_at")
            if row["deleted_at"] is not None
            else None
        ),
        category=row["category"],
        tags=_load_tags(row["tags_json"], field="items.tags_json"),
        format=row["format"],
    )


def _row_to_source(row: sqlite3.Row) -> Source:
    return Source(
        id=row["id"],
        item_id=row["item_id"],
        kind=row["kind"],
        uri=row["uri_or_path"],
        captured_at=parse_timestamp(
            row["captured_at"], field="sources.captured_at"
        ),
        source_app=row["source_app"],
        metadata=_load_mapping(row["metadata_json"], field="sources.metadata_json"),
    )


def _row_to_asset(row: sqlite3.Row) -> Asset:
    return Asset(
        id=row["id"],
        item_id=row["item_id"],
        storage_mode=row["storage_mode"],
        object_key=row["object_key"],
        original_name=row["original_name"],
        mime_type=row["mime_type"],
        size_bytes=row["size_bytes"],
        sha256=row["sha256"],
        created_at=parse_timestamp(row["created_at"], field="assets.created_at"),
    )


def _row_to_document(row: sqlite3.Row) -> Document:
    return Document(
        id=row["id"],
        item_id=row["item_id"],
        revision=row["revision"],
        canonical_text=row["canonical_text"],
        parser_id=row["parser_id"],
        parser_version=row["parser_version"],
        content_hash=row["content_hash"],
        created_at=parse_timestamp(
            row["created_at"], field="documents.created_at"
        ),
        source_locator=row["source_locator"],
    )


def _row_to_revision(row: sqlite3.Row) -> Revision:
    return Revision(
        id=row["id"],
        item_id=row["item_id"],
        revision=row["revision"],
        patch=_load_mapping(row["patch_json"], field="revisions.patch_json"),
        actor=row["actor"],
        created_at=parse_timestamp(
            row["created_at"], field="revisions.created_at"
        ),
    )


def _row_to_chunk(row: sqlite3.Row) -> DocumentChunk:
    return DocumentChunk(
        id=row["id"],
        document_id=row["document_id"],
        item_id=row["item_id"],
        revision=row["revision"],
        generation=row["generation"],
        ordinal=row["ordinal"],
        heading=row["heading"],
        content=row["content"],
        content_hash=row["content_hash"],
        char_start=row["char_start"],
        char_end=row["char_end"],
        chunker_version=row["chunker_version"],
        created_at=parse_timestamp(row["created_at"], field="chunks.created_at"),
    )


class ItemRepository:
    """CRUD operations for item metadata."""

    def insert(self, conn: sqlite3.Connection, item: Item) -> None:
        conn.execute(
            f"INSERT INTO items ({_ITEM_COLUMNS}) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                item.id,
                item.title,
                item.primary_type.value,
                item.security_level.value,
                item.cloud_policy.value,
                item.current_revision,
                format_timestamp(item.created_at),
                format_timestamp(item.updated_at),
                item.summary,
                (
                    format_timestamp(item.deleted_at)
                    if item.deleted_at is not None
                    else None
                ),
                item.category,
                _dump_tags(item.tags, field="item.tags"),
                item.format,
            ),
        )

    def update_classification(
        self,
        conn: sqlite3.Connection,
        item_id: str,
        *,
        category: str | None,
        tags: tuple[str, ...],
        format: str | None,
    ) -> bool:
        """Refresh derived classification without touching item timestamps."""

        cursor = conn.execute(
            "UPDATE items SET category = ?, tags_json = ?, format = ? "
            "WHERE id = ?",
            (
                category,
                _dump_tags(tags, field="item.tags"),
                format,
                item_id,
            ),
        )
        return cursor.rowcount == 1

    def update_metadata(
        self, conn: sqlite3.Connection, item: Item
    ) -> bool:
        """Persist title/summary/classification and the new revision counter.

        Callers must have validated the item (it is a domain model) and checked
        the expected revision under the same transaction.
        """

        cursor = conn.execute(
            "UPDATE items SET title = ?, summary = ?, category = ?, "
            "tags_json = ?, current_revision = ?, updated_at = ?, "
            "deleted_at = ? WHERE id = ?",
            (
                item.title,
                item.summary,
                item.category,
                _dump_tags(item.tags, field="item.tags"),
                item.current_revision,
                format_timestamp(item.updated_at),
                (
                    format_timestamp(item.deleted_at)
                    if item.deleted_at is not None
                    else None
                ),
                item.id,
            ),
        )
        return cursor.rowcount == 1

    def get(
        self,
        conn: sqlite3.Connection,
        item_id: str,
        *,
        include_deleted: bool = False,
    ) -> Item | None:
        sql = f"SELECT {_ITEM_COLUMNS} FROM items WHERE id = ?"
        if not include_deleted:
            sql += " AND deleted_at IS NULL"
        row = conn.execute(sql, (item_id,)).fetchone()
        return _row_to_item(row) if row is not None else None

    def list(
        self,
        conn: sqlite3.Connection,
        *,
        limit: int,
        offset: int = 0,
        item_type: ItemType | None = None,
        security_level: SecurityLevel | None = None,
        include_deleted: bool = False,
    ) -> list[Item]:
        clauses: list[str] = []
        params: list[Any] = []
        if not include_deleted:
            clauses.append("deleted_at IS NULL")
        if item_type is not None:
            clauses.append("primary_type = ?")
            params.append(item_type.value)
        if security_level is not None:
            clauses.append("security_level = ?")
            params.append(security_level.value)
        where = f" WHERE {' AND '.join(clauses)}" if clauses else ""
        params.extend((limit, offset))
        rows = conn.execute(
            f"SELECT {_ITEM_COLUMNS} FROM items{where} "
            "ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
            params,
        ).fetchall()
        return [_row_to_item(row) for row in rows]

    def list_by_ids(
        self,
        conn: sqlite3.Connection,
        item_ids: Sequence[str],
        *,
        include_deleted: bool = False,
    ) -> list[Item]:
        """Load several items with one query; callers order the result."""

        if not item_ids:
            return []
        sql = (
            f"SELECT {_ITEM_COLUMNS} FROM items "
            f"WHERE id IN ({_placeholders(item_ids)})"
        )
        if not include_deleted:
            sql += " AND deleted_at IS NULL"
        rows = conn.execute(sql, tuple(item_ids)).fetchall()
        return [_row_to_item(row) for row in rows]


class SourceRepository:
    """Persistence for item provenance records."""

    def add(self, conn: sqlite3.Connection, source: Source) -> None:
        conn.execute(
            f"INSERT INTO sources ({_SOURCE_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?)",
            (
                source.id,
                source.item_id,
                source.kind.value,
                source.uri,
                format_timestamp(source.captured_at),
                source.source_app,
                _dump_mapping(source.metadata, field="source.metadata"),
            ),
        )

    def list_for_item(
        self, conn: sqlite3.Connection, item_id: str
    ) -> list[Source]:
        rows = conn.execute(
            f"SELECT {_SOURCE_COLUMNS} FROM sources WHERE item_id = ? "
            "ORDER BY captured_at ASC, id ASC",
            (item_id,),
        ).fetchall()
        return [_row_to_source(row) for row in rows]

    def list_for_items(
        self, conn: sqlite3.Connection, item_ids: Sequence[str]
    ) -> dict[str, list[Source]]:
        """Batch provenance lookup used by aggregate reads (no N+1)."""

        if not item_ids:
            return {}
        rows = conn.execute(
            f"SELECT {_SOURCE_COLUMNS} FROM sources "
            f"WHERE item_id IN ({_placeholders(item_ids)}) "
            "ORDER BY captured_at ASC, id ASC",
            tuple(item_ids),
        ).fetchall()
        grouped: dict[str, list[Source]] = {}
        for row in rows:
            grouped.setdefault(row["item_id"], []).append(_row_to_source(row))
        return grouped


class AssetRepository:
    """Persistence for managed or referenced original assets."""

    def add(self, conn: sqlite3.Connection, asset: Asset) -> None:
        conn.execute(
            f"INSERT INTO assets ({_ASSET_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                asset.id,
                asset.item_id,
                asset.storage_mode.value,
                asset.object_key,
                asset.original_name,
                asset.mime_type,
                asset.size_bytes,
                asset.sha256,
                format_timestamp(asset.created_at),
            ),
        )

    def list_for_item(
        self, conn: sqlite3.Connection, item_id: str
    ) -> list[Asset]:
        rows = conn.execute(
            f"SELECT {_ASSET_COLUMNS} FROM assets WHERE item_id = ? "
            "ORDER BY created_at ASC, id ASC",
            (item_id,),
        ).fetchall()
        return [_row_to_asset(row) for row in rows]

    def list_for_items(
        self, conn: sqlite3.Connection, item_ids: Sequence[str]
    ) -> dict[str, list[Asset]]:
        """Batch asset lookup used by aggregate reads (no N+1)."""

        if not item_ids:
            return {}
        rows = conn.execute(
            f"SELECT {_ASSET_COLUMNS} FROM assets "
            f"WHERE item_id IN ({_placeholders(item_ids)}) "
            "ORDER BY created_at ASC, id ASC",
            tuple(item_ids),
        ).fetchall()
        grouped: dict[str, list[Asset]] = {}
        for row in rows:
            grouped.setdefault(row["item_id"], []).append(_row_to_asset(row))
        return grouped


class DocumentRepository:
    """Persistence for canonical text documents and their FTS rows."""

    def add(
        self,
        conn: sqlite3.Connection,
        document: Document,
        *,
        item_title: str,
    ) -> None:
        conn.execute(
            f"INSERT INTO documents ({_DOCUMENT_COLUMNS}) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                document.id,
                document.item_id,
                document.revision,
                document.canonical_text,
                document.parser_id,
                document.parser_version,
                document.content_hash,
                format_timestamp(document.created_at),
                document.source_locator,
            ),
        )
        conn.execute(
            "INSERT INTO documents_fts(document_id, item_id, title, body) "
            "VALUES (?, ?, ?, ?)",
            (
                document.id,
                document.item_id,
                item_title,
                document.canonical_text,
            ),
        )

    def list_for_item(
        self, conn: sqlite3.Connection, item_id: str
    ) -> list[Document]:
        rows = conn.execute(
            f"SELECT {_DOCUMENT_COLUMNS} FROM documents WHERE item_id = ? "
            "ORDER BY revision ASC, id ASC",
            (item_id,),
        ).fetchall()
        return [_row_to_document(row) for row in rows]

    def list_for_items(
        self, conn: sqlite3.Connection, item_ids: Sequence[str]
    ) -> dict[str, list[Document]]:
        """Batch canonical-text lookup used by aggregate reads (no N+1)."""

        if not item_ids:
            return {}
        rows = conn.execute(
            f"SELECT {_DOCUMENT_COLUMNS} FROM documents "
            f"WHERE item_id IN ({_placeholders(item_ids)}) "
            "ORDER BY revision ASC, id ASC",
            tuple(item_ids),
        ).fetchall()
        grouped: dict[str, list[Document]] = {}
        for row in rows:
            grouped.setdefault(row["item_id"], []).append(
                _row_to_document(row)
            )
        return grouped


class ChunkRepository:
    """Persistence for structured chunks and their FTS mirror."""

    def add(
        self,
        conn: sqlite3.Connection,
        chunk: DocumentChunk,
        *,
        item_title: str,
    ) -> None:
        conn.execute(
            f"INSERT INTO chunks ({_CHUNK_COLUMNS}) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                chunk.id,
                chunk.document_id,
                chunk.item_id,
                chunk.revision,
                chunk.generation,
                chunk.ordinal,
                chunk.heading,
                chunk.content,
                chunk.content_hash,
                chunk.char_start,
                chunk.char_end,
                chunk.chunker_version,
                format_timestamp(chunk.created_at),
            ),
        )
        body = f"{chunk.heading}\n{chunk.content}" if chunk.heading else chunk.content
        conn.execute(
            "INSERT INTO chunks_fts(chunk_id, item_id, generation, title, body) "
            "VALUES (?, ?, ?, ?, ?)",
            (chunk.id, chunk.item_id, chunk.generation, item_title, body),
        )

    def delete_for_document(
        self,
        conn: sqlite3.Connection,
        document_id: str,
        *,
        generation: int | None = None,
    ) -> int:
        clause = "document_id = ?"
        params: list[Any] = [document_id]
        if generation is not None:
            clause += " AND generation = ?"
            params.append(generation)
        rows = conn.execute(
            f"SELECT id FROM chunks WHERE {clause}", params
        ).fetchall()
        for row in rows:
            conn.execute(
                "DELETE FROM chunks_fts WHERE chunk_id = ?", (row["id"],)
            )
        cursor = conn.execute(f"DELETE FROM chunks WHERE {clause}", params)
        return int(cursor.rowcount)

    def list_for_document(
        self,
        conn: sqlite3.Connection,
        document_id: str,
        *,
        generation: int,
    ) -> list[DocumentChunk]:
        rows = conn.execute(
            f"SELECT {_CHUNK_COLUMNS} FROM chunks "
            "WHERE document_id = ? AND generation = ? ORDER BY ordinal ASC",
            (document_id, generation),
        ).fetchall()
        return [_row_to_chunk(row) for row in rows]

    def count_for_generation(
        self, conn: sqlite3.Connection, generation: int
    ) -> int:
        row = conn.execute(
            "SELECT COUNT(*) AS total FROM chunks WHERE generation = ?",
            (generation,),
        ).fetchone()
        return int(row["total"])

    def delete_generation(
        self, conn: sqlite3.Connection, generation: int
    ) -> int:
        rows = conn.execute(
            "SELECT id FROM chunks WHERE generation = ?", (generation,)
        ).fetchall()
        for row in rows:
            conn.execute(
                "DELETE FROM chunks_fts WHERE chunk_id = ?", (row["id"],)
            )
        cursor = conn.execute(
            "DELETE FROM chunks WHERE generation = ?", (generation,)
        )
        return int(cursor.rowcount)


class RevisionRepository:
    """Persistence for item revision markers."""

    def add(self, conn: sqlite3.Connection, revision: Revision) -> None:
        conn.execute(
            f"INSERT INTO revisions ({_REVISION_COLUMNS}) VALUES (?, ?, ?, ?, ?, ?)",
            (
                revision.id,
                revision.item_id,
                revision.revision,
                _dump_mapping(revision.patch, field="revision.patch"),
                revision.actor.value,
                format_timestamp(revision.created_at),
            ),
        )

    def list_for_item(
        self, conn: sqlite3.Connection, item_id: str
    ) -> list[Revision]:
        rows = conn.execute(
            f"SELECT {_REVISION_COLUMNS} FROM revisions WHERE item_id = ? "
            "ORDER BY revision ASC, id ASC",
            (item_id,),
        ).fetchall()
        return [_row_to_revision(row) for row in rows]

    def list_for_items(
        self, conn: sqlite3.Connection, item_ids: Sequence[str]
    ) -> dict[str, list[Revision]]:
        """Batch revision lookup used by aggregate reads."""

        if not item_ids:
            return {}
        rows = conn.execute(
            f"SELECT {_REVISION_COLUMNS} FROM revisions "
            f"WHERE item_id IN ({_placeholders(item_ids)}) "
            "ORDER BY revision ASC, id ASC",
            tuple(item_ids),
        ).fetchall()
        grouped: dict[str, list[Revision]] = {}
        for row in rows:
            grouped.setdefault(row["item_id"], []).append(_row_to_revision(row))
        return grouped


class SearchRepository:
    """Search structured chunks with FTS5 BM25, falling back to bound LIKE."""

    def search(
        self,
        conn: sqlite3.Connection,
        tokens: tuple[str, ...],
        *,
        tokenizer: str,
        limit: int,
        generation: int = 0,
        item_type: ItemType | None = None,
        security_level: SecurityLevel | None = None,
    ) -> list[SearchResult]:
        if not tokens:
            raise InvalidQueryError(
                "query must contain at least one search term", field="query"
            )
        if security_level is SecurityLevel.SECRET:
            raise InvalidQueryError(
                "secret items are not available to full-text search",
                field="security_level",
            )
        if generation <= 0:
            # Repository-level compatibility path used by low-level tests and
            # diagnostics before an index generation exists.
            return self._search_documents(
                conn,
                tokens,
                tokenizer=tokenizer,
                limit=limit,
                item_type=item_type,
                security_level=security_level,
            )
        if should_use_fts(tokenizer, tokens):
            return self._search_fts(
                conn,
                tokens,
                limit=limit,
                generation=generation,
                item_type=item_type,
                security_level=security_level,
            )
        return self._search_like(
            conn,
            tokens,
            limit=limit,
            generation=generation,
            item_type=item_type,
            security_level=security_level,
        )

    def search_chunks(
        self,
        conn: sqlite3.Connection,
        tokens: tuple[str, ...],
        *,
        tokenizer: str,
        limit: int,
        generation: int,
        filters: SearchFilters | None = None,
    ) -> list[ChunkSearchHit]:
        """Return chunk-level hits for the hybrid retrieval channel.

        Unlike :meth:`search` this keeps every matching chunk (the fusion layer
        decides how many chunks per document are useful) and never falls back to
        document-level FTS: without a chunk generation there is nothing for the
        hybrid channel to return, and the caller degrades explicitly.
        """

        if not tokens:
            raise InvalidQueryError(
                "query must contain at least one search term", field="query"
            )
        if generation <= 0:
            return []
        if should_use_fts(tokenizer, tokens):
            return self._search_chunks_fts(
                conn, tokens, limit=limit, generation=generation, filters=filters
            )
        return self._search_chunks_like(
            conn, tokens, limit=limit, generation=generation, filters=filters
        )

    def _search_chunks_fts(
        self,
        conn: sqlite3.Connection,
        tokens: tuple[str, ...],
        *,
        limit: int,
        generation: int,
        filters: SearchFilters | None,
    ) -> list[ChunkSearchHit]:
        clauses = [
            "chunks_fts MATCH ?",
            "c.generation = ?",
            "d.revision = i.current_revision",
            *visibility_clauses(),
        ]
        params: list[Any] = [build_fts_match(tokens), generation]
        filter_clauses, filter_params = item_filter_clauses(filters)
        clauses.extend(filter_clauses)
        params.extend(filter_params)
        headroom = min(max(limit * 4, limit), 400)
        params.append(headroom)
        rows = conn.execute(
            "SELECT c.id AS chunk_id, c.item_id AS item_id, "
            "c.document_id AS document_id, c.content AS content, "
            "i.title AS title, i.primary_type AS primary_type, "
            "i.category AS category, i.tags_json AS tags_json, "
            "i.updated_at AS updated_at, i.cloud_policy AS cloud_policy, "
            "i.security_level AS security_level, "
            "d.source_locator AS source_locator, "
            "CASE WHEN snippet(chunks_fts, 4, '[', ']', '…', 24) = '' "
            "THEN substr(c.content, 1, 180) "
            "ELSE snippet(chunks_fts, 4, '[', ']', '…', 24) END AS snippet, "
            "bm25(chunks_fts) AS rank "
            "FROM chunks_fts "
            "JOIN chunks c ON c.id = chunks_fts.chunk_id "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            f"WHERE {' AND '.join(clauses)} "
            "ORDER BY rank ASC, i.updated_at DESC, c.id ASC LIMIT ?",
            params,
        ).fetchall()
        return [_row_to_chunk_hit(row) for row in rows]

    def _search_chunks_like(
        self,
        conn: sqlite3.Connection,
        tokens: tuple[str, ...],
        *,
        limit: int,
        generation: int,
        filters: SearchFilters | None,
    ) -> list[ChunkSearchHit]:
        clauses = [
            "c.generation = ?",
            "d.revision = i.current_revision",
            *visibility_clauses(),
        ]
        params: list[Any] = [generation]
        filter_clauses, filter_params = item_filter_clauses(filters)
        clauses.extend(filter_clauses)
        params.extend(filter_params)
        for token in tokens:
            pattern = like_pattern(token)
            clauses.append(
                "(c.content LIKE ? ESCAPE '\\' "
                "OR i.title LIKE ? ESCAPE '\\')"
            )
            params.extend((pattern, pattern))
        headroom = min(max(limit * 4, limit), 400)
        params.append(headroom)
        rows = conn.execute(
            "SELECT c.id AS chunk_id, c.item_id AS item_id, "
            "c.document_id AS document_id, c.content AS content, "
            "i.title AS title, i.primary_type AS primary_type, "
            "i.category AS category, i.tags_json AS tags_json, "
            "i.updated_at AS updated_at, i.cloud_policy AS cloud_policy, "
            "i.security_level AS security_level, "
            "d.source_locator AS source_locator, c.ordinal AS ordinal "
            "FROM chunks c "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            f"WHERE {' AND '.join(clauses)} "
            "ORDER BY i.updated_at DESC, c.ordinal ASC, c.id ASC LIMIT ?",
            params,
        ).fetchall()
        hits: list[ChunkSearchHit] = []
        for row in rows:
            content = str(row["content"])
            hits.append(
                _row_to_chunk_hit(
                    row,
                    snippet=make_snippet(content, tokens),
                    bm25_rank=0.0,
                )
            )
        return hits

    def _search_fts(
        self,
        conn: sqlite3.Connection,
        tokens: tuple[str, ...],
        *,
        limit: int,
        generation: int,
        item_type: ItemType | None,
        security_level: SecurityLevel | None,
    ) -> list[SearchResult]:
        clauses = [
            "chunks_fts MATCH ?",
            "c.generation = ?",
            "d.revision = i.current_revision",
            "i.deleted_at IS NULL",
            "i.security_level <> 'secret'",
        ]
        params: list[Any] = [build_fts_match(tokens), generation]
        if item_type is not None:
            clauses.append("i.primary_type = ?")
            params.append(item_type.value)
        if security_level is not None:
            clauses.append("i.security_level = ?")
            params.append(security_level.value)
        headroom = min(limit * 4, 400)
        params.append(headroom)
        rows = conn.execute(
            "SELECT c.document_id AS document_id, c.item_id AS item_id, "
            "i.title AS title, i.primary_type AS primary_type, "
            "i.updated_at AS updated_at, "
            "CASE WHEN snippet(chunks_fts, 4, '[', ']', '…', 24) = '' "
            "THEN substr(c.content, 1, 180) "
            "ELSE snippet(chunks_fts, 4, '[', ']', '…', 24) END AS snippet, "
            "bm25(chunks_fts) AS rank "
            "FROM chunks_fts "
            "JOIN chunks c ON c.id = chunks_fts.chunk_id "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            f"WHERE {' AND '.join(clauses)} "
            "ORDER BY rank ASC, i.updated_at DESC, c.id ASC LIMIT ?",
            params,
        ).fetchall()
        return _dedupe_chunk_hits(rows, limit=limit)

    def _search_like(
        self,
        conn: sqlite3.Connection,
        tokens: tuple[str, ...],
        *,
        limit: int,
        generation: int,
        item_type: ItemType | None,
        security_level: SecurityLevel | None,
    ) -> list[SearchResult]:
        clauses = [
            "c.generation = ?",
            "d.revision = i.current_revision",
            "i.deleted_at IS NULL",
            "i.security_level <> 'secret'",
        ]
        params: list[Any] = [generation]
        if item_type is not None:
            clauses.append("i.primary_type = ?")
            params.append(item_type.value)
        if security_level is not None:
            clauses.append("i.security_level = ?")
            params.append(security_level.value)
        for token in tokens:
            pattern = like_pattern(token)
            clauses.append(
                "(c.content LIKE ? ESCAPE '\\' "
                "OR i.title LIKE ? ESCAPE '\\')"
            )
            params.extend((pattern, pattern))
        params.append(min(limit * 4, 400))
        rows = conn.execute(
            "SELECT c.document_id AS document_id, c.item_id AS item_id, "
            "i.title AS title, i.primary_type AS primary_type, "
            "i.updated_at AS updated_at, c.content AS body "
            "FROM chunks c "
            "JOIN documents d ON d.id = c.document_id "
            "JOIN items i ON i.id = c.item_id "
            f"WHERE {' AND '.join(clauses)} "
            "ORDER BY i.updated_at DESC, c.ordinal ASC, c.id ASC LIMIT ?",
            params,
        ).fetchall()
        results: list[SearchResult] = []
        seen: set[str] = set()
        for row in rows:
            document_id = str(row["document_id"])
            if document_id in seen:
                continue
            seen.add(document_id)
            results.append(
                SearchResult(
                    item_id=row["item_id"],
                    document_id=document_id,
                    title=row["title"],
                    snippet=make_snippet(row["body"], tokens),
                    score=0.0,
                    primary_type=row["primary_type"],
                    updated_at=parse_timestamp(
                        row["updated_at"], field="items.updated_at"
                    ),
                )
            )
            if len(results) >= limit:
                break
        return results

    def _search_documents(
        self,
        conn: sqlite3.Connection,
        tokens: tuple[str, ...],
        *,
        tokenizer: str,
        limit: int,
        item_type: ItemType | None,
        security_level: SecurityLevel | None,
    ) -> list[SearchResult]:
        """Document-level fallback for databases without a chunk generation."""

        clauses = ["i.deleted_at IS NULL", "i.security_level <> 'secret'"]
        params: list[Any] = []
        if item_type is not None:
            clauses.append("i.primary_type = ?")
            params.append(item_type.value)
        if security_level is not None:
            clauses.append("i.security_level = ?")
            params.append(security_level.value)

        if should_use_fts(tokenizer, tokens):
            fts_params: list[Any] = [build_fts_match(tokens), *params, limit]
            rows = conn.execute(
                "SELECT d.id AS document_id, d.item_id AS item_id, "
                "i.title AS title, i.primary_type AS primary_type, "
                "i.updated_at AS updated_at, "
                "CASE WHEN snippet(documents_fts, 3, '[', ']', '…', 24) = '' "
                "THEN substr(d.canonical_text, 1, 180) "
                "ELSE snippet(documents_fts, 3, '[', ']', '…', 24) END AS snippet, "
                "bm25(documents_fts) AS rank "
                "FROM documents_fts "
                "JOIN documents d ON d.id = documents_fts.document_id "
                "JOIN items i ON i.id = d.item_id "
                f"WHERE documents_fts MATCH ? AND {' AND '.join(clauses)} "
                "ORDER BY rank ASC, i.updated_at DESC, d.id ASC LIMIT ?",
                fts_params,
            ).fetchall()
            return [
                SearchResult(
                    item_id=row["item_id"],
                    document_id=row["document_id"],
                    title=row["title"],
                    snippet=row["snippet"],
                    score=-float(row["rank"]),
                    primary_type=row["primary_type"],
                    updated_at=parse_timestamp(
                        row["updated_at"], field="items.updated_at"
                    ),
                )
                for row in rows
            ]

        for token in tokens:
            pattern = like_pattern(token)
            clauses.append(
                "(d.canonical_text LIKE ? ESCAPE '\\' "
                "OR i.title LIKE ? ESCAPE '\\')"
            )
            params.extend((pattern, pattern))
        params.append(limit)
        rows = conn.execute(
            "SELECT d.id AS document_id, d.item_id AS item_id, "
            "i.title AS title, i.primary_type AS primary_type, "
            "i.updated_at AS updated_at, d.canonical_text AS body "
            "FROM documents d JOIN items i ON i.id = d.item_id "
            f"WHERE {' AND '.join(clauses)} "
            "ORDER BY i.updated_at DESC, d.id ASC LIMIT ?",
            params,
        ).fetchall()
        return [
            SearchResult(
                item_id=row["item_id"],
                document_id=row["document_id"],
                title=row["title"],
                snippet=make_snippet(row["body"], tokens),
                score=0.0,
                primary_type=row["primary_type"],
                updated_at=parse_timestamp(
                    row["updated_at"], field="items.updated_at"
                ),
            )
            for row in rows
        ]


def _row_to_chunk_hit(
    row: sqlite3.Row,
    *,
    snippet: str | None = None,
    bm25_rank: float | None = None,
) -> ChunkSearchHit:
    """Convert one joined chunk row into a channel-neutral hit value."""

    tags = _load_tags(str(row["tags_json"]), field="items.tags")
    category = row["category"]
    source_locator = row["source_locator"]
    return ChunkSearchHit(
        chunk_id=str(row["chunk_id"]),
        item_id=str(row["item_id"]),
        document_id=str(row["document_id"]),
        title=str(row["title"]),
        primary_type=str(row["primary_type"]),
        category=str(category) if category is not None else None,
        tags=tags,
        content=str(row["content"]),
        snippet=str(row["snippet"]) if snippet is None else snippet,
        updated_at=parse_timestamp(row["updated_at"], field="items.updated_at"),
        source_locator=(
            str(source_locator) if source_locator is not None else None
        ),
        cloud_policy=str(row["cloud_policy"]),
        security_level=str(row["security_level"]),
        bm25_rank=float(row["rank"]) if bm25_rank is None else bm25_rank,
    )


def _dedupe_chunk_hits(
    rows: list[sqlite3.Row], *, limit: int
) -> list[SearchResult]:
    """Keep the best-ranked chunk per document, preserving FTS order."""

    results: list[SearchResult] = []
    seen: set[str] = set()
    for row in rows:
        document_id = str(row["document_id"])
        if document_id in seen:
            continue
        seen.add(document_id)
        results.append(
            SearchResult(
                item_id=row["item_id"],
                document_id=document_id,
                title=row["title"],
                snippet=row["snippet"],
                score=-float(row["rank"]),
                primary_type=row["primary_type"],
                updated_at=parse_timestamp(
                    row["updated_at"], field="items.updated_at"
                ),
            )
        )
        if len(results) >= limit:
            break
    return results
