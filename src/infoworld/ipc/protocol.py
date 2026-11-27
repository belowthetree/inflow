"""JSON-RPC 2.0 request validation and dispatch for the local core.

The frame format and method/error contract are fixed in ``docs/ipc-contract.md``:

* one request and one response per connection;
* ``4-byte unsigned big-endian length + UTF-8 JSON``;
* token authentication on every request;
* a small explicit method whitelist.

This module is deliberately transport-independent so the protocol can be unit
tested without opening a named pipe and so the same validation is used by the
server and the Python client.
"""

from __future__ import annotations

import hmac
import json
import os
from dataclasses import dataclass
from typing import Any, Callable, Mapping

from .errors import FrameError

__all__ = [
    "APPLICATION_ERROR",
    "INTERNAL_ERROR",
    "INVALID_PARAMS",
    "INVALID_REQUEST",
    "MAX_FRAME_BYTES",
    "METHOD_NOT_FOUND",
    "PARSE_ERROR",
    "PROTOCOL_VERSION",
    "UNAUTHORIZED",
    "CoreDispatcher",
    "DispatchOutcome",
    "RpcRequest",
    "decode_frame_body",
    "encode_frame",
    "error_response",
    "parse_request",
]

PROTOCOL_VERSION = 1
JSONRPC_VERSION = "2.0"
MAX_FRAME_BYTES = 8 * 1024 * 1024

PARSE_ERROR = -32700
INVALID_REQUEST = -32600
METHOD_NOT_FOUND = -32601
INVALID_PARAMS = -32602
INTERNAL_ERROR = -32603
APPLICATION_ERROR = -32000
UNAUTHORIZED = -32001

_RPC_MESSAGES: dict[int, str] = {
    PARSE_ERROR: "parse error",
    INVALID_REQUEST: "invalid request",
    METHOD_NOT_FOUND: "method not found",
    INVALID_PARAMS: "invalid params",
    INTERNAL_ERROR: "internal error",
    APPLICATION_ERROR: "application error",
    UNAUTHORIZED: "unauthorized",
}

_CORE_METHODS = frozenset({"ping", "core.status", "core.shutdown"})


@dataclass(frozen=True, slots=True)
class _AppMethod:
    operation: str
    allowed: frozenset[str]
    required: frozenset[str] = frozenset()


_APP_METHODS: dict[str, _AppMethod] = {
    "capture_text": _AppMethod(
        "capture_text",
        frozenset(
            {
                "text",
                "title",
                "item_type",
                "security_level",
                "cloud_policy",
                "source_app",
                "metadata",
                "action_id",
            }
        ),
        frozenset({"text"}),
    ),
    "capture_file": _AppMethod(
        "capture_file",
        frozenset(
            {
                "path",
                "storage_mode",
                "title",
                "mime_type",
                "item_type",
                "security_level",
                "cloud_policy",
                "source_app",
                "metadata",
                "action_id",
            }
        ),
        frozenset({"path"}),
    ),
    "capture_url": _AppMethod(
        "capture_url",
        frozenset(
            {
                "url",
                "title",
                "security_level",
                "cloud_policy",
                "source_app",
                "metadata",
                "action_id",
            }
        ),
        frozenset({"url"}),
    ),
    "get": _AppMethod(
        "get",
        frozenset({"item_id", "include_deleted", "action_id"}),
        frozenset({"item_id"}),
    ),
    "list": _AppMethod(
        "list",
        frozenset(
            {"limit", "offset", "item_type", "security_level", "include_deleted"}
        ),
    ),
    "search": _AppMethod(
        "search",
        frozenset({"query", "limit", "item_type", "security_level", "action_id"}),
        frozenset({"query"}),
    ),
    "list_details": _AppMethod(
        "list_details",
        frozenset(
            {"limit", "offset", "item_type", "security_level", "include_deleted"}
        ),
    ),
    "search_details": _AppMethod(
        "search_details",
        frozenset({"query", "limit", "item_type", "security_level", "action_id"}),
        frozenset({"query"}),
    ),
    "get_job": _AppMethod("get_job", frozenset({"job_id"}), frozenset({"job_id"})),
    "list_jobs": _AppMethod(
        "list_jobs", frozenset({"status", "item_id", "limit", "offset"})
    ),
    "job_counts": _AppMethod("job_counts", frozenset()),
    "cancel_job": _AppMethod(
        "cancel_job", frozenset({"job_id"}), frozenset({"job_id"})
    ),
    "retry_job": _AppMethod(
        "retry_job", frozenset({"job_id"}), frozenset({"job_id"})
    ),
    "process_jobs": _AppMethod("process_jobs", frozenset({"max_jobs"})),
    "index_status": _AppMethod("index_status", frozenset()),
    "rebuild_index": _AppMethod("rebuild_index", frozenset()),
    "get_parsing_settings": _AppMethod("get_parsing_settings", frozenset()),
    "update_parsing_settings": _AppMethod(
        "update_parsing_settings",
        frozenset({"settings"}),
        frozenset({"settings"}),
    ),
    "parsing_status": _AppMethod("parsing_status", frozenset()),
    "update_item": _AppMethod(
        "update_item",
        frozenset(
            {
                "item_id",
                "expected_revision",
                "title",
                "summary",
                "category",
                "tags",
                "actor",
                "action_id",
            }
        ),
        frozenset({"item_id", "expected_revision"}),
    ),
    "search_hybrid": _AppMethod(
        "search_hybrid",
        frozenset(
            {
                "query",
                "limit",
                "mode",
                "item_type",
                "category",
                "tags",
                "updated_after",
                "updated_before",
                "security_level",
                "action_id",
            }
        ),
        frozenset({"query"}),
    ),
    "ask": _AppMethod(
        "ask",
        frozenset(
            {
                "question",
                "limit",
                "mode",
                "item_type",
                "category",
                "tags",
                "updated_after",
                "updated_before",
                "security_level",
                "action_id",
            }
        ),
        frozenset({"question"}),
    ),
    "rag_status": _AppMethod("rag_status", frozenset()),
    "get_rag_settings": _AppMethod("get_rag_settings", frozenset()),
    "update_rag_settings": _AppMethod(
        "update_rag_settings",
        frozenset({"settings"}),
        frozenset({"settings"}),
    ),
    "get_model_settings": _AppMethod("get_model_settings", frozenset()),
    "save_model_providers": _AppMethod(
        "save_model_providers",
        frozenset({"settings"}),
        frozenset({"settings"}),
    ),
    "update_model_provider_key": _AppMethod(
        "update_model_provider_key",
        frozenset({"settings"}),
        frozenset({"settings"}),
    ),
    "list_models": _AppMethod("list_models", frozenset({"settings"})),
    "test_model": _AppMethod("test_model", frozenset({"settings"})),
    "get_storage_settings": _AppMethod("get_storage_settings", frozenset()),
    "update_storage_settings": _AppMethod(
        "update_storage_settings",
        frozenset({"settings"}),
        frozenset({"settings"}),
    ),
    "rebuild_vector_index": _AppMethod("rebuild_vector_index", frozenset()),
    "vector_index_status": _AppMethod("vector_index_status", frozenset()),
    "index_pending_vectors": _AppMethod(
        "index_pending_vectors", frozenset({"limit"})
    ),
    "agent_ask": _AppMethod(
        "agent_ask",
        frozenset({"question", "limit", "mode", "session_id", "action_id"}),
        frozenset({"question"}),
    ),
    "agent_audit": _AppMethod(
        "agent_audit", frozenset({"session_id", "limit"})
    ),
    "agent_start": _AppMethod(
        "agent_start",
        frozenset({"question", "session_id", "mode", "limit", "action_id"}),
        frozenset({"question"}),
    ),
    "agent_events": _AppMethod(
        "agent_events", frozenset({"run_id", "cursor"}), frozenset({"run_id"})
    ),
    "agent_cancel": _AppMethod(
        "agent_cancel", frozenset({"run_id"}), frozenset({"run_id"})
    ),
    "list_agent_sessions": _AppMethod(
        "list_agent_sessions", frozenset({"limit", "offset"})
    ),
    "get_agent_session": _AppMethod(
        "get_agent_session",
        frozenset({"session_id"}),
        frozenset({"session_id"}),
    ),
    # ------------------------------------------------------------------
    # Persistent memory (fixed contract, docs/persistent-memory-implementation.md §5)
    # ------------------------------------------------------------------
    "memory_get_overview": _AppMethod(
        "memory_get_overview",
        frozenset({"read_mode", "audience", "as_of"}),
    ),
    "memory_get_composition": _AppMethod(
        "memory_get_composition",
        frozenset(
            {"dimension", "from_time", "to_time", "include_deleted", "audience"}
        ),
    ),
    "memory_get_completeness": _AppMethod(
        "memory_get_completeness",
        frozenset({"expectation", "include_items", "limit", "audience"}),
    ),
    "memory_list_demands": _AppMethod(
        "memory_list_demands",
        frozenset({"windows", "limit", "audience"}),
    ),
    "memory_find": _AppMethod(
        "memory_find",
        frozenset(
            {
                "kind",
                "status",
                "origin",
                "intent",
                "query",
                "subject",
                "pinned",
                "derived",
                "limit",
                "cursor",
                "audience",
            }
        ),
    ),
    "memory_read": _AppMethod(
        "memory_read",
        frozenset({"ref", "offset", "limit", "audience"}),
        frozenset({"ref"}),
    ),
    "memory_upsert": _AppMethod(
        "memory_upsert",
        frozenset(
            {
                "kind",
                "title",
                "content",
                "intent",
                "subject",
                "entry_id",
                "expected_revision",
                "actor",
            }
        ),
        frozenset({"kind", "title", "content"}),
    ),
    "memory_feedback": _AppMethod(
        "memory_feedback",
        frozenset({"entry_id", "action", "expected_revision"}),
        frozenset({"entry_id", "action", "expected_revision"}),
    ),
    "memory_forget": _AppMethod(
        "memory_forget",
        frozenset({"entry_id", "expected_revision", "confirmation_token"}),
        frozenset({"entry_id", "expected_revision", "confirmation_token"}),
    ),
    "memory_rebuild": _AppMethod(
        "memory_rebuild",
        frozenset(
            {"mode", "include_forgotten", "suppression_id", "confirmation_token"}
        ),
    ),
    "memory_status": _AppMethod("memory_status", frozenset()),
    "get_memory_settings": _AppMethod("get_memory_settings", frozenset()),
    "update_memory_settings": _AppMethod(
        "update_memory_settings",
        frozenset({"settings"}),
        frozenset({"settings"}),
    ),
    "memory_request_confirmation": _AppMethod(
        "memory_request_confirmation",
        frozenset({"operation", "target_id", "expected_revision"}),
        frozenset({"operation"}),
    ),
    "memory_list_audit": _AppMethod(
        "memory_list_audit", frozenset({"limit", "operation"})
    ),
}


@dataclass(frozen=True, slots=True)
class RpcRequest:
    """A structurally valid request whose token has not yet been compared."""

    request_id: str | int
    method: str
    params: dict[str, Any]
    token: str


@dataclass(frozen=True, slots=True)
class DispatchOutcome:
    """One response plus whether the server may stop after sending it."""

    response: dict[str, Any]
    shutdown_requested: bool = False


class _RequestError(Exception):
    """Internal control flow carrying a stable JSON-RPC error."""

    def __init__(
        self,
        request_id: str | int | None,
        rpc_code: int,
        code: str,
        message: str,
        *,
        details: Mapping[str, Any] | None = None,
        operation: str | None = None,
    ) -> None:
        super().__init__(message)
        self.request_id = request_id
        self.rpc_code = rpc_code
        self.code = code
        self.message = message
        self.details = dict(details or {})
        self.operation = operation


def encode_frame(payload: Mapping[str, Any]) -> bytes:
    """Serialise one JSON object into the contract's length-prefixed frame."""

    try:
        body = json.dumps(
            payload,
            ensure_ascii=False,
            separators=(",", ":"),
            allow_nan=False,
        ).encode("utf-8")
    except (TypeError, ValueError) as exc:
        raise FrameError("response is not JSON serialisable") from exc
    if not body:
        raise FrameError("frame body is empty")
    if len(body) > MAX_FRAME_BYTES:
        raise FrameError(
            f"frame exceeds the {MAX_FRAME_BYTES}-byte limit",
            code="frame_too_large",
        )
    return len(body).to_bytes(4, "big") + body


def decode_frame_body(body: bytes) -> dict[str, Any]:
    """Decode a frame body into a JSON object or raise :class:`FrameError`."""

    if not body:
        raise FrameError("frame body is empty", code="empty_frame")
    try:
        text = body.decode("utf-8", errors="strict")
    except UnicodeDecodeError as exc:
        raise FrameError("frame is not valid UTF-8", code="invalid_encoding") from exc
    try:
        payload = json.loads(text, parse_constant=_reject_json_constant)
    except (json.JSONDecodeError, ValueError) as exc:
        raise FrameError("frame is not valid JSON", code="invalid_json") from exc
    if not isinstance(payload, dict):
        raise FrameError(
            "frame payload must be a JSON object", code="invalid_payload"
        )
    return payload


def parse_request(payload: Mapping[str, Any]) -> RpcRequest:
    """Validate the request envelope and token presence.

    Token *value* comparison happens in :class:`CoreDispatcher` so that this
    helper remains usable by tests without duplicating constant-time logic.
    """

    request_id = payload.get("id", _MISSING)
    if (
        request_id is _MISSING
        or isinstance(request_id, bool)
        or not isinstance(request_id, (str, int))
    ):
        raise _RequestError(
            None,
            INVALID_REQUEST,
            "invalid_request",
            "id must be a string or integer",
        )

    if payload.get("jsonrpc") != JSONRPC_VERSION:
        raise _RequestError(
            request_id,
            INVALID_REQUEST,
            "invalid_request",
            "jsonrpc must be 2.0",
        )

    method = payload.get("method", _MISSING)
    if not isinstance(method, str) or not method or len(method) > 200:
        raise _RequestError(
            request_id,
            INVALID_REQUEST,
            "invalid_request",
            "method must be a non-empty string",
        )

    params = payload.get("params", {})
    if params is None:
        params = {}
    if not isinstance(params, dict):
        raise _RequestError(
            request_id,
            INVALID_PARAMS,
            "invalid_params",
            "params must be an object",
            details={"field": "params"},
            operation=method,
        )

    token = payload.get("infoworld_token")
    if not isinstance(token, str) or not token:
        raise _RequestError(
            request_id,
            UNAUTHORIZED,
            "unauthorized",
            "unauthorized",
        )

    return RpcRequest(
        request_id=request_id, method=method, params=dict(params), token=token
    )


def error_response(
    request_id: str | int | None,
    rpc_code: int,
    code: str,
    message: str,
    *,
    details: Mapping[str, Any] | None = None,
    operation: str | None = None,
) -> dict[str, Any]:
    """Build the single stable error shape used by every failure path."""

    data: dict[str, Any] = {
        "code": code,
        "message": message,
        "details": dict(details or {}),
    }
    if operation is not None:
        data["operation"] = operation
    return {
        "jsonrpc": JSONRPC_VERSION,
        "id": request_id,
        "error": {
            "code": rpc_code,
            "message": _RPC_MESSAGES.get(rpc_code, "error"),
            "data": data,
        },
    }


def success_response(
    request_id: str | int, result: Any
) -> dict[str, Any]:
    return {
        "jsonrpc": JSONRPC_VERSION,
        "id": request_id,
        "result": result,
    }


class CoreDispatcher:
    """Authenticate and dispatch one request against an ``ApplicationAPI``.

    ``notify_jobs_available`` is invoked after a request that may have created
    or re-queued a job, so the scheduler can wake its event instead of polling
    quickly.  ``status_provider`` is supplied by :class:`CoreService`; it must
    return only JSON-safe values and must not expose tokens or paths.
    """

    def __init__(
        self,
        api: Any,
        token: str,
        *,
        status_provider: Callable[[], dict[str, Any]] | None = None,
        notify_jobs_available: Callable[[], None] | None = None,
        allow_process_jobs: bool = True,
    ) -> None:
        if not isinstance(token, str) or len(token) < 32:
            raise ValueError("token must be at least 32 characters")
        self._api = api
        self._token = token
        self._status_provider = status_provider
        self._notify_jobs_available = notify_jobs_available
        self._allow_process_jobs = allow_process_jobs

    # ------------------------------------------------------------------
    # Entry points
    # ------------------------------------------------------------------
    def handle_frame(self, body: bytes) -> DispatchOutcome:
        """Validate, authenticate, and dispatch one already-demultiplexed body."""

        try:
            payload: Any = decode_frame_body(body)
        except FrameError as exc:
            return DispatchOutcome(
                error_response(
                    None, PARSE_ERROR, exc.code, exc.message
                )
            )

        request_id: str | int | None = None
        try:
            request = parse_request(payload)
            request_id = request.request_id
            if not self._authorized(request.token):
                raise _RequestError(
                    request.request_id,
                    UNAUTHORIZED,
                    "unauthorized",
                    "unauthorized",
                )
            return self._dispatch(request)
        except _RequestError as exc:
            return DispatchOutcome(
                error_response(
                    exc.request_id,
                    exc.rpc_code,
                    exc.code,
                    exc.message,
                    details=exc.details,
                    operation=exc.operation,
                )
            )
        except Exception:
            # Never leak tracebacks, SQL, paths, or environment data.
            return DispatchOutcome(
                error_response(
                    request_id,
                    INTERNAL_ERROR,
                    "internal_error",
                    "internal error",
                )
            )

    # ------------------------------------------------------------------
    # Internals
    # ------------------------------------------------------------------
    def _authorized(self, provided: str) -> bool:
        return hmac.compare_digest(
            self._token.encode("utf-8"), provided.encode("utf-8")
        )

    def _dispatch(self, request: RpcRequest) -> DispatchOutcome:
        if request.method == "ping":
            self._reject_unknown_params(request, frozenset())
            return DispatchOutcome(
                success_response(
                    request.request_id,
                    {"pong": True, "protocol_version": PROTOCOL_VERSION},
                )
            )

        if request.method == "core.status":
            self._reject_unknown_params(request, frozenset())
            status = (
                self._status_provider()
                if self._status_provider is not None
                else {
                    "protocol_version": PROTOCOL_VERSION,
                    "pid": os.getpid(),
                }
            )
            return DispatchOutcome(
                success_response(request.request_id, status)
            )

        if request.method == "core.shutdown":
            self._reject_unknown_params(request, frozenset({"confirm"}))
            if request.params.get("confirm") is not True:
                raise _RequestError(
                    request.request_id,
                    INVALID_PARAMS,
                    "confirmation_required",
                    "confirm must be true",
                    details={"field": "confirm"},
                    operation=request.method,
                )
            # The transport sends this response first and only then signals the
            # core to stop, so shutdown can never deadlock on its own reply.
            return DispatchOutcome(
                success_response(request.request_id, {"stopping": True}),
                shutdown_requested=True,
            )

        spec = _APP_METHODS.get(request.method)
        if spec is None:
            raise _RequestError(
                request.request_id,
                METHOD_NOT_FOUND,
                "method_not_found",
                "method not found",
            )
        if spec.operation == "process_jobs" and not self._allow_process_jobs:
            raise _RequestError(
                request.request_id,
                METHOD_NOT_FOUND,
                "method_not_found",
                "method not found",
            )

        self._validate_app_params(request, spec)
        try:
            envelope = self._api.invoke(spec.operation, **request.params)
        except Exception:
            envelope = {
                "ok": False,
                "error": {
                    "code": "internal_error",
                    "message": "internal error",
                    "details": {},
                    "operation": spec.operation,
                },
            }

        if not isinstance(envelope, dict) or not envelope.get("ok"):
            error = envelope.get("error") if isinstance(envelope, dict) else None
            if not isinstance(error, dict):
                error = {
                    "code": "internal_error",
                    "message": "internal error",
                    "details": {},
                }
            error_code = str(error.get("code") or "internal_error")
            return DispatchOutcome(
                error_response(
                    request.request_id,
                    (
                        INTERNAL_ERROR
                        if error_code == "internal_error"
                        else APPLICATION_ERROR
                    ),
                    error_code,
                    str(error.get("message") or "internal error"),
                    details=(
                        error.get("details")
                        if isinstance(error.get("details"), dict)
                        else {}
                    ),
                    operation=(
                        error.get("operation")
                        if isinstance(error.get("operation"), str)
                        else spec.operation
                    ),
                )
            )

        if spec.operation in {"capture_file", "retry_job"}:
            self._notify_worker()
        return DispatchOutcome(
            success_response(request.request_id, envelope.get("data"))
        )

    def _reject_unknown_params(
        self, request: RpcRequest, allowed: frozenset[str]
    ) -> None:
        if set(request.params) - allowed:
            raise _RequestError(
                request.request_id,
                INVALID_PARAMS,
                "invalid_params",
                "params must be empty for this method",
                details={"field": "params"},
                operation=request.method,
            )

    def _validate_app_params(
        self, request: RpcRequest, spec: _AppMethod
    ) -> None:
        unknown = set(request.params) - spec.allowed
        if unknown:
            raise _RequestError(
                request.request_id,
                INVALID_PARAMS,
                "invalid_params",
                "unknown parameter",
                details={"field": "params"},
                operation=request.method,
            )
        missing = spec.required - set(request.params)
        if missing:
            field = sorted(missing)[0]
            raise _RequestError(
                request.request_id,
                INVALID_PARAMS,
                "invalid_params",
                "missing required parameter",
                details={"field": field},
                operation=request.method,
            )

    def _notify_worker(self) -> None:
        callback = self._notify_jobs_available
        if callback is None:
            return
        try:
            callback()
        except Exception:
            # A scheduler wake-up failure must not fail the committed request.
            return


class _Missing:
    pass


_MISSING = _Missing()


def _reject_json_constant(value: str) -> Any:
    # Python's json module accepts NaN/Infinity by default; strict JSON (and
    # Rust's serde_json) does not, so reject them at the frame boundary.
    raise ValueError(f"non-standard JSON constant: {value}")
