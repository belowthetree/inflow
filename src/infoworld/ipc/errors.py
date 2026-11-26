"""Stable error types for the local core IPC transport and client.

None of these exceptions ever carries connection-file contents, tokens, stack
traces, SQL, or absolute paths.  Messages are deliberately generic so they can
cross the IPC boundary or be printed by the CLI without leaking internals.
"""

from __future__ import annotations

from typing import Any, Mapping


class CoreIPCError(Exception):
    """Base class for transport/runtime failures with a stable code."""

    default_code = "ipc_error"

    def __init__(
        self,
        message: str,
        *,
        code: str | None = None,
        details: Mapping[str, Any] | None = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.code = code or self.default_code
        self.details: dict[str, Any] = dict(details or {})


class FrameError(CoreIPCError):
    """A length-prefixed frame was malformed, empty, or too large."""

    default_code = "invalid_frame"


class PipeUnavailableError(CoreIPCError):
    """The named pipe could not be opened within the allotted time."""

    default_code = "pipe_unavailable"


class PipeClosedError(CoreIPCError):
    """The peer closed the pipe while a frame was in flight."""

    default_code = "pipe_closed"


class PipeTimeoutError(CoreIPCError):
    """A pipe read or write exceeded its deadline."""

    default_code = "pipe_timeout"


class CoreConnectionFileError(CoreIPCError):
    """``runtime/core.json`` is missing, unreadable, or invalid."""

    default_code = "connection_file_error"


class CoreAlreadyRunningError(CoreIPCError):
    """Another core already owns the single-instance lock for this data dir."""

    default_code = "core_already_running"


class CoreClientError(CoreIPCError):
    """A valid JSON-RPC error response returned by the core."""

    def __init__(
        self,
        message: str,
        *,
        rpc_code: int,
        code: str,
        details: Mapping[str, Any] | None = None,
        operation: str | None = None,
    ) -> None:
        super().__init__(message, code=code, details=details)
        self.rpc_code = rpc_code
        self.operation = operation


class InvalidResponseError(CoreIPCError):
    """The peer returned a frame that does not follow the JSON-RPC contract."""

    default_code = "invalid_response"
