"""Public application service for capturing, reading, listing, and searching.

Every entry point (desktop bridge, CLI, MCP, future API) must use
:class:`InfoService` instead of touching SQLite or the object store directly.
The service owns the database connection and must be closed when no longer
needed; it also works as a context manager.

M1 deliberately performs no parsing, OCR, network fetching, model calls, or
background jobs.  Captured input is persisted immediately and is not lost if
later stages are unavailable.
"""

from __future__ import annotations

import hashlib
import mimetypes
import sqlite3
import uuid
from datetime import datetime
from pathlib import Path
from types import TracebackType
from typing import Any, Mapping
from urllib.parse import urlsplit

from ..domain.enums import (
    ActorKind,
    CloudPolicy,
    ItemType,
    SecurityLevel,
    SourceKind,
    StorageMode,
)
from ..domain.errors import (
    InfoWorldError,
    InvalidQueryError,
    ItemNotFoundError,
    SecurityViolationError,
    ServiceClosedError,
    UnsupportedOperationError,
    ValidationError,
)
from ..domain.models import (
    Asset,
    Document,
    Item,
    ItemDetail,
    Revision,
    SearchResult,
    Source,
)
from ..domain.validation import (
    MAX_TITLE_LENGTH,
    coerce_uuid,
    derive_title,
    ensure_json_mapping,
    normalize_http_url,
    normalize_mime_type,
    normalize_title,
    utc_now,
)
from ..classification import classify_item
from ..jobs.models import Job, JobStatus
from ..jobs.queue import JobQueue
from ..parsing import (
    ParsingSettings,
    build_default_registry,
    build_parsing_status,
    load_settings,
    save_settings,
)
from ..parsing.chunking import CHUNKER_VERSION
from ..storage import (
    AssetRepository,
    ChunkRepository,
    Database,
    DocumentRepository,
    IndexManager,
    ItemRepository,
    ObjectStore,
    RevisionRepository,
    SearchRepository,
    SourceRepository,
    sha256_file,
    tokenize_search_query,
)

_DEFAULT_DATABASE_FILENAME = "infoworld.db"
_DEFAULT_OBJECTS_DIRECTORY = "objects"


def _new_id() -> str:
    return str(uuid.uuid4())


def _clean_optional_text(value: str | None, *, field: str) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip()
    return cleaned or None


def _validate_limit(value: int, *, field: str, maximum: int) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{field} must be an integer", field=field)
    if not 1 <= value <= maximum:
        raise ValidationError(
            f"{field} must be between 1 and {maximum}",
            field=field,
            details={"max": maximum},
        )
    return value


def _validate_offset(value: int) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValidationError(
            "offset must be a non-negative integer", field="offset"
        )
    return value


def _reject_secret(level: SecurityLevel) -> SecurityLevel:
    if level is SecurityLevel.SECRET:
        raise SecurityViolationError(
            "secret content must not be stored in the M1 main database",
            code="secret_not_supported",
            details={"field": "security_level"},
        )
    return level


def _infer_item_type(mime_type: str) -> ItemType:
    if mime_type.startswith("image/"):
        return ItemType.IMAGE
    if mime_type.startswith("audio/"):
        return ItemType.AUDIO
    if mime_type.startswith("video/"):
        return ItemType.VIDEO
    if (
        mime_type.startswith("text/")
        or mime_type == "application/pdf"
        or mime_type == "application/rtf"
        or mime_type.startswith("application/vnd.openxmlformats-officedocument.")
        or mime_type.startswith("application/vnd.oasis.opendocument.")
        or mime_type
        in {
            "application/msword",
            "application/vnd.ms-excel",
            "application/vnd.ms-powerpoint",
        }
    ):
        return ItemType.DOCUMENT
    return ItemType.FILE


class InfoService:
    """The single public business interface for the InfoWorld M1 core."""

    def __init__(
        self,
        data_dir: str | Path,
        *,
        database_filename: str = _DEFAULT_DATABASE_FILENAME,
        objects_directory: str = _DEFAULT_OBJECTS_DIRECTORY,
        chunker_version: str = CHUNKER_VERSION,
    ) -> None:
        self._closed = False
        self._data_dir = Path(data_dir).expanduser().resolve()
        try:
            self._data_dir.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            raise InfoWorldError(
                f"cannot create data directory: {self._data_dir}",
                code="data_directory_error",
            ) from exc

        self._db = Database(self._data_dir / database_filename)
        try:
            self._objects = ObjectStore(self._data_dir / objects_directory)
            self._jobs = JobQueue(self._db)
        except Exception:
            self._db.close()
            raise

        self._items = ItemRepository()
        self._sources = SourceRepository()
        self._assets = AssetRepository()
        self._documents = DocumentRepository()
        self._revisions = RevisionRepository()
        self._search = SearchRepository()
        self._chunks = ChunkRepository()
        try:
            self._index = IndexManager(
                self._db, chunker_version=chunker_version
            )
            # Opening an existing database migrates it (v1 -> v2) and builds
            # the first structured generation before any search can run.
            self._index.ensure_current()
            with self._db.read() as conn:
                self._parsing_settings = load_settings(conn)
            self._parser_registry = build_default_registry(
                settings=self._parsing_settings
            )
        except Exception:
            self._db.close()
            raise

    @property
    def data_directory(self) -> Path:
        return self._data_dir

    @property
    def database_path(self) -> Path | None:
        return self._db.path

    @property
    def schema_version(self) -> int:
        return self._db.schema_version

    def _ensure_open(self) -> None:
        if self._closed:
            raise ServiceClosedError("InfoService is closed")

    # ------------------------------------------------------------------
    # Capture
    # ------------------------------------------------------------------
    def capture_text(
        self,
        text: str,
        *,
        title: str | None = None,
        item_type: ItemType | str = ItemType.NOTE,
        security_level: SecurityLevel | str = SecurityLevel.NORMAL,
        cloud_policy: CloudPolicy | str = CloudPolicy.LOCAL_ONLY,
        source_app: str | None = None,
        metadata: Mapping[str, Any] | None = None,
    ) -> Item:
        """Persist inline text as a searchable document.

        The exact ``text`` is preserved.  An explicit ``title`` is normalised;
        otherwise a title is derived from the first meaningful line.  The item,
        source, document, and first revision are written atomically.
        """

        self._ensure_open()
        if not isinstance(text, str):
            raise ValidationError("text must be text", field="text")
        if not text.strip():
            raise ValidationError("text must not be empty", field="text")
        resolved_title = (
            normalize_title(title)
            if title is not None
            else derive_title(text)
        )
        resolved_type = ItemType.parse(item_type, field="item_type")
        resolved_security = _reject_secret(
            SecurityLevel.parse(security_level, field="security_level")
        )
        resolved_cloud = CloudPolicy.parse(cloud_policy, field="cloud_policy")
        clean_source_app = _clean_optional_text(source_app, field="source_app")
        clean_metadata = ensure_json_mapping(metadata, field="metadata")

        now = utc_now()
        item_id = _new_id()
        document_id = _new_id()
        content_hash = hashlib.sha256(text.encode("utf-8")).hexdigest()
        classification = classify_item(
            title=resolved_title,
            item_type=resolved_type,
            text=text,
            source_kind="text",
        )
        item = Item(
            id=item_id,
            title=resolved_title,
            primary_type=resolved_type,
            security_level=resolved_security,
            cloud_policy=resolved_cloud,
            current_revision=1,
            created_at=now,
            updated_at=now,
            category=classification.category,
            tags=classification.tags,
        )
        source = Source(
            id=_new_id(),
            item_id=item_id,
            kind=SourceKind.TEXT,
            uri=f"inline:{item_id}",
            captured_at=now,
            source_app=clean_source_app,
            metadata=clean_metadata,
        )
        document = Document(
            id=document_id,
            item_id=item_id,
            revision=1,
            canonical_text=text,
            parser_id="core.text",
            parser_version="1",
            content_hash=content_hash,
            created_at=now,
        )
        revision = self._initial_revision(
            item_id=item_id,
            now=now,
            operation="capture_text",
            details={
                "document_id": document_id,
                "content_hash": content_hash,
                "title": item.title,
            },
        )

        with self._db.transaction() as conn:
            self._items.insert(conn, item)
            self._sources.add(conn, source)
            self._documents.add(conn, document, item_title=item.title)
            self._index.chunk_document(conn, document, item_title=item.title)
            self._revisions.add(conn, revision)
        return item

    def capture_file(
        self,
        path: str | Path,
        *,
        storage_mode: StorageMode | str = StorageMode.MANAGED,
        title: str | None = None,
        mime_type: str | None = None,
        item_type: ItemType | str | None = None,
        security_level: SecurityLevel | str = SecurityLevel.NORMAL,
        cloud_policy: CloudPolicy | str = CloudPolicy.LOCAL_ONLY,
        source_app: str | None = None,
        metadata: Mapping[str, Any] | None = None,
        enqueue_parse: bool = False,
    ) -> Item:
        """Capture a local file as a managed object or a path reference.

        ``managed`` copies the bytes into the content-addressed store (with
        physical deduplication).  ``reference`` only hashes and records the
        absolute path and metadata; it never copies or modifies the source.
        When ``enqueue_parse`` is true, the parse job is written in the same
        database transaction as the item. Directory capture is unsupported.
        """

        self._ensure_open()
        if not isinstance(enqueue_parse, bool):
            raise ValidationError(
                "enqueue_parse must be a boolean", field="enqueue_parse"
            )
        resolved_mode = StorageMode.parse(storage_mode, field="storage_mode")
        if resolved_mode is StorageMode.INLINE:
            raise ValidationError(
                "files require managed or reference storage mode",
                field="storage_mode",
            )
        resolved_security = _reject_secret(
            SecurityLevel.parse(security_level, field="security_level")
        )
        resolved_cloud = CloudPolicy.parse(cloud_policy, field="cloud_policy")
        clean_source_app = _clean_optional_text(source_app, field="source_app")
        clean_metadata = ensure_json_mapping(metadata, field="metadata")

        try:
            candidate = Path(path).expanduser()
        except (TypeError, ValueError, RuntimeError, OSError) as exc:
            raise ValidationError(
                "path must be a filesystem path", field="path"
            ) from exc
        try:
            exists = candidate.exists()
            is_directory = candidate.is_dir()
            is_file = candidate.is_file()
        except (OSError, ValueError) as exc:
            raise ValidationError("file path is invalid", field="path") from exc
        if not exists:
            raise ValidationError(
                "file does not exist", field="path", details={"path": str(candidate)}
            )
        if is_directory:
            raise UnsupportedOperationError(
                "directory capture is not supported in this milestone",
                code="directory_capture_unsupported",
                details={"path": str(candidate)},
            )
        if not is_file:
            raise ValidationError(
                "path must point to a regular file", field="path"
            )
        try:
            resolved_path = candidate.resolve(strict=True)
        except (OSError, ValueError) as exc:
            raise ValidationError(
                "file path cannot be resolved", field="path"
            ) from exc

        guessed_mime = mimetypes.guess_type(resolved_path.name)[0]
        resolved_mime = normalize_mime_type(
            mime_type,
            default=guessed_mime or "application/octet-stream",
        )
        resolved_item_type = (
            ItemType.parse(item_type, field="item_type")
            if item_type is not None
            else _infer_item_type(resolved_mime)
        )
        resolved_title = (
            normalize_title(title)
            if title is not None
            else normalize_title(resolved_path.name)
        )
        classification = classify_item(
            title=resolved_title,
            item_type=resolved_item_type,
            mime_type=resolved_mime,
            original_name=resolved_path.name,
            source_kind="file",
        )

        now = utc_now()
        item_id = _new_id()
        if resolved_mode is StorageMode.MANAGED:
            stored = self._objects.put_file(resolved_path)
            sha256 = stored.sha256
            size_bytes = stored.size_bytes
            object_key: str | None = stored.key
        else:
            sha256, size_bytes = sha256_file(resolved_path)
            object_key = None

        item = Item(
            id=item_id,
            title=resolved_title,
            primary_type=resolved_item_type,
            security_level=resolved_security,
            cloud_policy=resolved_cloud,
            current_revision=1,
            created_at=now,
            updated_at=now,
            category=classification.category,
            tags=classification.tags,
        )
        source = Source(
            id=_new_id(),
            item_id=item_id,
            kind=SourceKind.FILE,
            uri=str(resolved_path),
            captured_at=now,
            source_app=clean_source_app,
            metadata=clean_metadata,
        )
        asset = Asset(
            id=_new_id(),
            item_id=item_id,
            storage_mode=resolved_mode,
            object_key=object_key,
            original_name=resolved_path.name,
            mime_type=resolved_mime,
            size_bytes=size_bytes,
            sha256=sha256,
            created_at=now,
        )
        revision = self._initial_revision(
            item_id=item_id,
            now=now,
            operation="capture_file",
            details={
                "storage_mode": resolved_mode.value,
                "sha256": sha256,
                "object_key": object_key,
                "original_path": str(resolved_path),
            },
        )

        with self._db.transaction() as conn:
            self._items.insert(conn, item)
            self._sources.add(conn, source)
            self._assets.add(conn, asset)
            self._revisions.add(conn, revision)
            if enqueue_parse:
                # Nested savepoint: item, original asset and Outbox-style job
                # commit or roll back together. No worker runs in this call.
                self._jobs.enqueue_item(item_id)
        return item

    def capture_url(
        self,
        url: str,
        *,
        title: str | None = None,
        security_level: SecurityLevel | str = SecurityLevel.NORMAL,
        cloud_policy: CloudPolicy | str = CloudPolicy.LOCAL_ONLY,
        source_app: str | None = None,
        metadata: Mapping[str, Any] | None = None,
    ) -> Item:
        """Save an HTTP(S) URL and metadata without performing network access.

        Only the URL, title, provenance, and user metadata are persisted in
        M1.  A future opt-in capture stage may add snapshots and extracted text.
        """

        self._ensure_open()
        resolved_url = normalize_http_url(url)
        resolved_title = (
            normalize_title(title)
            if title is not None
            else _title_from_url(resolved_url)
        )
        resolved_security = _reject_secret(
            SecurityLevel.parse(security_level, field="security_level")
        )
        resolved_cloud = CloudPolicy.parse(cloud_policy, field="cloud_policy")
        clean_source_app = _clean_optional_text(source_app, field="source_app")
        clean_metadata = ensure_json_mapping(metadata, field="metadata")

        now = utc_now()
        item_id = _new_id()
        classification = classify_item(
            title=resolved_title,
            item_type=ItemType.WEBPAGE,
            source_kind="url",
        )
        item = Item(
            id=item_id,
            title=resolved_title,
            primary_type=ItemType.WEBPAGE,
            security_level=resolved_security,
            cloud_policy=resolved_cloud,
            current_revision=1,
            created_at=now,
            updated_at=now,
            category=classification.category,
            tags=classification.tags,
        )
        source = Source(
            id=_new_id(),
            item_id=item_id,
            kind=SourceKind.URL,
            uri=resolved_url,
            captured_at=now,
            source_app=clean_source_app,
            metadata=clean_metadata,
        )
        revision = self._initial_revision(
            item_id=item_id,
            now=now,
            operation="capture_url",
            details={"url": resolved_url, "title": item.title},
        )

        with self._db.transaction() as conn:
            self._items.insert(conn, item)
            self._sources.add(conn, source)
            self._revisions.add(conn, revision)
        return item

    def _initial_revision(
        self,
        *,
        item_id: str,
        now: datetime,
        operation: str,
        details: Mapping[str, Any],
    ) -> Revision:
        return Revision(
            id=_new_id(),
            item_id=item_id,
            revision=1,
            patch={"operation": operation, "details": dict(details)},
            actor=ActorKind.USER,
            created_at=now,
        )

    # ------------------------------------------------------------------
    # Read and search
    # ------------------------------------------------------------------
    def get_item(
        self, item_id: str, *, include_deleted: bool = False
    ) -> ItemDetail:
        """Return an item and its sources, assets, documents, and revisions."""

        self._ensure_open()
        canonical_id = coerce_uuid(item_id, field="item_id")
        with self._db.read() as conn:
            item = self._items.get(
                conn, canonical_id, include_deleted=include_deleted
            )
            if item is None:
                raise ItemNotFoundError(canonical_id)
            return ItemDetail(
                item=item,
                sources=tuple(self._sources.list_for_item(conn, canonical_id)),
                assets=tuple(self._assets.list_for_item(conn, canonical_id)),
                documents=tuple(
                    self._documents.list_for_item(conn, canonical_id)
                ),
                revisions=tuple(
                    self._revisions.list_for_item(conn, canonical_id)
                ),
            )

    def list_items(
        self,
        *,
        limit: int = 50,
        offset: int = 0,
        item_type: ItemType | str | None = None,
        security_level: SecurityLevel | str | None = None,
        include_deleted: bool = False,
    ) -> list[Item]:
        """List items newest first with optional type/security filters."""

        self._ensure_open()
        checked_limit = _validate_limit(limit, field="limit", maximum=200)
        checked_offset = _validate_offset(offset)
        resolved_type = (
            ItemType.parse(item_type, field="item_type")
            if item_type is not None
            else None
        )
        resolved_security = (
            SecurityLevel.parse(security_level, field="security_level")
            if security_level is not None
            else None
        )
        with self._db.read() as conn:
            return self._items.list(
                conn,
                limit=checked_limit,
                offset=checked_offset,
                item_type=resolved_type,
                security_level=resolved_security,
                include_deleted=include_deleted,
            )

    def search(
        self,
        query: str,
        *,
        limit: int = 20,
        item_type: ItemType | str | None = None,
        security_level: SecurityLevel | str | None = None,
    ) -> list[SearchResult]:
        """Search canonical text safely with FTS5 (or bound LIKE fallback).

        Query operators are treated as literal words.  Empty/punctuation-only
        queries and absurdly long queries raise :class:`InvalidQueryError`.
        Secret items are never returned.
        """

        self._ensure_open()
        tokens = tokenize_search_query(query)
        checked_limit = _validate_limit(limit, field="limit", maximum=100)
        resolved_type = (
            ItemType.parse(item_type, field="item_type")
            if item_type is not None
            else None
        )
        resolved_security = (
            SecurityLevel.parse(security_level, field="security_level")
            if security_level is not None
            else None
        )
        if resolved_security is SecurityLevel.SECRET:
            raise InvalidQueryError(
                "secret items are not available to full-text search",
                field="security_level",
            )
        with self._db.read() as conn:
            return self._search.search(
                conn,
                tokens,
                tokenizer=self._db.fts_tokenizer,
                limit=checked_limit,
                generation=self._index.active_generation,
                item_type=resolved_type,
                security_level=resolved_security,
            )

    def list_details(
        self,
        *,
        limit: int = 50,
        offset: int = 0,
        item_type: ItemType | str | None = None,
        security_level: SecurityLevel | str | None = None,
        include_deleted: bool = False,
    ) -> list[ItemDetail]:
        """List items with their related records using a fixed query count.

        This is the aggregate read used by the desktop list view: it replaces
        one ``get`` request per visible row with batched source, asset,
        document and revision lookups inside a single read transaction.
        """

        self._ensure_open()
        checked_limit = _validate_limit(limit, field="limit", maximum=200)
        checked_offset = _validate_offset(offset)
        resolved_type = (
            ItemType.parse(item_type, field="item_type")
            if item_type is not None
            else None
        )
        resolved_security = (
            SecurityLevel.parse(security_level, field="security_level")
            if security_level is not None
            else None
        )
        with self._db.read() as conn:
            items = self._items.list(
                conn,
                limit=checked_limit,
                offset=checked_offset,
                item_type=resolved_type,
                security_level=resolved_security,
                include_deleted=include_deleted,
            )
            return self._details_for_items(conn, items)

    def search_details(
        self,
        query: str,
        *,
        limit: int = 20,
        item_type: ItemType | str | None = None,
        security_level: SecurityLevel | str | None = None,
    ) -> list[ItemDetail]:
        """Search and return ranked hits with their related records.

        Hits keep the search ranking; related rows are loaded in batches so a
        desktop page never issues one detail query per result.
        """

        self._ensure_open()
        tokens = tokenize_search_query(query)
        checked_limit = _validate_limit(limit, field="limit", maximum=100)
        resolved_type = (
            ItemType.parse(item_type, field="item_type")
            if item_type is not None
            else None
        )
        resolved_security = (
            SecurityLevel.parse(security_level, field="security_level")
            if security_level is not None
            else None
        )
        if resolved_security is SecurityLevel.SECRET:
            raise InvalidQueryError(
                "secret items are not available to full-text search",
                field="security_level",
            )
        with self._db.read() as conn:
            results = self._search.search(
                conn,
                tokens,
                tokenizer=self._db.fts_tokenizer,
                limit=checked_limit,
                generation=self._index.active_generation,
                item_type=resolved_type,
                security_level=resolved_security,
            )
            # FTS may return several matching documents for one item; keep the
            # best (first) rank and load every item in one batch.
            ordered_ids: list[str] = []
            seen: set[str] = set()
            for result in results:
                if result.item_id not in seen:
                    seen.add(result.item_id)
                    ordered_ids.append(result.item_id)
            items_by_id = {
                item.id: item
                for item in self._items.list_by_ids(conn, ordered_ids)
            }
            ordered_items = [
                items_by_id[item_id]
                for item_id in ordered_ids
                if item_id in items_by_id
            ]
            return self._details_for_items(conn, ordered_items)

    def _details_for_items(
        self, conn: sqlite3.Connection, items: list[Item]
    ) -> list[ItemDetail]:
        """Attach batched related rows to already-loaded items."""

        item_ids = [item.id for item in items]
        if not item_ids:
            return []
        sources = self._sources.list_for_items(conn, item_ids)
        assets = self._assets.list_for_items(conn, item_ids)
        documents = self._documents.list_for_items(conn, item_ids)
        revisions = self._revisions.list_for_items(conn, item_ids)
        return [
            ItemDetail(
                item=item,
                sources=tuple(sources.get(item.id, ())),
                assets=tuple(assets.get(item.id, ())),
                documents=tuple(documents.get(item.id, ())),
                revisions=tuple(revisions.get(item.id, ())),
            )
            for item in items
        ]

    # ------------------------------------------------------------------
    # Background jobs (the transport-neutral application boundary)
    # ------------------------------------------------------------------
    def enqueue_item(self, item_id: str, *, priority: int = 0) -> Job:
        """Idempotently request parsing for a registered item."""

        self._ensure_open()
        return self._jobs.enqueue_item(item_id, priority=priority)

    def get_job(self, job_id: str) -> Job:
        """Return one durable background job."""

        self._ensure_open()
        return self._jobs.get(job_id)

    def list_jobs(
        self,
        *,
        status: JobStatus | str | None = None,
        item_id: str | None = None,
        limit: int = 100,
        offset: int = 0,
    ) -> list[Job]:
        """List jobs without exposing the database or queue internals."""

        self._ensure_open()
        return self._jobs.list_jobs(
            status=status,
            item_id=item_id,
            limit=limit,
            offset=offset,
        )

    def items_by_ids(self, item_ids: list[str]) -> dict[str, Item]:
        """Batch-load items so job listings can show titles without N+1."""

        self._ensure_open()
        if not item_ids:
            return {}
        canonical = [coerce_uuid(item_id, field="item_id") for item_id in item_ids]
        with self._db.read() as conn:
            return {
                item.id: item
                for item in self._items.list_by_ids(
                    conn, canonical, include_deleted=True
                )
            }

    def job_counts(self) -> dict[str, int]:
        """Return exact per-status job counts without a per-status read limit."""

        self._ensure_open()
        return self._jobs.count_by_status()

    def retry_job(self, job_id: str) -> Job:
        """Move a failed, cancelled, or waiting job back to the queue."""

        self._ensure_open()
        return self._jobs.retry(job_id)

    def cancel_job(self, job_id: str) -> Job:
        """Cancel a queued, waiting, or running job at its next stage boundary."""

        self._ensure_open()
        return self._jobs.cancel(job_id)

    def process_jobs(self, *, max_jobs: int | None = None) -> list[Job]:
        """Run ready jobs in the caller's worker context.

        A desktop/headless service can call this from its own scheduler; the
        CLI exposes it as an explicit worker pass. No thread is hidden here.
        """

        self._ensure_open()
        from ..jobs.worker import ProcessingService

        processing = ProcessingService(
            self._db,
            self._objects,
            queue=self._jobs,
            index_manager=self._index,
            registry=self._parser_registry,
        )
        return processing.run(max_jobs=max_jobs)

    # ------------------------------------------------------------------
    # Parsing engine settings
    # ------------------------------------------------------------------
    def parsing_settings(self) -> dict[str, Any]:
        """Return persisted OCR/ASR settings as a JSON-safe mapping."""

        self._ensure_open()
        return self._parsing_settings.to_dict()

    def update_parsing_settings(
        self, patch: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Validate and persist a partial OCR/ASR settings update."""

        self._ensure_open()
        merged = ParsingSettings.from_dict(
            {**self._parsing_settings.to_dict(), **dict(patch)}
        )
        with self._db.transaction() as conn:
            save_settings(conn, merged)
        self._parsing_settings = merged
        self._parser_registry = build_default_registry(settings=merged)
        return merged.to_dict()

    def parsing_status(self) -> dict[str, Any]:
        """Report availability of the selected OCR/ASR engines."""

        self._ensure_open()
        return build_parsing_status(self._parsing_settings)

    # ------------------------------------------------------------------
    # Structured index administration
    # ------------------------------------------------------------------
    def index_status(self) -> dict[str, Any]:
        """Return the active chunk index generation and its counts."""

        self._ensure_open()
        return self._index.status().to_dict()

    def rebuild_index(self) -> dict[str, Any]:
        """Rebuild the chunk index from canonical text in one transaction."""

        self._ensure_open()
        return self._index.rebuild().to_dict()

    # ------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------
    def close(self) -> None:
        """Close the database connection.  Safe to call more than once."""

        if self._closed:
            return
        self._closed = True
        self._db.close()

    def __enter__(self) -> "InfoService":
        self._ensure_open()
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()


def _title_from_url(url: str) -> str:
    parts = urlsplit(url)
    host = parts.hostname or parts.netloc
    path = parts.path.rstrip("/")
    candidate = f"{host}{path}" if path else host
    candidate = candidate or url
    if len(candidate) > MAX_TITLE_LENGTH:
        candidate = candidate[: MAX_TITLE_LENGTH - 1].rstrip() + "…"
    return normalize_title(candidate)
