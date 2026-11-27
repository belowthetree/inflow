"""Background document processing: parse registered files and maintain FTS.

The worker never accepts a caller-supplied path.  A job only names an item; the
worker reads the item's persisted asset/source records, resolves managed bytes
through :class:`~infoworld.storage.object_store.ObjectStore` (which rejects
traversal), and reads reference files only from that item's recorded source
URI.  Parsing happens outside a write transaction; the resulting
:class:`~infoworld.domain.models.Document` is inserted for the item's current
revision and ``DocumentRepository`` maintains the FTS row in the same
transaction.

Failures are recorded on the job.  Original bytes, sources, and asset metadata
are never deleted or modified.
"""

from __future__ import annotations

import hashlib
import stat as stat_module
import uuid
from collections.abc import Callable
from datetime import datetime
from pathlib import Path

from ..domain.enums import SecurityLevel, SourceKind, StorageMode
from ..domain.errors import (
    InfoWorldError,
    ItemNotFoundError,
    ObjectStoreError,
    ValidationError,
)
from ..domain.models import Asset, Document, Item, Source
from ..domain.validation import ensure_utc, utc_now
from ..classification import classify_item
from ..storage.database import Database
from ..storage.index import IndexManager
from ..storage.object_store import ObjectStore
from ..storage.repositories import (
    AssetRepository,
    DocumentRepository,
    ItemRepository,
    SourceRepository,
)
from ..storage.vectors import VectorIndexManager
from ..parsing import (
    DEFAULT_MAX_INPUT_BYTES,
    DEFAULT_MAX_TEXT_CHARS,
    ParserInput,
    ParserRegistry,
    ParsingError,
    build_default_registry,
)
from .errors import JobStateError
from .models import ACTIVE_JOB_STATUSES, MEMORY_JOB_TYPES, Job, JobStatus, JobType
from .queue import DEFAULT_LEASE_SECONDS, DEFAULT_RETRY_BASE_SECONDS, JobQueue


class _JobFailure(Exception):
    """Internal deterministic failure used to end a job with a code."""

    def __init__(
        self, code: str, message: str, *, retryable: bool = False
    ) -> None:
        super().__init__(message)
        self.code = code
        self.message = message
        self.retryable = retryable


class ProcessingService:
    """Claim parse/embed jobs, derive canonical text, and record job outcomes.

    Memory maintenance jobs (``memory_bootstrap``/``memory_rebuild``/
    ``memory_verify``/``memory_cleanup``) are executed by the injected
    ``memory_runner``; this module never interprets memory formulas itself.
    """

    def __init__(
        self,
        database: Database,
        object_store: ObjectStore,
        *,
        registry: ParserRegistry | None = None,
        queue: JobQueue | None = None,
        index_manager: IndexManager | None = None,
        vector_manager: VectorIndexManager | None = None,
        max_input_bytes: int = DEFAULT_MAX_INPUT_BYTES,
        max_text_chars: int = DEFAULT_MAX_TEXT_CHARS,
        lease_seconds: int = DEFAULT_LEASE_SECONDS,
        retry_base_seconds: int = DEFAULT_RETRY_BASE_SECONDS,
        memory_runner: Callable[[Job, datetime], Job] | None = None,
    ) -> None:
        if not isinstance(database, Database):
            raise ValidationError(
                "database must be a Database", field="database"
            )
        if not isinstance(object_store, ObjectStore):
            raise ValidationError(
                "object_store must be an ObjectStore", field="object_store"
            )
        if (
            isinstance(lease_seconds, bool)
            or not isinstance(lease_seconds, int)
            or lease_seconds <= 0
        ):
            raise ValidationError(
                "lease_seconds must be a positive integer", field="lease_seconds"
            )
        if memory_runner is not None and not callable(memory_runner):
            raise ValidationError(
                "memory_runner must be callable", field="memory_runner"
            )
        self._db = database
        self._objects = object_store
        self._memory_runner = memory_runner
        self._registry = registry or build_default_registry(
            max_input_bytes=max_input_bytes,
            max_text_chars=max_text_chars,
        )
        self._queue = queue or JobQueue(
            database, retry_base_seconds=retry_base_seconds
        )
        self._index = index_manager or IndexManager(database)
        self._index.ensure_current()
        if vector_manager is None:
            # Resolve the persisted provider so a directly constructed worker
            # (tests, CLI one-shot pass) behaves like the resident core.
            try:
                from ..rag.embeddings import build_embedding_provider
                from ..rag.settings import load_rag_settings

                with database.read() as conn:
                    rag_settings = load_rag_settings(conn)
                embedder = build_embedding_provider(rag_settings.embedding)
            except Exception:  # noqa: BLE001 - embedding is optional derived data
                embedder = None
            vector_manager = VectorIndexManager(database, embedder=embedder)
        self._vector_index = vector_manager
        self._items = ItemRepository()
        self._assets = AssetRepository()
        self._sources = SourceRepository()
        self._documents = DocumentRepository()
        self._max_input_bytes = self._registry.max_input_bytes
        self._max_text_chars = self._registry.max_text_chars
        self._lease_seconds = lease_seconds

    @property
    def queue(self) -> JobQueue:
        return self._queue

    @property
    def registry(self) -> ParserRegistry:
        return self._registry

    @property
    def max_input_bytes(self) -> int:
        return self._max_input_bytes

    @property
    def max_text_chars(self) -> int:
        return self._max_text_chars

    # ------------------------------------------------------------------
    # Public work API
    # ------------------------------------------------------------------
    def enqueue_item(self, item_id: str, *, priority: int = 0) -> Job:
        """Explicit integration point for capture/CLI to request parsing."""

        return self._queue.enqueue_item(item_id, priority=priority)

    def recover_expired_leases(self, *, now: datetime | None = None) -> int:
        return self._queue.reclaim_expired_leases(now=now)

    def process_next(
        self,
        *,
        now: datetime | None = None,
        lease_seconds: int | None = None,
        job_type: JobType | str | None = None,
    ) -> Job | None:
        """Claim and process one ready job; returns ``None`` when idle."""

        job = self._queue.claim_next(
            now=now,
            lease_seconds=self._lease_seconds if lease_seconds is None else lease_seconds,
            job_type=job_type,
        )
        if job is None:
            return None
        return self.process_job(job, now=now)

    def process_job(
        self, job: Job, *, now: datetime | None = None
    ) -> Job:
        """Process an already-claimed running job.

        A non-running job is returned unchanged so callers can safely retry an
        idempotent processing call.
        """

        if not isinstance(job, Job):
            raise ValidationError("job must be a Job", field="job")
        if job.status is not JobStatus.RUNNING:
            return job
        timestamp = _timestamp(now)
        try:
            return self._execute(job, timestamp)
        except _JobFailure as exc:
            return self._finish_failure(
                job,
                code=exc.code,
                message=exc.message,
                retryable=exc.retryable,
                now=timestamp,
            )
        except ParsingError as exc:
            return self._finish_failure(
                job,
                code=exc.code,
                message=exc.message,
                retryable=bool(getattr(exc, "retryable", False)),
                now=timestamp,
            )
        except (ItemNotFoundError, ObjectStoreError) as exc:
            return self._finish_failure(
                job,
                code=exc.code,
                message=exc.message,
                retryable=False,
                now=timestamp,
            )
        except InfoWorldError as exc:
            return self._finish_failure(
                job,
                code=exc.code,
                message=exc.message,
                retryable=False,
                now=timestamp,
            )
        except Exception as exc:  # noqa: BLE001 - never lose the job state
            return self._finish_failure(
                job,
                code="internal_error",
                message=f"unexpected {type(exc).__name__} while processing job",
                retryable=True,
                now=timestamp,
            )

    def run(
        self,
        *,
        max_jobs: int | None = None,
        now: datetime | None = None,
    ) -> list[Job]:
        """Process ready jobs until idle (or ``max_jobs`` is reached).

        Expired leases are recovered first.  Delayed retries are not waited on;
        a job left in ``retry_wait`` ends the current pass.
        """

        if max_jobs is not None and (
            isinstance(max_jobs, bool) or not isinstance(max_jobs, int) or max_jobs < 0
        ):
            raise ValidationError(
                "max_jobs must be a non-negative integer", field="max_jobs"
            )
        self.recover_expired_leases(now=now)
        processed: list[Job] = []
        seen: set[str] = set()
        while max_jobs is None or len(processed) < max_jobs:
            job = self.process_next(now=now)
            if job is None:
                break
            if job.id in seen:
                break
            seen.add(job.id)
            processed.append(job)
            if job.status in ACTIVE_JOB_STATUSES:
                break
        return processed

    # ------------------------------------------------------------------
    # Execution
    # ------------------------------------------------------------------
    def _execute(self, job: Job, now: datetime) -> Job:
        if job.type is JobType.PARSE_DOCUMENT:
            return self._execute_parse(job, now)
        if job.type is JobType.EMBED_DOCUMENT:
            return self._execute_embed(job, now)
        if job.type in MEMORY_JOB_TYPES:
            return self._execute_memory(job, now)
        raise _JobFailure(
            "unsupported_job_type",
            f"unsupported job type: {job.type.value}",
        )

    def _execute_memory(self, job: Job, now: datetime) -> Job:
        """Delegate one memory job to the injected runner.

        The queue always exists, so a missing runner is a configuration gap and
        not a transient condition: it fails permanently (``memory_unavailable``)
        instead of retrying forever.
        """

        runner = self._memory_runner
        if runner is None:
            raise _JobFailure(
                "memory_unavailable",
                "memory background jobs are not enabled in this worker",
            )
        outcome = runner(job, now)
        if not isinstance(outcome, Job):
            raise _JobFailure(
                "memory_invalid_result",
                "the memory runner did not return the durable job",
            )
        return outcome

    def _execute_parse(self, job: Job, now: datetime) -> Job:
        with self._db.read() as conn:
            item = self._items.get(conn, job.item_id)
            if item is None:
                raise _JobFailure(
                    "item_deleted", "item no longer exists or is deleted"
                )
            assets = self._assets.list_for_item(conn, item.id)
            sources = self._sources.list_for_item(conn, item.id)
            documents = self._documents.list_for_item(conn, item.id)

        if item.security_level is SecurityLevel.SECRET:
            raise _JobFailure(
                "secret_item_skipped",
                "secret items are not processed by the background parser",
            )
        if any(
            document.revision == item.current_revision
            for document in documents
        ):
            # Existing canonical text (notably capture_text's core.text) owns
            # this revision; inserting again would violate UNIQUE(item, revision).
            return self._queue.succeed(job.id, now=now)

        self._report_progress(job.id, 20, now=now)
        parseable_assets = [
            asset for asset in assets if asset.storage_mode is not StorageMode.INLINE
        ]
        if not parseable_assets:
            raise _JobFailure(
                "no_source",
                "item has no managed or reference file asset to parse",
            )
        asset = parseable_assets[0]
        data, locator = self._read_asset(item, asset, sources)

        parser_input = ParserInput(
            item_id=item.id,
            asset_id=asset.id,
            data=data,
            mime_type=asset.mime_type,
            original_name=asset.original_name,
            source_locator=locator,
            metadata={"storage_mode": asset.storage_mode.value},
        )
        result = self._registry.parse(parser_input)
        if len(result.text) > self._max_text_chars:  # defence in depth
            raise _JobFailure(
                "text_too_large",
                "canonical text exceeds the configured limit",
            )
        self._report_progress(job.id, 70, now=now)

        current = self._queue.find(job.id)
        if current is None or current.status is not JobStatus.RUNNING:
            return current if current is not None else job

        document = Document(
            id=str(uuid.uuid4()),
            item_id=item.id,
            revision=item.current_revision,
            canonical_text=result.text,
            parser_id=result.parser_id,
            parser_version=result.parser_version,
            content_hash=hashlib.sha256(result.text.encode("utf-8")).hexdigest(),
            created_at=now,
            source_locator=result.source_locator or locator,
        )
        self._persist_document(
            item_id=item.id,
            expected_revision=item.current_revision,
            document=document,
            mime_type=asset.mime_type,
            original_name=asset.original_name,
        )
        self._maybe_embed(item.id)
        self._report_progress(job.id, 90, now=now)
        return self._queue.succeed(job.id, now=now)

    def _execute_embed(self, job: Job, now: datetime) -> Job:
        """Embed the current revision of one item (derived, idempotent)."""

        manager = self._vector_index
        if manager is None:
            raise _JobFailure(
                "embedding_unavailable",
                "no vector index is configured for this worker",
            )
        embedder = manager.embedder
        if embedder is None:
            raise _JobFailure(
                "embedding_unavailable",
                "embedding provider is not configured",
            )
        try:
            available = bool(embedder.available())
        except Exception:  # noqa: BLE001 - a broken provider is unavailable
            available = False
        if not available:
            raise _JobFailure(
                "embedding_unavailable",
                "embedding provider is not available",
                retryable=True,
            )
        with self._db.read() as conn:
            item = self._items.get(conn, job.item_id)
            if item is None:
                raise _JobFailure(
                    "item_deleted", "item no longer exists or is deleted"
                )
            documents = self._documents.list_for_item(conn, item.id)
        if item.security_level is SecurityLevel.SECRET:
            raise _JobFailure(
                "secret_item_skipped",
                "secret items are not embedded for retrieval",
            )
        current = [
            document
            for document in documents
            if document.revision == item.current_revision
        ]
        if not current:
            # Text capture may enqueue this before a parser produced canonical
            # text; there is nothing to embed yet, and that is not a failure.
            return self._queue.succeed(job.id, now=now)
        self._report_progress(job.id, 30, now=now)
        try:
            manager.index_document(current[0].id)
        except InfoWorldError as exc:
            raise _JobFailure(
                exc.code,
                exc.message,
                retryable=exc.code == "embedding_provider_error",
            ) from exc
        self._report_progress(job.id, 90, now=now)
        return self._queue.succeed(job.id, now=now)

    def _maybe_embed(self, item_id: str) -> None:
        """Keep the vector channel fresh after canonical text commits.

        The default local hashing embedder runs synchronously (cheap, offline);
        a remote provider takes the durable job path.  Embedding is derived
        data, so a failure must never turn a successful parse into a failed
        job; ``reindex --vectors`` and the pending-item backfill remain
        explicit repair paths.
        """

        manager = self._vector_index
        if manager is None or manager.embedder is None:
            return
        try:
            if not manager.embedder.available():
                return
        except Exception:  # noqa: BLE001
            return
        provider_id = str(getattr(manager.embedder, "provider_id", ""))
        if provider_id == "local_hashing":
            try:
                if manager.status().usable:
                    manager.index_item(item_id)
                    return
            except Exception:  # noqa: BLE001 - embedding is derived data only
                pass
        try:
            self._queue.enqueue(item_id, job_type=JobType.EMBED_DOCUMENT)
        except Exception:  # noqa: BLE001 - never fail a committed parse
            return

    def _report_progress(
        self, job_id: str, progress: int, *, now: datetime
    ) -> None:
        """Best-effort progress for the task center.

        Cancellation or a concurrent lease recovery must never turn an
        informative progress update into a job failure, so state errors are
        ignored here; the durable job status remains authoritative.
        """

        try:
            self._queue.update_progress(job_id, progress, now=now)
        except JobStateError:
            return

    def _persist_document(
        self,
        *,
        item_id: str,
        expected_revision: int,
        document: Document,
        mime_type: str,
        original_name: str,
    ) -> None:
        with self._db.transaction() as conn:
            item = self._items.get(conn, item_id)
            if item is None:
                raise _JobFailure(
                    "item_deleted", "item was deleted before derived text committed"
                )
            if item.current_revision != expected_revision:
                raise _JobFailure(
                    "item_revision_changed",
                    "item revision changed while the parse was in progress",
                )
            existing = self._documents.list_for_item(conn, item_id)
            if any(
                candidate.revision == expected_revision
                for candidate in existing
            ):
                return
            self._documents.add(conn, document, item_title=item.title)
            classification = classify_item(
                title=item.title,
                item_type=item.primary_type,
                mime_type=mime_type,
                original_name=original_name,
                text=document.canonical_text,
                source_kind="file",
            )
            self._items.update_classification(
                conn,
                item_id,
                category=classification.category,
                tags=classification.tags,
                format=classification.format,
            )
            # Chunks and FTS rows commit together with the document; a failed
            # chunk insert rolls the whole derived layer back.
            self._index.chunk_document(
                conn, document, item_title=item.title
            )

    def _read_asset(
        self, item: Item, asset: Asset, sources: list[Source]
    ) -> tuple[bytes, str]:
        if asset.storage_mode is StorageMode.MANAGED:
            key = asset.object_key
            if key is None:  # pragma: no cover - model guarantees this
                raise _JobFailure(
                    "invalid_object_key", "managed asset has no object key"
                )
            try:
                if not ObjectStore.is_valid_key(key):
                    raise _JobFailure(
                        "invalid_object_key",
                        "managed asset object key is invalid",
                    )
                if not self._objects.exists(key):
                    raise _JobFailure(
                        "object_missing",
                        "managed object bytes are missing from the object store",
                    )
                path = self._objects.path_for(key, must_exist=True)
            except _JobFailure:
                raise
            except ObjectStoreError as exc:
                raise _JobFailure(
                    "object_unavailable", exc.message
                ) from exc
            return self._read_limited(
                path,
                asset=asset,
                locator=f"object:{key}",
            )

        if asset.storage_mode is StorageMode.REFERENCE:
            file_sources = [
                source
                for source in sources
                if source.kind is SourceKind.FILE
            ]
            if not file_sources:
                raise _JobFailure(
                    "reference_source_missing",
                    "reference item has no recorded file source",
                )
            source = file_sources[0]
            path = Path(source.uri)
            if not path.is_absolute():
                raise _JobFailure(
                    "invalid_source_path",
                    "reference source URI is not an absolute recorded path",
                )
            return self._read_limited(
                path,
                asset=asset,
                locator=f"reference:{path.name}",
            )

        raise _JobFailure(
            "no_source", "inline items are not parsed from external bytes"
        )

    def _read_limited(
        self, path: Path, *, asset: Asset, locator: str
    ) -> tuple[bytes, str]:
        if asset.size_bytes > self._max_input_bytes:
            raise _JobFailure(
                "input_too_large",
                f"asset exceeds the {self._max_input_bytes}-byte parser limit",
            )
        try:
            details = path.stat()
        except FileNotFoundError as exc:
            raise _JobFailure(
                "source_not_found", "source file no longer exists"
            ) from exc
        except OSError as exc:
            raise _JobFailure(
                "source_unavailable", "source file cannot be inspected", retryable=True
            ) from exc
        if not stat_module.S_ISREG(details.st_mode):
            raise _JobFailure(
                "source_not_regular_file", "source is not a regular file"
            )
        if details.st_size > self._max_input_bytes:
            raise _JobFailure(
                "input_too_large",
                f"source exceeds the {self._max_input_bytes}-byte parser limit",
            )
        try:
            with path.open("rb") as handle:
                data = handle.read(self._max_input_bytes + 1)
        except FileNotFoundError as exc:
            raise _JobFailure(
                "source_not_found", "source file no longer exists"
            ) from exc
        except OSError as exc:
            raise _JobFailure(
                "source_read_failed", "source file could not be read", retryable=True
            ) from exc
        if len(data) > self._max_input_bytes:
            raise _JobFailure(
                "input_too_large",
                f"source exceeds the {self._max_input_bytes}-byte parser limit",
            )
        return data, locator

    def _finish_failure(
        self,
        job: Job,
        *,
        code: str,
        message: str,
        retryable: bool,
        now: datetime,
    ) -> Job:
        try:
            return self._queue.fail(
                job.id,
                error_code=code,
                message=message,
                retryable=retryable,
                now=now,
            )
        except ValidationError:
            # A plugin or dependency may report an unconventional code; job
            # recording must never fail because the diagnostic code is invalid.
            try:
                return self._queue.fail(
                    job.id,
                    error_code="processing_error",
                    message=message,
                    retryable=retryable,
                    now=now,
                )
            except JobStateError:
                current = self._queue.find(job.id)
                if current is None:  # pragma: no cover - job row was deleted
                    raise
                return current
        except JobStateError:
            # The job was cancelled concurrently; keep the committed stage
            # semantics and report the current durable state.
            current = self._queue.find(job.id)
            if current is None:  # pragma: no cover - job row was deleted
                raise
            return current


def _timestamp(now: datetime | None) -> datetime:
    return ensure_utc(now, field="now") if now is not None else utc_now()


#: The processing service is also referred to as the Worker in architecture docs.
Worker = ProcessingService

__all__ = ["ProcessingService", "Worker"]
