"""Thread-safe streaming agent run registry tests."""

from __future__ import annotations

import json
import threading
import time
import uuid

import pytest

from infoworld.agent.runs import (
    AgentRunNotFound,
    AgentRunRegistry,
    new_run_id,
)
from infoworld.domain.errors import ValidationError

ANSWER_RESULT = {
    "mode": "llm",
    "status": "answered",
    "answer": "done",
    "citations": [],
    "steps": 1,
    "tool_trace": [],
    "session_id": "session-1",
}


def _wait_until(predicate, *, timeout: float = 5.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.005)
    raise AssertionError("condition was not met before the test deadline")


def _wait_done(registry: AgentRunRegistry, run_id: str) -> dict:
    pages: list[dict] = []

    def finished() -> bool:
        page = registry.read(run_id, pages[-1]["cursor"] if pages else 0)
        pages.append(page)
        return bool(page["done"])

    _wait_until(finished)
    return pages[-1]


def test_new_run_id_shape() -> None:
    run_id = new_run_id()
    assert run_id.startswith("run-")
    uuid.UUID(run_id[len("run-"):])


def test_append_and_read_cursor_never_duplicates() -> None:
    release = threading.Event()
    registry = AgentRunRegistry()
    registry.start("run-1", lambda run_id: release.wait(5.0))
    try:
        assert (
            registry.append_events(
                "run-1", {"type": "text", "text": "a"}
            )
            == 1
        )
        page = registry.read("run-1")
        assert page == {
            "run_id": "run-1",
            "cursor": 1,
            "events": [{"type": "text", "text": "a"}],
            "done": False,
            "result": None,
        }

        assert (
            registry.append_events(
                "run-1",
                [{"type": "tool", "phase": "start", "name": "info_search"}],
            )
            == 1
        )
        page = registry.read("run-1", page["cursor"])
        assert page["cursor"] == 2
        assert page["events"] == [
            {"type": "tool", "phase": "start", "name": "info_search"}
        ]
        # Re-reading an older cursor returns the same slice, never new copies
        # of already-consumed events.
        assert registry.read("run-1", 1)["events"] == page["events"]
        clamped = registry.read("run-1", 99)
        assert clamped["cursor"] == 2
        assert clamped["events"] == []
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_finish_records_result_and_is_idempotent() -> None:
    release = threading.Event()
    registry = AgentRunRegistry()
    registry.start("run-2", lambda run_id: release.wait(5.0))
    try:
        assert registry.append_events(
            "run-2", {"type": "text", "text": "done"}
        )
        assert registry.finish("run-2", ANSWER_RESULT) is True
        page = registry.read("run-2")
        assert page["done"] is True
        assert page["result"] == ANSWER_RESULT
        # A late second completion must not replace the recorded result.
        assert registry.finish("run-2", {"status": "cancelled"}) is False
        assert registry.read("run-2")["result"] == ANSWER_RESULT
        # Events already appended stay readable after completion.
        assert page["events"] == [{"type": "text", "text": "done"}]
        assert registry.append_events(
            "run-2", {"type": "text", "text": "late"}
        ) == 0
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_worker_finishes_run_from_its_thread() -> None:
    registry = AgentRunRegistry()
    registry.start(
        "run-worker",
        lambda run_id: registry.finish(run_id, ANSWER_RESULT),
    )
    page = _wait_done(registry, "run-worker")
    assert page["done"] is True
    assert page["result"]["answer"] == "done"
    assert registry.active_count() == 0
    registry.close(timeout=0.5)


def test_worker_exception_finishes_without_exception_text() -> None:
    registry = AgentRunRegistry()

    def explode(run_id: str) -> None:
        raise RuntimeError("boom at C:\\secret")

    registry.start("run-crash", explode)
    page = _wait_done(registry, "run-crash")
    assert page["done"] is True
    assert page["result"]["status"] == "llm_unavailable"
    rendered = json.dumps(page, ensure_ascii=False)
    assert "RuntimeError" not in rendered
    assert "secret" not in rendered
    registry.close(timeout=0.5)


def test_unknown_and_invalid_lookups() -> None:
    registry = AgentRunRegistry()
    with pytest.raises(AgentRunNotFound) as excinfo:
        registry.read("run-missing")
    assert excinfo.value.code == "agent_run_not_found"

    with pytest.raises(AgentRunNotFound):
        registry.cancel("run-missing")

    with pytest.raises(ValidationError) as invalid_run:
        registry.read("")
    assert invalid_run.value.details["field"] == "run_id"

    with pytest.raises(ValidationError) as invalid_cursor:
        registry.read("run-missing", -1)
    assert invalid_cursor.value.details["field"] == "cursor"

    with pytest.raises(ValidationError):
        registry.read("run-missing", True)


def test_retention_expires_finished_runs() -> None:
    now = [1_000.0]
    registry = AgentRunRegistry(
        clock=lambda: now[0], retention_seconds=10.0
    )
    registry.start(
        "run-expire",
        lambda run_id: registry.finish(run_id, ANSWER_RESULT),
    )
    _wait_done(registry, "run-expire")
    assert registry.cleanup() == 0

    now[0] += 11.0
    with pytest.raises(AgentRunNotFound):
        registry.read("run-expire")
    assert len(registry) == 0


def test_retention_does_not_drop_running_runs() -> None:
    now = [1_000.0]
    release = threading.Event()
    registry = AgentRunRegistry(
        clock=lambda: now[0], retention_seconds=10.0
    )
    registry.start("run-live", lambda run_id: release.wait(5.0))
    try:
        now[0] += 60.0
        assert registry.cleanup() == 0
        assert registry.read("run-live")["done"] is False
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_cancel_before_and_after_completion() -> None:
    release = threading.Event()
    registry = AgentRunRegistry()
    registry.start("run-cancel", lambda run_id: release.wait(5.0))
    try:
        assert registry.cancel_requested("run-cancel") is False
        assert registry.cancel("run-cancel") is True
        assert registry.cancel_requested("run-cancel") is True
        assert registry.finish(
            "run-cancel", {**ANSWER_RESULT, "status": "cancelled"}
        )
        assert registry.cancel("run-cancel") is False
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_eviction_prefers_finished_runs() -> None:
    release = threading.Event()
    registry = AgentRunRegistry(max_runs=2)
    registry.start(
        "run-old-done",
        lambda run_id: registry.finish(run_id, ANSWER_RESULT),
    )
    _wait_done(registry, "run-old-done")
    registry.start("run-active-1", lambda run_id: release.wait(5.0))
    registry.start("run-active-2", lambda run_id: release.wait(5.0))
    try:
        assert len(registry) == 2
        with pytest.raises(AgentRunNotFound):
            registry.read("run-old-done")
        assert registry.read("run-active-1")["done"] is False
        assert registry.read("run-active-2")["done"] is False
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_over_limit_active_run_is_evicted_and_stops() -> None:
    release = threading.Event()
    registry = AgentRunRegistry(max_runs=2)
    registry.start("run-a", lambda run_id: release.wait(5.0))
    registry.start("run-b", lambda run_id: release.wait(5.0))
    registry.start("run-c", lambda run_id: release.wait(5.0))
    try:
        assert len(registry) == 2
        with pytest.raises(AgentRunNotFound):
            registry.read("run-a")
        # An evicted worker sees "cancel requested" and stops.
        assert registry.cancel_requested("run-a") is True
        assert registry.read("run-c")["done"] is False
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_duplicate_run_id_is_rejected() -> None:
    release = threading.Event()
    registry = AgentRunRegistry()
    registry.start("run-dup", lambda run_id: release.wait(5.0))
    try:
        with pytest.raises(ValidationError):
            registry.start("run-dup", lambda run_id: None)
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_event_and_text_caps_bound_a_runaway_stream() -> None:
    release = threading.Event()
    registry = AgentRunRegistry(max_events=3, max_text_chars=5)
    registry.start("run-caps", lambda run_id: release.wait(5.0))
    try:
        appended = registry.append_events(
            "run-caps",
            [
                {"type": "text", "text": "abc"},
                {"type": "text", "text": "def"},
                {"type": "text", "text": "ghi"},
            ],
        )
        assert appended == 2
        assert registry.append_events(
            "run-caps", {"type": "tool", "phase": "start", "name": "info_search"}
        ) == 1
        assert registry.append_events(
            "run-caps", {"type": "text", "text": "more"}
        ) == 0
        page = registry.read("run-caps")
        assert page["cursor"] == 3
        assert page["events"] == [
            {"type": "text", "text": "abc"},
            {"type": "text", "text": "de"},
            {"type": "tool", "phase": "start", "name": "info_search"},
        ]
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_invalid_events_are_dropped_or_normalised() -> None:
    release = threading.Event()
    registry = AgentRunRegistry()
    registry.start("run-events", lambda run_id: release.wait(5.0))
    try:
        registry.append_events(
            "run-events",
            [
                {"type": "unknown"},
                {"type": "text"},
                {"type": "text", "text": 5},
                {"type": "tool", "phase": "bogus", "name": "info_search"},
                {"type": "tool", "phase": "start", "name": ""},
                {"type": "tool", "phase": "end", "name": "info_search", "ok": "yes"},
                {"type": "tool", "phase": "end", "name": "info_ask"},
                "not an event",
            ],
        )
        page = registry.read("run-events")
        assert page["events"] == [
            {"type": "tool", "phase": "end", "name": "info_search", "ok": False},
            {"type": "tool", "phase": "end", "name": "info_ask", "ok": False},
        ]
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_oversized_result_is_bounded_but_keeps_contract_fields() -> None:
    release = threading.Event()
    registry = AgentRunRegistry(max_result_bytes=512)
    registry.start("run-big", lambda run_id: release.wait(5.0))
    try:
        result = {
            **ANSWER_RESULT,
            "messages": [{"role": "assistant", "content": "x" * 5_000}],
        }
        registry.finish("run-big", result)
        page = registry.read("run-big")
        stored = page["result"]
        assert "messages" not in stored
        assert stored["status"] == "answered"
        assert stored["answer"] == "done"
        assert stored["session_id"] == "session-1"
        # The stored copy is independent of the caller's object.
        stored["answer"] = "mutated"
        assert registry.read("run-big")["result"]["answer"] == "done"
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_non_json_result_falls_back_to_stable_status() -> None:
    release = threading.Event()
    registry = AgentRunRegistry()
    registry.start("run-nan", lambda run_id: release.wait(5.0))
    try:
        assert registry.finish(
            "run-nan", {"status": "answered", "steps": float("nan")}
        )
        page = registry.read("run-nan")
        assert page["result"]["status"] == "llm_unavailable"
        assert page["result"]["answer"] is None
    finally:
        release.set()
        registry.close(timeout=0.5)


def test_concurrent_append_and_read_never_duplicate() -> None:
    total = 400
    release = threading.Event()
    registry = AgentRunRegistry(max_events=5_000)
    registry.start("run-concurrent", lambda run_id: release.wait(5.0))
    errors: list[BaseException] = []
    seen: list[str] = []

    def writer() -> None:
        try:
            for index in range(total):
                registry.append_events(
                    "run-concurrent",
                    {"type": "text", "text": f"t{index},"},
                )
        except BaseException as exc:  # pragma: no cover - failure path
            errors.append(exc)

    def reader() -> None:
        cursor = 0
        try:
            while len(seen) < total:
                page = registry.read("run-concurrent", cursor)
                cursor = page["cursor"]
                seen.extend(event["text"] for event in page["events"])
        except BaseException as exc:  # pragma: no cover - failure path
            errors.append(exc)

    write_thread = threading.Thread(target=writer)
    read_thread = threading.Thread(target=reader)
    write_thread.start()
    read_thread.start()
    write_thread.join(10.0)
    read_thread.join(10.0)
    release.set()
    registry.close(timeout=0.5)

    assert errors == []
    assert "".join(seen) == "".join(f"t{index}," for index in range(total))


def test_close_cancels_active_runs_and_clears_records() -> None:
    registry = AgentRunRegistry()
    stopped = threading.Event()

    def target(run_id: str) -> None:
        while not registry.cancel_requested(run_id):
            time.sleep(0.002)
        stopped.set()

    registry.start("run-close", target)
    registry.close(timeout=2.0)

    assert stopped.wait(2.0)
    assert len(registry) == 0
    with pytest.raises(AgentRunNotFound):
        registry.read("run-close")
