"""Windows named-pipe JSON-RPC transport for the resident InfoWorld core."""

from .client import CoreClient, exchange_raw_bytes, exchange_request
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
from .server import IPCServer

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
