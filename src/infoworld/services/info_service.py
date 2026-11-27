"""Public application service for capturing, reading, searching, and answering.

Every entry point (desktop bridge, CLI, MCP, API) must use
:class:`InfoService` instead of touching SQLite or the object store directly.
The service owns the database connection and must be closed when no longer
needed; it also works as a context manager.

Captured input is persisted transactionally before any derived work.  Derived
layers (canonical text, chunks, embeddings) are refreshed after commit and may
degrade independently; a failure in mapping, classification, parsing, or vector
indexing never loses the original item.
"""

from __future__ import annotations

import hashlib
import mimetypes
import os
import sqlite3
import uuid
from dataclasses import replace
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
from ..domain.retrieval import SearchFilters
from ..jobs.models import Job, JobStatus, JobType
from ..jobs.queue import JobQueue
from ..parsing import (
    ParsingSettings,
    build_default_registry,
    build_parsing_status,
    load_settings,
    save_settings,
)
from ..parsing.chunking import CHUNKER_VERSION
from ..rag.chat import build_chat_provider, chat_status, discover_models, probe_chat
from ..rag.embeddings import EmbeddingError, build_embedding_provider
from ..rag.settings import (
    LlmProvider,
    RagSettings,
    load_rag_settings,
    merge_rag_settings,
    rag_settings_payload_is_legacy,
    save_rag_settings,
)
from ..storage.secrets import SecretStore, validate_api_key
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
    VectorIndexManager,
    sha256_file,
    tokenize_search_query,
)

_DEFAULT_DATABASE_FILENAME = "infoworld.db"
_DEFAULT_OBJECTS_DIRECTORY = "objects"
_UNSET: Any = object()
_MAX_SUMMARY_LENGTH = 4000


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


def _clean_summary(value: str | None) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError("summary must be text", field="summary")
    cleaned = value.strip()
    if not cleaned:
        return None
    if len(cleaned) > _MAX_SUMMARY_LENGTH:
        raise ValidationError(
            f"summary must be at most {_MAX_SUMMARY_LENGTH} characters",
            field="summary",
        )
    return cleaned


def _provider_from_input(
    item: Any, existing: Mapping[str, LlmProvider]
) -> LlmProvider:
    """Decode one provider from an untrusted settings payload.

    The UI sends only the non-secret provider fields, which do not include the
    sampling knobs; those are inherited from the saved provider with the same
    id so a UI save does not silently reset a CLI-configured value.
    """

    if not isinstance(item, Mapping):
        # Reuse the settings-layer message/field for non-object entries.
        return LlmProvider.from_dict(item)
    data = dict(item)
    saved = existing.get(data.get("id")) if isinstance(data.get("id"), str) else None
    if saved is not None:
        for name in ("temperature", "max_tokens", "timeout_seconds"):
            data.setdefault(name, getattr(saved, name))
    return LlmProvider.from_dict(data)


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
    """The single public business interface for the InfoWorld local core."""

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
        self._secrets = SecretStore(self._data_dir)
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
                self._rag_settings = load_rag_settings(conn)
                legacy_model_settings = rag_settings_payload_is_legacy(conn)
            self._parser_registry = build_default_registry(
                settings=self._parsing_settings
            )
            self._embedder = self._build_embedder(self._rag_settings)
            # A v1 install kept one credential for its single provider; copy it
            # into the migrated provider's own slot before wiring the chat
            # provider.  Providers added later start without any credential.
            if legacy_model_settings:
                self._migrate_legacy_provider_keys()
            self._chat_provider = self._build_active_chat_provider(
                self._rag_settings
            )
            self._vector_index = VectorIndexManager(
                self._db, embedder=self._embedder
            )
            # Vector retrieval is optional: failures are recorded in the index
            # status and degrade hybrid search instead of blocking startup.
            self._vector_index.ensure_current()
            self._hybrid_searcher_cache: Any | None = None
            self._agent_service_cache: Any | None = None
            # Streaming agent runs outlive the request that started them; the
            # registry owns their daemon threads and is closed by ``close``.
            from ..agent.runs import AgentRunRegistry
            from ..memory.service import MemoryService

            self._agent_runs = AgentRunRegistry()
            # Persistent memory is a first-class part of the core; every entry
            # point reaches it through this one facade (never through SQL).
            self._memory = MemoryService(
                self._db,
                self._data_dir,
                object_store=self._objects,
                job_queue=self._jobs,
            )
        except Exception:
            self._db.close()
            raise

    @property
    def data_directory(self) -> Path:
        return self._data_dir

    @property
    def memory(self) -> Any:
        """The persistent-memory facade shared by every entry point."""

        self._ensure_open()
        return self._memory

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
    # RAG wiring
    # ------------------------------------------------------------------
    @staticmethod
    def _build_embedder(settings: RagSettings) -> Any | None:
        """Build the configured embedding provider; never block startup.

        A misconfigured provider degrades hybrid retrieval to full-text mode
        (reported through ``rag status``) instead of making the whole core
        unusable.
        """

        try:
            return build_embedding_provider(settings.embedding)
        except InfoWorldError:
            return None

    def _migrate_legacy_provider_keys(self) -> None:
        """Copy the legacy ``llm_api_key`` into the migrated provider's slot.

        Called only for a payload that pre-dates the provider list (see
        :func:`~infoworld.rag.settings.rag_settings_payload_is_legacy`), and
        idempotent: a provider that already owns a key is left alone.
        """

        for provider in self._rag_settings.providers:
            self._secrets.migrate_legacy_api_key(provider.id)

    def _build_active_chat_provider(self, settings: RagSettings) -> Any | None:
        """Build the chat provider for the active provider and its own key."""

        provider = settings.active_llm_provider
        if provider is None:
            return None
        return build_chat_provider(
            provider.to_llm_settings(),
            api_key=self._secrets.read_provider_api_key(provider.id),
        )

    def _active_provider_key(self) -> str | None:
        provider = self._rag_settings.active_llm_provider
        if provider is None:
            return None
        return self._secrets.read_provider_api_key(provider.id)

    def _maybe_update_embeddings(self, item_id: str) -> None:
        """Keep the vector channel fresh after a write commits.

        The default local hashing embedder is cheap, so it runs synchronously
        after the transaction commits and keeps the offline workflow usable
        without a worker pass.  Remote providers take the durable job path so a
        slow or unavailable endpoint can never block capture.  Either way,
        failures are non-fatal: the library remains fully searchable through
        FTS and hybrid search reports the vector channel as degraded.
        """

        embedder = self._embedder
        if embedder is None:
            return
        try:
            if not embedder.available():
                return
        except Exception:  # noqa: BLE001 - broken provider means unavailable
            return
        if getattr(embedder, "provider_id", "") == "local_hashing":
            try:
                if self._vector_index.status().usable:
                    self._vector_index.index_item(item_id)
                    return
            except Exception:  # noqa: BLE001 - embedding is derived data only
                pass
        try:
            self._jobs.enqueue(item_id, job_type=JobType.EMBED_DOCUMENT)
        except Exception:  # noqa: BLE001 - never fail a committed capture
            return

    def _hybrid_searcher(self) -> Any:
        from ..rag.hybrid import HybridSearcher

        if self._hybrid_searcher_cache is None:
            self._hybrid_searcher_cache = HybridSearcher(
                self._db,
                embedder=self._embedder,
                vector_manager=self._vector_index,
                rrf_k=self._rag_settings.rrf_k,
                fts_candidate_limit=self._rag_settings.fts_candidate_limit,
                vector_candidate_limit=self._rag_settings.vector_candidate_limit,
            )
        return self._hybrid_searcher_cache

    def _answer_service(self) -> Any:
        from ..rag.answer import AnswerService

        return AnswerService(
            self._hybrid_searcher(),
            chat_provider=self._chat_provider,
            settings=self._rag_settings,
        )

    def _agent_service(self) -> Any:
        from ..agent.service import AgentService

        if self._agent_service_cache is None:
            self._agent_service_cache = AgentService(
                self, chat_provider=self._chat_provider
            )
        return self._agent_service_cache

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
            format=classification.format,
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
        self._maybe_update_embeddings(item_id)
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
            format=classification.format,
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
            format=None,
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

    def update_item(
        self,
        item_id: str,
        *,
        expected_revision: int,
        title: str | None | Any = _UNSET,
        summary: str | None | Any = _UNSET,
        category: str | None | Any = _UNSET,
        tags: tuple[str, ...] | list[str] | Any = _UNSET,
        actor: ActorKind | str = ActorKind.USER,
    ) -> Item:
        """Update whitelisted item metadata using optimistic concurrency.

        Only ``title``, ``summary``, ``category`` and ``tags`` can change.  The
        item revision is incremented and a :class:`Revision` records the patch;
        a metadata update also creates a new canonical-document revision (same
        text) so current-revision search, chunk titles and citations stay
        consistent.  A stale ``expected_revision`` never writes anything and
        raises ``revision_conflict``.
        """

        self._ensure_open()
        canonical_id = coerce_uuid(item_id, field="item_id")
        if (
            isinstance(expected_revision, bool)
            or not isinstance(expected_revision, int)
            or expected_revision < 1
        ):
            raise ValidationError(
                "expected_revision must be a positive integer",
                field="expected_revision",
            )
        resolved_actor = ActorKind.parse(actor, field="actor")
        if not any(
            value is not _UNSET
            for value in (title, summary, category, tags)
        ):
            raise ValidationError(
                "provide at least one field to update", field="title"
            )

        now = utc_now()
        with self._db.transaction() as conn:
            item = self._items.get(conn, canonical_id)
            if item is None:
                raise ItemNotFoundError(canonical_id)
            if item.current_revision != expected_revision:
                raise InfoWorldError(
                    "item revision conflict",
                    code="revision_conflict",
                    details={
                        "item_id": canonical_id,
                        "expected_revision": expected_revision,
                        "current_revision": item.current_revision,
                    },
                )
            updated_title = item.title
            if title is not _UNSET:
                updated_title = normalize_title(title)
            updated_summary = item.summary
            if summary is not _UNSET:
                updated_summary = _clean_summary(summary)
            updated_category = item.category
            if category is not _UNSET:
                updated_category = category
            updated_tags = item.tags
            if tags is not _UNSET:
                if isinstance(tags, str) or tags is None:
                    raise ValidationError(
                        "tags must be a list of strings", field="tags"
                    )
                updated_tags = tuple(tags)

            new_revision = item.current_revision + 1
            updated = Item(
                id=item.id,
                title=updated_title,
                primary_type=item.primary_type,
                security_level=item.security_level,
                cloud_policy=item.cloud_policy,
                current_revision=new_revision,
                created_at=item.created_at,
                updated_at=now,
                summary=updated_summary,
                deleted_at=item.deleted_at,
                category=updated_category,
                tags=updated_tags,
                format=item.format,
            )
            if not self._items.update_metadata(conn, updated):
                raise ItemNotFoundError(canonical_id)

            changes: dict[str, Any] = {}
            if title is not _UNSET:
                changes["title"] = updated.title
            if summary is not _UNSET:
                changes["summary"] = updated.summary
            if category is not _UNSET:
                changes["category"] = updated.category
            if tags is not _UNSET:
                changes["tags"] = list(updated.tags)
            self._revisions.add(
                conn,
                Revision(
                    id=_new_id(),
                    item_id=canonical_id,
                    revision=new_revision,
                    patch={
                        "operation": "update_item",
                        "fields": changes,
                    },
                    actor=resolved_actor,
                    created_at=now,
                ),
            )

            documents = self._documents.list_for_item(conn, canonical_id)
            latest = (
                max(documents, key=lambda document: document.revision)
                if documents
                else None
            )
            if latest is not None:
                document = Document(
                    id=_new_id(),
                    item_id=canonical_id,
                    revision=new_revision,
                    canonical_text=latest.canonical_text,
                    parser_id=latest.parser_id,
                    parser_version=latest.parser_version,
                    content_hash=latest.content_hash,
                    created_at=now,
                    source_locator=latest.source_locator,
                )
                self._documents.add(conn, document, item_title=updated.title)
                self._index.chunk_document(
                    conn, document, item_title=updated.title
                )
        self._maybe_update_embeddings(canonical_id)
        return updated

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

    def search_hybrid(
        self,
        query: str,
        *,
        limit: int = 10,
        mode: str = "hybrid",
        filters: SearchFilters | None = None,
    ) -> dict[str, Any]:
        """Run hybrid (FTS + vector) retrieval and return a JSON-safe payload.

        Degradation is explicit: when the vector index is unavailable the
        result carries ``degraded``/``degraded_reason`` and full-text hits,
        rather than pretending the library has no matching information.
        """

        self._ensure_open()
        result = self._hybrid_searcher().search(
            query, limit=limit, mode=mode, filters=filters
        )
        return result.to_dict()

    def ask(
        self,
        question: str,
        *,
        limit: int = 8,
        mode: str = "auto",
        filters: SearchFilters | None = None,
    ) -> dict[str, Any]:
        """Answer a question with citations, or return an honest ``no_answer``."""

        self._ensure_open()
        answer = self._answer_service().ask(
            question, limit=limit, mode=mode, filters=filters
        )
        return answer.to_dict()

    def agent_ask(
        self,
        question: str,
        *,
        limit: int = 8,
        mode: str = "auto",
        session_id: str | None = None,
    ) -> dict[str, Any]:
        """Run the tool-orchestrated agent (read-only tools) over the library.

        When a chat model is configured the engine runs a bounded tool-calling
        loop; otherwise a deterministic ``info_search`` -> ``info_ask`` plan is
        executed through the same registry, policy, and audit trail.
        """

        self._ensure_open()
        session = session_id
        if session is None:
            session = f"agent-{uuid.uuid4()}"
        return self._agent_service().run(
            question, session_id=session, mode=mode, limit=limit
        )

    def agent_audit(
        self,
        *,
        session_id: str | None = None,
        limit: int = 50,
    ) -> list[dict[str, Any]]:
        """Return recent agent tool invocations (masked arguments)."""

        self._ensure_open()
        if (
            isinstance(limit, bool)
            or not isinstance(limit, int)
            or not 1 <= limit <= 200
        ):
            raise ValidationError(
                "limit must be an integer between 1 and 200", field="limit"
            )
        return self._agent_service().audit(
            session_id=session_id, limit=limit
        )

    # ------------------------------------------------------------------
    # Streaming agent runs
    # ------------------------------------------------------------------
    def start_agent_run(
        self,
        question: str,
        *,
        session_id: str | None = None,
        mode: str = "auto",
        limit: int = 8,
    ) -> dict[str, Any]:
        """Start a streaming agent run and return ``{run_id, session_id}``.

        Parameters are validated synchronously (exactly like ``agent_ask``) so
        the RPC fails fast on bad input.  The model work happens on a daemon
        thread; progress events and the final payload are recorded in the run
        registry where :meth:`read_agent_run` can pick them up without ever
        waiting for the model.
        """

        self._ensure_open()
        from ..agent.history import normalize_history_session_id
        from ..agent.runs import new_run_id
        from ..agent.service import normalize_session_id

        agent = self._agent_service()
        question_text, resolved_mode, limit_value = agent.validate_request(
            question, mode=mode, limit=limit
        )
        session = normalize_session_id(session_id)
        if session is None:
            session = f"agent-{uuid.uuid4()}"
        else:
            # Persisted history shares the contract's session-id shape; reject
            # an unusable id before anything is written or started.
            session = normalize_history_session_id(session)
        # The user turn is persisted synchronously, before the worker starts,
        # so the session and its first question are visible immediately.  A
        # failure here is reported to the caller (the run has not started yet).
        self._record_agent_user_message(session, question_text)
        run_id = new_run_id()
        registry = self._agent_runs

        def worker(started_run_id: str) -> None:
            try:
                result = agent.run_stream(
                    question_text,
                    session_id=session,
                    mode=resolved_mode,
                    limit=limit_value,
                    on_event=(
                        lambda event: registry.append_events(
                            started_run_id, event
                        )
                    ),
                    cancel=(
                        lambda: registry.cancel_requested(started_run_id)
                    ),
                )
            except InfoWorldError:
                # Structured failures stay structured and text-free.
                result = _agent_failure_payload(session, resolved_mode)
            except Exception:
                # A provider/engine bug must never crash the worker thread.
                result = _agent_failure_payload(session, resolved_mode)
            # History is best effort at completion: it runs before the result
            # is published (so a client that reads ``done`` already sees the
            # transcript), and a persistence failure can never prevent
            # ``finish`` from recording the result or leak exception text.
            self._record_agent_completion(session, result)
            registry.finish(started_run_id, result)

        registry.start(
            run_id, worker, session_id=session, mode=resolved_mode
        )
        return {"run_id": run_id, "session_id": session}

    def read_agent_run(
        self, run_id: str, cursor: int = 0
    ) -> dict[str, Any]:
        """Return new events for ``run_id`` after ``cursor`` (never waits)."""

        self._ensure_open()
        return self._agent_runs.read(run_id, cursor)

    def cancel_agent_run(self, run_id: str) -> dict[str, Any]:
        """Ask a run to stop; ``cancelled`` is false once it already finished."""

        self._ensure_open()
        return {"cancelled": self._agent_runs.cancel(run_id)}

    # ------------------------------------------------------------------
    # Persisted agent conversation history
    # ------------------------------------------------------------------
    def list_agent_sessions(
        self, *, limit: int = 30, offset: int = 0
    ) -> dict[str, Any]:
        """Return persisted streaming-agent sessions, most recently used first."""

        self._ensure_open()
        from ..agent.history import list_sessions

        checked_limit = _validate_limit(limit, field="limit", maximum=100)
        checked_offset = _validate_offset(offset)
        with self._db.read() as conn:
            sessions, total = list_sessions(
                conn, limit=checked_limit, offset=checked_offset
            )
        return {"sessions": sessions, "total": total}

    def get_agent_session(self, session_id: str) -> dict[str, Any]:
        """Return one persisted conversation with its messages in order."""

        self._ensure_open()
        from ..agent.history import AgentSessionNotFound, get_session

        with self._db.read() as conn:
            session = get_session(conn, session_id)
        if session is None:
            cleaned = (
                session_id.strip() if isinstance(session_id, str) else ""
            )
            raise AgentSessionNotFound(
                "agent session was not found",
                details={"session_id": cleaned},
            )
        return session

    def _record_agent_user_message(
        self, session_id: str, question: str
    ) -> None:
        """Persist the session (first turn only) and the user question."""

        from ..agent.history import append_message, ensure_session

        now = utc_now()
        with self._db.transaction() as conn:
            ensure_session(conn, session_id, question, now=now)
            append_message(conn, session_id, "user", question, now=now)

    def _record_agent_completion(
        self, session_id: str, result: Mapping[str, Any]
    ) -> None:
        """Best-effort append of the agent turn; never raises.

        A persistence failure (closed database, full disk, a concurrent
        shutdown) must not stop the run's result from being recorded, so this
        helper swallows every error without including any exception text.
        """

        from ..agent.history import append_message

        try:
            answer = result.get("answer")
            status = result.get("status")
            mode = result.get("mode")
            steps = result.get("steps")
            citations = result.get("citations")
            now = utc_now()
            with self._db.transaction() as conn:
                append_message(
                    conn,
                    session_id,
                    "agent",
                    answer if isinstance(answer, str) else "",
                    status=status if isinstance(status, str) else None,
                    mode=mode if isinstance(mode, str) else None,
                    steps=(
                        steps
                        if isinstance(steps, int) and not isinstance(steps, bool)
                        else None
                    ),
                    citations=citations if isinstance(citations, (list, tuple)) else None,
                    now=now,
                )
        except Exception:  # noqa: BLE001 - completion history is best effort
            return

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
            vector_manager=self._vector_index,
            registry=self._parser_registry,
            memory_runner=self._memory.run_job,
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
        status = self._index.rebuild()
        # Chunks changed generation, so previously built vectors no longer
        # describe the active chunks.  Rebuild them when a provider exists;
        # failures are recorded in the vector index status, not raised here.
        self._vector_index.ensure_current()
        self._hybrid_searcher_cache = None
        return status.to_dict()

    # ------------------------------------------------------------------
    # Retrieval settings and vector index administration
    # ------------------------------------------------------------------
    def rag_settings(self) -> dict[str, Any]:
        """Return persisted RAG settings (never secret material)."""

        self._ensure_open()
        return self._rag_settings.to_dict()

    def model_settings(self) -> dict[str, Any]:
        """Return the nested, secret-free model-settings DTO.

        Each provider reports only credential *state* (configured plus source);
        the plaintext key never enters the payload.
        """

        self._ensure_open()
        entries: list[dict[str, Any]] = []
        for provider in self._rag_settings.providers:
            stored = self._secrets.read_provider_api_key(provider.id)
            if stored is not None:
                key_source = "store"
            elif provider.api_key_env and os.environ.get(provider.api_key_env):
                key_source = "environment"
            else:
                key_source = "none"
            chat = build_chat_provider(
                provider.to_llm_settings(), api_key=stored
            )
            entries.append(
                {
                    "id": provider.id,
                    "label": provider.label,
                    "kind": provider.kind,
                    "model": provider.model,
                    "enabled_models": list(provider.enabled_models),
                    "base_url": provider.base_url,
                    "api_key_env": provider.api_key_env,
                    "api_key_configured": key_source != "none",
                    "api_key_source": key_source,
                    "available": bool(
                        chat is not None and chat.available()
                    ),
                }
            )
        active_entry = next(
            (
                entry
                for entry in entries
                if entry["id"] == self._rag_settings.active_provider
            ),
            None,
        )
        return {
            "active_provider": self._rag_settings.active_provider,
            # No provider means offline mode, never "available".
            "available": bool(
                active_entry is not None and active_entry["available"]
            ),
            "providers": entries,
        }

    def save_model_providers(
        self, patch: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Replace the whole provider list and the active provider.

        The entire list is validated and the active provider is built before
        anything is written; the settings row is then persisted in one
        transaction.  Removed providers lose their independent credential
        (the legacy ``llm_api_key`` is never touched here).
        """

        self._ensure_open()
        if not isinstance(patch, Mapping):
            raise ValidationError(
                "settings must be an object", field="settings"
            )
        unknown = set(patch) - {"providers", "active_provider"}
        if unknown:
            raise ValidationError(
                "unknown model setting",
                field="settings",
                details={"unknown": sorted(str(key) for key in unknown)},
            )
        if "providers" not in patch:
            raise ValidationError(
                "providers is required", field="providers"
            )
        raw_providers = patch["providers"]
        if (
            raw_providers is None
            or isinstance(raw_providers, (str, bytes))
            or not isinstance(raw_providers, (list, tuple))
        ):
            raise ValidationError(
                "providers must be a list of providers", field="providers"
            )
        existing = {provider.id: provider for provider in self._rag_settings.providers}
        providers = tuple(
            _provider_from_input(item, existing) for item in raw_providers
        )
        candidate = replace(
            self._rag_settings,
            providers=providers,
            active_provider=patch.get("active_provider", ""),
        )

        removed_ids = [
            provider.id
            for provider in self._rag_settings.providers
            if candidate.provider_by_id(provider.id) is None
        ]
        changed = (
            candidate.providers != self._rag_settings.providers
            or candidate.active_provider != self._rag_settings.active_provider
        )
        # Build first so an unbuildable active provider fails before any write.
        new_chat = (
            self._build_active_chat_provider(candidate)
            if changed
            else self._chat_provider
        )
        with self._db.transaction() as conn:
            save_rag_settings(conn, candidate)
        for provider_id in removed_ids:
            self._secrets.clear_provider_api_key(provider_id)
        self._rag_settings = candidate
        if changed:
            self._chat_provider = new_chat
            # Provider/model changes invalidate anything holding a provider.
            self._agent_service_cache = None
        return self.model_settings()

    def update_model_provider_key(
        self, patch: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Save or clear one provider's write-only API key.

        A missing or empty ``api_key`` changes nothing; deletion happens only
        for ``clear_api_key: true``.  Unknown provider ids are rejected and no
        error message ever contains key material.
        """

        self._ensure_open()
        if not isinstance(patch, Mapping):
            raise ValidationError(
                "settings must be an object", field="settings"
            )
        unknown = set(patch) - {"provider_id", "api_key", "clear_api_key"}
        if unknown:
            raise ValidationError(
                "unknown model setting",
                field="settings",
                details={"unknown": sorted(str(key) for key in unknown)},
            )
        raw_id = patch.get("provider_id", _UNSET)
        if not isinstance(raw_id, str):
            raise ValidationError(
                "provider_id is required", field="provider_id"
            )
        provider = self._rag_settings.provider_by_id(raw_id)
        if provider is None:
            raise ValidationError(
                "unknown model provider", field="provider_id"
            )

        clear = patch.get("clear_api_key", False)
        if not isinstance(clear, bool):
            raise ValidationError(
                "clear_api_key must be a boolean", field="clear_api_key"
            )
        raw_key = patch.get("api_key", _UNSET)
        if raw_key is not _UNSET and not isinstance(raw_key, str):
            raise ValidationError("api_key must be text", field="api_key")
        replacement = raw_key if isinstance(raw_key, str) and raw_key else None
        if replacement is not None:
            validate_api_key(replacement)
        if clear and replacement is not None:
            raise ValidationError(
                "api_key and clear_api_key cannot be used together",
                field="api_key",
            )

        key_changed = clear or replacement is not None
        if clear:
            self._secrets.clear_provider_api_key(provider.id)
        elif replacement is not None:
            self._secrets.write_provider_api_key(provider.id, replacement)
        if key_changed and provider.id == self._rag_settings.active_provider:
            # Rebuild only for the live provider so a non-active key edit does
            # not reset the active provider's OpenCode session.
            self._chat_provider = self._build_active_chat_provider(
                self._rag_settings
            )
            self._agent_service_cache = None
        return self.model_settings()

    def _model_connection(
        self,
        options: Mapping[str, Any] | None,
        *,
        include_model: bool,
    ) -> dict[str, Any]:
        """Validate a settings draft used for discovery or a connection test.

        ``provider_id`` selects which saved provider supplies the defaults and
        the stored credential.  An id that is not saved is ignored (the form is
        describing a provider that has not been created yet), and the key
        fallback is then request ``api_key`` -> that provider's stored key ->
        its environment variable.  Nothing is persisted here.
        """

        if options is None:
            options = {}
        if not isinstance(options, Mapping):
            raise ValidationError(
                "model list options must be an object", field="settings"
            )
        allowed = {"provider", "provider_id", "base_url", "api_key_env", "api_key"}
        if include_model:
            allowed.add("model")
        unknown = set(options) - allowed
        if unknown:
            raise ValidationError(
                "unknown model setting",
                field="settings",
                details={"unknown": sorted(str(key) for key in unknown)},
            )

        raw_provider_id = options.get("provider_id", _UNSET)
        if raw_provider_id is not _UNSET and not isinstance(
            raw_provider_id, str
        ):
            raise ValidationError(
                "provider_id must be text", field="provider_id"
            )
        selected = (
            self._rag_settings.provider_by_id(raw_provider_id.strip())
            if isinstance(raw_provider_id, str)
            else None
        )
        llm = (
            selected.to_llm_settings()
            if selected is not None
            else self._rag_settings.llm
        )
        provider = options.get("provider", llm.provider)
        if not isinstance(provider, str):
            raise ValidationError("provider must be text", field="provider")
        provider = provider.strip().lower()
        if provider == "none":
            raise ValidationError(
                "offline mode has no model provider",
                field="provider",
                code="llm_unavailable",
            )

        base_url = options.get("base_url", llm.base_url)
        if not isinstance(base_url, str):
            raise ValidationError("base_url must be text", field="base_url")
        base_url = base_url.strip().rstrip("/")
        if base_url and not base_url.lower().startswith(("http://", "https://")):
            raise ValidationError(
                "base_url must start with http:// or https://", field="base_url"
            )
        if provider != "ollama" and not base_url:
            raise ValidationError(
                "base_url is required",
                field="base_url",
                code="llm_unavailable",
            )

        api_key_env = options.get("api_key_env", llm.api_key_env)
        if not isinstance(api_key_env, str):
            raise ValidationError(
                "api_key_env must be text", field="api_key_env"
            )
        api_key_env = api_key_env.strip()

        model = ""
        if include_model:
            model = options.get("model", llm.model)
            if not isinstance(model, str):
                raise ValidationError("model must be text", field="model")
            model = model.strip()
            if not model:
                raise ValidationError(
                    "model is required for a connection test",
                    field="model",
                    code="llm_unavailable",
                )

        raw_key = options.get("api_key", _UNSET)
        if raw_key is not _UNSET and not isinstance(raw_key, str):
            raise ValidationError("api_key must be text", field="api_key")
        supplied_key = raw_key.strip() if isinstance(raw_key, str) else ""
        if supplied_key:
            validate_api_key(supplied_key)

        stored_key = (
            self._secrets.read_provider_api_key(selected.id)
            if selected is not None
            else None
        )
        return {
            "provider": provider,
            "model": model,
            "base_url": base_url,
            "api_key_env": api_key_env,
            "api_key": supplied_key or stored_key,
        }

    def list_models(
        self, options: Mapping[str, Any] | None = None
    ) -> dict[str, Any]:
        """Discover the models a provider serves, without saving anything.

        The request may describe the *unsaved* settings draft (provider, base
        URL, key environment and a write-only API key).  Missing fields fall
        back to the drafted ``provider_id`` (or the active provider); the key
        falls back to that provider's stored credential, then its environment
        variable.  The key is only sent as an ``Authorization`` header and is
        never returned or persisted by this call.
        """

        self._ensure_open()
        connection = self._model_connection(options, include_model=False)
        models = discover_models(
            provider=connection["provider"],
            base_url=connection["base_url"],
            api_key_env=connection["api_key_env"],
            api_key=connection["api_key"],
        )
        return {"provider": connection["provider"], "models": list(models)}

    def test_model(
        self, options: Mapping[str, Any] | None = None
    ) -> dict[str, Any]:
        """Send one tiny chat request using the unsaved settings draft.

        Returns the provider's reply text (possibly empty) on success.  Provider
        failures surface as scrubbed errors so the settings page can show the
        real reason (401/402/403/404/…) instead of a generic "unavailable".
        """

        self._ensure_open()
        connection = self._model_connection(options, include_model=True)
        reply = probe_chat(
            provider=connection["provider"],
            model=connection["model"],
            base_url=connection["base_url"],
            api_key_env=connection["api_key_env"],
            api_key=connection["api_key"],
        )
        return {
            "provider": connection["provider"],
            "model": connection["model"],
            "reply": reply,
        }

    def update_rag_settings(
        self, patch: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Validate and persist a partial RAG settings update.

        Provider construction happens before the write so an invalid provider
        configuration cannot be persisted.  Switching the embedding provider
        starts a synchronous shadow rebuild bound to the active chunk
        generation; the previous generation stays available for rollback.
        """

        self._ensure_open()
        merged = merge_rag_settings(self._rag_settings, patch)
        embedding_changed = merged.embedding != self._rag_settings.embedding
        model_changed = (
            merged.providers != self._rag_settings.providers
            or merged.active_provider != self._rag_settings.active_provider
            or merged.llm != self._rag_settings.llm
        )
        new_embedder = self._embedder
        if embedding_changed:
            new_embedder = build_embedding_provider(merged.embedding)
        new_chat = self._chat_provider
        if model_changed:
            new_chat = self._build_active_chat_provider(merged)
        with self._db.transaction() as conn:
            save_rag_settings(conn, merged)
        self._rag_settings = merged
        self._embedder = new_embedder
        self._chat_provider = new_chat
        self._hybrid_searcher_cache = None
        self._agent_service_cache = None
        self._vector_index.set_embedder(new_embedder)
        if embedding_changed:
            self._vector_index.ensure_current()
        return self.rag_status()

    def rag_status(self) -> dict[str, Any]:
        """Report provider availability, vector generation, and index state."""

        self._ensure_open()
        embedder = self._embedder
        available = False
        if embedder is not None:
            try:
                available = bool(embedder.available())
            except Exception:  # noqa: BLE001 - broken provider means unavailable
                available = False
        return {
            "settings": self._rag_settings.to_dict(),
            "embedding": {
                "provider": (
                    getattr(embedder, "provider_id", None)
                    if embedder is not None
                    else None
                ),
                "model": (
                    getattr(embedder, "model", None)
                    if embedder is not None
                    else None
                ),
                "dimensions": (
                    getattr(embedder, "dimensions", None)
                    if embedder is not None
                    else None
                ),
                "available": available,
            },
            "vector_index": self._vector_index.status().to_dict(),
            "chat": chat_status(
                self._rag_settings.llm,
                api_key=self._active_provider_key(),
            ),
            "index": self._index.status().to_dict(),
        }

    def vector_index_status(self) -> dict[str, Any]:
        """Return the active embedding generation and pending counts."""

        self._ensure_open()
        return self._vector_index.status().to_dict()

    def rebuild_vector_index(self) -> dict[str, Any]:
        """Embed every active chunk into a new vector generation."""

        self._ensure_open()
        if self._embedder is None:
            raise EmbeddingError(
                "embedding provider is not configured",
                code="embedding_unavailable",
            )
        status = self._vector_index.rebuild()
        self._hybrid_searcher_cache = None
        return status.to_dict()

    def index_pending_vectors(self, *, limit: int = 100) -> dict[str, Any]:
        """Backfill embeddings for items whose current chunks lack vectors."""

        self._ensure_open()
        if (
            isinstance(limit, bool)
            or not isinstance(limit, int)
            or not 1 <= limit <= 1000
        ):
            raise ValidationError(
                "limit must be an integer between 1 and 1000", field="limit"
            )
        written = self._vector_index.index_pending(limit=limit)
        return {
            "embedded_chunks": written,
            "pending_items": self._vector_index.pending_item_ids(
                limit=min(limit, 100)
            ),
            "vector_index": self._vector_index.status().to_dict(),
        }

    # ------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------
    def close(self) -> None:
        """Close the database connection.  Safe to call more than once.

        In-flight streaming agent runs are cancelled and briefly joined before
        the shared SQLite connection is closed, so a worker cannot use the
        service after shutdown.
        """

        if self._closed:
            return
        self._closed = True
        registry = getattr(self, "_agent_runs", None)
        if registry is not None:
            registry.close()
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


def _agent_failure_payload(session_id: str, mode: str) -> dict[str, Any]:
    """Terminal payload for a run whose worker raised unexpectedly.

    Deliberately contains no exception text: only the stable status the
    non-streaming agent already reports for provider failures.
    """

    return {
        "mode": mode if mode in {"auto", "llm", "deterministic"} else "auto",
        "status": "llm_unavailable",
        "answer": None,
        "citations": [],
        "steps": 0,
        "tool_trace": [],
        "session_id": session_id,
    }


def _title_from_url(url: str) -> str:
    parts = urlsplit(url)
    host = parts.hostname or parts.netloc
    path = parts.path.rstrip("/")
    candidate = f"{host}{path}" if path else host
    candidate = candidate or url
    if len(candidate) > MAX_TITLE_LENGTH:
        candidate = candidate[: MAX_TITLE_LENGTH - 1].rstrip() + "…"
    return normalize_title(candidate)
