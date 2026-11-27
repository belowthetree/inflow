"""Agent-layer persistent-memory tools: scope gating, bounds, audit redaction.

The two memory tools are read-only and scoped by ``memory:read``.  These tests
drive the real :class:`~infoworld.services.info_service.InfoService` facade
through :class:`~infoworld.agent.registry.ToolRegistry`, including the audit
whitelist that keeps queries, titles, content, and refs out of ``agent_audit``.
"""

from __future__ import annotations

import json

import pytest

from infoworld.agent import AgentAuditStore, AgentPolicy, ToolContext
from infoworld.agent.tools import (
    MAX_MEMORY_FIND_LIMIT,
    MAX_MEMORY_READ_LIMIT,
    MEMORY_READ_SCOPE,
    build_info_tools,
)
from infoworld.domain.errors import InfoWorldError
from infoworld.services import InfoService

INFO_TOOL_NAMES = (
    "info_search",
    "info_get",
    "info_ask",
    "info_job_status",
)

MEMORY_AUDIT_ARGUMENT_KEYS = frozenset({"limit", "offset"})

ENTRY_KEYS = {
    "entry_id",
    "kind",
    "status",
    "origin",
    "is_derived",
    "title",
    "intent",
    "pinned",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "revision",
    "last_activity_at",
    "updated_at",
    "ref",
}


@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "agent-memory")
    try:
        yield instance
    finally:
        instance.close()


@pytest.fixture
def registry(service):
    return build_info_tools(service, allow_memory=True)


@pytest.fixture
def policy() -> AgentPolicy:
    return AgentPolicy(
        allowed_scopes=frozenset({"info:read", MEMORY_READ_SCOPE})
    )


@pytest.fixture
def context() -> ToolContext:
    return ToolContext(session_id="memory-tools")


@pytest.fixture
def entry(service):
    return service.memory.upsert(
        kind="note",
        title="Budget note",
        content="Quarterly budget is 1000 dollars",
    )


# ----------------------------------------------------------------------
# Registration
# ----------------------------------------------------------------------
def test_memory_tools_are_opt_in_and_read_only(service) -> None:
    default_registry = build_info_tools(service)
    assert default_registry.names() == INFO_TOOL_NAMES
    assert default_registry.get("memory_find") is None
    assert default_registry.get("memory_read") is None

    registry = build_info_tools(service, allow_memory=True)
    assert registry.names() == INFO_TOOL_NAMES + ("memory_find", "memory_read")
    for name in ("memory_find", "memory_read"):
        spec = registry.get(name)
        assert spec is not None
        assert spec.risk == "read"
        assert spec.scopes == frozenset({MEMORY_READ_SCOPE})
        # The audit whitelist is declared on the spec itself.
        assert spec.audit_arguments == MEMORY_AUDIT_ARGUMENT_KEYS
        assert spec.audit_error_details is not None
        assert "query" not in spec.audit_arguments
        assert "ref" not in spec.audit_arguments

    from infoworld.domain.errors import ValidationError

    with pytest.raises(ValidationError):
        build_info_tools(service, allow_memory="yes")  # type: ignore[arg-type]


def test_memory_scope_is_required_and_info_read_is_not_enough(
    registry, context
) -> None:
    default_policy = AgentPolicy()  # only info:read
    assert default_policy.allowed_scopes == frozenset({"info:read"})

    denied_find = registry.invoke(
        "memory_find",
        {"query": "budget"},
        context=context,
        policy=default_policy,
    )
    assert denied_find["ok"] is False
    assert denied_find["error"]["code"] == "scope_not_allowed"
    assert denied_find["error"]["details"]["required_scopes"] == [
        MEMORY_READ_SCOPE
    ]
    assert denied_find["error"]["details"]["missing_scopes"] == [
        MEMORY_READ_SCOPE
    ]

    denied_read = registry.invoke(
        "memory_read",
        {"ref": "iwmem1.unknown"},
        context=context,
        policy=default_policy,
    )
    assert denied_read["ok"] is False
    assert denied_read["error"]["code"] == "scope_not_allowed"

    # The write scope does not unlock the read scope either.
    write_only = AgentPolicy(
        allowed_scopes=frozenset({"info:read", "memory:write"})
    )
    denied_write_scope = registry.invoke(
        "memory_find", {"query": "budget"}, context=context, policy=write_only
    )
    assert denied_write_scope["error"]["code"] == "scope_not_allowed"


# ----------------------------------------------------------------------
# Behaviour
# ----------------------------------------------------------------------
def test_memory_find_and_read_work_with_the_scope(
    registry, context, policy, entry
) -> None:
    found = registry.invoke(
        "memory_find",
        {"query": "Budget note", "kind": "note", "status": "active"},
        context=context,
        policy=policy,
    )
    assert found["ok"] is True
    assert found["count"] == 1
    assert found["cursor"] is None
    assert found["audience"] == "local"
    assert "coverage" in found
    item = found["entries"][0]
    assert set(item) == ENTRY_KEYS
    assert item["entry_id"] == entry["entry_id"]
    assert item["title"] == "Budget note"
    assert item["kind"] == "note"
    assert item["status"] == "active"
    assert item["ref"].startswith("iwmem1.")
    assert "content" not in item

    read = registry.invoke(
        "memory_read", {"ref": item["ref"]}, context=context, policy=policy
    )
    assert read["ok"] is True
    assert read["ref"] == item["ref"]
    assert read["current"] is True
    assert read["revision"] == 1
    assert read["offset"] == 0
    assert read["next_offset"] is None
    assert read["content"] == "Quarterly budget is 1000 dollars"
    assert read["entry"]["entry_id"] == entry["entry_id"]
    assert read["entry"]["content_length"] == len(
        "Quarterly budget is 1000 dollars"
    )
    assert "content" not in read["entry"]
    assert read["audience"] == "local"
    assert "coverage" in read

    page = registry.invoke(
        "memory_read",
        {"ref": item["ref"], "offset": 10, "limit": 6},
        context=context,
        policy=policy,
    )
    assert page["ok"] is True
    assert page["content"] == "budget"
    assert page["next_offset"] == 16


def test_memory_find_matches_nothing_without_error(
    registry, context, policy
) -> None:
    result = registry.invoke(
        "memory_find",
        {"query": "no such memory"},
        context=context,
        policy=policy,
    )
    assert result["ok"] is True
    assert result["count"] == 0
    assert result["entries"] == []


def test_memory_budgets_are_rejected_not_clamped(
    registry, context, policy, entry
) -> None:
    ref = registry.invoke(
        "memory_find",
        {"query": "Budget note"},
        context=context,
        policy=policy,
    )["entries"][0]["ref"]

    for limit in (0, -1, MAX_MEMORY_FIND_LIMIT + 1):
        result = registry.invoke(
            "memory_find",
            {"query": "Budget note", "limit": limit},
            context=context,
            policy=policy,
        )
        assert result["ok"] is False
        assert result["error"]["code"] == "validation_error"
        assert result["error"]["details"]["field"] == "limit"

    for limit in (0, -2, MAX_MEMORY_READ_LIMIT + 1):
        result = registry.invoke(
            "memory_read",
            {"ref": ref, "limit": limit},
            context=context,
            policy=policy,
        )
        assert result["ok"] is False
        assert result["error"]["code"] == "validation_error"
        assert result["error"]["details"]["field"] == "limit"

    for offset in (-1, 1_000_001):
        result = registry.invoke(
            "memory_read",
            {"ref": ref, "offset": offset},
            context=context,
            policy=policy,
        )
        assert result["ok"] is False
        assert result["error"]["code"] == "validation_error"
        assert result["error"]["details"]["field"] == "offset"

    # Type errors are caught by the registry's schema subset.
    wrong_type = registry.invoke(
        "memory_find",
        {"query": "Budget note", "limit": "ten"},
        context=context,
        policy=policy,
    )
    assert wrong_type["ok"] is False
    assert wrong_type["error"]["code"] == "invalid_arguments"

    missing_ref = registry.invoke(
        "memory_read", {}, context=context, policy=policy
    )
    assert missing_ref["ok"] is False
    assert missing_ref["error"]["code"] == "invalid_arguments"

    unknown_argument = registry.invoke(
        "memory_find",
        {"query": "Budget note", "title": "sneaky"},
        context=context,
        policy=policy,
    )
    assert unknown_argument["ok"] is False
    assert unknown_argument["error"]["code"] == "invalid_arguments"

    # The documented maxima are still accepted.
    assert registry.invoke(
        "memory_find",
        {"query": "Budget note", "limit": MAX_MEMORY_FIND_LIMIT},
        context=context,
        policy=policy,
    )["ok"] is True
    assert registry.invoke(
        "memory_read",
        {"ref": ref, "limit": MAX_MEMORY_READ_LIMIT},
        context=context,
        policy=policy,
    )["ok"] is True


def test_memory_errors_use_stable_codes(registry, context, policy) -> None:
    invalid_ref = registry.invoke(
        "memory_read",
        {"ref": "iwmem1.not-a-real-ref"},
        context=context,
        policy=policy,
    )
    assert invalid_ref["ok"] is False
    assert invalid_ref["error"]["code"] == "memory_invalid_ref"
    assert invalid_ref["error"]["details"] == {}

    bad_kind = registry.invoke(
        "memory_find",
        {"kind": "not-a-kind"},
        context=context,
        policy=policy,
    )
    assert bad_kind["ok"] is False
    assert bad_kind["error"]["code"] in {
        "validation_error",
        "memory_invalid_query",
    }


# ----------------------------------------------------------------------
# Audit redaction
# ----------------------------------------------------------------------
def test_memory_audit_rows_never_store_query_title_content_or_ref(
    service, entry
) -> None:
    store = AgentAuditStore(service._db)
    registry = build_info_tools(service, allow_memory=True)
    registry.audit = store
    context = ToolContext(session_id="memory-audit")
    policy = AgentPolicy(
        allowed_scopes=frozenset({"info:read", MEMORY_READ_SCOPE})
    )

    found = registry.invoke(
        "memory_find",
        {"query": "Quarterly budget", "kind": "note", "limit": 5},
        context=context,
        policy=policy,
    )
    assert found["ok"] is True
    ref = found["entries"][0]["ref"]

    read = registry.invoke(
        "memory_read",
        {"ref": ref, "offset": 0, "limit": 100},
        context=context,
        policy=policy,
    )
    assert read["ok"] is True

    # A denial is audited too, without leaking the arguments.
    registry.invoke(
        "memory_find",
        {"query": "Quarterly budget"},
        context=context,
        policy=AgentPolicy(),
    )

    rows = store.list(session_id="memory-audit")
    assert [row["tool"] for row in rows] == [
        "memory_find",
        "memory_read",
        "memory_find",
    ]
    for row in rows:
        arguments = row["arguments"]
        assert set(arguments) <= MEMORY_AUDIT_ARGUMENT_KEYS
        rendered = json.dumps(arguments, ensure_ascii=False)
        assert "Quarterly budget" not in rendered
        assert "Budget note" not in rendered
        assert "1000 dollars" not in rendered
        assert ref not in rendered
        assert "iwmem1." not in rendered

    # Newest first: the denial, then the read, then the find.
    assert rows[0]["outcome"] == "denied"
    assert rows[0]["arguments"] == {}
    assert rows[1]["arguments"] == {"limit": 100, "offset": 0}
    assert rows[2]["arguments"] == {"limit": 5}


def test_memory_error_details_are_redacted(service, context, policy, monkeypatch) -> None:
    registry = build_info_tools(service, allow_memory=True)
    leaked_ref = "iwmem1.secret-ref-value"

    def explode(ref: str, **kwargs):
        raise InfoWorldError(
            "memory read failed",
            code="memory_invalid_query",
            details={
                "ref": ref,
                "query": "top secret query",
                "field": "ref",
                "entry_id": "11111111-1111-1111-1111-111111111111",
                "content": "hidden body",
                "nested": {"title": "hidden title"},
            },
        )

    monkeypatch.setattr(service.memory, "read", explode)
    result = registry.invoke(
        "memory_read", {"ref": leaked_ref}, context=context, policy=policy
    )

    assert result["ok"] is False
    assert result["error"]["code"] == "memory_invalid_query"
    assert result["error"]["details"] == {
        "field": "ref",
        "entry_id": "11111111-1111-1111-1111-111111111111",
    }
    rendered = json.dumps(result, ensure_ascii=False)
    assert leaked_ref not in rendered
    assert "top secret query" not in rendered
    assert "hidden body" not in rendered
    assert "hidden title" not in rendered


def test_memory_tool_output_is_bounded(service, context, policy) -> None:
    service.memory.upsert(
        kind="note", title="Very long note", content="y" * 4_000
    )
    registry = build_info_tools(service, allow_memory=True)
    ref = registry.invoke(
        "memory_find",
        {"query": "Very long note"},
        context=context,
        policy=policy,
    )["entries"][0]["ref"]

    result = registry.invoke(
        "memory_read",
        {"ref": ref, "limit": MAX_MEMORY_READ_LIMIT},
        context=context,
        policy=AgentPolicy(
            allowed_scopes=frozenset({"info:read", MEMORY_READ_SCOPE}),
            max_tool_output_chars=1_000,
        ),
    )
    rendered = json.dumps(result, ensure_ascii=False, indent=2)
    assert result["ok"] is True
    assert result["output_truncated"] is True
    assert len(rendered) <= 1_000
    assert len(result["content"]) < 4_000
