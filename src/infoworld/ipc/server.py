"""Concurrent named-pipe JSON-RPC server for the resident InfoWorld core.

Each accepted connection carries exactly one request and one response.  The
server bounds the number of simultaneous handlers, applies a read deadline to
slow clients, and stops accepting as soon as it has written a successful
``core.shutdown`` response.  No request is handled on the accept thread.
"""

from __future__ import annotations

import threading
import time
from typing import Any

from .errors import FrameError, PipeClosedError, PipeTimeoutError
from .pipe import (
    NamedPipeConnection,
    accept_named_pipe,
    close_pipe_handle,
    create_manual_event,
    create_named_pipe,
    signal_event,
)
from .protocol import (
    INTERNAL_ERROR,
    PARSE_ERROR,
    CoreDispatcher,
    DispatchOutcome,
    encode_frame,
    error_response,
)

__all__ = ["IPCServer"]

_ERROR_ENCODE_CODES = frozenset({"frame_too_large", "empty_frame"})


class IPCServer:
    """Serve the JSON-RPC contract over one Windows named pipe."""

    def __init__(
        self,
        pipe_name: str,
        dispatcher: CoreDispatcher,
        *,
        read_timeout: float = 5.0,
        write_timeout: float = 5.0,
        max_connections: int = 16,
        accept_timeout: float = 0.2,
        on_shutdown: Any = None,
    ) -> None:
        if read_timeout <= 0 or write_timeout <= 0:
            raise ValueError("pipe timeouts must be positive")
        if max_connections < 1:
            raise ValueError("max_connections must be at least 1")
        self._pipe_name = pipe_name
        self._dispatcher = dispatcher
        self._read_timeout = float(read_timeout)
        self._write_timeout = float(write_timeout)
        self._max_connections = int(max_connections)
        self._accept_timeout = float(accept_timeout)
        self._on_shutdown = on_shutdown

        self._lock = threading.Lock()
        self._threads_lock = threading.Lock()
        self._threads: set[threading.Thread] = set()
        self._slots = threading.BoundedSemaphore(self._max_connections)
        self._stop = threading.Event()
        self._win_stop = 0
        self._listener = 0
        self._thread: threading.Thread | None = None
        self._running = False

    # ------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------
    @property
    def pipe_name(self) -> str:
        return self._pipe_name

    @property
    def running(self) -> bool:
        with self._lock:
            return self._running

    def start(self) -> None:
        """Create the first pipe instance and begin accepting clients."""

        with self._lock:
            if self._running:
                return
            self._stop.clear()
            self._win_stop = create_manual_event()
            try:
                self._listener = create_named_pipe(
                    self._pipe_name,
                    max_instances=self._max_connections,
                    first_instance=True,
                )
            except Exception:
                self._close_stop_event_for_failure()
                raise
            thread = threading.Thread(
                target=self._run,
                name="infoworld-ipc-accept",
                daemon=True,
            )
            self._thread = thread
            self._running = True
            thread.start()

    def stop(self, *, timeout: float = 15.0) -> None:
        """Stop accepting, cancel slow I/O, and join active handlers."""

        with self._lock:
            if not self._running:
                return
            self._running = False
            self._stop.set()
            if self._win_stop:
                signal_event(self._win_stop)
            accept_thread = self._thread

        deadline = time.monotonic() + max(0.1, timeout)
        if accept_thread is not None:
            accept_thread.join(max(0.0, deadline - time.monotonic()))

        while True:
            with self._threads_lock:
                pending = list(self._threads)
            if not pending:
                break
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            for thread in pending:
                thread.join(min(remaining, 0.5))
                break

        with self._lock:
            self._thread = None
            with self._threads_lock:
                still_alive = any(
                    thread.is_alive() for thread in self._threads
                )
            if not still_alive:
                if self._win_stop:
                    close_pipe_handle(self._win_stop)
                self._win_stop = 0

    def _close_stop_event_for_failure(self) -> None:
        if self._win_stop:
            close_pipe_handle(self._win_stop)
        self._win_stop = 0
        self._listener = 0

    # ------------------------------------------------------------------
    # Accept loop (never performs request work)
    # ------------------------------------------------------------------
    def _run(self) -> None:
        listener = self._listener
        self._listener = 0
        try:
            while not self._stop.is_set():
                if not self._slots.acquire(timeout=0.05):
                    continue
                try:
                    connected = accept_named_pipe(
                        listener,
                        timeout=self._accept_timeout,
                        stop_event=self._win_stop or None,
                    )
                except Exception:
                    self._slots.release()
                    if self._stop.is_set():
                        break
                    time.sleep(0.05)
                    continue

                if not connected:
                    self._slots.release()
                    continue

                # Hand ownership of this instance to a handler and create a
                # fresh listening instance for queued clients.
                thread = threading.Thread(
                    target=self._handle_connection,
                    args=(listener,),
                    name="infoworld-ipc-connection",
                    daemon=True,
                )
                with self._threads_lock:
                    self._threads.add(thread)
                listener = 0
                thread.start()
                try:
                    listener = create_named_pipe(
                        self._pipe_name, max_instances=self._max_connections
                    )
                except Exception:
                    # If a new instance cannot be created, stop accepting
                    # rather than spinning; existing handlers still complete.
                    self._stop.set()
                    break
        finally:
            close_pipe_handle(listener)

    # ------------------------------------------------------------------
    # One request/response
    # ------------------------------------------------------------------
    def _handle_connection(self, handle: int) -> None:
        connection = NamedPipeConnection.from_handle(handle)
        shutdown_requested = False
        try:
            try:
                body = connection.read_frame_body(
                    timeout=self._read_timeout,
                    stop_event=self._win_stop or None,
                )
            except FrameError as exc:
                outcome = DispatchOutcome(
                    error_response(None, PARSE_ERROR, exc.code, exc.message)
                )
            except (PipeClosedError, PipeTimeoutError):
                return
            except Exception:
                return
            else:
                outcome = self._dispatch(body)

            frame = self._encode_response(outcome.response)
            # ``_encode_response`` already returns a complete length-prefixed
            # frame; write it verbatim instead of adding a second header.
            connection.write_all(
                frame,
                timeout=self._write_timeout,
                stop_event=self._win_stop or None,
            )
            shutdown_requested = outcome.shutdown_requested
        except Exception:
            # Transport failures are deliberately silent: no token, path, or
            # traceback is ever written to logs or returned to a client.
            return
        finally:
            # Close (rather than DisconnectNamedPipe) so already-written bytes
            # remain readable by the client; DisconnectNamedPipe discards any
            # unread data still buffered at the server end.
            connection.close()
            with self._threads_lock:
                self._threads.discard(threading.current_thread())
            self._slots.release()
            if shutdown_requested:
                # Response is fully written at this point; now stop accepting
                # and let the core perform its ordered shutdown.
                self._stop.set()
                if self._win_stop:
                    signal_event(self._win_stop)
                callback = self._on_shutdown
                if callback is not None:
                    try:
                        callback()
                    except Exception:
                        pass

    def _dispatch(self, body: bytes) -> DispatchOutcome:
        try:
            return self._dispatcher.handle_frame(body)
        except Exception:
            return DispatchOutcome(
                error_response(
                    None,
                    INTERNAL_ERROR,
                    "internal_error",
                    "internal error",
                )
            )

    @staticmethod
    def _encode_response(response: dict[str, Any]) -> bytes:
        try:
            return encode_frame(response)
        except FrameError as exc:
            request_id = response.get("id") if isinstance(response, dict) else None
            code = exc.code if exc.code in _ERROR_ENCODE_CODES else "response_error"
            message = (
                "response is too large"
                if code == "frame_too_large"
                else "response could not be encoded"
            )
            fallback = error_response(
                request_id if isinstance(request_id, (str, int)) else None,
                INTERNAL_ERROR,
                code,
                message,
            )
            return encode_frame(fallback)
