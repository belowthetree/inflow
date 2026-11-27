"""Tests for the agent tool-calling loop."""

from __future__ import annotations

import json

import pytest

from infoworld.agent import (
    AgentAuditStore,
    AgentEngine,
    AgentPolicy,
    ToolRegistry,
    ToolSpec,
)
from infoworld.domain.errors import ValidationError
from infoworld.rag.chat import ChatError, ChatReply, ToolCall
from infoworld.storage.database import Database

ITEM_ID = "123e4567-e89b-42d3-a456-426614174098"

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


class FakeChat:
    """Scripted chat provider: each reply is a ChatReply or an exception."""

    provider_id = "fake"
    model = "fake-model"
    supports_tools = True

    def __init__(self, replies):
        self.replies = list(replies)
        self.calls: list[dict] = []

    def available(self) -> bool:
        return True

    def chat(self, messages, *, tools=None):
        snapshot = {
            "messages": [json.loads(json.dumps(message)) for message in messages],
            "tools": tools,
        }
        self.calls.append(snapshot)
        if not self.replies:
            raise AssertionError("fake chat provider ran out of scripted replies")
        reply = self.replies.pop(0)
        if isinstance(reply, BaseException):
            raise reply
        return reply


@pytest.fixture
def tool_state() -> dict:
    return {"search_calls": [], "write_calls": []}


@pytest.fixture
def registry(tool_state) -> ToolRegistry:
    def search_handler(arguments, context):
        tool_state["search_calls"].append(dict(arguments))
        return {
            "ok": True,
            "items": [
                {"id": ITEM_ID, "snippet": str(arguments.get("query", ""))}
            ],
        }

    def remember_handler(arguments, context):
        tool_state["write_calls"].append(dict(arguments))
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
            description="Save a note to the information library",
            risk="high_write",
            scopes=frozenset({"info:read"}),
            parameters=REMEMBER_PARAMETERS,
            handler=remember_handler,
        )
    )
    return instance


@pytest.fixture
def engine(registry) -> AgentEngine:
    return AgentEngine(registry)


@pytest.fixture
def policy() -> AgentPolicy:
    return AgentPolicy()


# ----------------------------------------------------------------------
# Core loop
# ----------------------------------------------------------------------
def test_tool_call_then_final_answer(engine, policy, tool_state) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1", name="search", arguments={"query": "budget"}
                    ),
                )
            ),
            ChatReply(text=f"Budget details are in {ITEM_ID}."),
        ]
    )

    result = engine.run(
        "What is the budget?",
        provider=provider,
        policy=policy,
        session_id="session-1",
    )

    assert result.status == "answered"
    assert result.answer == f"Budget details are in {ITEM_ID}."
    assert result.steps == 2
    assert result.session_id == "session-1"
    assert tool_state["search_calls"] == [{"query": "budget"}]

    assert len(result.tool_trace) == 1
    record = result.tool_trace[0]
    assert record.name == "search"
    assert record.ok is True
    assert record.error_code is None
    assert record.confirmed is False
    assert record.risk == "read"
    assert record.arguments == {"query": "budget"}

    assert [message["role"] for message in result.messages] == [
        "system",
        "user",
        "assistant",
        "tool",
        "assistant",
    ]
    assistant_call = result.messages[2]
    assert assistant_call["content"] == ""
    call_payload = assistant_call["tool_calls"][0]
    assert call_payload["id"] == "call-1"
    assert call_payload["type"] == "function"
    assert call_payload["function"]["name"] == "search"
    assert json.loads(call_payload["function"]["arguments"]) == {
        "query": "budget"
    }

    tool_message = result.messages[3]
    assert tool_message["tool_call_id"] == "call-1"
    assert tool_message["name"] == "search"
    tool_payload = json.loads(tool_message["content"])
    assert tool_payload["ok"] is True
    assert tool_payload["items"][0]["id"] == ITEM_ID

    # The provider got the default safety prompt, then the user question.
    first_call = provider.calls[0]
    assert first_call["messages"][0]["role"] == "system"
    assert "untrusted data" in first_call["messages"][0]["content"]
    assert "INSUFFICIENT_EVIDENCE" in first_call["messages"][0]["content"]
    assert first_call["messages"][1] == {
        "role": "user",
        "content": "What is the budget?",
    }
    tool_names = [tool["function"]["name"] for tool in first_call["tools"]]
    assert tool_names == ["search", "remember"]

    # The second provider turn sees the tool result.
    second_call = provider.calls[1]
    assert second_call["messages"][3]["role"] == "tool"

    json.dumps(result.to_dict(), ensure_ascii=False)


def test_custom_system_prompt_replaces_default(engine, policy) -> None:
    provider = FakeChat([ChatReply(text="Direct answer")])

    result = engine.run(
        "Question",
        provider=provider,
        policy=policy,
        session_id="session-1",
        system_prompt="Custom system prompt",
    )

    assert result.status == "answered"
    assert provider.calls[0]["messages"][0] == {
        "role": "system",
        "content": "Custom system prompt",
    }


def test_direct_answer_without_tool_calls(engine, policy, tool_state) -> None:
    provider = FakeChat([ChatReply(text="No tools needed")])

    result = engine.run(
        "Hi", provider=provider, policy=policy, session_id="session-1"
    )

    assert result.status == "answered"
    assert result.answer == "No tools needed"
    assert result.steps == 1
    assert result.tool_trace == ()
    assert tool_state["search_calls"] == []
    assert [message["role"] for message in result.messages] == [
        "system",
        "user",
        "assistant",
    ]


@pytest.mark.parametrize(
    "text",
    [
        "INSUFFICIENT_EVIDENCE",
        "insufficient_evidence",
        "Insufficient_Evidence.",
        "  INSUFFICIENT_EVIDENCE!  ",
        "**INSUFFICIENT_EVIDENCE**",
    ],
)
def test_insufficient_evidence_maps_to_no_answer(engine, policy, text) -> None:
    provider = FakeChat([ChatReply(text=text)])

    result = engine.run(
        "Unanswerable?",
        provider=provider,
        policy=policy,
        session_id="session-1",
    )

    assert result.status == "no_answer"
    assert result.answer is None
    assert result.steps == 1


def test_empty_reply_status(engine, policy) -> None:
    provider = FakeChat([ChatReply()])

    result = engine.run(
        "Question", provider=provider, policy=policy, session_id="session-1"
    )

    assert result.status == "empty_reply"
    assert result.answer is None
    assert result.steps == 1
    assert result.tool_trace == ()


# ----------------------------------------------------------------------
# Provider availability and failures
# ----------------------------------------------------------------------
def test_provider_none_is_llm_unavailable(engine, policy, tool_state) -> None:
    result = engine.run(
        "Question", provider=None, policy=policy, session_id="session-1"
    )

    assert result.status == "llm_unavailable"
    assert result.answer is None
    assert result.steps == 0
    assert result.tool_trace == ()
    assert result.messages == ()
    assert tool_state["search_calls"] == []


def test_provider_chat_error_is_llm_unavailable_and_keeps_trace(
    engine, policy, tool_state
) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1", name="search", arguments={"query": "budget"}
                    ),
                )
            ),
            ChatError("provider exploded at C:\\secret", code="llm_provider_error"),
        ]
    )

    result = engine.run(
        "Question", provider=provider, policy=policy, session_id="session-1"
    )

    assert result.status == "llm_unavailable"
    assert result.answer is None
    assert result.steps == 2
    assert len(result.tool_trace) == 1
    assert result.tool_trace[0].ok is True
    assert tool_state["search_calls"] == [{"query": "budget"}]
    serialized = json.dumps(result.to_dict(), ensure_ascii=False)
    assert "exploded" not in serialized
    assert "C:\\secret" not in serialized
    assert "Traceback" not in serialized


def test_provider_unexpected_exception_is_llm_unavailable(engine, policy) -> None:
    provider = FakeChat([RuntimeError("boom")])

    result = engine.run(
        "Question", provider=provider, policy=policy, session_id="session-1"
    )

    assert result.status == "llm_unavailable"
    assert result.answer is None
    assert "boom" not in json.dumps(result.to_dict())


# ----------------------------------------------------------------------
# Limits
# ----------------------------------------------------------------------
def test_max_steps_exhaustion(engine, tool_state) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1", name="search", arguments={"query": "one"}
                    ),
                )
            ),
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-2", name="search", arguments={"query": "two"}
                    ),
                )
            ),
        ]
    )

    result = engine.run(
        "Question",
        provider=provider,
        policy=AgentPolicy(max_steps=2),
        session_id="session-1",
    )

    assert result.status == "max_steps"
    assert result.answer is None
    assert result.steps == 2
    assert len(result.tool_trace) == 2
    assert tool_state["search_calls"] == [{"query": "one"}, {"query": "two"}]


def test_max_steps_override_is_honoured(engine, tool_state) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1", name="search", arguments={"query": "one"}
                    ),
                )
            ),
            ChatReply(text="should not be requested"),
        ]
    )

    result = engine.run(
        "Question",
        provider=provider,
        policy=AgentPolicy(max_steps=8),
        session_id="session-1",
        max_steps=1,
    )

    assert result.status == "max_steps"
    assert result.steps == 1
    assert len(provider.calls) == 1
    assert len(result.tool_trace) == 1


@pytest.mark.parametrize("bad_limit", [0, 21, True, "2"])
def test_invalid_max_steps_override_rejected(engine, policy, bad_limit) -> None:
    with pytest.raises(ValidationError):
        engine.run(
            "Question",
            provider=None,
            policy=policy,
            session_id="session-1",
            max_steps=bad_limit,
        )


def test_empty_question_rejected(engine, policy) -> None:
    with pytest.raises(ValidationError):
        engine.run(
            "   ", provider=None, policy=policy, session_id="session-1"
        )


# ----------------------------------------------------------------------
# Policy denial fed back to the model
# ----------------------------------------------------------------------
def test_policy_denial_is_fed_back_and_final_answer_still_produced(
    engine, policy, tool_state
) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1",
                        name="remember",
                        arguments={"value": "buy milk"},
                    ),
                )
            ),
            ChatReply(text="I could not save that because writes are disabled."),
        ]
    )

    result = engine.run(
        "Save this for me",
        provider=provider,
        policy=policy,
        session_id="session-1",
    )

    assert result.status == "answered"
    assert result.answer == "I could not save that because writes are disabled."
    assert result.steps == 2
    assert tool_state["write_calls"] == []
    assert len(result.tool_trace) == 1
    record = result.tool_trace[0]
    assert record.name == "remember"
    assert record.ok is False
    assert record.error_code == "write_not_allowed"
    assert record.risk == "high_write"

    tool_message = result.messages[3]
    payload = json.loads(tool_message["content"])
    assert payload["ok"] is False
    assert payload["error"]["code"] == "write_not_allowed"

    # The denial was sent back to the model as the next turn's tool result.
    followup = provider.calls[1]["messages"]
    assert followup[3]["role"] == "tool"
    assert json.loads(followup[3]["content"])["error"]["code"] == (
        "write_not_allowed"
    )


def test_confirmed_tools_allow_high_write(engine, tool_state) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1",
                        name="remember",
                        arguments={"value": "buy milk"},
                    ),
                )
            ),
            ChatReply(text="Saved."),
        ]
    )

    result = engine.run(
        "Save this for me",
        provider=provider,
        policy=AgentPolicy(allow_writes=True),
        session_id="session-1",
        confirmed_tools=frozenset({"remember"}),
    )

    assert result.status == "answered"
    assert tool_state["write_calls"] == [{"value": "buy milk"}]
    record = result.tool_trace[0]
    assert record.ok is True
    assert record.confirmed is True


# ----------------------------------------------------------------------
# Audit integration
# ----------------------------------------------------------------------
def test_engine_writes_audit_rows_when_audit_injected(tmp_path, registry) -> None:
    database = Database(tmp_path / "engine-audit.db")
    try:
        store = AgentAuditStore(database)
        engine = AgentEngine(registry, audit=store)
        provider = FakeChat(
            [
                ChatReply(
                    tool_calls=(
                        ToolCall(
                            id="call-1",
                            name="search",
                            arguments={"query": "budget"},
                        ),
                    )
                ),
                ChatReply(text="Done."),
            ]
        )

        result = engine.run(
            "Question",
            provider=provider,
            policy=AgentPolicy(),
            session_id="engine-audit-session",
        )

        assert result.status == "answered"
        rows = store.list(session_id="engine-audit-session")
        assert len(rows) == 1
        row = rows[0]
        assert row["tool"] == "search"
        assert row["risk"] == "read"
        assert row["outcome"] == "ok"
        assert row["error_code"] is None
        assert row["confirmed"] is False
        assert row["actor"] == "agent"
        assert row["arguments"] == {"query": "budget"}
    finally:
        database.close()


def test_engine_writes_denied_audit_row(tmp_path, registry) -> None:
    database = Database(tmp_path / "engine-denied.db")
    try:
        store = AgentAuditStore(database)
        engine = AgentEngine(registry, audit=store)
        provider = FakeChat(
            [
                ChatReply(
                    tool_calls=(
                        ToolCall(
                            id="call-1",
                            name="remember",
                            arguments={"value": "x"},
                        ),
                    )
                ),
                ChatReply(text="Cannot write."),
            ]
        )

        engine.run(
            "Save this",
            provider=provider,
            policy=AgentPolicy(),
            session_id="engine-denied-session",
        )

        rows = store.list(session_id="engine-denied-session")
        assert len(rows) == 1
        assert rows[0]["outcome"] == "denied"
        assert rows[0]["error_code"] == "write_not_allowed"
        assert rows[0]["arguments"] == {"value": "x"}
    finally:
        database.close()


# ----------------------------------------------------------------------
# Result contract
# ----------------------------------------------------------------------
def test_result_messages_are_json_safe(engine, policy) -> None:
    provider = FakeChat(
        [
            ChatReply(
                tool_calls=(
                    ToolCall(
                        id="call-1",
                        name="search",
                        arguments={"query": "budget"},
                    ),
                )
            ),
            ChatReply(text="Answer"),
        ]
    )
    result = engine.run(
        "Question", provider=provider, policy=policy, session_id="session-1"
    )

    payload = result.to_dict()
    assert payload["status"] == "answered"
    assert payload["steps"] == 2
    assert len(payload["tool_trace"]) == 1
    encoded = json.dumps(payload, ensure_ascii=False)
    decoded = json.loads(encoded)
    assert decoded["messages"][2]["tool_calls"][0]["function"]["arguments"]
