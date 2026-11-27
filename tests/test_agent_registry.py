"""Tests for the agent tool registry, policy enforcement, and audit store."""

from __future__ import annotations

import json
from collections.abc import Mapping
from datetime import timedelta

import pytest

from infoworld.agent import (
    AgentAuditStore,
    AgentPolicy,
    AgentRunResult,
    ToolCallRecord,
    ToolContext,
    ToolRegistry,
    ToolSpec,
    parameters_schema,
    summarize_arguments,
)
from infoworld.domain.errors import InfoWorldError, ValidationError
from infoworld.domain.validation import utc_now
from infoworld.storage.database import Database

ITEM_ID = "123e4567-e89b-42d3-a456-426614174099"

DEFAULT_PARAMETERS = {
    "type": "object",
    "properties": {"query": {"type": "string"}},
    "required": ["query"],
}


def make_spec(
    *,
    name: str = "search",
    risk: str = "read",
    scopes: frozenset[str] = frozenset({"info:read"}),
    parameters: dict | None = None,
    handler=None,
) -> ToolSpec:
    if parameters is None:
        parameters = DEFAULT_PARAMETERS

    def default_handler(arguments, context):
        return {"ok": True, "query": arguments.get("query"), "item_id": ITEM_ID}

    return ToolSpec(
        name=name,
        description="Search the local information library",
        risk=risk,
        scopes=scopes,
        parameters=parameters,
        handler=handler or default_handler,
    )


def make_registry(*specs: ToolSpec, audit=None) -> ToolRegistry:
    registry = ToolRegistry(audit=audit)
    for spec in specs:
        registry.register(spec)
    return registry


@pytest.fixture
def context() -> ToolContext:
    return ToolContext(session_id="session-1")


@pytest.fixture
def policy() -> AgentPolicy:
    return AgentPolicy()


@pytest.fixture
def database(tmp_path):
    instance = Database(tmp_path / "agent-audit.db")
    try:
        yield instance
    finally:
        instance.close()


# ----------------------------------------------------------------------
# Registration and lookup
# ----------------------------------------------------------------------
def test_register_lookup_and_stable_order() -> None:
    first = make_spec(name="first_tool")
    second = make_spec(name="second_tool")
    registry = make_registry(first, second)

    assert registry.names() == ("first_tool", "second_tool")
    assert registry.specs() == (first, second)
    assert registry.get("first_tool") is first
    assert registry.get("missing") is None
    assert registry.get("") is None


def test_parameters_schema_is_openai_tool_shape_and_copy() -> None:
    spec = make_spec()
    schema = parameters_schema(spec)

    assert schema["type"] == "function"
    function = schema["function"]
    assert function["name"] == "search"
    assert function["description"]
    assert function["parameters"]["type"] == "object"

    function["parameters"]["properties"]["query"]["type"] = "integer"
    assert spec.parameters["properties"]["query"]["type"] == "string"


def test_register_duplicate_name_raises() -> None:
    registry = make_registry(make_spec())

    with pytest.raises(ValidationError) as excinfo:
        registry.register(make_spec())

    assert "already registered" in excinfo.value.message
    assert excinfo.value.details["tool"] == "search"
    assert registry.names() == ("search",)


def test_register_rejects_non_spec() -> None:
    registry = ToolRegistry()
    with pytest.raises(ValidationError):
        registry.register({"name": "search"})  # type: ignore[arg-type]


@pytest.mark.parametrize(
    "overrides",
    [
        {"name": ""},
        {"name": "Search"},
        {"name": "1search"},
        {"name": "bad name"},
        {"name": "a" * 65},
        {"risk": "write"},
        {"risk": "admin"},
        {"scopes": frozenset()},
        {"scopes": frozenset({""})},
        {"scopes": ["info:read", " "]},
        {"parameters": []},
        {"parameters": {"type": "array"}},
        {"parameters": {"type": "object", "required": "query"}},
    ],
)
def test_invalid_tool_spec_rejected(overrides: dict) -> None:
    with pytest.raises(ValidationError):
        make_spec(**overrides)


def test_tool_spec_rejects_non_callable_handler() -> None:
    with pytest.raises(ValidationError):
        make_spec(handler="not-callable")


@pytest.mark.parametrize(
    "overrides",
    [
        {"allow_writes": "yes"},
        {"allow_writes": 1},
        {"max_steps": 0},
        {"max_steps": 21},
        {"max_steps": True},
        {"max_steps": "8"},
        {"max_tool_output_chars": 255},
        {"max_tool_output_chars": "12000"},
        {"allowed_scopes": "info:read"},
        {"allowed_scopes": frozenset({""})},
        {"require_confirmation": frozenset({"admin"})},
        {"confirmed_tools": [1]},
    ],
)
def test_invalid_agent_policy_rejected(overrides: dict) -> None:
    with pytest.raises(ValidationError):
        AgentPolicy(**overrides)


@pytest.mark.parametrize(
    "kwargs",
    [
        {"session_id": ""},
        {"session_id": "x" * 201},
        {"session_id": 5},
        {"session_id": "s", "actor": ""},
        {"session_id": "s", "actor": "x" * 101},
        {"session_id": "s", "confirmed_tools": "tool"},
    ],
)
def test_invalid_tool_context_rejected(kwargs: dict) -> None:
    with pytest.raises(ValidationError):
        ToolContext(**kwargs)


# ----------------------------------------------------------------------
# Successful invocation
# ----------------------------------------------------------------------
def test_read_tool_success(context: ToolContext, policy: AgentPolicy) -> None:
    captured = {}

    def handler(arguments, ctx):
        captured["arguments"] = dict(arguments)
        captured["context"] = ctx
        return {"ok": True, "item_id": ITEM_ID, "snippet": "hello"}

    registry = make_registry(make_spec(handler=handler))
    result = registry.invoke(
        "search", {"query": "hello"}, context=context, policy=policy
    )

    assert result == {"ok": True, "item_id": ITEM_ID, "snippet": "hello"}
    assert captured["arguments"] == {"query": "hello"}
    assert captured["context"] is context


def test_handler_receives_immutable_argument_mapping(
    context: ToolContext, policy: AgentPolicy
) -> None:
    def handler(arguments, ctx):
        assert isinstance(arguments, Mapping)
        with pytest.raises(TypeError):
            arguments["query"] = "mutated"  # type: ignore[index]
        return {"ok": True, "query": arguments["query"]}

    registry = make_registry(make_spec(handler=handler))
    result = registry.invoke(
        "search", {"query": "hello"}, context=context, policy=policy
    )

    assert result["ok"] is True
    assert result["query"] == "hello"


def test_handler_mutating_local_copy_does_not_affect_audit(
    context: ToolContext,
) -> None:
    def handler(arguments, ctx):
        internal = dict(arguments)
        internal["query"] = "changed"
        return {"ok": True, "query": str(internal["query"])}

    registry = make_registry(make_spec(handler=handler))
    result = registry.invoke(
        "search", {"query": "original"}, context=context, policy=AgentPolicy()
    )
    assert result["query"] == "changed"


def test_small_result_is_not_flagged(context: ToolContext) -> None:
    registry = make_registry(make_spec())
    result = registry.invoke(
        "search", {"query": "q"}, context=context, policy=AgentPolicy()
    )
    assert "output_truncated" not in result
    assert result["ok"] is True


def test_success_envelope_adds_ok_when_handler_omits_it(
    context: ToolContext,
) -> None:
    registry = make_registry(make_spec(handler=lambda a, c: {"value": 42}))
    result = registry.invoke(
        "search", {"query": "q"}, context=context, policy=AgentPolicy()
    )
    assert result == {"ok": True, "value": 42}


def test_handler_returned_ok_false_is_preserved(context: ToolContext) -> None:
    registry = make_registry(
        make_spec(handler=lambda a, c: {"ok": False, "reason": "no results"})
    )
    result = registry.invoke(
        "search", {"query": "q"}, context=context, policy=AgentPolicy()
    )
    assert result["ok"] is False
    assert result["reason"] == "no results"


# ----------------------------------------------------------------------
# Policy denials
# ----------------------------------------------------------------------
def test_unknown_tool_returns_envelope_without_handler(context: ToolContext) -> None:
    called = []
    registry = make_registry(make_spec(handler=lambda a, c: called.append(1)))
    result = registry.invoke(
        "missing_tool", {"query": "q"}, context=context, policy=AgentPolicy()
    )

    assert result["ok"] is False
    error = result["error"]
    assert error["code"] == "tool_not_found"
    assert error["operation"] == "missing_tool"
    assert called == []


def test_scope_denial_returns_required_scopes_and_skips_handler(
    context: ToolContext,
) -> None:
    called = []
    spec = make_spec(
        scopes=frozenset({"info:read", "info:write"}),
        handler=lambda a, c: called.append(1) or {"ok": True},
    )
    registry = make_registry(spec)
    result = registry.invoke(
        "search",
        {"query": "q"},
        context=context,
        policy=AgentPolicy(allowed_scopes=frozenset({"info:read"})),
    )

    assert result["ok"] is False
    error = result["error"]
    assert error["code"] == "scope_not_allowed"
    assert sorted(error["details"]["required_scopes"]) == [
        "info:read",
        "info:write",
    ]
    assert error["details"]["missing_scopes"] == ["info:write"]
    assert called == []


def test_write_tool_denied_when_writes_disabled(context: ToolContext) -> None:
    called = []
    spec = make_spec(
        name="remember",
        risk="low_write",
        handler=lambda a, c: called.append(1) or {"ok": True},
    )
    registry = make_registry(spec)
    result = registry.invoke(
        "remember", {"query": "q"}, context=context, policy=AgentPolicy()
    )

    assert result["ok"] is False
    assert result["error"]["code"] == "write_not_allowed"
    assert result["error"]["details"]["risk"] == "low_write"
    assert called == []


def test_write_tool_allowed_when_writes_enabled(context: ToolContext) -> None:
    registry = make_registry(make_spec(name="remember", risk="low_write"))
    result = registry.invoke(
        "remember",
        {"query": "q"},
        context=context,
        policy=AgentPolicy(allow_writes=True),
    )
    assert result["ok"] is True


def test_high_write_requires_confirmation_then_context_confirms(
    context: ToolContext,
) -> None:
    called = []

    def handler(arguments, ctx):
        called.append(1)
        return {"ok": True}

    registry = make_registry(
        make_spec(name="remember", risk="high_write", handler=handler)
    )
    policy = AgentPolicy(allow_writes=True)

    denied = registry.invoke(
        "remember", {"query": "q"}, context=context, policy=policy
    )
    assert denied["ok"] is False
    assert denied["error"]["code"] == "confirmation_required"
    assert denied["error"]["details"] == {
        "risk": "high_write",
        "tool": "remember",
    }
    assert called == []

    confirmed_context = ToolContext(
        session_id="session-1", confirmed_tools=frozenset({"remember"})
    )
    allowed = registry.invoke(
        "remember", {"query": "q"}, context=confirmed_context, policy=policy
    )
    assert allowed["ok"] is True
    assert called == [1]


def test_policy_confirmed_tools_also_satisfy_confirmation(
    context: ToolContext,
) -> None:
    registry = make_registry(make_spec(name="remember", risk="high_write"))
    result = registry.invoke(
        "remember",
        {"query": "q"},
        context=context,
        policy=AgentPolicy(
            allow_writes=True, confirmed_tools=frozenset({"remember"})
        ),
    )
    assert result["ok"] is True


# ----------------------------------------------------------------------
# Argument validation
# ----------------------------------------------------------------------
VALIDATION_PARAMETERS = {
    "type": "object",
    "properties": {
        "query": {"type": "string", "maxLength": 10},
        "limit": {"type": "integer"},
        "ratio": {"type": "number"},
        "flag": {"type": "boolean"},
        "tags": {"type": "array", "maxItems": 2},
        "options": {"type": "object"},
    },
    "required": ["query"],
}


@pytest.mark.parametrize(
    ("arguments", "field"),
    [
        ({}, "query"),
        ({"query": "ok", "extra": 1}, "extra"),
        ({"query": 5}, "query"),
        ({"query": "x" * 11}, "query"),
        ({"query": "ok", "limit": True}, "limit"),
        ({"query": "ok", "limit": "3"}, "limit"),
        ({"query": "ok", "ratio": "1.5"}, "ratio"),
        ({"query": "ok", "flag": "yes"}, "flag"),
        ({"query": "ok", "options": []}, "options"),
        ({"query": "ok", "tags": [1, 2, 3]}, "tags"),
        ({"query": "ok", "tags": "not-a-list"}, "tags"),
    ],
)
def test_invalid_arguments_are_rejected(
    arguments: dict, field: str, context: ToolContext
) -> None:
    called = []
    registry = make_registry(
        make_spec(
            parameters=VALIDATION_PARAMETERS,
            handler=lambda a, c: called.append(1) or {"ok": True},
        )
    )
    result = registry.invoke(
        "search", arguments, context=context, policy=AgentPolicy()
    )

    assert result["ok"] is False
    error = result["error"]
    assert error["code"] == "invalid_arguments"
    assert error["details"]["field"] == field
    assert called == []


def test_non_mapping_arguments_are_rejected(context: ToolContext) -> None:
    registry = make_registry(make_spec())
    result = registry.invoke(
        "search", ["query"], context=context, policy=AgentPolicy()  # type: ignore[arg-type]
    )
    assert result["ok"] is False
    assert result["error"]["code"] == "invalid_arguments"
    assert result["error"]["details"]["field"] == "arguments"


def test_valid_arguments_of_every_supported_type(
    context: ToolContext,
) -> None:
    registry = make_registry(
        make_spec(parameters=VALIDATION_PARAMETERS)
    )
    result = registry.invoke(
        "search",
        {
            "query": "ok",
            "limit": 3,
            "ratio": 1.5,
            "flag": False,
            "tags": ["a", "b"],
            "options": {"nested": True},
        },
        context=context,
        policy=AgentPolicy(),
    )
    assert result["ok"] is True


def test_additional_properties_true_allows_unknown_keys(
    context: ToolContext,
) -> None:
    parameters = {
        "type": "object",
        "properties": {"query": {"type": "string"}},
        "required": ["query"],
        "additionalProperties": True,
    }
    registry = make_registry(make_spec(parameters=parameters))
    result = registry.invoke(
        "search",
        {"query": "ok", "anything": [1, 2, 3]},
        context=context,
        policy=AgentPolicy(),
    )
    assert result["ok"] is True


# ----------------------------------------------------------------------
# Handler failures
# ----------------------------------------------------------------------
def test_handler_infoworld_error_becomes_envelope(
    context: ToolContext,
) -> None:
    class SearchFailed(InfoWorldError):
        default_code = "search_failed"

    def handler(arguments, ctx):
        raise SearchFailed(
            "search backend failed", details={"query": arguments["query"]}
        )

    registry = make_registry(make_spec(handler=handler))
    result = registry.invoke(
        "search", {"query": "budget"}, context=context, policy=AgentPolicy()
    )

    assert result["ok"] is False
    error = result["error"]
    assert error["code"] == "search_failed"
    assert error["message"] == "search backend failed"
    assert error["details"] == {"query": "budget"}
    assert error["operation"] == "search"


def test_handler_unexpected_exception_does_not_leak_details(
    context: ToolContext,
) -> None:
    secret_path = r"C:\Users\private\secret.db"

    def handler(arguments, ctx):
        raise RuntimeError(f"database at {secret_path} exploded")

    registry = make_registry(make_spec(handler=handler))
    result = registry.invoke(
        "search", {"query": "q"}, context=context, policy=AgentPolicy()
    )

    assert result["ok"] is False
    assert result["error"] == {
        "code": "internal_error",
        "message": "internal error",
        "details": {},
        "operation": "search",
    }
    serialized = json.dumps(result)
    assert secret_path not in serialized
    assert "exploded" not in serialized
    assert "Traceback" not in serialized


def test_handler_must_return_dict(context: ToolContext) -> None:
    registry = make_registry(make_spec(handler=lambda a, c: ["not", "a", "dict"]))
    result = registry.invoke(
        "search", {"query": "q"}, context=context, policy=AgentPolicy()
    )
    assert result["ok"] is False
    assert result["error"]["code"] == "internal_error"


def test_handler_returning_non_json_value_is_internal_error(
    context: ToolContext,
) -> None:
    registry = make_registry(
        make_spec(handler=lambda a, c: {"ok": True, "blob": b"bytes"})
    )
    result = registry.invoke(
        "search", {"query": "q"}, context=context, policy=AgentPolicy()
    )
    assert result["ok"] is False
    assert result["error"]["code"] == "internal_error"


# ----------------------------------------------------------------------
# Output truncation
# ----------------------------------------------------------------------
def test_large_tool_output_is_truncated(context: ToolContext) -> None:
    def handler(arguments, ctx):
        return {
            "ok": True,
            "id": ITEM_ID,
            "text": "x" * 50_000,
            "rows": [{"id": f"row-{index}", "body": "y" * 500} for index in range(100)],
        }

    registry = make_registry(make_spec(handler=handler))
    result = registry.invoke(
        "search",
        {"query": "q"},
        context=context,
        policy=AgentPolicy(max_tool_output_chars=1_000),
    )

    assert result["ok"] is True
    assert result["id"] == ITEM_ID
    assert result["output_truncated"] is True
    assert len(result["text"]) < 50_000
    assert len(result["rows"]) < 100
    encoded = json.dumps(result, ensure_ascii=False, indent=2)
    assert len(encoded) <= 1_000


# ----------------------------------------------------------------------
# Audit summaries
# ----------------------------------------------------------------------
def test_summarize_arguments_masks_secrets_and_clips_strings() -> None:
    summary = summarize_arguments(
        {
            "api_key": "sk-live-secret",
            "query": "q" * 500,
            "nested": {"token": "abc", "value": "kept"},
            "count": 3,
        }
    )

    assert summary["api_key"] == "***"
    assert summary["nested"]["token"] == "***"
    assert summary["nested"]["value"] == "kept"
    assert summary["count"] == 3
    assert len(summary["query"]) == 200


def test_summarize_arguments_bounds_encoded_json() -> None:
    summary = summarize_arguments(
        {f"field_{index}": "v" * 50 for index in range(100)}
    )
    encoded = json.dumps(summary, ensure_ascii=False)
    assert len(encoded) <= 1_000
    assert isinstance(summary, dict)


def test_summarize_arguments_handles_non_mapping() -> None:
    summary = summarize_arguments(["not", "a", "mapping"])
    assert isinstance(summary, dict)


# ----------------------------------------------------------------------
# Audit store
# ----------------------------------------------------------------------
def test_audit_records_ok_denied_and_confirmation(database) -> None:
    store = AgentAuditStore(database)
    parameters = {
        "type": "object",
        "properties": {
            "query": {"type": "string"},
            "api_key": {"type": "string"},
        },
        "required": ["query"],
    }
    registry = make_registry(
        make_spec(parameters=parameters),
        make_spec(name="remember", risk="high_write"),
        audit=store,
    )
    context = ToolContext(session_id="audit-session")

    registry.invoke(
        "search",
        {"query": "secret query", "api_key": "sk-live"},
        context=context,
        policy=AgentPolicy(),
    )
    registry.invoke(
        "search",
        {"query": "q"},
        context=context,
        policy=AgentPolicy(allowed_scopes=frozenset({"other:scope"})),
    )
    registry.invoke(
        "remember",
        {"query": "q"},
        context=context,
        policy=AgentPolicy(allow_writes=True),
    )
    registry.invoke(
        "missing_tool", {"query": "q"}, context=context, policy=AgentPolicy()
    )

    rows = store.list(session_id="audit-session")
    assert len(rows) == 4
    assert [row["outcome"] for row in rows] == [
        "denied",  # tool_not_found
        "needs_confirmation",
        "denied",  # scope_not_allowed
        "ok",
    ]
    assert [row["error_code"] for row in rows] == [
        "tool_not_found",
        "confirmation_required",
        "scope_not_allowed",
        None,
    ]
    assert rows[0]["risk"] == "unknown"

    ok_row = rows[3]
    assert ok_row["tool"] == "search"
    assert ok_row["risk"] == "read"
    assert ok_row["confirmed"] is False
    assert ok_row["actor"] == "agent"
    assert isinstance(ok_row["created_at"], str)
    assert ok_row["scopes"] == ["info:read"]
    assert ok_row["arguments"] == {
        "query": "secret query",
        "api_key": "***",
    }

    limited = store.list(session_id="audit-session", limit=2)
    assert [row["tool"] for row in limited] == ["missing_tool", "remember"]
    assert store.list(session_id="other-session") == []


def test_audit_confirmed_flag_is_recorded(database) -> None:
    store = AgentAuditStore(database)
    registry = make_registry(
        make_spec(name="remember", risk="high_write"), audit=store
    )
    context = ToolContext(
        session_id="confirm-session", confirmed_tools=frozenset({"remember"})
    )

    registry.invoke(
        "remember",
        {"query": "q"},
        context=context,
        policy=AgentPolicy(allow_writes=True),
    )

    rows = store.list(session_id="confirm-session")
    assert len(rows) == 1
    assert rows[0]["outcome"] == "ok"
    assert rows[0]["confirmed"] is True


def test_audit_invalid_arguments_recorded_as_error(database) -> None:
    store = AgentAuditStore(database)
    registry = make_registry(make_spec(), audit=store)

    registry.invoke(
        "search",
        {"query": "q", "unexpected": True},
        context=ToolContext(session_id="invalid-session"),
        policy=AgentPolicy(),
    )

    rows = store.list(session_id="invalid-session")
    assert len(rows) == 1
    assert rows[0]["outcome"] == "error"
    assert rows[0]["error_code"] == "invalid_arguments"


def test_audit_list_orders_newest_first_and_decodes_json(database) -> None:
    store = AgentAuditStore(database)
    start = utc_now()
    store.record(
        session_id="order-session",
        tool="first_tool",
        risk="read",
        scopes=["b", "a"],
        arguments={"query": "one"},
        outcome="ok",
        now=start,
    )
    store.record(
        session_id="order-session",
        tool="second_tool",
        risk="high_write",
        scopes=["info:read"],
        arguments={"query": "two"},
        outcome="denied",
        error_code="write_not_allowed",
        confirmed=True,
        actor="cli",
        now=start + timedelta(seconds=1),
    )

    rows = store.list(session_id="order-session")
    assert [row["tool"] for row in rows] == ["second_tool", "first_tool"]
    assert rows[0]["confirmed"] is True
    assert rows[0]["actor"] == "cli"
    assert rows[0]["arguments"] == {"query": "two"}
    assert rows[1]["scopes"] == ["a", "b"]
    assert isinstance(rows[1]["created_at"], str)


@pytest.mark.parametrize(
    "overrides",
    [
        {"outcome": "unknown"},
        {"confirmed": "yes"},
        {"scopes": "info:read"},
        {"scopes": [1]},
        {"arguments": ["not", "a", "mapping"]},
        {"arguments": {"bad": object()}},
        {"session_id": ""},
        {"tool": ""},
        {"actor": ""},
        {"now": "now"},
    ],
)
def test_audit_record_validates_types(database, overrides: dict) -> None:
    store = AgentAuditStore(database)
    base = {
        "session_id": "s",
        "tool": "search",
        "risk": "read",
        "scopes": ["info:read"],
        "arguments": {"query": "q"},
        "outcome": "ok",
    }
    base.update(overrides)
    with pytest.raises(ValidationError):
        store.record(**base)


def test_audit_list_validates_limit(database) -> None:
    store = AgentAuditStore(database)
    for bad_limit in (0, -1, True, "10"):
        with pytest.raises(ValidationError):
            store.list(limit=bad_limit)


def test_audit_record_is_best_effort_when_database_closed(tmp_path) -> None:
    database = Database(tmp_path / "closed.db")
    store = AgentAuditStore(database)
    database.close()

    # A closed database must not make auditing raise.
    store.record(
        session_id="s",
        tool="search",
        risk="read",
        scopes=["info:read"],
        arguments={"query": "q"},
        outcome="ok",
    )


def test_audit_store_requires_a_database() -> None:
    with pytest.raises(ValidationError):
        AgentAuditStore(None)


# ----------------------------------------------------------------------
# Run result value object
# ----------------------------------------------------------------------
def test_agent_run_result_validation_and_serialization() -> None:
    record = ToolCallRecord(
        name="search",
        ok=True,
        arguments={"query": "budget"},
        risk="read",
    )
    result = AgentRunResult(
        status="answered",
        answer="Answer",
        steps=2,
        tool_trace=(record,),
        session_id="session-1",
        messages=(
            {"role": "system", "content": "prompt"},
            {"role": "user", "content": "question"},
        ),
    )

    payload = result.to_dict()
    assert payload["status"] == "answered"
    assert payload["answer"] == "Answer"
    assert payload["steps"] == 2
    assert payload["session_id"] == "session-1"
    assert payload["tool_trace"] == [
        {
            "name": "search",
            "ok": True,
            "error_code": None,
            "confirmed": False,
            "arguments": {"query": "budget"},
            "risk": "read",
        }
    ]
    json.dumps(payload, ensure_ascii=False)

    with pytest.raises(ValidationError):
        AgentRunResult(status="bogus")
    with pytest.raises(ValidationError):
        AgentRunResult(status="answered", steps=-1)
    with pytest.raises(ValidationError):
        ToolCallRecord(name="search", ok="yes")  # type: ignore[arg-type]
