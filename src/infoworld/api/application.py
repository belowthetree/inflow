"""Stable application boundary shared by every InfoWorld entry point.

The desktop bridge, CLI and MCP server must call :class:`ApplicationAPI`
instead of constructing repositories or touching SQLite.  The API:

* wraps a single :class:`~infoworld.services.info_service.InfoService`;
* returns plain JSON-safe dictionaries rather than domain dataclasses;
* converts :class:`~infoworld.domain.errors.InfoWorldError` instances into a
  stable ``{"ok": false, "error": {...}}`` envelope;
* never exposes Python tracebacks to external callers.

M1 does not implement a named-pipe/server core.  This class is an in-process
application-service adapter that keeps the boundary in one place so a future
IPC transport can reuse exactly the same payloads and error contract.
"""

from __future__ import annotations

import os
from pathlib import Path
from types import TracebackType
from typing import Any, Callable, Mapping

from ..domain.errors import InfoWorldError
from ..services.info_service import InfoService
from .serialization import detail_payload, item_payload, search_result_payload

__all__ = [
    "ApplicationAPI",
    "default_data_dir",
]

_PUBLIC_OPERATIONS = frozenset(
    {
        "capture_text",
        "capture_file",
        "capture_url",
        "get",
        "get_item",
        "list",
        "list_items",
        "list_details",
        "search",
        "search_details",
        "get_job",
        "list_jobs",
        "job_counts",
        "cancel_job",
        "retry_job",
        "process_jobs",
        "index_status",
        "rebuild_index",
        "get_parsing_settings",
        "update_parsing_settings",
        "parsing_status",
    }
)

_DEFAULT_DATA_DIR_ENV = "INFOWORLD_DATA_DIR"


def default_data_dir() -> Path:
    """Return the default data directory, honouring ``INFOWORLD_DATA_DIR``.

    On Windows this is ``%LOCALAPPDATA%\\InfoWorld\\data``; other platforms use
    ``~/.local/share/InfoWorld/data``.  Tests must always pass an explicit
    temporary directory and never rely on this value.
    """

    override = os.environ.get(_DEFAULT_DATA_DIR_ENV)
    if override and override.strip():
        return Path(override).expanduser()
    local_app_data = os.environ.get("LOCALAPPDATA")
    if local_app_data and local_app_data.strip():
        return Path(local_app_data) / "InfoWorld" / "data"
    return Path.home() / ".local" / "share" / "InfoWorld" / "data"


class ApplicationAPI:
    """JSON-oriented facade over :class:`InfoService`."""

    def __init__(self, data_dir: str | Path | None = None) -> None:
        resolved = default_data_dir() if data_dir is None else data_dir
        self._service = InfoService(resolved)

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


def _json_safe_details(details: Mapping[str, Any]) -> dict[str, Any]:
    """Return JSON-safe error details without ever including tracebacks."""

    from .serialization import to_jsonable

    try:
        converted = to_jsonable(dict(details))
    except TypeError:
        return {}
    return converted if isinstance(converted, dict) else {}
