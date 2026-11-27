"""Thread-safe registry of in-flight and recently finished agent runs.

The streaming Agent contract is short polling rather than a long-lived
transport: ``agent_start`` returns a run id immediately, ``agent_events``
reads whatever has been produced so far, and ``agent_cancel`` flips a flag the
engine polls.  This module owns that state.

Concurrency rules:

* every mutation and snapshot happens under one :class:`threading.RLock`;
* :meth:`AgentRunRegistry.read` never waits for the model -- it only copies
  events and the final result that have already been recorded;
* finished runs are retained for ``retention_seconds`` and then dropped;
* at most ``max_runs`` runs exist; the oldest run is evicted first (finished
  runs before active ones), so starting a run never silently stops working;
* events, accumulated text, and the terminal result are capped so a runaway
  stream cannot exhaust memory.

The registry is transport agnostic and has no dependency on the service or
SQLite, which keeps it cheap to unit test with an injected clock.
"""

from __future__ import annotations

import json
import threading
import time
import uuid
from dataclasses import dataclass, field
from typing import Any, Callable, Iterable, Mapping

from ..domain.errors import InfoWorldError, ValidationError

__all__ = [
    "AgentRunNotFound",
    "AgentRunRegistry",
    "MAX_EVENTS_PER_RUN",
    "MAX_RESULT_BYTES",
    "MAX_RUN_ID_LENGTH",
    "MAX_TEXT_CHARS_PER_RUN",
    "new_run_id",
]

MAX_RUNS = 32
RETENTION_SECONDS = 5 * 60.0
MAX_EVENTS_PER_RUN = 2_000
MAX_TEXT_CHARS_PER_RUN = 100_000
MAX_RESULT_BYTES = 512 * 1024
MAX_RUN_ID_LENGTH = 200
MAX_TOOL_NAME_LENGTH = 200
_CLOSE_JOIN_SECONDS = 2.0


class AgentRunNotFound(InfoWorldError):
    """The run id is unknown, expired, evicted, or was never started."""

    default_code = "agent_run_not_found"


@dataclass
class _Run:
    run_id: str
    session_id: str
    mode: str
    created_at: float
    cancelled: threading.Event = field(default_factory=threading.Event)
    events: list[dict[str, Any]] = field(default_factory=list)
    text_chars: int = 0
    done: bool = False
    result: dict[str, Any] | None = None
    finished_at: float | None = None
    thread: threading.Thread | None = None


class AgentRunRegistry:
    """Owns run records and their daemon worker threads."""

    def __init__(
        self,
        *,
        max_runs: int = MAX_RUNS,
        retention_seconds: float = RETENTION_SECONDS,
        max_events: int = MAX_EVENTS_PER_RUN,
        max_text_chars: int = MAX_TEXT_CHARS_PER_RUN,
        max_result_bytes: int = MAX_RESULT_BYTES,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        if isinstance(max_runs, bool) or not isinstance(max_runs, int) or max_runs < 1:
            raise ValidationError("max_runs must be a positive integer")
        if not isinstance(retention_seconds, (int, float)) or retention_seconds < 0:
            raise ValidationError("retention_seconds must be non-negative")
        if isinstance(max_events, bool) or not isinstance(max_events, int) or max_events < 1:
            raise ValidationError("max_events must be a positive integer")
        if (
            isinstance(max_text_chars, bool)
            or not isinstance(max_text_chars, int)
            or max_text_chars < 0
        ):
            raise ValidationError("max_text_chars must be non-negative")
        if not callable(clock):
            raise ValidationError("clock must be callable")
        self._max_runs = max_runs
        self._retention = float(retention_seconds)
        self._max_events = max_events
        self._max_text_chars = max_text_chars
        self._max_result_bytes = max_result_bytes
        self._clock = clock
        self._lock = threading.RLock()
        self._runs: dict[str, _Run] = {}
        self._order: list[str] = []

    # ------------------------------------------------------------------
    # Lifecycle
    # ------------------------------------------------------------------
    def start(
        self,
        run_id: str,
        target: Callable[[str], None],
        *,
        session_id: str = "",
        mode: str = "auto",
    ) -> str:
        """Register ``run_id`` and start ``target(run_id)`` on a daemon thread."""

        cleaned = _run_id(run_id)
        if not callable(target):
            raise ValidationError("target must be callable", field="target")
        with self._lock:
            self._cleanup_locked()
            if cleaned in self._runs:
                raise ValidationError(
                    "agent run id is already registered", field="run_id"
                )
            self._make_room_locked()
            run = _Run(
                run_id=cleaned,
                session_id=str(session_id or ""),
                mode=str(mode or "auto"),
                created_at=self._clock(),
            )
            self._runs[cleaned] = run
            self._order.append(cleaned)
            thread = threading.Thread(
                target=self._run_worker,
                args=(cleaned, target),
                name=f"agent-run-{cleaned[-12:]}",
                daemon=True,
            )
            run.thread = thread
            thread.start()
        return cleaned

    def close(self, *, timeout: float = _CLOSE_JOIN_SECONDS) -> None:
        """Cancel every run, briefly join its worker, and drop all records."""

        with self._lock:
            active = [
                run for run in self._runs.values() if not run.done
            ]
            for run in active:
                run.cancelled.set()
            threads = [
                run.thread
                for run in active
                if run.thread is not None and run.thread.is_alive()
            ]
            self._runs.clear()
            self._order.clear()
        deadline = time.monotonic() + max(0.0, float(timeout))
        current = threading.current_thread()
        for thread in threads:
            if thread is current:
                continue
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                break
            thread.join(remaining)

    # ------------------------------------------------------------------
    # Events
    # ------------------------------------------------------------------
    def append_events(
        self, run_id: str, events: Mapping[str, Any] | Iterable[Mapping[str, Any]]
    ) -> int:
        """Append normalised progress events; return how many were stored.

        Unknown (expired/evicted) or already finished runs silently drop the
        input: a completion race must never raise inside the model loop.
        """

        cleaned = _run_id(run_id)
        batch = _event_batch(events)
        if not batch:
            return 0
        with self._lock:
            run = self._runs.get(cleaned)
            if run is None or run.done:
                return 0
            appended = 0
            for event in batch:
                normalised = _normalise_event(
                    event, run, max_text_chars=self._max_text_chars
                )
                if normalised is None:
                    continue
                if len(run.events) >= self._max_events:
                    break
                run.events.append(normalised)
                if normalised["type"] == "text":
                    run.text_chars += len(normalised["text"])
                appended += 1
            return appended

    def read(self, run_id: str, cursor: int = 0) -> dict[str, Any]:
        """Return events after ``cursor`` plus the terminal result when done."""

        cleaned = _run_id(run_id)
        start = _cursor(cursor)
        with self._lock:
            self._cleanup_locked()
            run = self._runs.get(cleaned)
            if run is None:
                raise AgentRunNotFound(
                    "agent run was not found or has expired",
                    details={"run_id": cleaned},
                )
            total = len(run.events)
            start = min(start, total)
            events = [dict(event) for event in run.events[start:]]
            result = (
                _copy_result(run.result)
                if run.done and run.result is not None
                else None
            )
            return {
                "run_id": cleaned,
                "cursor": total,
                "events": events,
                "done": run.done,
                "result": result,
            }

    # ------------------------------------------------------------------
    # Completion and cancellation
    # ------------------------------------------------------------------
    def finish(self, run_id: str, result: Any) -> bool:
        """Record the terminal payload once; return whether it was stored."""

        cleaned = _run_id(run_id)
        with self._lock:
            run = self._runs.get(cleaned)
            if run is None or run.done:
                return False
            run.result = _normalise_result(
                result,
                session_id=run.session_id,
                mode=run.mode,
                max_bytes=self._max_result_bytes,
            )
            run.done = True
            run.finished_at = self._clock()
            return True

    def cancel(self, run_id: str) -> bool:
        """Ask a running worker to stop; ``False`` when it already finished."""

        cleaned = _run_id(run_id)
        with self._lock:
            self._cleanup_locked()
            run = self._runs.get(cleaned)
            if run is None:
                raise AgentRunNotFound(
                    "agent run was not found or has expired",
                    details={"run_id": cleaned},
                )
            if run.done:
                return False
            run.cancelled.set()
            return True

    def cancel_requested(self, run_id: str) -> bool:
        """Poll a run's cancel flag for the engine.

        An unknown run (already cleaned up or evicted) reports ``True`` so its
        orphaned worker stops promptly instead of continuing unobserved.
        """

        cleaned = _run_id(run_id)
        with self._lock:
            run = self._runs.get(cleaned)
            if run is None:
                return True
            return run.cancelled.is_set()

    # ------------------------------------------------------------------
    # Retention and limits
    # ------------------------------------------------------------------
    def cleanup(self) -> int:
        """Drop finished runs past their retention window; return how many."""

        with self._lock:
            return self._cleanup_locked()

    def active_count(self) -> int:
        """Number of runs that have not finished yet."""

        with self._lock:
            return sum(1 for run in self._runs.values() if not run.done)

    def __len__(self) -> int:
        with self._lock:
            return len(self._runs)

    # ------------------------------------------------------------------
    # Internals (all require the lock)
    # ------------------------------------------------------------------
    def _run_worker(self, run_id: str, target: Callable[[str], None]) -> None:
        try:
            target(run_id)
        except BaseException:  # noqa: BLE001 - worker must never leak a crash
            # The service worker always finishes its own run; this is a last
            # resort so a bug cannot leave a client polling forever.
            self.finish(
                run_id,
                {
                    "status": "llm_unavailable",
                    "answer": None,
                    "steps": 0,
                    "tool_trace": [],
                    "citations": [],
                },
            )

    def _cleanup_locked(self) -> int:
        now = self._clock()
        expired = [
            run_id
            for run_id, run in self._runs.items()
            if run.done
            and run.finished_at is not None
            and now - run.finished_at > self._retention
        ]
        for run_id in expired:
            self._remove_locked(run_id)
        return len(expired)

    def _make_room_locked(self) -> None:
        """Evict the oldest finished run, else the oldest run, until there is room."""

        while len(self._runs) >= self._max_runs and self._order:
            finished = [
                run_id
                for run_id in self._order
                if self._runs.get(run_id) is not None
                and self._runs[run_id].done
            ]
            victim = finished[0] if finished else self._order[0]
            self._remove_locked(victim)

    def _remove_locked(self, run_id: str) -> None:
        run = self._runs.pop(run_id, None)
        try:
            self._order.remove(run_id)
        except ValueError:
            pass
        if run is not None and not run.done:
            # Evicted while running: ask the worker to stop.  It must not be
            # joined here because it may be waiting for this very lock.
            run.cancelled.set()


def new_run_id() -> str:
    """Return a contract-shaped opaque run id."""

    return f"run-{uuid.uuid4()}"


# ----------------------------------------------------------------------
# Validation and normalisation helpers
# ----------------------------------------------------------------------
def _run_id(value: Any) -> str:
    if not isinstance(value, str):
        raise ValidationError("run_id must be text", field="run_id")
    cleaned = value.strip()
    if not cleaned:
        raise ValidationError("run_id must not be empty", field="run_id")
    if len(cleaned) > MAX_RUN_ID_LENGTH:
        raise ValidationError(
            f"run_id must be at most {MAX_RUN_ID_LENGTH} characters",
            field="run_id",
        )
    return cleaned


def _cursor(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError("cursor must be an integer", field="cursor")
    if value < 0:
        raise ValidationError(
            "cursor must be zero or greater", field="cursor"
        )
    return value


def _event_batch(
    events: Mapping[str, Any] | Iterable[Mapping[str, Any]],
) -> list[Any]:
    if isinstance(events, Mapping):
        return [events]
    if isinstance(events, (str, bytes, bytearray)):
        return []
    try:
        return list(events)
    except TypeError:
        return []


def _normalise_event(
    event: Any, run: _Run, *, max_text_chars: int
) -> dict[str, Any] | None:
    """Return a JSON-safe event or ``None`` when it must be dropped."""

    if not isinstance(event, Mapping):
        return None
    kind = event.get("type")
    if kind == "text":
        text = event.get("text")
        if not isinstance(text, str) or not text:
            return None
        remaining = max_text_chars - run.text_chars
        if remaining <= 0:
            return None
        return {"type": "text", "text": text[:remaining]}
    if kind == "tool":
        name = event.get("name")
        if not isinstance(name, str) or not name.strip():
            return None
        phase = event.get("phase")
        if phase not in {"start", "end"}:
            return None
        normalised: dict[str, Any] = {
            "type": "tool",
            "phase": phase,
            "name": name.strip()[:MAX_TOOL_NAME_LENGTH],
        }
        if phase == "end":
            ok = event.get("ok")
            normalised["ok"] = bool(ok) if isinstance(ok, bool) else False
        return normalised
    return None


def _normalise_result(
    result: Any, *, session_id: str, mode: str, max_bytes: int
) -> dict[str, Any]:
    """Return a bounded, JSON-safe copy of the terminal agent payload."""

    fallback = _fallback_result(session_id=session_id, mode=mode)
    if not isinstance(result, Mapping):
        return fallback
    plain = _json_plain(dict(result))
    if plain is None:
        return fallback
    if _encoded_size(plain) <= max_bytes:
        return plain
    # ``messages`` is diagnostic bulk and duplicated by the trace; dropping it
    # keeps the externally documented payload while bounding memory.
    plain.pop("messages", None)
    if _encoded_size(plain) <= max_bytes:
        return plain
    return fallback


def _json_plain(value: Mapping[str, Any]) -> dict[str, Any] | None:
    try:
        encoded = json.dumps(value, ensure_ascii=False, allow_nan=False)
        decoded = json.loads(encoded)
    except (TypeError, ValueError):
        return None
    return decoded if isinstance(decoded, dict) else None


def _encoded_size(value: Mapping[str, Any]) -> int:
    return len(
        json.dumps(value, ensure_ascii=False, allow_nan=False).encode("utf-8")
    )


def _fallback_result(*, session_id: str, mode: str) -> dict[str, Any]:
    return {
        "mode": mode if mode in {"auto", "llm", "deterministic"} else "auto",
        "status": "llm_unavailable",
        "answer": None,
        "citations": [],
        "steps": 0,
        "tool_trace": [],
        "session_id": session_id,
    }


def _copy_result(result: Mapping[str, Any] | None) -> dict[str, Any] | None:
    if result is None:
        return None
    try:
        copied = json.loads(json.dumps(result, ensure_ascii=False))
    except (TypeError, ValueError):  # pragma: no cover - stored values are plain
        return None
    return copied if isinstance(copied, dict) else None
