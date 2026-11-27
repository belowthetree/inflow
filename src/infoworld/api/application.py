"""Stable application boundary shared by every InfoWorld entry point.

The desktop bridge, CLI and MCP server must call :class:`ApplicationAPI`
instead of constructing repositories or touching SQLite.  The API:

* wraps a single :class:`~infoworld.services.info_service.InfoService`;
* returns plain JSON-safe dictionaries rather than domain dataclasses;
* converts :class:`~infoworld.domain.errors.InfoWorldError` instances into a
  stable ``{"ok": false, "error": {...}}`` envelope;
* never exposes Python tracebacks to external callers.

The same payload contract is exposed over the resident-core named-pipe
transport; :class:`~infoworld.ipc.application.RemoteApplicationAPI` mirrors
these methods without opening a second database connection.
"""

from __future__ import annotations

from datetime import datetime, timezone
from pathlib import Path
from types import TracebackType
from typing import Any, Callable, Mapping

from ..domain.errors import InfoWorldError, UnsupportedOperationError, ValidationError
from ..domain.retrieval import SearchFilters
from ..domain.validation import ensure_utc
from ..runtime.data_dir import (
    DataDirResolution,
    read_bootstrap_data_dir,
    resolve_data_dir,
    update_bootstrap_data_dir,
)
from ..services.info_service import InfoService
from .serialization import detail_payload, item_payload, search_result_payload

__all__ = [
    "ApplicationAPI",
    "default_data_dir",
]

_UNSET: Any = object()

_PUBLIC_OPERATIONS = frozenset(
    {
        "capture_text",
        "capture_file",
        "capture_url",
        "update_item",
        "get",
        "get_item",
        "list",
        "list_items",
        "list_details",
        "search",
        "search_details",
        "search_hybrid",
        "ask",
        "agent_ask",
        "agent_audit",
        "agent_start",
        "agent_events",
        "agent_cancel",
        "list_agent_sessions",
        "get_agent_session",
        "get_job",
        "list_jobs",
        "job_counts",
        "cancel_job",
        "retry_job",
        "process_jobs",
        "index_status",
        "rebuild_index",
        "rag_status",
        "get_rag_settings",
        "update_rag_settings",
        "get_model_settings",
        "save_model_providers",
        "update_model_provider_key",
        "list_models",
        "test_model",
        "get_storage_settings",
        "update_storage_settings",
        "rebuild_vector_index",
        "vector_index_status",
        "index_pending_vectors",
        "get_parsing_settings",
        "update_parsing_settings",
        "parsing_status",
    }
)

def default_data_dir() -> Path:
    """Resolve environment > bootstrap > ``~/.infoworld`` for compatibility.

    ``INFOWORLD_HOME`` overrides only the default root.  A caller-supplied
    ``--data-dir`` is handled by :class:`ApplicationAPI` and outranks this value.
    """

    return resolve_data_dir().data_dir


class ApplicationAPI:
    """JSON-oriented facade over :class:`InfoService`."""

    def __init__(
        self,
        data_dir: str | Path | None = None,
        *,
        storage_resolution: DataDirResolution | None = None,
    ) -> None:
        if storage_resolution is not None and data_dir is not None:
            raise ValueError("pass data_dir or storage_resolution, not both")
        if storage_resolution is not None:
            self._storage = storage_resolution
        elif data_dir is None:
            self._storage = resolve_data_dir()
        else:
            explicit = resolve_data_dir(data_dir)
            automatic = resolve_data_dir()
            # Desktop/CLI launchers historically pass the automatically
            # discovered directory back as --data-dir.  Treat that no-op as the
            # original source; a genuinely different path remains explicit.
            self._storage = (
                automatic if explicit.data_dir == automatic.data_dir else explicit
            )
        self._storage_restart_required = False
        self._service = InfoService(self._storage.data_dir)

    # ------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------
    @property
    def data_directory(self) -> Path:
        return self._service.data_directory

    def close(self) -> None:
        """Release the SQLite/object-store resources.  Safe to repeat."""

        self._service.close()

    def __enter__(self) -> "ApplicationAPI":
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()

    # ------------------------------------------------------------------
    # Capture
    # ------------------------------------------------------------------
    def capture_text(
        self,
        text: str,
        *,
        title: str | None = None,
        item_type: str | None = None,
        security_level: str | None = None,
        cloud_policy: str | None = None,
        source_app: str | None = None,
        metadata: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Persist text and return a JSON-safe capture payload."""

        item = self._service.capture_text(
            text,
            title=title,
            item_type=item_type if item_type is not None else "note",
            security_level=(
                security_level if security_level is not None else "normal"
            ),
            cloud_policy=(
                cloud_policy if cloud_policy is not None else "local_only"
            ),
            source_app=source_app,
            metadata=metadata,
        )
        return {"item_id": item.id, "item": item_payload(item)}

    def capture_file(
        self,
        path: str | Path,
        *,
        storage_mode: str = "managed",
        title: str | None = None,
        mime_type: str | None = None,
        item_type: str | None = None,
        security_level: str | None = None,
        cloud_policy: str | None = None,
        source_app: str | None = None,
        metadata: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Capture a local file as a managed object or path reference."""

        item = self._service.capture_file(
            path,
            storage_mode=storage_mode,
            title=title,
            mime_type=mime_type,
            item_type=item_type,
            security_level=(
                security_level if security_level is not None else "normal"
            ),
            cloud_policy=(
                cloud_policy if cloud_policy is not None else "local_only"
            ),
            source_app=source_app,
            metadata=metadata,
            enqueue_parse=True,
        )
        jobs = self._service.list_jobs(item_id=item.id, limit=1)
        return {
            "item_id": item.id,
            "item": item_payload(item),
            "job_id": jobs[0].id if jobs else None,
        }

    def capture_url(
        self,
        url: str,
        *,
        title: str | None = None,
        security_level: str | None = None,
        cloud_policy: str | None = None,
        source_app: str | None = None,
        metadata: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Persist an HTTP(S) URL without performing network access."""

        item = self._service.capture_url(
            url,
            title=title,
            security_level=(
                security_level if security_level is not None else "normal"
            ),
            cloud_policy=(
                cloud_policy if cloud_policy is not None else "local_only"
            ),
            source_app=source_app,
            metadata=metadata,
        )
        return {"item_id": item.id, "item": item_payload(item)}

    def update_item(
        self,
        item_id: str,
        *,
        expected_revision: int,
        title: str | None | Any = _UNSET,
        summary: str | None | Any = _UNSET,
        category: str | None | Any = _UNSET,
        tags: list[str] | tuple[str, ...] | Any = _UNSET,
        actor: str | None = None,
    ) -> dict[str, Any]:
        """Update whitelisted metadata with optimistic concurrency.

        Omitted fields are left unchanged; passing ``None`` for ``summary`` or
        ``category`` clears them.  A stale ``expected_revision`` raises
        ``revision_conflict`` and writes nothing.
        """

        kwargs: dict[str, Any] = {}
        for name, value in (
            ("title", title),
            ("summary", summary),
            ("category", category),
            ("tags", tags),
        ):
            if value is not _UNSET:
                kwargs[name] = value
        actor_kwargs = {} if actor is None else {"actor": actor}
        item = self._service.update_item(
            item_id,
            expected_revision=expected_revision,
            **kwargs,
            **actor_kwargs,
        )
        return {
            "item_id": item.id,
            "item": item_payload(item),
            "revision": item.current_revision,
        }

    # ------------------------------------------------------------------
    # Read and search
    # ------------------------------------------------------------------
    def get(
        self, item_id: str, *, include_deleted: bool = False
    ) -> dict[str, Any]:
        """Return one item with sources, assets, documents and revisions."""

        detail = self._service.get_item(
            item_id, include_deleted=include_deleted
        )
        return detail_payload(detail)

    # Descriptive alias used by callers that prefer explicit names.
    get_item = get

    def list(
        self,
        *,
        limit: int = 50,
        offset: int = 0,
        item_type: str | None = None,
        security_level: str | None = None,
        include_deleted: bool = False,
    ) -> dict[str, Any]:
        """List items newest first with optional filters."""

        items = self._service.list_items(
            limit=limit,
            offset=offset,
            item_type=item_type,
            security_level=security_level,
            include_deleted=include_deleted,
        )
        return {
            "items": [item_payload(item) for item in items],
            "count": len(items),
            "limit": limit,
            "offset": offset,
        }

    # Descriptive alias used by callers that prefer explicit names.
    list_items = list

    def list_details(
        self,
        *,
        limit: int = 50,
        offset: int = 0,
        item_type: str | None = None,
        security_level: str | None = None,
        include_deleted: bool = False,
    ) -> dict[str, Any]:
        """List items together with sources, assets and documents.

        This aggregate payload keeps the desktop list view to one IPC request
        instead of one ``get`` per visible row.  Items stay in list order.
        """

        details = self._service.list_details(
            limit=limit,
            offset=offset,
            item_type=item_type,
            security_level=security_level,
            include_deleted=include_deleted,
        )
        return {
            "items": [detail_payload(detail) for detail in details],
            "count": len(details),
            "limit": limit,
            "offset": offset,
        }

    def search(
        self,
        query: str,
        *,
        limit: int = 20,
        item_type: str | None = None,
        security_level: str | None = None,
    ) -> dict[str, Any]:
        """Run safe full-text search and return ranked JSON-safe hits."""

        results = self._service.search(
            query,
            limit=limit,
            item_type=item_type,
            security_level=security_level,
        )
        return {
            "query": query,
            "results": [
                search_result_payload(result) for result in results
            ],
            "count": len(results),
        }

    def search_details(
        self,
        query: str,
        *,
        limit: int = 20,
        item_type: str | None = None,
        security_level: str | None = None,
    ) -> dict[str, Any]:
        """Search and return ranked details without a per-result detail read."""

        details = self._service.search_details(
            query,
            limit=limit,
            item_type=item_type,
            security_level=security_level,
        )
        return {
            "query": query,
            "items": [detail_payload(detail) for detail in details],
            "count": len(details),
        }

    def search_hybrid(
        self,
        query: str,
        *,
        limit: int = 10,
        mode: str = "hybrid",
        item_type: str | None = None,
        category: str | None = None,
        tags: list[str] | tuple[str, ...] | None = None,
        updated_after: str | datetime | None = None,
        updated_before: str | datetime | None = None,
        security_level: str | None = None,
    ) -> dict[str, Any]:
        """Fuse full-text and vector retrieval with explicit degradation."""

        filters = _build_search_filters(
            item_type=item_type,
            category=category,
            tags=tags,
            updated_after=updated_after,
            updated_before=updated_before,
            security_level=security_level,
        )
        return self._service.search_hybrid(
            query, limit=limit, mode=mode, filters=filters
        )

    def ask(
        self,
        question: str,
        *,
        limit: int = 8,
        mode: str = "auto",
        item_type: str | None = None,
        category: str | None = None,
        tags: list[str] | tuple[str, ...] | None = None,
        updated_after: str | datetime | None = None,
        updated_before: str | datetime | None = None,
        security_level: str | None = None,
    ) -> dict[str, Any]:
        """Answer a question with citations, or return an honest no-answer."""

        filters = _build_search_filters(
            item_type=item_type,
            category=category,
            tags=tags,
            updated_after=updated_after,
            updated_before=updated_before,
            security_level=security_level,
        )
        return self._service.ask(
            question, limit=limit, mode=mode, filters=filters
        )

    def agent_ask(
        self,
        question: str,
        *,
        limit: int = 8,
        mode: str = "auto",
        session_id: str | None = None,
    ) -> dict[str, Any]:
        """Run the tool-orchestrated agent over read-only library tools."""

        return self._service.agent_ask(
            question, limit=limit, mode=mode, session_id=session_id
        )

    def agent_audit(
        self,
        *,
        session_id: str | None = None,
        limit: int = 50,
    ) -> dict[str, Any]:
        """Return recent agent tool invocations (arguments masked)."""

        entries = self._service.agent_audit(
            session_id=session_id, limit=limit
        )
        return {"entries": entries, "count": len(entries)}

    def agent_start(
        self,
        question: str,
        *,
        session_id: str | None = None,
        mode: str = "auto",
        limit: int = 8,
    ) -> dict[str, Any]:
        """Start a streaming agent run and return its id immediately."""

        return self._service.start_agent_run(
            question,
            session_id=session_id,
            mode=mode,
            limit=limit,
        )

    def agent_events(
        self, run_id: str, cursor: int = 0
    ) -> dict[str, Any]:
        """Return the events produced after ``cursor`` (never waits)."""

        return self._service.read_agent_run(run_id, cursor)

    def agent_cancel(self, run_id: str) -> dict[str, Any]:
        """Ask a streaming run to stop; false once it already finished."""

        return self._service.cancel_agent_run(run_id)

    def list_agent_sessions(
        self, *, limit: int = 30, offset: int = 0
    ) -> dict[str, Any]:
        """List persisted Agent conversations, most recently used first."""

        return self._service.list_agent_sessions(limit=limit, offset=offset)

    def get_agent_session(self, session_id: str) -> dict[str, Any]:
        """Return one persisted conversation with its messages in order."""

        return self._service.get_agent_session(session_id)

    # ------------------------------------------------------------------
    # Durable background jobs
    # ------------------------------------------------------------------
    def get_job(self, job_id: str) -> dict[str, Any]:
        """Return one job as a JSON-safe dictionary."""

        return self._service.get_job(job_id).to_dict()

    def list_jobs(
        self,
        *,
        status: str | None = None,
        item_id: str | None = None,
        limit: int = 100,
        offset: int = 0,
    ) -> dict[str, Any]:
        """List durable jobs with optional status/item filters.

        Each job is enriched with its item's current title and type using one
        batched item lookup, so the desktop task center needs exactly one IPC
        request for a whole page.
        """

        jobs = self._service.list_jobs(
            status=status,
            item_id=item_id,
            limit=limit,
            offset=offset,
        )
        item_ids = sorted({job.item_id for job in jobs})
        items = self._service.items_by_ids(item_ids)
        payloads: list[dict[str, Any]] = []
        for job in jobs:
            payload = job.to_dict()
            item = items.get(job.item_id)
            payload["item_title"] = item.title if item is not None else None
            payload["item_type"] = (
                item.primary_type.value if item is not None else None
            )
            payloads.append(payload)
        return {
            "jobs": payloads,
            "count": len(jobs),
            "limit": limit,
            "offset": offset,
        }

    def cancel_job(self, job_id: str) -> dict[str, Any]:
        """Cancel a queued, waiting, or running job."""

        return self._service.cancel_job(job_id).to_dict()

    def retry_job(self, job_id: str) -> dict[str, Any]:
        """Retry a failed, cancelled, or waiting job."""

        return self._service.retry_job(job_id).to_dict()

    def job_counts(self) -> dict[str, int]:
        """Exact per-status job counts for the central ``core.status`` payload.

        This is a core-internal operation, not part of the request whitelist.
        """

        return self._service.job_counts()

    def process_jobs(self, *, max_jobs: int | None = None) -> dict[str, Any]:
        """Run one explicit worker pass and return durable job outcomes."""

        jobs = self._service.process_jobs(max_jobs=max_jobs)
        return {
            "jobs": [job.to_dict() for job in jobs],
            "count": len(jobs),
        }

    # ------------------------------------------------------------------
    # Structured index administration
    # ------------------------------------------------------------------
    def index_status(self) -> dict[str, Any]:
        """Return the active structured-index generation and counts."""

        return self._service.index_status()

    def rebuild_index(self) -> dict[str, Any]:
        """Rebuild chunks for every canonical document."""

        return self._service.rebuild_index()

    # ------------------------------------------------------------------
    # RAG settings and vector index administration
    # ------------------------------------------------------------------
    def rag_status(self) -> dict[str, Any]:
        """Return provider availability and vector index state."""

        return self._service.rag_status()

    def get_rag_settings(self) -> dict[str, Any]:
        """Return persisted RAG settings (no secret material)."""

        return self._service.rag_settings()

    def update_rag_settings(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Persist a partial RAG settings update and return the new status."""

        return self._service.update_rag_settings(settings)

    def get_model_settings(self) -> dict[str, Any]:
        """Return the nested model DTO without credential material."""

        return self._service.model_settings()

    def save_model_providers(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Replace the provider list and active provider in one write."""

        return self._service.save_model_providers(settings)

    def update_model_provider_key(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Save or clear one provider's write-only credential."""

        return self._service.update_model_provider_key(settings)

    def list_models(
        self, settings: Mapping[str, Any] | None = None
    ) -> dict[str, Any]:
        """Ask a provider for its model list without changing any setting."""

        return self._service.list_models(settings)

    def test_model(
        self, settings: Mapping[str, Any] | None = None
    ) -> dict[str, Any]:
        """Send one tiny chat request with the draft settings."""

        return self._service.test_model(settings)

    def get_storage_settings(self) -> dict[str, Any]:
        """Describe the running directory and any pending bootstrap change."""

        configured = (
            read_bootstrap_data_dir(self._storage.default_data_dir)
            or self._storage.default_data_dir
        )
        return {
            "data_dir": str(self._storage.data_dir),
            "default_data_dir": str(self._storage.default_data_dir),
            "configured_data_dir": str(configured),
            "source": self._storage.source,
            "can_update": self._storage.can_update,
            "restart_required": bool(
                self._storage_restart_required
                or (self._storage.can_update and configured != self._storage.data_dir)
            ),
        }

    def update_storage_settings(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Write only the bootstrap locator; the running core stays put."""

        if not self._storage.can_update:
            raise UnsupportedOperationError(
                "data directory is overridden by the startup source",
                code="storage_update_forbidden",
                details={"source": self._storage.source},
            )
        if not isinstance(settings, Mapping):
            raise ValidationError("settings must be an object", field="settings")
        if set(settings) != {"data_dir"}:
            raise ValidationError(
                "settings must contain only data_dir", field="settings.data_dir"
            )
        update_bootstrap_data_dir(settings["data_dir"])
        self._storage_restart_required = True
        return self.get_storage_settings()

    def rebuild_vector_index(self) -> dict[str, Any]:
        """Embed every active chunk into a fresh vector generation."""

        return self._service.rebuild_vector_index()

    def vector_index_status(self) -> dict[str, Any]:
        """Return the active embedding generation and pending counts."""

        return self._service.vector_index_status()

    def index_pending_vectors(self, *, limit: int = 100) -> dict[str, Any]:
        """Backfill embeddings for items whose chunks lack vectors."""

        return self._service.index_pending_vectors(limit=limit)

    # ------------------------------------------------------------------
    # Parsing engine settings
    # ------------------------------------------------------------------
    def get_parsing_settings(self) -> dict[str, Any]:
        """Return the persisted OCR/ASR engine settings."""

        return self._service.parsing_settings()

    def update_parsing_settings(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Persist a partial OCR/ASR settings update."""

        return self._service.update_parsing_settings(settings)

    def parsing_status(self) -> dict[str, Any]:
        """Return OCR/ASR engine availability for the settings UI."""

        return self._service.parsing_status()

    # ------------------------------------------------------------------
    # Structured error contract
    # ------------------------------------------------------------------
    @staticmethod
    def error_response(
        error: Exception, *, operation: str | None = None
    ) -> dict[str, Any]:
        """Map any exception to the stable external error envelope.

        ``InfoWorldError`` keeps its stable ``code``/``message``/``details``.
        Unexpected exceptions are deliberately replaced with a generic
        ``internal_error`` so local paths, SQL, and stack traces cannot leak.
        """

        if isinstance(error, InfoWorldError):
            safe_error: dict[str, Any] = {
                "code": error.code,
                "message": error.message,
                "details": _json_safe_details(error.details),
            }
        else:
            safe_error = {
                "code": "internal_error",
                "message": "internal error",
                "details": {},
            }
        if operation is not None:
            safe_error["operation"] = operation
        return {"ok": False, "error": safe_error}

    def invoke(
        self, operation: str, /, *args: Any, **kwargs: Any
    ) -> dict[str, Any]:
        """Call a public operation and return a success/error envelope.

        This is the preferred helper for MCP/IPC boundaries: expected domain
        errors become structured responses and unexpected failures are
        converted to a generic internal error rather than a traceback.
        """

        if operation not in _PUBLIC_OPERATIONS:
            raise ValueError(f"unknown application operation: {operation}")
        method: Callable[..., dict[str, Any]] = getattr(self, operation)
        try:
            return {"ok": True, "data": method(*args, **kwargs)}
        except InfoWorldError as exc:
            return self.error_response(exc, operation=operation)
        except Exception:
            return self.error_response(
                RuntimeError("internal"), operation=operation
            )


def _build_search_filters(
    *,
    item_type: str | None = None,
    category: str | None = None,
    tags: list[str] | tuple[str, ...] | None = None,
    updated_after: str | datetime | None = None,
    updated_before: str | datetime | None = None,
    security_level: str | None = None,
) -> SearchFilters | None:
    """Build validated filters, or ``None`` when no constraint was requested."""

    if (
        item_type is None
        and category is None
        and not tags
        and updated_after is None
        and updated_before is None
        and security_level is None
    ):
        return None
    return SearchFilters(
        item_type=item_type,
        category=category,
        tags=tuple(tags or ()),
        updated_after=_parse_optional_datetime(updated_after, field="updated_after"),
        updated_before=_parse_optional_datetime(
            updated_before, field="updated_before"
        ),
        security_level=security_level,
    )


def _parse_optional_datetime(
    value: str | datetime | None, *, field: str
) -> datetime | None:
    """Accept an ISO-8601 string or aware datetime; naive values are UTC."""

    if value is None:
        return None
    if isinstance(value, datetime):
        return ensure_utc(value, field=field)
    if not isinstance(value, str):
        from ..domain.errors import ValidationError

        raise ValidationError(f"{field} must be an ISO-8601 timestamp", field=field)
    text = value.strip()
    if not text:
        return None
    if text.endswith(("Z", "z")):
        text = text[:-1] + "+00:00"
    try:
        parsed = datetime.fromisoformat(text)
    except ValueError:
        from ..domain.errors import ValidationError

        raise ValidationError(
            f"{field} must be an ISO-8601 timestamp", field=field
        ) from None
    if parsed.tzinfo is None or parsed.utcoffset() is None:
        parsed = parsed.replace(tzinfo=timezone.utc)
    return ensure_utc(parsed, field=field)


def _json_safe_details(details: Mapping[str, Any]) -> dict[str, Any]:
    """Return JSON-safe error details without ever including tracebacks."""

    from .serialization import to_jsonable

    try:
        converted = to_jsonable(dict(details))
    except TypeError:
        return {}
    return converted if isinstance(converted, dict) else {}
