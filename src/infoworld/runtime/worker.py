"""Event-driven background scheduler for the resident core.

The scheduler owns no parsing logic and accepts no paths: each pass calls the
existing application-layer ``process_jobs`` entry point, which claims durable
jobs from the queue.  It waits on a ``threading.Event`` with a timeout instead
of spinning, and request handlers wake it after they commit work that may have
created or re-queued a job.
"""

from __future__ import annotations

import threading
from datetime import datetime, timezone
from typing import Any

__all__ = ["WorkerScheduler"]


class WorkerScheduler:
    """Run ``ApplicationAPI.process_jobs`` on a background thread."""

    def __init__(
        self,
        api: Any,
        *,
        interval_seconds: float = 0.5,
        batch_size: int = 10,
        stop_timeout: float = 30.0,
    ) -> None:
        if interval_seconds <= 0:
            raise ValueError("interval_seconds must be positive")
        if batch_size < 1:
            raise ValueError("batch_size must be at least 1")
        self._api = api
        self._interval = float(interval_seconds)
        self._batch_size = int(batch_size)
        self._stop_timeout = float(stop_timeout)
        self._wake = threading.Event()
        self._stop = threading.Event()
        self._lock = threading.Lock()
        self._thread: threading.Thread | None = None
        self._running = False
        self._passes = 0
        self._jobs_processed = 0
        self._last_run_at: str | None = None
        self._last_error: str | None = None

    # ------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------
    @property
    def running(self) -> bool:
        with self._lock:
            return self._running

    def start(self) -> None:
        with self._lock:
            if self._thread is not None:
                return
            self._stop.clear()
            self._wake.clear()
            self._running = True
            thread = threading.Thread(
                target=self._run,
                name="infoworld-worker-scheduler",
                daemon=True,
            )
            self._thread = thread
            thread.start()

    def stop(self) -> bool:
        """Request stop and wait for the current pass to finish."""

        with self._lock:
            thread = self._thread
            self._stop.set()
            self._wake.set()
        if thread is None:
            with self._lock:
                self._running = False
                self._thread = None
            return True
        thread.join(self._stop_timeout)
        joined = not thread.is_alive()
        with self._lock:
            if joined:
                self._thread = None
                self._running = False
        return joined

    def wake(self) -> None:
        """Signal that durable work may be ready; safe from any thread."""

        self._wake.set()

    # ------------------------------------------------------------------
    # Status
    # ------------------------------------------------------------------
    def status(self) -> dict[str, Any]:
        with self._lock:
            return {
                "running": self._running,
                "interval_seconds": self._interval,
                "batch_size": self._batch_size,
                "passes": self._passes,
                "jobs_processed": self._jobs_processed,
                "last_run_at": self._last_run_at,
                "last_error": self._last_error,
            }

    # ------------------------------------------------------------------
    # Work loop
    # ------------------------------------------------------------------
    def _run(self) -> None:
        try:
            while not self._stop.is_set():
                self._wake.wait(self._interval)
                self._wake.clear()
                if self._stop.is_set():
                    break
                self._drain()
        finally:
            with self._lock:
                self._running = False

    def _drain(self) -> None:
        while not self._stop.is_set():
            try:
                result = self._api.process_jobs(max_jobs=self._batch_size)
            except Exception:
                # Keep the scheduler alive; the next timed wake retries.  The
                # status endpoint reports only a stable code, never a trace.
                with self._lock:
                    self._passes += 1
                    self._last_error = "internal_error"
                    self._last_run_at = _now_text()
                return

            jobs = result.get("jobs") if isinstance(result, dict) else None
            processed = len(jobs) if isinstance(jobs, list) else 0
            with self._lock:
                self._passes += 1
                self._jobs_processed += processed
                self._last_error = None
                self._last_run_at = _now_text()
            if processed < self._batch_size:
                return
            # A full batch probably means more work is already durable; run
            # again immediately rather than waiting for the next interval.


def _now_text() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="microseconds")
