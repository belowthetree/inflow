"""Process-wide single-instance lock for one canonical data directory."""

from __future__ import annotations

import os
from pathlib import Path

from ..ipc.errors import CoreAlreadyRunningError, CoreIPCError
from .paths import canonical_data_dir, runtime_directory

__all__ = ["SingleInstanceLock"]


class SingleInstanceLock:
    """An OS-backed exclusive lock released automatically on process death.

    The lock file is intentionally not deleted on release: unlinking it could
    race with a new process that has already opened the same path.  The lock
    itself, not file existence, is the source of truth.
    """

    def __init__(self, data_dir: str | Path) -> None:
        self._data_dir = canonical_data_dir(data_dir)
        self._path = runtime_directory(self._data_dir) / "core.lock"
        self._handle = None

    @property
    def path(self) -> Path:
        return self._path

    @property
    def acquired(self) -> bool:
        return self._handle is not None

    def acquire(self) -> None:
        if self._handle is not None:
            return
        try:
            runtime_directory(self._data_dir).mkdir(parents=True, exist_ok=True)
            handle = open(self._path, "a+b")
        except OSError as exc:
            raise CoreIPCError(
                "cannot open the core instance lock",
                code="instance_lock_error",
            ) from exc

        try:
            if os.name == "nt":
                import msvcrt

                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            else:  # pragma: no cover - Windows is the supported core platform
                import fcntl

                fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            handle.close()
            raise CoreAlreadyRunningError(
                "another InfoWorld core is already running for this data directory"
            ) from exc

        try:
            handle.seek(0)
            handle.truncate()
            handle.write(f"{os.getpid()}\n".encode("ascii"))
            handle.flush()
        except OSError:
            # Diagnostic PID text is optional; the lock is what matters.
            pass
        self._handle = handle

    def release(self) -> None:
        handle = self._handle
        if handle is None:
            return
        self._handle = None
        try:
            if os.name == "nt":
                import msvcrt

                handle.seek(0)
                msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
            else:  # pragma: no cover
                import fcntl

                fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
        except OSError:
            pass
        finally:
            try:
                handle.close()
            except OSError:
                pass

    def __enter__(self) -> "SingleInstanceLock":
        self.acquire()
        return self

    def __exit__(self, exc_type, exc, traceback) -> None:
        self.release()
