"""Streaming agent engine, service, API and IPC-contract tests."""

from __future__ import annotations

import json
import threading
import time

import pytest

from infoworld.agent import AgentEngine, AgentPolicy, ToolRegistry, ToolSpec
from infoworld.agent.service import AgentService
from infoworld.api.application import ApplicationAPI
from infoworld.domain.errors import (
    InfoWorldError,
    ServiceClosedError,
    ValidationError,
)
from infoworld.ipc.application import RemoteApplicationAPI
from infoworld.ipc.errors import CoreClientError
from infoworld.ipc.protocol import (
    APPLICATION_ERROR,
    INVALID_PARAMS,
    CoreDispatcher,
)
from infoworld.rag.answer import NO_ANSWER_TEXT
from infoworld.rag.chat import (
    ChatCancelled,
    ChatError,
    ChatReply,
    ToolCall,
)
from infoworld.services import InfoService

NOTE_TEXT = "# Project Budget\nProject budget is 1000 dollars. Deadline is May."
QUESTION = "What is the project budget?"

SEARCH_PARAMETERS = {
    "type": "object",
    "properties": {"query": {"type": "string"}},
    "required": ["query"],
}

REMEMBER_PARAMETERS = {
    "type": "object",
    "properties": {"value": {"type": "string"}},
    "required": ["value"],
}


# ----------------------------------------------------------------------
# Engine fixtures and streaming doubles
# ----------------------------------------------------------------------
class FakeStreamChat:
    """Scripted provider exposing ``chat_stream`` and no usable ``chat``."""

    provider_id = "fake-stream"
    model = "fake-model"
    supports_tools = True

    def __init__(self, turns):
        self.turns = list(turns)
        self.calls: list[dict] = []

    def available(self) -> bool:
        return True

    def chat(self, messages, *, tools=None):
        raise AssertionError("chat() must not be used when chat_stream exists")

    def chat_stream(self, messages, *, tools=None, on_text=None, cancel=None):
        self.calls.append(
            {
                "mode": "stream",
                "messages": [
                    json.loads(json.dumps(message)) for message in messages
                ],
                "tools": tools,
                "on_text": on_text,
                "cancel": cancel,
            }
        )
        if not self.turns:
            raise AssertionError("fake stream provider ran out of scripted turns")
        turn = self.turns.pop(0)
        if isinstance(turn, BaseException):
            raise turn
        for delta in turn.get("deltas", ()):
            if on_text is not None:
                on_text(delta)
        return ChatReply(
            text=turn.get("text"), tool_calls=turn.get("tool_calls", ())
        )


class FakePlainChat:
    """Scripted provider without ``chat_stream`` (non-streaming fallback)."""

    provider_id = "fake-plain"
    model = "fake-model"
    supports_tools = True

    def __init__(self, replies):
        self.replies = list(replies)
        self.calls: list[dict] = []

    def available(self) -> bool:
        return True

    def chat(self, messages, *, tools=None):
        self.calls.append(
            {"messages": list(messages), "tools": tools}
        )
        reply = self.replies.pop(0)
        if isinstance(reply, BaseException):
            raise reply
        return reply


def _registry(tool_state) -> ToolRegistry:
    def search_handler(arguments, context):
        tool_state["search_calls"].append(dict(arguments))
        return {"ok": True, "items": [{"id": "item-1"}]}

    def remember_handler(arguments, context):
        tool_state["remember_calls"].append(dict(arguments))
        return {"ok": True, "saved": True}

    instance = ToolRegistry()
    instance.register(
        ToolSpec(
            name="search",
            description="Search local information",
            risk="read",
            scopes=frozenset({"info:read"}),
            parameters=SEARCH_PARAMETERS,
            handler=search_handler,
        )
    )
    instance.register(
        ToolSpec(
            name="remember",
            description="Save a note",
            risk="high_write",
            scopes=frozenset({"info:read"}),
            parameters=REMEMBER_PARAMETERS,
            handler=remember_handler,
        )
    )
    return instance


@pytest.fixture
def tool_state() -> dict:
    return {"search_calls": [], "remember_calls": []}


@pytest.fixture
def engine(tool_state) -> AgentEngine:
    return AgentEngine(_registry(tool_state))


@pytest.fixture
def policy() -> AgentPolicy:
    return AgentPolicy()


# ----------------------------------------------------------------------
# Engine streaming
# ----------------------------------------------------------------------
def test_cancelled_is_a_supported_run_status() -> None:
    from infoworld.agent import RUN_STATUS_SET, RUN_STATUSES

    assert "cancelled" in RUN_STATUSES
    assert "cancelled" in RUN_STATUS_SET


def test_engine_streams_text_deltas(engine, policy) -> None:
    provider = FakeStreamChat([{"deltas": ["Hel", "lo"], "text": "Hello"}])
    events: list[dict] = []

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
        on_event=events.append,
    )

    assert result.status == "answered"
    assert result.answer == "Hello"
    assert result.steps == 1
    assert events == [
        {"type": "text", "text": "Hel"},
        {"type": "text", "text": "lo"},
    ]
    call = provider.calls[0]
    assert call["mode"] == "stream"
    assert callable(call["on_text"])
    assert call["cancel"] is None
    assert [
        tool["function"]["name"] for tool in call["tools"]
    ] == ["search", "remember"]


def test_engine_without_chat_stream_emits_full_text_once(engine, policy) -> None:
    provider = FakePlainChat([ChatReply(text="Whole answer")])
    events: list[dict] = []

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
        on_event=events.append,
    )

    assert result.status == "answered"
    assert result.answer == "Whole answer"
    assert events == [{"type": "text", "text": "Whole answer"}]
    assert provider.calls[0]["tools"]


def test_engine_emits_tool_start_and_end_events(engine, policy, tool_state) -> None:
    provider = FakeStreamChat(
        [
            {
                "tool_calls": (
                    ToolCall(
                        id="call-1", name="search", arguments={"query": "budget"}
                    ),
                )
            },
            {"deltas": ["The budget is 10."], "text": "The budget is 10."},
        ]
    )
    events: list[dict] = []

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
        on_event=events.append,
    )

    assert result.status == "answered"
    assert tool_state["search_calls"] == [{"query": "budget"}]
    assert events == [
        {"type": "tool", "phase": "start", "name": "search"},
        {"type": "tool", "phase": "end", "name": "search", "ok": True},
        {"type": "text", "text": "The budget is 10."},
    ]


def test_engine_tool_event_reports_denied_tool(engine, policy, tool_state) -> None:
    provider = FakeStreamChat(
        [
            {
                "tool_calls": (
                    ToolCall(
                        id="call-1",
                        name="remember",
                        arguments={"value": "buy milk"},
                    ),
                )
            },
            {"text": "I cannot write without confirmation."},
        ]
    )
    events: list[dict] = []

    result = engine.run(
        "Save this",
        provider=provider,
        policy=policy,
        session_id="session-1",
        on_event=events.append,
    )

    assert result.status == "answered"
    assert tool_state["remember_calls"] == []
    assert {"type": "tool", "phase": "end", "name": "remember", "ok": False} in events


def test_engine_cancelled_stream_reports_partial_answer(engine, policy) -> None:
    class CancellingChat:
        provider_id = "fake-cancel"
        model = "fake"
        supports_tools = True

        def available(self) -> bool:
            return True

        def chat(self, messages, *, tools=None):
            raise AssertionError("stream expected")

        def chat_stream(self, messages, *, tools=None, on_text=None, cancel=None):
            on_text("partial answer")
            raise ChatCancelled("partial answer")

    events: list[dict] = []
    result = engine.run(
        "Question",
        provider=CancellingChat(),
        policy=policy,
        session_id="session-1",
        on_event=events.append,
    )

    assert result.status == "cancelled"
    assert result.answer == "partial answer"
    assert result.steps == 1
    assert events == [{"type": "text", "text": "partial answer"}]
    assert "cancelled" in json.dumps(result.to_dict())


def test_engine_cancelled_without_partial_text_uses_streamed_deltas(
    engine, policy
) -> None:
    class BareCancellingChat:
        provider_id = "fake-cancel"
        model = "fake"
        supports_tools = True

        def available(self) -> bool:
            return True

        def chat(self, messages, *, tools=None):
            raise AssertionError("stream expected")

        def chat_stream(self, messages, *, tools=None, on_text=None, cancel=None):
            on_text("abc")
            raise ChatCancelled()

    result = engine.run(
        "Question",
        provider=BareCancellingChat(),
        policy=policy,
        session_id="session-1",
    )

    assert result.status == "cancelled"
    assert result.answer == "abc"


def test_engine_cancel_before_first_step(engine, policy) -> None:
    provider = FakeStreamChat([{"text": "never requested"}])

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
        cancel=lambda: True,
    )

    assert result.status == "cancelled"
    assert result.answer is None
    assert result.steps == 0
    assert provider.calls == []


def test_engine_cancel_between_steps_stops_tool_loop(tool_state, policy) -> None:
    cancel_state = {"requested": False}

    def search_handler(arguments, context):
        tool_state["search_calls"].append(dict(arguments))
        cancel_state["requested"] = True
        return {"ok": True, "items": []}

    registry = ToolRegistry()
    registry.register(
        ToolSpec(
            name="search",
            description="Search local information",
            risk="read",
            scopes=frozenset({"info:read"}),
            parameters=SEARCH_PARAMETERS,
            handler=search_handler,
        )
    )
    provider = FakeStreamChat(
        [
            {
                "tool_calls": (
                    ToolCall(
                        id="call-1", name="search", arguments={"query": "x"}
                    ),
                )
            },
            {"text": "never requested"},
        ]
    )

    result = AgentEngine(registry).run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
        cancel=lambda: cancel_state["requested"],
    )

    assert result.status == "cancelled"
    assert result.steps == 1
    assert len(result.tool_trace) == 1
    assert len(provider.calls) == 1


def test_engine_provider_failures_stay_text_free(engine, policy) -> None:
    provider = FakeStreamChat(
        [ChatError("provider exploded at C:\\secret", code="llm_provider_error")]
    )

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
    )

    assert result.status == "llm_unavailable"
    assert result.answer is None
    rendered = json.dumps(result.to_dict(), ensure_ascii=False)
    assert "exploded" not in rendered
    assert "secret" not in rendered


def test_engine_unexpected_stream_exception_is_llm_unavailable(engine, policy) -> None:
    provider = FakeStreamChat([RuntimeError("boom")])

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
    )

    assert result.status == "llm_unavailable"
    assert "boom" not in json.dumps(result.to_dict())


def test_engine_event_hook_failure_does_not_abort(engine, policy) -> None:
    provider = FakeStreamChat([{"deltas": ["ok"], "text": "ok"}])

    def broken_hook(event):
        raise RuntimeError("observer broke")

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
        on_event=broken_hook,
    )

    assert result.status == "answered"
    assert result.answer == "ok"


def test_engine_rejects_non_callable_hooks(engine, policy) -> None:
    with pytest.raises(ValidationError) as on_event_error:
        engine.run(
            "Question",
            provider=None,
            policy=policy,
            session_id="session-1",
            on_event="nope",
        )
    assert on_event_error.value.details["field"] == "on_event"

    with pytest.raises(ValidationError) as cancel_error:
        engine.run(
            "Question",
            provider=None,
            policy=policy,
            session_id="session-1",
            cancel="nope",
        )
    assert cancel_error.value.details["field"] == "cancel"


# ----------------------------------------------------------------------
# AgentService (deterministic and LLM) events
# ----------------------------------------------------------------------
@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


@pytest.fixture
def item(service):
    return service.capture_text(NOTE_TEXT, title="Budget Plan")


def test_deterministic_run_stream_emits_tool_and_text_events(service, item) -> None:
    events: list[dict] = []
    result = AgentService(service).run_stream(
        QUESTION, session_id="sess-stream", on_event=events.append
    )

    assert result["status"] == "answered"
    assert result["mode"] == "deterministic"
    tool_events = [event for event in events if event["type"] == "tool"]
    assert [event["phase"] for event in tool_events] == [
        "start",
        "end",
        "start",
        "end",
    ]
    assert [event["name"] for event in tool_events] == [
        "info_search",
        "info_search",
        "info_ask",
        "info_ask",
    ]
    assert all(event["ok"] is True for event in tool_events if "ok" in event)
    assert events[-1] == {"type": "text", "text": result["answer"]}
    json.dumps(events, ensure_ascii=False)


def test_deterministic_no_answer_streams_final_text(tmp_path) -> None:
    empty = InfoService(tmp_path / "empty")
    try:
        events: list[dict] = []
        result = AgentService(empty).run_stream(
            QUESTION, session_id="sess-empty", on_event=events.append
        )
    finally:
        empty.close()

    assert result["status"] == "no_answer"
    assert events[-1] == {"type": "text", "text": NO_ANSWER_TEXT}
    assert [event["name"] for event in events if event["type"] == "tool"] == [
        "info_search",
        "info_search",
    ]


def test_deterministic_run_stream_can_be_cancelled(service, item) -> None:
    result = AgentService(service).run_stream(
        QUESTION, session_id="sess-cancel", cancel=lambda: True
    )

    assert result["status"] == "cancelled"
    assert result["answer"] is None
    assert result["tool_trace"] == []


def test_llm_run_stream_events_and_result(service) -> None:
    provider = FakeStreamChat([{"deltas": ["Direct answer"], "text": "Direct answer"}])
    agent = AgentService(service, chat_provider=provider)
    events: list[dict] = []

    result = agent.run_stream(
        QUESTION,
        session_id="sess-llm-stream",
        mode="llm",
        on_event=events.append,
    )

    assert result["mode"] == "llm"
    assert result["status"] == "answered"
    assert result["answer"] == "Direct answer"
    assert events == [{"type": "text", "text": "Direct answer"}]


def test_llm_run_stream_reports_cancelled_partial(service) -> None:
    class CancellingChat:
        provider_id = "fake-cancel"
        model = "fake"
        supports_tools = True

        def available(self) -> bool:
            return True

        def chat(self, messages, *, tools=None):
            raise AssertionError("stream expected")

        def chat_stream(self, messages, *, tools=None, on_text=None, cancel=None):
            on_text("partial")
            raise ChatCancelled("partial")

    agent = AgentService(service, chat_provider=CancellingChat())
    events: list[dict] = []
    result = agent.run_stream(
        QUESTION,
        session_id="sess-cancelled",
        mode="llm",
        on_event=events.append,
    )

    assert result["status"] == "cancelled"
    assert result["answer"] == "partial"
    assert events == [{"type": "text", "text": "partial"}]


# ----------------------------------------------------------------------
# InfoService run plumbing
# ----------------------------------------------------------------------
class GateStreamChat:
    """Provider that emits one delta, waits, then emits the rest."""

    provider_id = "fake-gate"
    model = "fake-model"
    supports_tools = True

    def __init__(self) -> None:
        self.started = threading.Event()
        self.first_sent = threading.Event()
        self.release = threading.Event()
        self.cancelled = threading.Event()

    def available(self) -> bool:
        return True

    def chat(self, messages, *, tools=None):
        raise AssertionError("stream expected")

    def chat_stream(self, messages, *, tools=None, on_text=None, cancel=None):
        self.started.set()
        on_text("first")
        self.first_sent.set()
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if cancel is not None and cancel():
                self.cancelled.set()
                raise ChatCancelled("first")
            if self.release.is_set():
                on_text(" second")
                return ChatReply(text="first second")
            time.sleep(0.005)
        raise AssertionError("gate was never released")  # pragma: no cover


def _install_provider(service: InfoService, provider) -> None:
    service._chat_provider = provider
    service._agent_service_cache = None


def _wait_run_done(
    service: InfoService, run_id: str, cursor: int = 0, *, timeout: float = 10.0
) -> dict:
    deadline = time.monotonic() + timeout
    pages: list[dict] = []
    while time.monotonic() < deadline:
        page = service.read_agent_run(run_id, cursor)
        pages.append(page)
        cursor = page["cursor"]
        if page["done"]:
            return {
                "done": True,
                "result": page["result"],
                "events": [
                    event for collected in pages for event in collected["events"]
                ],
                "cursor": cursor,
            }
        time.sleep(0.01)
    raise AssertionError("agent run did not finish before the deadline")


def test_start_agent_run_returns_immediately_and_streams(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    provider = GateStreamChat()
    _install_provider(service, provider)
    try:
        started_at = time.monotonic()
        payload = service.start_agent_run("Question", mode="llm")
        elapsed = time.monotonic() - started_at

        assert elapsed < 1.0
        assert payload["run_id"].startswith("run-")
        assert payload["session_id"].startswith("agent-")
        assert provider.first_sent.wait(5.0)

        read_started = time.monotonic()
        page = service.read_agent_run(payload["run_id"])
        read_elapsed = time.monotonic() - read_started
        assert read_elapsed < 0.5
        assert page["done"] is False
        assert page["events"] == [{"type": "text", "text": "first"}]
        assert page["cursor"] == 1
        assert page["result"] is None

        provider.release.set()
        finished = _wait_run_done(service, payload["run_id"], page["cursor"])
        assert finished["result"]["status"] == "answered"
        assert finished["result"]["answer"] == "first second"
        assert finished["result"]["mode"] == "llm"
        assert finished["events"] == [{"type": "text", "text": " second"}]
    finally:
        provider.release.set()
        service.close()


def test_start_agent_run_uses_given_session(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    provider = GateStreamChat()
    _install_provider(service, provider)
    try:
        payload = service.start_agent_run(
            "Question", session_id="session-given", mode="llm"
        )
        assert payload["session_id"] == "session-given"
        assert provider.first_sent.wait(5.0)
        provider.release.set()
        finished = _wait_run_done(service, payload["run_id"])
        assert finished["result"]["session_id"] == "session-given"
    finally:
        provider.release.set()
        service.close()


def test_start_llm_without_provider_reports_llm_unavailable(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        payload = service.start_agent_run("Question", mode="llm")
        finished = _wait_run_done(service, payload["run_id"])
        assert finished["result"]["status"] == "llm_unavailable"
        assert finished["result"]["answer"] is None
        assert "provider" not in json.dumps(finished["result"])
    finally:
        service.close()


def test_cancel_agent_run_stops_stream_and_is_idempotent(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    provider = GateStreamChat()
    _install_provider(service, provider)
    try:
        payload = service.start_agent_run("Question", mode="llm")
        run_id = payload["run_id"]
        assert provider.first_sent.wait(5.0)

        assert service.cancel_agent_run(run_id) == {"cancelled": True}
        finished = _wait_run_done(service, run_id)
        assert finished["result"]["status"] == "cancelled"
        assert finished["result"]["answer"] == "first"
        assert provider.cancelled.wait(2.0)
        assert service.cancel_agent_run(run_id) == {"cancelled": False}
    finally:
        provider.release.set()
        service.close()


def test_unknown_run_errors(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        with pytest.raises(InfoWorldError) as read_error:
            service.read_agent_run("run-missing")
        assert read_error.value.code == "agent_run_not_found"

        with pytest.raises(InfoWorldError) as cancel_error:
            service.cancel_agent_run("run-missing")
        assert cancel_error.value.code == "agent_run_not_found"
    finally:
        service.close()


@pytest.mark.parametrize(
    "kwargs",
    [
        {"question": "   "},
        {"question": "q", "mode": "extractive"},
        {"question": "q", "limit": 0},
        {"question": "q", "limit": True},
        {"question": "q", "session_id": 5},
        {"question": "q", "session_id": "   "},
        {"question": "q", "session_id": "s" * 201},
    ],
)
def test_start_agent_run_validates_synchronously(tmp_path, kwargs) -> None:
    service = InfoService(tmp_path / "data")
    try:
        with pytest.raises(ValidationError):
            service.start_agent_run(**kwargs)
        assert len(service._agent_runs) == 0
    finally:
        service.close()


def test_close_cancels_in_flight_runs(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    provider = GateStreamChat()
    _install_provider(service, provider)
    payload = service.start_agent_run("Question", mode="llm")
    assert provider.first_sent.wait(5.0)

    service.close()

    assert provider.cancelled.wait(2.0)
    with pytest.raises(ServiceClosedError):
        service.read_agent_run(payload["run_id"])


# ----------------------------------------------------------------------
# ApplicationAPI and IPC boundaries
# ----------------------------------------------------------------------
def _wait_api_run_done(api: ApplicationAPI, run_id: str) -> dict:
    deadline = time.monotonic() + 10.0
    cursor = 0
    events: list[dict] = []
    while time.monotonic() < deadline:
        page = api.agent_events(run_id, cursor)
        cursor = page["cursor"]
        events.extend(page["events"])
        if page["done"]:
            return {"result": page["result"], "events": events}
        time.sleep(0.01)
    raise AssertionError("agent run did not finish before the deadline")


def test_application_agent_streaming_deterministic(tmp_path) -> None:
    api = ApplicationAPI(tmp_path / "app")
    try:
        captured = api.capture_text(
            "Project budget is 1000 dollars.", title="Budget"
        )
        started = api.invoke(
            "agent_start", question=QUESTION, mode="deterministic"
        )
        assert started["ok"] is True
        assert started["data"]["run_id"].startswith("run-")
        assert started["data"]["session_id"].startswith("agent-")

        run_id = started["data"]["run_id"]
        finished = _wait_api_run_done(api, run_id)

        result = finished["result"]
        assert result["mode"] == "deterministic"
        assert result["status"] == "answered"
        assert result["citations"][0]["item_id"] == captured["item_id"]
        assert [event["type"] for event in finished["events"]] == [
            "tool",
            "tool",
            "tool",
            "tool",
            "text",
        ]
        assert finished["events"][-1]["text"] == result["answer"]
        assert api.agent_cancel(run_id) == {"cancelled": False}
    finally:
        api.close()


def test_application_agent_errors_use_stable_envelopes(tmp_path) -> None:
    api = ApplicationAPI(tmp_path / "app")
    try:
        unknown = api.invoke("agent_events", run_id="run-missing")
        assert unknown["ok"] is False
        assert unknown["error"]["code"] == "agent_run_not_found"
        assert unknown["error"]["details"]["run_id"] == "run-missing"
        assert unknown["error"]["operation"] == "agent_events"

        cancel_missing = api.invoke("agent_cancel", run_id="run-missing")
        assert cancel_missing["ok"] is False
        assert cancel_missing["error"]["code"] == "agent_run_not_found"

        invalid = api.invoke("agent_start", question=" ")
        assert invalid["ok"] is False
        assert invalid["error"]["code"] == "validation_error"
        assert invalid["error"]["details"]["field"] == "question"

        with pytest.raises(ValueError):
            api.invoke("agent_stream")
    finally:
        api.close()


class FakeAgentAPI:
    """Dispatcher double: records the invoked operation and parameters."""

    def __init__(self) -> None:
        self.calls: list[tuple[str, dict]] = []
        self.fail_with: dict | None = None

    def invoke(self, operation, **kwargs):
        self.calls.append((operation, kwargs))
        if self.fail_with is not None:
            return {"ok": False, "error": self.fail_with}
        return {"ok": True, "data": {"operation": operation, "params": kwargs}}


_TOKEN = "t" * 48


def _dispatch_method(method: str, params: dict, api=None):
    api = api or FakeAgentAPI()
    dispatcher = CoreDispatcher(api, _TOKEN)
    body = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": "req-1",
            "method": method,
            "params": params,
            "infoworld_token": _TOKEN,
        }
    ).encode("utf-8")
    return dispatcher.handle_frame(body)


def test_dispatcher_whitelists_and_validates_agent_streaming_methods() -> None:
    api = FakeAgentAPI()

    started = _dispatch_method(
        "agent_start",
        {"question": "q", "session_id": "s", "mode": "llm", "limit": 4},
        api,
    )
    assert started.response["result"]["operation"] == "agent_start"
    assert api.calls[-1] == (
        "agent_start",
        {"question": "q", "session_id": "s", "mode": "llm", "limit": 4},
    )

    events = _dispatch_method(
        "agent_events", {"run_id": "run-1", "cursor": 2}, api
    )
    assert events.response["result"]["operation"] == "agent_events"
    assert api.calls[-1] == ("agent_events", {"run_id": "run-1", "cursor": 2})

    cancelled = _dispatch_method(
        "agent_cancel", {"run_id": "run-1"}, api
    )
    assert cancelled.response["result"]["operation"] == "agent_cancel"

    missing_question = _dispatch_method("agent_start", {"mode": "llm"})
    assert missing_question.response["error"]["code"] == INVALID_PARAMS
    assert missing_question.response["error"]["data"]["details"]["field"] == (
        "question"
    )

    missing_run = _dispatch_method("agent_events", {"cursor": 0})
    assert missing_run.response["error"]["code"] == INVALID_PARAMS
    assert missing_run.response["error"]["data"]["details"]["field"] == (
        "run_id"
    )

    extra = _dispatch_method(
        "agent_cancel", {"run_id": "run-1", "cursor": 0}
    )
    assert extra.response["error"]["code"] == INVALID_PARAMS


def test_dispatcher_maps_unknown_run_to_application_error() -> None:
    api = FakeAgentAPI()
    api.fail_with = {
        "code": "agent_run_not_found",
        "message": "agent run was not found or has expired",
        "details": {"run_id": "run-missing"},
        "operation": "agent_events",
    }

    outcome = _dispatch_method("agent_events", {"run_id": "run-missing"}, api)

    error = outcome.response["error"]
    assert error["code"] == APPLICATION_ERROR
    assert error["data"]["code"] == "agent_run_not_found"
    assert error["data"]["details"]["run_id"] == "run-missing"
    assert error["data"]["operation"] == "agent_events"


class FakeClient:
    def __init__(self) -> None:
        self.calls: list[tuple[str, dict]] = []

    def request(self, method, params):
        self.calls.append((method, params))
        return {"run_id": params.get("run_id"), "cursor": 0, "events": []}


def test_remote_application_forwards_agent_streaming_calls(tmp_path) -> None:
    client = FakeClient()
    remote = RemoteApplicationAPI(client, tmp_path)

    remote.agent_start("q", mode="llm", limit=3)
    remote.agent_events("run-1", 2)
    remote.agent_cancel("run-1")

    assert client.calls == [
        ("agent_start", {"question": "q", "mode": "llm", "limit": 3}),
        ("agent_events", {"run_id": "run-1", "cursor": 2}),
        ("agent_cancel", {"run_id": "run-1"}),
    ]


def test_remote_application_maps_unknown_run_error(tmp_path) -> None:
    class FailingClient:
        def request(self, method, params):
            raise CoreClientError(
                "agent run was not found or has expired",
                rpc_code=APPLICATION_ERROR,
                code="agent_run_not_found",
                details={"run_id": params.get("run_id")},
                operation=method,
            )

    remote = RemoteApplicationAPI(FailingClient(), tmp_path)

    with pytest.raises(InfoWorldError) as excinfo:
        remote.agent_events("run-missing", 0)

    assert excinfo.value.code == "agent_run_not_found"
    assert excinfo.value.details["run_id"] == "run-missing"
