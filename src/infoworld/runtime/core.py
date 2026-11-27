"""Resident core lifecycle: lock, API, IPC listener, discovery file, worker."""

from __future__ import annotations

import os
import re
import threading
import time
from pathlib import Path

from ..api import ApplicationAPI
from ..ipc.errors import CoreIPCError
from ..ipc.protocol import PROTOCOL_VERSION, CoreDispatcher
from ..ipc.server import IPCServer
from .acl import secure_runtime_directory
from .data_dir import resolve_data_dir
from .connection import (
    CoreConnectionInfo,
    new_connection_info,
    remove_connection_file,
    remove_owned_connection_file,
    write_connection_file,
)
from .paths import default_pipe_name
from .single_instance import SingleInstanceLock
from .worker import WorkerScheduler

__all__ = ["CoreService"]

_PIPE_NAME_RE = re.compile(r"^\\\\\.\\pipe\\infoworld-[0-9a-f]{16}$")
_JOB_STATUSES = (
    "queued",
    "running",
    "retry_wait",
    "succeeded",
    "failed",
    "cancelled",
)



class CoreService:
    """One resident core instance for one canonical data directory."""

    def __init__(
        self,
        data_dir: str | Path | None = None,
        *,
        pipe_name: str | None = None,
        read_timeout: float = 5.0,
        write_timeout: float = 5.0,
        max_connections: int = 16,
        worker_interval: float = 0.5,
        worker_batch_size: int = 10,
        allow_process_jobs: bool = False,
    ) -> None:
        self._data_dir = resolve_data_dir(data_dir).data_dir
        self._pipe_name = pipe_name or default_pipe_name(self._data_dir)
        if not _PIPE_NAME_RE.match(self._pipe_name):
            raise CoreIPCError(
                "core pipe name does not follow the IPC contract",
                code="invalid_pipe_name",
            )
        self._read_timeout = float(read_timeout)
        self._write_timeout = float(write_timeout)
        self._max_connections = int(max_connections)
        self._worker_interval = float(worker_interval)
        self._worker_batch_size = int(worker_batch_size)
        self._allow_process_jobs = bool(allow_process_jobs)

        self._state_lock = threading.Lock()
        self._stop_lock = threading.Lock()
        self._shutdown_event = threading.Event()
        self._stop_finished = threading.Event()
        self._stop_finished.set()
        self._stop_in_progress = False
        self._started = False
        self._started_monotonic = 0.0

        self._lock: SingleInstanceLock | None = None
        self._api: ApplicationAPI | None = None
        self._scheduler: WorkerScheduler | None = None
        self._server: IPCServer | None = None
        self._connection: CoreConnectionInfo | None = None

    # ------------------------------------------------------------------
    # Read-only properties
    # ------------------------------------------------------------------
    @property
    def data_dir(self) -> Path:
        return self._data_dir

    @property
    def pipe_name(self) -> str:
        return self._pipe_name

    @property
    def started(self) -> bool:
        with self._state_lock:
            return self._started

    @property
    def connection_info(self) -> CoreConnectionInfo | None:
        return self._connection

    # ------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------
    def start(self) -> None:
        """Acquire the lock, open the API/pipe, publish discovery, start work."""

        with self._state_lock:
            if self._started:
                return
            self._shutdown_event = threading.Event()
            self._stop_finished = threading.Event()
            self._stop_in_progress = False

        lock = SingleInstanceLock(self._data_dir)
        lock.acquire()
        # Before any token can be written, make the runtime directory private to
        # the current user even when the data directory is a shared folder.
        secure_runtime_directory(self._data_dir)

        api: ApplicationAPI | None = None
        scheduler: WorkerScheduler | None = None
        server: IPCServer | None = None
        connection: CoreConnectionInfo | None = None
        try:
            # Under the exclusive lock, any existing discovery file is stale.
            remove_connection_file(self._data_dir)
            api = ApplicationAPI(self._data_dir)
            scheduler = WorkerScheduler(
                api,
                interval_seconds=self._worker_interval,
                batch_size=self._worker_batch_size,
            )
            connection = new_connection_info(self._pipe_name)
            dispatcher = CoreDispatcher(
                api,
                connection.token,
                status_provider=self.status_payload,
                notify_jobs_available=scheduler.wake,
                allow_process_jobs=self._allow_process_jobs,
            )
            server = IPCServer(
                self._pipe_name,
                dispatcher,
                read_timeout=self._read_timeout,
                write_timeout=self._write_timeout,
                max_connections=self._max_connections,
                on_shutdown=self._request_shutdown,
            )
            server.start()
            # Publish the in-process handles before the discovery file so a
            # client that reacts immediately to ``core.json`` gets a complete
            # status rather than a half-initialised payload.
            with self._state_lock:
                self._lock = lock
                self._api = api
                self._scheduler = scheduler
                self._server = server
                self._connection = connection
                self._started_monotonic = time.monotonic()
            write_connection_file(self._data_dir, connection)
            scheduler.start()
            with self._state_lock:
                self._started = True
        except BaseException:
            with self._state_lock:
                self._lock = None
                self._api = None
                self._scheduler = None
                self._server = None
                self._connection = None
                self._started = False
            if scheduler is not None:
                scheduler.stop()
            if server is not None:
                server.stop()
            if api is not None:
                api.close()
            try:
                remove_connection_file(self._data_dir)
            except Exception:
                pass
            lock.release()
            raise

    def serve_forever(self) -> None:
        """Start and block until shutdown is requested or ``stop`` is called."""

        self.start()
        try:
            self._shutdown_event.wait()
        finally:
            self.stop()

    def stop(self) -> None:
        """Ordered, idempotent shutdown; safe from any thread."""

        with self._stop_lock:
            if self._stop_finished.is_set():
                return
            if self._stop_in_progress:
                wait_for_peer = True
            else:
                self._stop_in_progress = True
                wait_for_peer = False

        if wait_for_peer:
            self._stop_finished.wait(60.0)
            return

        try:
            self._shutdown_event.set()
            with self._state_lock:
                server = self._server
                scheduler = self._scheduler
                api = self._api
                connection = self._connection
                lock = self._lock

            # Contract order: stop accepting, finish scheduling, close API,
            # remove our discovery file, release the instance lock.
            if server is not None:
                server.stop()
            if scheduler is not None:
                scheduler.stop()
            if api is not None:
                api.close()
            if connection is not None:
                remove_owned_connection_file(
                    self._data_dir,
                    token=connection.token,
                    pid=connection.pid,
                )
            if lock is not None:
                lock.release()
        finally:
            with self._state_lock:
                self._server = None
                self._scheduler = None
                self._api = None
                self._connection = None
                self._lock = None
                self._started = False
            with self._stop_lock:
                self._stop_in_progress = False
                self._stop_finished.set()

    # ------------------------------------------------------------------
    # Status payload (used by core.status)
    # ------------------------------------------------------------------
    def status_payload(self) -> dict[str, object]:
        with self._state_lock:
            connection = self._connection
            scheduler = self._scheduler
            api = self._api
            uptime = (
                time.monotonic() - self._started_monotonic
                if self._started_monotonic
                else 0.0
            )

        return {
            "protocol_version": PROTOCOL_VERSION,
            "pid": os.getpid(),
            "started_at": connection.started_at if connection else None,
            "uptime_seconds": round(max(0.0, uptime), 3),
            "pipe_name": self._pipe_name,
            "scheduler": (
                scheduler.status()
                if scheduler is not None
                else {"running": False}
            ),
            "jobs": self._job_counts(api),
            "index": self._index_status(api),
        }

    @staticmethod
    def _index_status(api: ApplicationAPI | None) -> dict[str, object]:
        if api is None:
            return {"available": False}
        try:
            return dict(api.index_status())
        except Exception:
            return {"available": False}

    @staticmethod
    def _job_counts(api: ApplicationAPI | None) -> dict[str, object]:
        counts: dict[str, object] = {status: 0 for status in _JOB_STATUSES}
        counts["truncated"] = False
        if api is None:
            return counts
        try:
            counted = api.job_counts()
            for status in _JOB_STATUSES:
                counts[status] = int(counted.get(status, 0))
        except Exception:
            counts["available"] = False
        return counts

    # ------------------------------------------------------------------
    # Internal callbacks
    # ------------------------------------------------------------------
    def _request_shutdown(self) -> None:
        self._shutdown_event.set()
