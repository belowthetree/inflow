"""Windows named-pipe JSON-RPC transport for the resident InfoWorld core.

Errors and protocol helpers are re-exported eagerly, but the client and server
are resolved lazily: the client imports ``infoworld.runtime.connection``, which
itself imports ``ipc.errors``.  Importing the client eagerly here would create
a package-initialisation cycle for callers that import the runtime first (for
example ``infoworld.runtime.connection`` or ``infoworld.runtime.acl``).
"""

from __future__ import annotations

from .errors import (
    CoreAlreadyRunningError,
    CoreClientError,
    CoreConnectionFileError,
    CoreIPCError,
    FrameError,
    InvalidResponseError,
    PipeClosedError,
    PipeTimeoutError,
    PipeUnavailableError,
)
from .protocol import (
    MAX_FRAME_BYTES,
    PROTOCOL_VERSION,
    CoreDispatcher,
    DispatchOutcome,
    RpcRequest,
    decode_frame_body,
    encode_frame,
    error_response,
    parse_request,
)

__all__ = [
    "CoreAlreadyRunningError",
    "CoreClient",
    "CoreClientError",
    "CoreConnectionFileError",
    "CoreDispatcher",
    "CoreIPCError",
    "DispatchOutcome",
    "FrameError",
    "IPCServer",
    "InvalidResponseError",
    "MAX_FRAME_BYTES",
    "PROTOCOL_VERSION",
    "PipeClosedError",
    "PipeTimeoutError",
    "PipeUnavailableError",
    "RpcRequest",
    "decode_frame_body",
    "encode_frame",
    "error_response",
    "exchange_raw_bytes",
    "exchange_request",
    "parse_request",
]

_CLIENT_NAMES = frozenset(
    {"CoreClient", "exchange_raw_bytes", "exchange_request"}
)


def __getattr__(name: str):
    if name in _CLIENT_NAMES:
        from . import client

        return getattr(client, name)
    if name == "IPCServer":
        from .server import IPCServer

        return IPCServer
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
