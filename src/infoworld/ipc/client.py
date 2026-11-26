"""Strict Python client for the resident core's named-pipe JSON-RPC API.

The client is shared by the CLI and tests.  It validates the response envelope,
the echoed request ID, and the stable error data before returning a result, and
it never includes the token in an exception.
"""

from __future__ import annotations

import uuid
from typing import Any, Mapping

from ..runtime.connection import (
    CoreConnectionInfo,
    read_connection_file,
)
from .errors import (
    CoreClientError,
    FrameError,
    InvalidResponseError,
)
from .pipe import NamedPipeConnection
from .protocol import (
    JSONRPC_VERSION,
    PROTOCOL_VERSION,
    decode_frame_body,
    encode_frame,
)

__all__ = [
    "CoreClient",
    "exchange_raw_bytes",
    "exchange_request",
]


class CoreClient:
    """One connection-discovery snapshot plus JSON-RPC method helpers."""

    def __init__(
        self,
        connection: CoreConnectionInfo,
        *,
        timeout: float = 5.0,
    ) -> None:
        if not isinstance(connection, CoreConnectionInfo):
            raise TypeError("connection must be a CoreConnectionInfo")
        if connection.protocol_version != PROTOCOL_VERSION:
            raise InvalidResponseError(
                "unsupported core protocol version",
                code="unsupported_protocol_version",
            )
        self._connection = connection
        self._timeout = float(timeout)

    @classmethod
    def from_data_dir(
        cls,
        data_dir: str,
        *,
        timeout: float = 5.0,
        token: str | None = None,
        pipe_name: str | None = None,
    ) -> "CoreClient":
        """Load ``runtime/core.json``; ``token``/``pipe_name`` exist for tests."""

        info = read_connection_file(data_dir)
        if token is not None or pipe_name is not None:
            info = CoreConnectionInfo(
                protocol_version=info.protocol_version,
                pipe_name=pipe_name if pipe_name is not None else info.pipe_name,
                token=token if token is not None else info.token,
                pid=info.pid,
                started_at=info.started_at,
            )
        return cls(info, timeout=timeout)

    @property
    def connection(self) -> CoreConnectionInfo:
        return self._connection

    @property
    def timeout(self) -> float:
        return self._timeout

    # ------------------------------------------------------------------
    # Public methods
    # ------------------------------------------------------------------
    def ping(self, *, timeout: float | None = None) -> dict[str, Any]:
        return self.request("ping", timeout=timeout)

    def status(self, *, timeout: float | None = None) -> dict[str, Any]:
        return self.request("core.status", timeout=timeout)

    def shutdown(self, *, timeout: float | None = None) -> dict[str, Any]:
        return self.request(
            "core.shutdown", {"confirm": True}, timeout=timeout
        )

    def request(
        self,
        method: str,
        params: Mapping[str, Any] | None = None,
        *,
        timeout: float | None = None,
    ) -> Any:
        """Send one request and return a strictly validated result value."""

        request_id = uuid.uuid4().hex
        payload = {
            "jsonrpc": JSONRPC_VERSION,
            "id": request_id,
            "method": method,
            "params": dict(params or {}),
            "infoworld_token": self._connection.token,
        }
        body = encode_frame(payload)
        response_body = exchange_raw_bytes(
            self._connection.pipe_name,
            body,
            timeout=self._timeout if timeout is None else timeout,
        )
        try:
            response = decode_frame_body(response_body)
        except FrameError as exc:
            raise InvalidResponseError(
                "core returned an invalid response frame",
                code="invalid_response",
            ) from exc
        return _parse_response(response, request_id)

    def raw_exchange(
        self, outgoing: bytes, *, timeout: float | None = None
    ) -> dict[str, Any]:
        """Send arbitrary bytes and return the raw JSON response object.

        Used by security tests for malformed frames; normal callers should use
        :meth:`request`.
        """

        response_body = exchange_raw_bytes(
            self._connection.pipe_name,
            outgoing,
            timeout=self._timeout if timeout is None else timeout,
        )
        try:
            return decode_frame_body(response_body)
        except FrameError as exc:
            raise InvalidResponseError(
                "core returned an invalid response frame",
                code="invalid_response",
            ) from exc


def exchange_request(
    pipe_name: str,
    payload: Mapping[str, Any],
    *,
    timeout: float = 5.0,
) -> dict[str, Any]:
    """Low-level: send one encoded JSON object and decode the response."""

    response_body = exchange_raw_bytes(
        pipe_name, encode_frame(payload), timeout=timeout
    )
    return decode_frame_body(response_body)


def exchange_raw_bytes(
    pipe_name: str,
    outgoing: bytes,
    *,
    timeout: float = 5.0,
) -> bytes:
    """Connect, write arbitrary bytes, read one response frame, and close."""

    connection = NamedPipeConnection.open(pipe_name, timeout=timeout)
    try:
        connection.write_all(outgoing, timeout=timeout)
        return connection.read_frame_body(timeout=timeout)
    finally:
        connection.close()


def _parse_response(response: Any, expected_id: str) -> Any:
    if not isinstance(response, dict):
        raise InvalidResponseError(
            "core response is not a JSON object", code="invalid_response"
        )
    if response.get("jsonrpc") != JSONRPC_VERSION:
        raise InvalidResponseError(
            "core response has an invalid jsonrpc version",
            code="invalid_response",
        )
    if response.get("id") != expected_id:
        raise InvalidResponseError(
            "core response id does not match the request",
            code="invalid_response",
        )
    has_result = "result" in response
    has_error = "error" in response
    if has_result == has_error:
        raise InvalidResponseError(
            "core response must contain exactly one of result or error",
            code="invalid_response",
        )
    if has_result:
        return response["result"]

    error = response.get("error")
    if not isinstance(error, dict):
        raise InvalidResponseError(
            "core error is not an object", code="invalid_response"
        )
    rpc_code = error.get("code")
    if isinstance(rpc_code, bool) or not isinstance(rpc_code, int):
        raise InvalidResponseError(
            "core error code is not an integer", code="invalid_response"
        )
    rpc_message = error.get("message")
    if not isinstance(rpc_message, str):
        raise InvalidResponseError(
            "core error message is not text", code="invalid_response"
        )
    data = error.get("data")
    if not isinstance(data, dict):
        data = {}
    code = data.get("code")
    message = data.get("message")
    details = data.get("details")
    operation = data.get("operation")
    raise CoreClientError(
        str(message) if isinstance(message, str) and message else rpc_message,
        rpc_code=rpc_code,
        code=str(code) if isinstance(code, str) and code else "application_error",
        details=details if isinstance(details, dict) else {},
        operation=operation if isinstance(operation, str) else None,
    )
