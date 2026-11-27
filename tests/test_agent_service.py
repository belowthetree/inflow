"""Tests for the InfoService-backed AgentService orchestration."""

from __future__ import annotations

import json

import pytest

from infoworld.agent import AgentAuditStore
from infoworld.agent.service import AgentService
from infoworld.domain.errors import ValidationError
from infoworld.rag.answer import NO_ANSWER_TEXT
from infoworld.rag.chat import ChatError, ChatReply, ToolCall
from infoworld.services import InfoService

NOTE_TEXT = (
    "# Project Budget\n"
    "Project budget is 1000 dollars. Deadline is May."
)
ITEM_TITLE = "Budget Plan"
QUESTION = "What is the project budget?"


class FakeChat:
    """Scripted chat provider implementing the ChatProvider protocol."""

    provider_id = "fake"
    model = "fake-model"
    supports_tools = True

    def __init__(self, replies=(), *, available: bool = True):
        self.replies = list(replies)
        self.available_flag = available
        self.calls: list[dict] = []

    def available(self) -> bool:
        return self.available_flag

    def chat(self, messages, *, tools=None):
        self.calls.append(
            {
                "messages": [
                    json.loads(json.dumps(message)) for message in messages
                ],
                "tools": tools,
            }
        )
        if not self.replies:
            raise AssertionError("fake chat provider ran out of scripted replies")
        reply = self.replies.pop(0)
        if isinstance(reply, BaseException):
            raise reply
        return reply


@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


@pytest.fixture
def item(service):
    return service.capture_text(NOTE_TEXT, title=ITEM_TITLE)


# ----------------------------------------------------------------------
# Deterministic plan
# ----------------------------------------------------------------------
def test_deterministic_plan_answers_with_citations(service, item) -> None:
    agent = AgentService(service)

    result = agent.run(QUESTION, session_id="sess-deterministic")

    assert result["mode"] == "deterministic"
    assert result["status"] == "answered"
    assert isinstance(result["answer"], str) and "1000" in result["answer"]
    assert result["steps"] == 2
    assert result["session_id"] == "sess-deterministic"
    assert len(result["citations"]) >= 1
    citation = result["citations"][0]
    assert citation["index"] == 1
    assert citation["item_id"] == item.id
    assert citation["title"] == ITEM_TITLE
    assert citation["snippet"]

    assert [record["name"] for record in result["tool_trace"]] == [
        "info_search",
        "info_ask",
    ]
    assert all(record["ok"] for record in result["tool_trace"])
    assert result["tool_trace"][0]["arguments"] == {
        "query": QUESTION,
        "limit": 8,
        "mode": "hybrid",
    }
    assert result["tool_trace"][1]["arguments"] == {
        "question": QUESTION,
        "limit": 8,
        "mode": "extractive",
    }
    assert all(record["risk"] == "read" for record in result["tool_trace"])
    json.dumps(result, ensure_ascii=False)


def test_deterministic_plan_no_answer_on_empty_library(tmp_path) -> None:
    empty = InfoService(tmp_path / "empty")
    try:
        agent = AgentService(empty)
        result = agent.run("What is the project budget?", session_id="sess-empty")
        rows = agent.audit(session_id="sess-empty")
    finally:
        empty.close()

    assert result["mode"] == "deterministic"
    assert result["status"] == "no_answer"
    assert result["answer"] == NO_ANSWER_TEXT
    assert result["citations"] == []
    assert result["steps"] == 2
    assert len(result["tool_trace"]) == 1
    assert result["tool_trace"][0]["name"] == "info_search"
    assert len(rows) == 1
    assert rows[0]["tool"] == "info_search"
    assert rows[0]["outcome"] == "ok"


def test_deterministic_plan_honours_limit(service, item) -> None:
    agent = AgentService(service)

    result = agent.run(QUESTION, session_id="sess-limit", limit=1)

    assert result["status"] == "answered"
    assert result["tool_trace"][0]["arguments"]["limit"] == 1
    assert result["tool_trace"][1]["arguments"]["limit"] == 1


# ----------------------------------------------------------------------
# Mode selection and provider handling
# ----------------------------------------------------------------------
def test_auto_mode_uses_deterministic_when_provider_unavailable(
    service, item
) -> None:
    provider = FakeChat(available=False)
    agent = AgentService(service, chat_provider=provider)

    result = agent.run(QUESTION, session_id="sess-auto-down")

    assert result["mode"] == "deterministic"
    assert result["status"] == "answered"
    assert provider.calls == []


def test_deterministic_mode_never_calls_the_provider(service, item) -> None:
    provider = FakeChat(
        [ChatReply(text="should not be used")], available=True
    )
    agent = AgentService(service, chat_provider=provider)

    result = agent.run(
        QUESTION, session_id="sess-forced-deterministic", mode="deterministic"
    )

    assert result["mode"] == "deterministic"
    assert provider.calls == []


def test_llm_mode_without_provider_raises_chat_error(service) -> None:
    agent = AgentService(service)

    with pytest.raises(ChatError) as excinfo:
        agent.run(QUESTION, session_id="sess-llm-missing", mode="llm")

    assert excinfo.value.code == "llm_unavailable"


def test_llm_mode_with_unavailable_provider_raises_chat_error(service) -> None:
    agent = AgentService(service, chat_provider=FakeChat(available=False))

    with pytest.raises(ChatError) as excinfo:
        agent.run(QUESTION, session_id="sess-llm-down", mode="llm")

    assert excinfo.value.code == "llm_unavailable"


def test_invalid_mode_raises_validation_error(service) -> None:
    agent = AgentService(service)

    with pytest.raises(ValidationError):
        agent.run(QUESTION, session_id="sess-bad-mode", mode="extractive")
    with pytest.raises(ValidationError):
        agent.run("   ", session_id="sess-bad-question")
    with pytest.raises(ValidationError):
        agent.run(QUESTION, session_id="sess-bad-limit", limit=0)


# ----------------------------------------------------------------------
# LLM tool-calling path
# ----------------------------------------------------------------------
def test_llm_path_uses_tools_and_returns_answer(service, item) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1",
                        name="info_search",
                        arguments={"query": "project budget"},
                    ),
                )
            ),
            ChatReply(text=f"The budget is 1000 dollars in {item.id}."),
        ]
    )
    agent = AgentService(service, chat_provider=provider)

    result = agent.run(
        QUESTION, session_id="sess-llm", mode="llm", limit=5
    )

    assert result["mode"] == "llm"
    assert result["status"] == "answered"
    assert result["answer"] == f"The budget is 1000 dollars in {item.id}."
    assert result["steps"] == 2
    assert result["session_id"] == "sess-llm"
    assert len(result["tool_trace"]) == 1
    record = result["tool_trace"][0]
    assert record["name"] == "info_search"
    assert record["ok"] is True
    assert record["error_code"] is None
    assert record["arguments"] == {"query": "project budget"}

    # The model saw the read-only tool definitions (library + memory reads).
    first_call = provider.calls[0]
    tool_names = [tool["function"]["name"] for tool in first_call["tools"]]
    assert tool_names == [
        "info_search",
        "info_get",
        "info_ask",
        "info_job_status",
        "memory_find",
        "memory_read",
    ]
    assert first_call["messages"][0]["role"] == "system"
    assert first_call["messages"][1]["content"] == QUESTION

    # The audit trail records the model-initiated call.
    rows = agent.audit(session_id="sess-llm")
    assert len(rows) == 1
    assert rows[0]["tool"] == "info_search"
    assert rows[0]["outcome"] == "ok"
    json.dumps(result, ensure_ascii=False)


def test_auto_mode_uses_llm_when_provider_available(service) -> None:
    provider = FakeChat([ChatReply(text="Direct answer")])
    agent = AgentService(service, chat_provider=provider)

    result = agent.run(QUESTION, session_id="sess-auto-up")

    assert result["mode"] == "llm"
    assert result["status"] == "answered"
    assert result["answer"] == "Direct answer"


def test_llm_path_reports_unavailable_provider_failure(service) -> None:
    provider = FakeChat([ChatError("provider down", code="llm_provider_error")])
    agent = AgentService(service, chat_provider=provider)

    result = agent.run(
        QUESTION, session_id="sess-llm-fail", mode="llm"
    )

    assert result["mode"] == "llm"
    assert result["status"] == "llm_unavailable"
    assert result["answer"] is None
    assert "provider down" not in json.dumps(result)


def test_llm_path_write_tool_requires_confirmation(service, item) -> None:
    updated_provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1",
                        name="info_update",
                        arguments={
                            "item_id": item.id,
                            "expected_revision": 1,
                            "title": "Agent Renamed",
                        },
                    ),
                )
            ),
            ChatReply(text="Renamed."),
        ]
    )
    agent = AgentService(
        service, chat_provider=updated_provider, allow_writes=True
    )

    result = agent.run(
        "Rename the budget note",
        session_id="sess-llm-write",
        mode="llm",
        confirmed_tools=frozenset({"info_update"}),
    )

    assert result["status"] == "answered"
    assert result["tool_trace"][0]["ok"] is True
    assert result["tool_trace"][0]["risk"] == "high_write"
    assert result["tool_trace"][0]["confirmed"] is True
    assert service.get_item(item.id).item.title == "Agent Renamed"

    rows = agent.audit(session_id="sess-llm-write")
    assert rows[0]["tool"] == "info_update"
    assert rows[0]["outcome"] == "ok"
    assert rows[0]["confirmed"] is True


def test_llm_path_write_tool_denied_without_confirmation(service, item) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1",
                        name="info_update",
                        arguments={
                            "item_id": item.id,
                            "expected_revision": 1,
                            "title": "Denied Rename",
                        },
                    ),
                )
            ),
            ChatReply(text="I cannot rename that without confirmation."),
        ]
    )
    agent = AgentService(service, chat_provider=provider, allow_writes=True)

    result = agent.run(
        "Rename the budget note",
        session_id="sess-llm-unconfirmed",
        mode="llm",
    )

    assert result["status"] == "answered"
    assert result["tool_trace"][0]["ok"] is False
    assert result["tool_trace"][0]["error_code"] == "confirmation_required"
    assert result["tool_trace"][0]["confirmed"] is False
    assert service.get_item(item.id).item.title == ITEM_TITLE


# ----------------------------------------------------------------------
# Audit delegation and constructor behaviour
# ----------------------------------------------------------------------
def test_audit_delegates_to_injected_store(service, item) -> None:
    store = AgentAuditStore(service._db)
    agent = AgentService(service, audit=store)
    assert agent.audit() == []

    agent.run(QUESTION, session_id="sess-injected-audit")

    rows = store.list(session_id="sess-injected-audit")
    assert len(rows) == 2
    assert agent.audit(session_id="sess-injected-audit", limit=1) == rows[:1]
    assert all(row["session_id"] == "sess-injected-audit" for row in rows)


def test_constructor_has_no_audit_side_effects(service) -> None:
    store = AgentAuditStore(service._db)
    AgentService(service, chat_provider=FakeChat())
    assert store.list() == []


# ----------------------------------------------------------------------
# InfoService wiring (lead-owned integration points)
# ----------------------------------------------------------------------
def test_infoservice_agent_ask_and_agent_audit(service, item) -> None:
    payload = service.agent_ask(QUESTION, session_id="svc-session")

    assert payload["mode"] == "deterministic"
    assert payload["status"] == "answered"
    assert payload["steps"] == 2
    assert payload["citations"]
    assert payload["session_id"] == "svc-session"

    entries = service.agent_audit(session_id="svc-session")
    assert len(entries) == 2
    assert {entry["tool"] for entry in entries} == {"info_search", "info_ask"}
    assert all(entry["outcome"] == "ok" for entry in entries)
    assert len(service.agent_audit(limit=1)) == 1


def test_infoservice_agent_ask_llm_mode_without_model_raises(service) -> None:
    with pytest.raises(ChatError) as excinfo:
        service.agent_ask(QUESTION, mode="llm")
    assert excinfo.value.code == "llm_unavailable"
