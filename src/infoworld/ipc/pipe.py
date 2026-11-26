"""Minimal Windows named-pipe transport (no pickle, no authkey handshake).

The wire format is exactly the one in ``docs/ipc-contract.md``: a 4-byte
unsigned big-endian length followed by UTF-8 JSON.  Both directions use
overlapped I/O so reads and writes can honour a deadline and so a server stop
event can cancel slow clients instead of hanging shutdown.

Only the Python standard library (``ctypes``) is used.  Python's
``multiprocessing.connection`` was intentionally not used because its AF_PIPE
transport adds a pickle/authkey handshake that a Rust client cannot speak.
"""

from __future__ import annotations

import ctypes
import os
import time
from ctypes import wintypes
from typing import Any

from .errors import (
    CoreIPCError,
    FrameError,
    PipeClosedError,
    PipeTimeoutError,
    PipeUnavailableError,
)
from .protocol import MAX_FRAME_BYTES

__all__ = [
    "NamedPipeConnection",
    "accept_named_pipe",
    "close_pipe_handle",
    "create_manual_event",
    "create_named_pipe",
    "disconnect_named_pipe",
    "signal_event",
]

_IS_WINDOWS = os.name == "nt"

_INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value

_PIPE_ACCESS_DUPLEX = 0x00000003
_FILE_FLAG_OVERLAPPED = 0x40000000
_FILE_FLAG_FIRST_PIPE_INSTANCE = 0x00080000
_PIPE_TYPE_BYTE = 0x00000000
_PIPE_READMODE_BYTE = 0x00000000
_PIPE_WAIT = 0x00000000
_PIPE_REJECT_REMOTE_CLIENTS = 0x00000008
_PIPE_UNLIMITED_INSTANCES = 255

_GENERIC_READ = 0x80000000
_GENERIC_WRITE = 0x40000000
_OPEN_EXISTING = 3

_ERROR_FILE_NOT_FOUND = 2
_ERROR_ACCESS_DENIED = 5
_ERROR_BROKEN_PIPE = 109
_ERROR_PIPE_NOT_CONNECTED = 233
_ERROR_NO_DATA = 232
_ERROR_OPERATION_ABORTED = 995
_ERROR_IO_PENDING = 997
_ERROR_PIPE_BUSY = 231
_ERROR_SEM_TIMEOUT = 121
_ERROR_PIPE_CONNECTED = 535

_WAIT_OBJECT_0 = 0
_WAIT_TIMEOUT = 258
_WAIT_FAILED = 0xFFFFFFFF

_CLOSED_ERRORS = {
    _ERROR_BROKEN_PIPE,
    _ERROR_PIPE_NOT_CONNECTED,
    _ERROR_NO_DATA,
    _ERROR_OPERATION_ABORTED,
}


class _OVERLAPPED(ctypes.Structure):
    _fields_ = [
        ("Internal", ctypes.c_void_p),
        ("InternalHigh", ctypes.c_void_p),
        ("Offset", wintypes.DWORD),
        ("OffsetHigh", wintypes.DWORD),
        ("hEvent", wintypes.HANDLE),
    ]


_LPOVERLAPPED = ctypes.POINTER(_OVERLAPPED)


def _kernel32() -> Any:
    if not _IS_WINDOWS:
        raise PipeUnavailableError(
            "the local core named-pipe transport requires Windows",
            code="named_pipe_unsupported",
        )
    global _KERNEL32
    if _KERNEL32 is None:  # pragma: no cover - defensive; set at import
        _KERNEL32 = ctypes.WinDLL("kernel32", use_last_error=True)
        _configure_kernel32(_KERNEL32)
    return _KERNEL32


def _configure_kernel32(k32: Any) -> None:
    k32.CreateNamedPipeW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.c_void_p,
    ]
    k32.CreateNamedPipeW.restype = wintypes.HANDLE
    k32.ConnectNamedPipe.argtypes = [wintypes.HANDLE, _LPOVERLAPPED]
    k32.ConnectNamedPipe.restype = wintypes.BOOL
    k32.DisconnectNamedPipe.argtypes = [wintypes.HANDLE]
    k32.DisconnectNamedPipe.restype = wintypes.BOOL
    k32.CreateFileW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    k32.CreateFileW.restype = wintypes.HANDLE
    k32.ReadFile.argtypes = [
        wintypes.HANDLE,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        _LPOVERLAPPED,
    ]
    k32.ReadFile.restype = wintypes.BOOL
    k32.WriteFile.argtypes = [
        wintypes.HANDLE,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        _LPOVERLAPPED,
    ]
    k32.WriteFile.restype = wintypes.BOOL
    k32.GetOverlappedResult.argtypes = [
        wintypes.HANDLE,
        _LPOVERLAPPED,
        ctypes.POINTER(wintypes.DWORD),
        wintypes.BOOL,
    ]
    k32.GetOverlappedResult.restype = wintypes.BOOL
    k32.CancelIoEx.argtypes = [wintypes.HANDLE, _LPOVERLAPPED]
    k32.CancelIoEx.restype = wintypes.BOOL
    k32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    k32.WaitForSingleObject.restype = wintypes.DWORD
    k32.WaitForMultipleObjects.argtypes = [
        wintypes.DWORD,
        ctypes.POINTER(wintypes.HANDLE),
        wintypes.BOOL,
        wintypes.DWORD,
    ]
    k32.WaitForMultipleObjects.restype = wintypes.DWORD
    k32.WaitNamedPipeW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD]
    k32.WaitNamedPipeW.restype = wintypes.BOOL
    k32.CreateEventW.argtypes = [
        ctypes.c_void_p,
        wintypes.BOOL,
        wintypes.BOOL,
        wintypes.LPCWSTR,
    ]
    k32.CreateEventW.restype = wintypes.HANDLE
    k32.SetEvent.argtypes = [wintypes.HANDLE]
    k32.SetEvent.restype = wintypes.BOOL
    k32.ResetEvent.argtypes = [wintypes.HANDLE]
    k32.ResetEvent.restype = wintypes.BOOL
    k32.CloseHandle.argtypes = [wintypes.HANDLE]
    k32.CloseHandle.restype = wintypes.BOOL


_KERNEL32: Any = None
if _IS_WINDOWS:
    _KERNEL32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _configure_kernel32(_KERNEL32)


# ----------------------------------------------------------------------
# Small Windows helpers
# ----------------------------------------------------------------------
def _wait(handles: list[int], timeout: float | None) -> int:
    k32 = _kernel32()
    array = (wintypes.HANDLE * len(handles))(*handles)
    if timeout is None:
        milliseconds = 0xFFFFFFFE
    else:
        milliseconds = max(1, min(int(timeout * 1000), 0xFFFFFFFE))
    return int(
        k32.WaitForMultipleObjects(
            len(handles), array, False, milliseconds
        )
    )


def create_manual_event() -> int:
    """Create a manual-reset Win32 event used for server stop signalling."""

    handle = _kernel32().CreateEventW(None, True, False, None)
    if not handle or handle == _INVALID_HANDLE_VALUE:
        raise CoreIPCError("cannot create pipe event", code="pipe_event_failed")
    return int(handle)


def signal_event(handle: int) -> None:
    if handle:
        _kernel32().SetEvent(handle)


def _close_handle(handle: int | None) -> None:
    if handle and handle != _INVALID_HANDLE_VALUE:
        _kernel32().CloseHandle(handle)


def _raise_io_error(err: int, *, timeout_ok: bool = True) -> None:
    if err in _CLOSED_ERRORS:
        raise PipeClosedError("pipe connection was closed", code="pipe_closed")
    if err == _ERROR_ACCESS_DENIED:
        raise PipeUnavailableError(
            "core pipe access was denied", code="pipe_access_denied"
        )
    if err == _ERROR_SEM_TIMEOUT and timeout_ok:
        raise PipeTimeoutError("pipe operation timed out", code="pipe_timeout")
    raise CoreIPCError("pipe I/O failed", code="pipe_io_error")


# ----------------------------------------------------------------------
# Server-side pipe lifecycle
# ----------------------------------------------------------------------
def create_named_pipe(
    pipe_name: str,
    *,
    max_instances: int = 16,
    buffer_size: int = 64 * 1024,
    first_instance: bool = False,
) -> int:
    """Create one listening instance of the contract named pipe.

    ``first_instance`` makes Windows fail if any other process already owns an
    instance of this name, so a stale or squatted pipe cannot silently receive
    clients while our core publishes a fresh connection file.
    """

    if not isinstance(pipe_name, str) or not pipe_name.startswith("\\\\.\\pipe\\"):
        raise PipeUnavailableError(
            "pipe name is invalid", code="invalid_pipe_name"
        )
    if not 1 <= max_instances <= _PIPE_UNLIMITED_INSTANCES:
        raise ValueError("max_instances is out of range")
    flags = _PIPE_ACCESS_DUPLEX | _FILE_FLAG_OVERLAPPED
    if first_instance:
        flags |= _FILE_FLAG_FIRST_PIPE_INSTANCE
    handle = _kernel32().CreateNamedPipeW(
        pipe_name,
        flags,
        _PIPE_TYPE_BYTE
        | _PIPE_READMODE_BYTE
        | _PIPE_WAIT
        | _PIPE_REJECT_REMOTE_CLIENTS,
        max_instances,
        buffer_size,
        buffer_size,
        0,
        None,
    )
    if not handle or handle == _INVALID_HANDLE_VALUE:
        raise PipeUnavailableError(
            "cannot create the core pipe", code="pipe_create_failed"
        )
    return int(handle)


def accept_named_pipe(
    handle: int,
    *,
    timeout: float = 0.2,
    stop_event: int | None = None,
) -> bool:
    """Wait for a client; returns ``False`` on timeout or server stop."""

    k32 = _kernel32()
    event = create_manual_event()
    overlapped = _OVERLAPPED()
    overlapped.hEvent = event
    done = wintypes.DWORD(0)
    try:
        k32.ResetEvent(event)
        result = k32.ConnectNamedPipe(handle, ctypes.byref(overlapped))
        if result:
            return True
        err = ctypes.get_last_error()
        if err == _ERROR_PIPE_CONNECTED:
            return True
        if err != _ERROR_IO_PENDING:
            _raise_io_error(err)

        wait_handles = [event]
        if stop_event:
            wait_handles.append(stop_event)
        wait_result = _wait(wait_handles, timeout)
        if wait_result == _WAIT_TIMEOUT:
            k32.CancelIoEx(handle, ctypes.byref(overlapped))
            k32.GetOverlappedResult(
                handle, ctypes.byref(overlapped), ctypes.byref(done), True
            )
            return False
        if wait_result != _WAIT_OBJECT_0:
            k32.CancelIoEx(handle, ctypes.byref(overlapped))
            k32.GetOverlappedResult(
                handle, ctypes.byref(overlapped), ctypes.byref(done), True
            )
            return False
        if not k32.GetOverlappedResult(
            handle, ctypes.byref(overlapped), ctypes.byref(done), False
        ):
            err = ctypes.get_last_error()
            if err == _ERROR_PIPE_CONNECTED:
                return True
            if err in _CLOSED_ERRORS:
                return False
            _raise_io_error(err)
        return True
    finally:
        _close_handle(event)


def disconnect_named_pipe(handle: int) -> None:
    try:
        _kernel32().DisconnectNamedPipe(handle)
    except Exception:
        return


def close_pipe_handle(handle: int | None) -> None:
    _close_handle(handle)


# ----------------------------------------------------------------------
# One connection endpoint (used by both server and client)
# ----------------------------------------------------------------------
class NamedPipeConnection:
    """One accepted or opened pipe handle with frame-aware helpers."""

    def __init__(self, handle: int) -> None:
        self._handle = int(handle)
        self._closed = False

    @classmethod
    def open(cls, pipe_name: str, *, timeout: float = 5.0) -> "NamedPipeConnection":
        """Open the client end, retrying while the server has no instance free."""

        k32 = _kernel32()
        deadline = time.monotonic() + max(0.0, timeout)
        while True:
            handle = k32.CreateFileW(
                pipe_name,
                _GENERIC_READ | _GENERIC_WRITE,
                0,
                None,
                _OPEN_EXISTING,
                _FILE_FLAG_OVERLAPPED,
                None,
            )
            if handle and handle != _INVALID_HANDLE_VALUE:
                return cls(int(handle))
            err = ctypes.get_last_error()
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise PipeUnavailableError(
                    "core pipe is unavailable", code="pipe_unavailable"
                )
            if err == _ERROR_ACCESS_DENIED:
                raise PipeUnavailableError(
                    "core pipe access was denied", code="pipe_access_denied"
                )
            if err not in {_ERROR_PIPE_BUSY, _ERROR_FILE_NOT_FOUND, _ERROR_SEM_TIMEOUT}:
                raise PipeUnavailableError(
                    "cannot connect to the core pipe", code="pipe_unavailable"
                )
            wait_ms = max(1, min(int(remaining * 1000), 100))
            if not k32.WaitNamedPipeW(pipe_name, wait_ms):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise PipeUnavailableError(
                        "core pipe is unavailable", code="pipe_unavailable"
                    )
                time.sleep(min(0.02, remaining))

    @classmethod
    def from_handle(cls, handle: int) -> "NamedPipeConnection":
        return cls(handle)

    @property
    def closed(self) -> bool:
        return self._closed

    # -- frame layer --------------------------------------------------
    def read_frame_body(
        self, *, timeout: float = 5.0, stop_event: int | None = None
    ) -> bytes:
        header = self.read_exact(4, timeout=timeout, stop_event=stop_event)
        length = int.from_bytes(header, "big")
        if length == 0:
            raise FrameError("frame length must not be zero", code="empty_frame")
        if length > MAX_FRAME_BYTES:
            raise FrameError(
                f"frame exceeds the {MAX_FRAME_BYTES}-byte limit",
                code="frame_too_large",
            )
        return self.read_exact(length, timeout=timeout, stop_event=stop_event)

    def write_frame_body(
        self,
        body: bytes,
        *,
        timeout: float = 5.0,
        stop_event: int | None = None,
    ) -> None:
        if not body:
            raise FrameError("frame length must not be zero", code="empty_frame")
        if len(body) > MAX_FRAME_BYTES:
            raise FrameError(
                f"frame exceeds the {MAX_FRAME_BYTES}-byte limit",
                code="frame_too_large",
            )
        frame = len(body).to_bytes(4, "big") + body
        self.write_all(frame, timeout=timeout, stop_event=stop_event)

    # -- raw byte layer ----------------------------------------------
    def read_exact(
        self,
        size: int,
        *,
        timeout: float = 5.0,
        stop_event: int | None = None,
    ) -> bytes:
        if size < 0:
            raise ValueError("size must be non-negative")
        if size == 0:
            return b""
        buffer = ctypes.create_string_buffer(size)
        offset = 0
        deadline = time.monotonic() + max(0.0, timeout)
        while offset < size:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise PipeTimeoutError(
                    "pipe read timed out", code="pipe_timeout"
                )
            received = self._read_once(
                buffer, offset, size - offset, remaining, stop_event
            )
            if received <= 0:
                raise PipeClosedError(
                    "pipe connection was closed", code="pipe_closed"
                )
            offset += received
        return buffer.raw[:size]

    def write_all(
        self,
        data: bytes,
        *,
        timeout: float = 5.0,
        stop_event: int | None = None,
    ) -> None:
        if not isinstance(data, (bytes, bytearray, memoryview)):
            raise TypeError("data must be bytes-like")
        payload = bytes(data)
        if not payload:
            return
        buffer = ctypes.create_string_buffer(payload)
        offset = 0
        deadline = time.monotonic() + max(0.0, timeout)
        while offset < len(payload):
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise PipeTimeoutError(
                    "pipe write timed out", code="pipe_timeout"
                )
            written = self._write_once(
                buffer, offset, len(payload) - offset, remaining, stop_event
            )
            if written <= 0:
                raise PipeClosedError(
                    "pipe connection was closed", code="pipe_closed"
                )
            offset += written

    # -- overlapped primitives ---------------------------------------
    def _read_once(
        self,
        buffer: Any,
        offset: int,
        length: int,
        timeout: float,
        stop_event: int | None,
    ) -> int:
        handle = self._require_handle()
        k32 = _kernel32()
        event = create_manual_event()
        overlapped = _OVERLAPPED()
        overlapped.hEvent = event
        done = wintypes.DWORD(0)
        try:
            k32.ResetEvent(event)
            result = k32.ReadFile(
                handle,
                ctypes.byref(buffer, offset),
                length,
                ctypes.byref(done),
                ctypes.byref(overlapped),
            )
            if not result:
                err = ctypes.get_last_error()
                if err != _ERROR_IO_PENDING:
                    _raise_io_error(err)
                wait_handles = [event]
                if stop_event:
                    wait_handles.append(stop_event)
                wait_result = _wait(wait_handles, timeout)
                if wait_result == _WAIT_TIMEOUT:
                    k32.CancelIoEx(handle, ctypes.byref(overlapped))
                    k32.GetOverlappedResult(
                        handle,
                        ctypes.byref(overlapped),
                        ctypes.byref(done),
                        True,
                    )
                    raise PipeTimeoutError(
                        "pipe read timed out", code="pipe_timeout"
                    )
                if wait_result != _WAIT_OBJECT_0:
                    k32.CancelIoEx(handle, ctypes.byref(overlapped))
                    k32.GetOverlappedResult(
                        handle,
                        ctypes.byref(overlapped),
                        ctypes.byref(done),
                        True,
                    )
                    raise PipeClosedError(
                        "pipe operation was stopped", code="pipe_stopped"
                    )
            if not k32.GetOverlappedResult(
                handle, ctypes.byref(overlapped), ctypes.byref(done), False
            ):
                _raise_io_error(ctypes.get_last_error())
            return int(done.value)
        finally:
            _close_handle(event)

    def _write_once(
        self,
        buffer: Any,
        offset: int,
        length: int,
        timeout: float,
        stop_event: int | None,
    ) -> int:
        handle = self._require_handle()
        k32 = _kernel32()
        event = create_manual_event()
        overlapped = _OVERLAPPED()
        overlapped.hEvent = event
        done = wintypes.DWORD(0)
        try:
            k32.ResetEvent(event)
            result = k32.WriteFile(
                handle,
                ctypes.byref(buffer, offset),
                length,
                ctypes.byref(done),
                ctypes.byref(overlapped),
            )
            if not result:
                err = ctypes.get_last_error()
                if err != _ERROR_IO_PENDING:
                    _raise_io_error(err)
                wait_handles = [event]
                if stop_event:
                    wait_handles.append(stop_event)
                wait_result = _wait(wait_handles, timeout)
                if wait_result == _WAIT_TIMEOUT:
                    k32.CancelIoEx(handle, ctypes.byref(overlapped))
                    k32.GetOverlappedResult(
                        handle,
                        ctypes.byref(overlapped),
                        ctypes.byref(done),
                        True,
                    )
                    raise PipeTimeoutError(
                        "pipe write timed out", code="pipe_timeout"
                    )
                if wait_result != _WAIT_OBJECT_0:
                    k32.CancelIoEx(handle, ctypes.byref(overlapped))
                    k32.GetOverlappedResult(
                        handle,
                        ctypes.byref(overlapped),
                        ctypes.byref(done),
                        True,
                    )
                    raise PipeClosedError(
                        "pipe operation was stopped", code="pipe_stopped"
                    )
            if not k32.GetOverlappedResult(
                handle, ctypes.byref(overlapped), ctypes.byref(done), False
            ):
                _raise_io_error(ctypes.get_last_error())
            return int(done.value)
        finally:
            _close_handle(event)

    def _require_handle(self) -> int:
        if self._closed or not self._handle:
            raise PipeClosedError("pipe connection is closed", code="pipe_closed")
        return self._handle

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        handle = self._handle
        self._handle = 0
        _close_handle(handle)

    def __enter__(self) -> "NamedPipeConnection":
        return self

    def __exit__(self, exc_type: Any, exc: Any, traceback: Any) -> None:
        self.close()
