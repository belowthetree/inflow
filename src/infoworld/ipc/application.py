"""ApplicationAPI-compatible adapter for a running resident core.

CLI and MCP can keep their existing application boundary without opening a
second SQLite connection. Expected domain errors are converted back to
``InfoWorldError`` so callers retain the same stable codes as the in-process
adapter. Transport failures never contain connection tokens.
"""

from __future__ import annotations

from pathlib import Path
from types import TracebackType
from typing import Any, Mapping

from ..api import ApplicationAPI
from ..domain.errors import InfoWorldError
from .client import CoreClient
from .errors import CoreClientError, CoreIPCError

__all__ = ["RemoteApplicationAPI"]


class RemoteApplicationAPI:
    """Duck-typed ApplicationAPI facade backed by ``CoreClient``."""

    managed_by_core = True

    def __init__(self, client: CoreClient, data_dir: str | Path) -> None:
        self._client = client
        self._data_dir = Path(data_dir).expanduser().resolve()

    @property
    def data_directory(self) -> Path:
        return self._data_dir

    def close(self) -> None:
        """Short-lived pipe connections need no persistent client cleanup."""

    def __enter__(self) -> "RemoteApplicationAPI":
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()

    def _request(self, method: str, params: Mapping[str, Any]) -> Any:
        try:
            return self._client.request(method, params)
        except CoreClientError as exc:
            details = dict(exc.details)
            if exc.operation is not None:
                details.setdefault("operation", exc.operation)
            raise InfoWorldError(
                exc.message,
                code=exc.code,
                details=details,
            ) from exc
        except CoreIPCError as exc:
            raise InfoWorldError(
                exc.message,
                code=exc.code,
                details=exc.details,
            ) from exc

    def capture_text(
        self,
        text: str,
        **kwargs: Any,
    ) -> dict[str, Any]:
        return self._request("capture_text", {"text": text, **kwargs})

    def capture_file(
        self,
        path: str | Path,
        **kwargs: Any,
    ) -> dict[str, Any]:
        return self._request("capture_file", {"path": str(path), **kwargs})

    def capture_url(self, url: str, **kwargs: Any) -> dict[str, Any]:
        return self._request("capture_url", {"url": url, **kwargs})

    def get(
        self,
        item_id: str,
        *,
        include_deleted: bool = False,
        action_id: str | None = None,
    ) -> dict[str, Any]:
        params: dict[str, Any] = {
            "item_id": item_id,
            "include_deleted": include_deleted,
        }
        if action_id is not None:
            params["action_id"] = action_id
        return self._request("get", params)

    get_item = get

    def list(self, **kwargs: Any) -> dict[str, Any]:
        return self._request("list", kwargs)

    list_items = list

    def search(self, query: str, **kwargs: Any) -> dict[str, Any]:
        return self._request("search", {"query": query, **kwargs})

    def list_details(self, **kwargs: Any) -> dict[str, Any]:
        return self._request("list_details", kwargs)

    def search_details(self, query: str, **kwargs: Any) -> dict[str, Any]:
        return self._request("search_details", {"query": query, **kwargs})

    def update_item(
        self, item_id: str, *, expected_revision: int, **kwargs: Any
    ) -> dict[str, Any]:
        return self._request(
            "update_item",
            {
                "item_id": item_id,
                "expected_revision": expected_revision,
                **kwargs,
            },
        )

    def search_hybrid(self, query: str, **kwargs: Any) -> dict[str, Any]:
        return self._request("search_hybrid", {"query": query, **kwargs})

    def ask(self, question: str, **kwargs: Any) -> dict[str, Any]:
        return self._request("ask", {"question": question, **kwargs})

    def rag_status(self) -> dict[str, Any]:
        return self._request("rag_status", {})

    def get_rag_settings(self) -> dict[str, Any]:
        return self._request("get_rag_settings", {})

    def update_rag_settings(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        return self._request("update_rag_settings", {"settings": dict(settings)})

    def get_model_settings(self) -> dict[str, Any]:
        return self._request("get_model_settings", {})

    def save_model_providers(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        return self._request(
            "save_model_providers", {"settings": dict(settings)}
        )

    def update_model_provider_key(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        return self._request(
            "update_model_provider_key", {"settings": dict(settings)}
        )

    def list_models(
        self, settings: Mapping[str, Any] | None = None
    ) -> dict[str, Any]:
        return self._request(
            "list_models",
            {} if settings is None else {"settings": dict(settings)},
        )

    def test_model(
        self, settings: Mapping[str, Any] | None = None
    ) -> dict[str, Any]:
        return self._request(
            "test_model",
            {} if settings is None else {"settings": dict(settings)},
        )

    def get_storage_settings(self) -> dict[str, Any]:
        return self._request("get_storage_settings", {})

    def update_storage_settings(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        return self._request(
            "update_storage_settings", {"settings": dict(settings)}
        )

    def rebuild_vector_index(self) -> dict[str, Any]:
        return self._request("rebuild_vector_index", {})

    def vector_index_status(self) -> dict[str, Any]:
        return self._request("vector_index_status", {})

    def index_pending_vectors(self, *, limit: int = 100) -> dict[str, Any]:
        return self._request("index_pending_vectors", {"limit": limit})

    def agent_ask(self, question: str, **kwargs: Any) -> dict[str, Any]:
        return self._request("agent_ask", {"question": question, **kwargs})

    def agent_audit(self, **kwargs: Any) -> dict[str, Any]:
        return self._request("agent_audit", kwargs)

    def agent_start(self, question: str, **kwargs: Any) -> dict[str, Any]:
        return self._request("agent_start", {"question": question, **kwargs})

    def agent_events(self, run_id: str, cursor: int = 0) -> dict[str, Any]:
        return self._request(
            "agent_events", {"run_id": run_id, "cursor": cursor}
        )

    def agent_cancel(self, run_id: str) -> dict[str, Any]:
        return self._request("agent_cancel", {"run_id": run_id})

    def list_agent_sessions(
        self, *, limit: int = 30, offset: int = 0
    ) -> dict[str, Any]:
        return self._request(
            "list_agent_sessions", {"limit": limit, "offset": offset}
        )

    def get_agent_session(self, session_id: str) -> dict[str, Any]:
        return self._request("get_agent_session", {"session_id": session_id})

    # ------------------------------------------------------------------
    # Persistent memory
    # ------------------------------------------------------------------
    def memory_get_overview(
        self,
        *,
        read_mode: str = "snapshot",
        audience: str = "local",
        as_of: str | None = None,
    ) -> dict[str, Any]:
        return self._request(
            "memory_get_overview",
            {"read_mode": read_mode, "audience": audience, "as_of": as_of},
        )

    def memory_get_composition(
        self,
        *,
        dimension: str = "primary_type",
        from_time: str | None = None,
        to_time: str | None = None,
        include_deleted: bool = False,
        audience: str = "local",
    ) -> dict[str, Any]:
        return self._request(
            "memory_get_composition",
            {
                "dimension": dimension,
                "from_time": from_time,
                "to_time": to_time,
                "include_deleted": include_deleted,
                "audience": audience,
            },
        )

    def memory_get_completeness(
        self,
        *,
        expectation: str | None = None,
        include_items: bool = True,
        limit: int = 200,
        audience: str = "local",
    ) -> dict[str, Any]:
        return self._request(
            "memory_get_completeness",
            {
                "expectation": expectation,
                "include_items": include_items,
                "limit": limit,
                "audience": audience,
            },
        )

    def memory_list_demands(
        self,
        *,
        windows: list[int] | None = None,
        limit: int = 50,
        audience: str = "local",
    ) -> dict[str, Any]:
        return self._request(
            "memory_list_demands",
            {"windows": windows, "limit": limit, "audience": audience},
        )

    def memory_find(
        self,
        *,
        kind: str | None = None,
        status: str | None = None,
        origin: str | None = None,
        intent: str | None = None,
        query: str | None = None,
        subject: list[dict[str, str]] | None = None,
        pinned: bool | None = None,
        derived: bool | None = None,
        limit: int = 20,
        cursor: str | None = None,
        audience: str = "local",
    ) -> dict[str, Any]:
        return self._request(
            "memory_find",
            {
                "kind": kind,
                "status": status,
                "origin": origin,
                "intent": intent,
                "query": query,
                "subject": subject,
                "pinned": pinned,
                "derived": derived,
                "limit": limit,
                "cursor": cursor,
                "audience": audience,
            },
        )

    def memory_read(
        self,
        ref: str,
        *,
        offset: int = 0,
        limit: int = 2000,
        audience: str = "local",
    ) -> dict[str, Any]:
        return self._request(
            "memory_read",
            {
                "ref": ref,
                "offset": offset,
                "limit": limit,
                "audience": audience,
            },
        )

    def memory_upsert(
        self,
        kind: str,
        title: str,
        content: str,
        *,
        intent: str | None = None,
        subject: list[dict[str, str]] | None = None,
        entry_id: str | None = None,
        expected_revision: int | None = None,
        actor: str | None = None,
    ) -> dict[str, Any]:
        return self._request(
            "memory_upsert",
            {
                "kind": kind,
                "title": title,
                "content": content,
                "intent": intent,
                "subject": subject,
                "entry_id": entry_id,
                "expected_revision": expected_revision,
                "actor": actor,
            },
        )

    def memory_feedback(
        self,
        entry_id: str,
        action: str,
        expected_revision: int,
        *,
        actor: str | None = None,
    ) -> dict[str, Any]:
        # The IPC contract deliberately keeps ``actor`` off the feedback
        # whitelist; only the default user actor can cross the boundary.
        params: dict[str, Any] = {
            "entry_id": entry_id,
            "action": action,
            "expected_revision": expected_revision,
        }
        if actor not in (None, "user"):
            params["actor"] = actor
        return self._request("memory_feedback", params)

    def memory_forget(
        self,
        entry_id: str,
        expected_revision: int,
        confirmation_token: str,
        *,
        actor: str | None = None,
    ) -> dict[str, Any]:
        params: dict[str, Any] = {
            "entry_id": entry_id,
            "expected_revision": expected_revision,
            "confirmation_token": confirmation_token,
        }
        if actor not in (None, "user"):
            params["actor"] = actor
        return self._request("memory_forget", params)

    def memory_rebuild(
        self,
        *,
        mode: str = "current",
        include_forgotten: bool = False,
        suppression_id: str | None = None,
        confirmation_token: str | None = None,
    ) -> dict[str, Any]:
        return self._request(
            "memory_rebuild",
            {
                "mode": mode,
                "include_forgotten": include_forgotten,
                "suppression_id": suppression_id,
                "confirmation_token": confirmation_token,
            },
        )

    def memory_status(self) -> dict[str, Any]:
        return self._request("memory_status", {})

    def memory_request_confirmation(
        self,
        operation: str,
        *,
        target_id: str | None = None,
        expected_revision: int | None = None,
        audience: str = "local",
    ) -> dict[str, Any]:
        params: dict[str, Any] = {
            "operation": operation,
            "target_id": target_id,
            "expected_revision": expected_revision,
        }
        # The fixed IPC whitelist has no ``audience`` for this method, so a
        # non-default audience is forwarded only to fail closed as invalid
        # params rather than silently issuing a local token for a cloud scope.
        if audience != "local":
            params["audience"] = audience
        return self._request("memory_request_confirmation", params)

    def memory_list_audit(
        self,
        *,
        limit: int = 50,
        operation: str | None = None,
    ) -> dict[str, Any]:
        return self._request(
            "memory_list_audit", {"limit": limit, "operation": operation}
        )

    def get_memory_settings(self) -> dict[str, Any]:
        return self._request("get_memory_settings", {})

    def update_memory_settings(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        return self._request(
            "update_memory_settings", {"settings": dict(settings)}
        )

    def get_job(self, job_id: str) -> dict[str, Any]:
        return self._request("get_job", {"job_id": job_id})

    def list_jobs(self, **kwargs: Any) -> dict[str, Any]:
        return self._request("list_jobs", kwargs)

    def job_counts(self) -> dict[str, Any]:
        return self._request("job_counts", {})

    def cancel_job(self, job_id: str) -> dict[str, Any]:
        return self._request("cancel_job", {"job_id": job_id})

    def retry_job(self, job_id: str) -> dict[str, Any]:
        return self._request("retry_job", {"job_id": job_id})

    def process_jobs(self, *, max_jobs: int | None = None) -> dict[str, Any]:
        # Ordinary cores deliberately hide this internal worker operation.
        # The CLI handles ``managed_by_core`` before calling this method.
        return self._request(
            "process_jobs",
            {} if max_jobs is None else {"max_jobs": max_jobs},
        )

    def index_status(self) -> dict[str, Any]:
        return self._request("index_status", {})

    def rebuild_index(self) -> dict[str, Any]:
        return self._request("rebuild_index", {})

    def get_parsing_settings(self) -> dict[str, Any]:
        return self._request("get_parsing_settings", {})

    def update_parsing_settings(
        self, settings: Mapping[str, Any]
    ) -> dict[str, Any]:
        return self._request(
            "update_parsing_settings", {"settings": dict(settings)}
        )

    def parsing_status(self) -> dict[str, Any]:
        return self._request("parsing_status", {})

    error_response = staticmethod(ApplicationAPI.error_response)

    def invoke(self, operation: str, /, *args: Any, **kwargs: Any) -> dict[str, Any]:
        """Return the same success/error envelope as ApplicationAPI.invoke."""

        try:
            method = getattr(self, operation)
            if operation.startswith("_") or not callable(method):
                raise AttributeError(operation)
            return {"ok": True, "data": method(*args, **kwargs)}
        except InfoWorldError as exc:
            return self.error_response(exc, operation=operation)
        except (AttributeError, TypeError, ValueError):
            return self.error_response(
                InfoWorldError("unknown application operation", code="method_not_found"),
                operation=operation,
            )
        except Exception:
            return self.error_response(
                RuntimeError("internal"), operation=operation
            )
