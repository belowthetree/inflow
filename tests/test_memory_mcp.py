"""MCP persistent-memory tools: default-deny scopes and explicit grants.

The tool layer is transport independent, so most assertions call
``InfoWorldTools`` directly; the registration shape (which tools an MCP client
can even see) is exercised through the official SDK's in-process server.
"""

from __future__ import annotations

import asyncio
import json

import pytest

from infoworld.api import ApplicationAPI
from infoworld.mcp_server import (
    MAX_MEMORY_FIND_LIMIT,
    MAX_MEMORY_READ_LIMIT,
    MEMORY_READ_SCOPE,
    MEMORY_WRITE_SCOPE,
    InfoWorldTools,
    McpPolicy,
    build_mcp_server,
)
from infoworld.storage import SCHEMA_VERSION

MEMORY_TOOL_NAMES = {
    "memory_status",
    "memory_overview",
    "memory_find",
    "memory_read",
}

INFO_TOOL_NAMES = {
    "info_search",
    "info_ask",
    "info_job_status",
    "info_get",
    "info_update",
    "info_capture",
}


@pytest.fixture
def api(tmp_path):
    instance = ApplicationAPI(tmp_path / "mcp-memory")
    try:
        yield instance
    finally:
        instance.close()


def _read_tools(api) -> InfoWorldTools:
    return InfoWorldTools(
        api, policy=McpPolicy(memory_scopes=frozenset({MEMORY_READ_SCOPE}))
    )


def _entry_ref(api) -> tuple[str, str]:
    created = api.memory_upsert(
        kind="note",
        title="Mcp memory note",
        content="Persistent memory body for MCP",
    )
    found = api.memory_find(query="Mcp memory note")
    entry = found["entries"][0]
    assert entry["entry_id"] == created["entry_id"]
    return entry["entry_id"], entry["ref"]


# ----------------------------------------------------------------------
# Policy defaults and explicit grants
# ----------------------------------------------------------------------
def test_memory_scopes_are_never_granted_by_default() -> None:
    policy = McpPolicy()
    assert policy.memory_scopes == frozenset()
    assert policy.allows_memory_read is False
    assert policy.allows_memory_write is False
    # info read stays the historical default; it must not imply memory:read.
    assert policy.allow_read is True

    read = McpPolicy(memory_scopes=frozenset({MEMORY_READ_SCOPE}))
    assert read.allows_memory_read is True
    assert read.allows_memory_write is False

    write = McpPolicy(memory_scopes=frozenset({MEMORY_WRITE_SCOPE}))
    assert write.allows_memory_read is False
    assert write.allows_memory_write is True

    with pytest.raises(ValueError):
        McpPolicy(memory_scopes=frozenset({"memory:admin"}))
    with pytest.raises(ValueError):
        McpPolicy(memory_scopes="memory:read")  # type: ignore[arg-type]


def test_info_read_does_not_imply_memory_scope(api) -> None:
    tools = InfoWorldTools(api)  # allow_read=True, memory scopes empty
    for name, call in (
        ("memory_status", lambda: tools.memory_status()),
        ("memory_overview", lambda: tools.memory_overview()),
        ("memory_find", lambda: tools.memory_find(query="anything")),
        ("memory_read", lambda: tools.memory_read("iwmem1.unknown")),
    ):
        result = call()
        assert result["ok"] is False
        assert result["error"]["code"] == "memory_scope_not_allowed"
        assert result["error"]["details"] == {
            "operation": name,
            "scope": MEMORY_READ_SCOPE,
        }

    # memory:write alone also does not unlock reads.
    write_only = InfoWorldTools(
        api, policy=McpPolicy(memory_scopes=frozenset({MEMORY_WRITE_SCOPE}))
    )
    assert write_only.memory_status()["error"]["code"] == (
        "memory_scope_not_allowed"
    )


# ----------------------------------------------------------------------
# SDK registration
# ----------------------------------------------------------------------
def test_default_server_registers_no_memory_tools(api) -> None:
    pytest.importorskip("mcp")
    server = build_mcp_server(InfoWorldTools(api))
    names = {tool.name for tool in asyncio.run(server.list_tools())}
    assert names == INFO_TOOL_NAMES
    assert names.isdisjoint(MEMORY_TOOL_NAMES)


def test_memory_read_scope_registers_the_four_read_tools(api) -> None:
    pytest.importorskip("mcp")
    tools = _read_tools(api)
    server = build_mcp_server(tools)
    listed = {tool.name: tool for tool in asyncio.run(server.list_tools())}

    assert MEMORY_TOOL_NAMES <= set(listed)
    assert INFO_TOOL_NAMES <= set(listed)
    # No memory write tool exists in this release, whatever the scope.
    for forbidden in (
        "memory_upsert",
        "memory_feedback",
        "memory_forget",
        "memory_rebuild",
        "memory_update_settings",
        "memory_request_confirmation",
    ):
        assert forbidden not in listed

    # Parameters follow the facade contract and never expose an audience.
    read_properties = set(listed["memory_read"].input_schema["properties"])
    assert read_properties == {"ref", "offset", "limit"}
    find_properties = set(listed["memory_find"].input_schema["properties"])
    assert find_properties == {"query", "kind", "status", "intent", "limit", "cursor"}
    overview_properties = set(
        listed["memory_overview"].input_schema["properties"]
    )
    assert overview_properties == {"read_mode", "as_of"}
    assert listed["memory_status"].input_schema.get("properties", {}) == {}
    assert "audience" not in (
        read_properties | find_properties | overview_properties
    )


def test_memory_write_scope_registers_no_write_tools(api) -> None:
    pytest.importorskip("mcp")
    tools = InfoWorldTools(
        api, policy=McpPolicy(memory_scopes=frozenset({MEMORY_WRITE_SCOPE}))
    )
    names = {tool.name for tool in asyncio.run(build_mcp_server(tools).list_tools())}
    assert names == INFO_TOOL_NAMES
    # The denial path stays explicit data rather than a silent grant.
    denied = tools.memory_find(query="anything")
    assert denied["ok"] is False
    assert denied["error"]["code"] == "memory_scope_not_allowed"


# ----------------------------------------------------------------------
# Tool behaviour
# ----------------------------------------------------------------------
def test_memory_status_and_overview_are_stable_shapes(api) -> None:
    tools = _read_tools(api)

    status = tools.memory_status()
    assert status["ok"] is True
    assert status["schema_version"] == SCHEMA_VERSION
    assert status["collection"]["enabled"] is False
    assert "outbox" in status and "snapshots" in status and "counts" in status
    # No content, refs, or local paths in the aggregate status.
    rendered = json.dumps(status, ensure_ascii=False)
    assert "iwmem1." not in rendered
    assert api.data_directory.as_posix() not in rendered

    snapshot = tools.memory_overview()
    assert snapshot["ok"] is True
    assert snapshot["read_mode"] == "snapshot"
    assert snapshot["state"] == "bootstrap"
    assert snapshot["coverage"]["state"] == "partial"

    live = tools.memory_overview(read_mode="live")
    assert live["ok"] is True
    assert live["read_mode"] == "live"
    assert live["composition"]["totals"]["item_count"] == 0
    assert live["audience"] == "local"

    invalid = tools.memory_overview(read_mode="cloud")
    assert invalid["ok"] is False
    assert invalid["error"]["code"] == "validation_error"
    assert invalid["error"]["details"]["field"] == "read_mode"


def test_memory_find_and_read_round_trip(api) -> None:
    entry_id, ref = _entry_ref(api)
    tools = _read_tools(api)

    found = tools.memory_find(query="Mcp memory note")
    assert found["ok"] is True
    assert found["count"] == 1
    assert found["audience"] == "local"
    entry = found["entries"][0]
    assert entry["entry_id"] == entry_id
    assert entry["ref"] == ref
    assert entry["status"] == "active"
    assert entry["kind"] == "note"
    assert entry["title"] == "Mcp memory note"
    # find must not ship the body; memory_read is the only content path.
    assert "content" not in entry

    assert tools.memory_find(kind="preference")["count"] == 0
    assert tools.memory_find(status="active")["count"] == 1

    read = tools.memory_read(ref)
    assert read["ok"] is True
    assert read["ref"] == ref
    assert read["current"] is True
    assert read["revision"] == 1
    assert read["offset"] == 0
    assert read["next_offset"] is None
    assert read["content"] == "Persistent memory body for MCP"
    assert read["entry"]["entry_id"] == entry_id
    assert read["entry"]["content_length"] == len(
        "Persistent memory body for MCP"
    )
    assert "content" not in read["entry"]
    assert read["audience"] == "local"

    page = tools.memory_read(ref, offset=11, limit=6)
    assert page["content"] == "memory"
    assert page["next_offset"] == 17

    # SDK call path returns the same structured envelope.
    pytest.importorskip("mcp")
    server = build_mcp_server(tools)
    sdk_found = asyncio.run(server.call_tool("memory_find", {"query": "Mcp"}))
    assert sdk_found.is_error is False
    assert sdk_found.structured_content["ok"] is True
    sdk_read = asyncio.run(server.call_tool("memory_read", {"ref": ref}))
    assert sdk_read.structured_content["content"] == (
        "Persistent memory body for MCP"
    )


def test_memory_tool_bounds_and_errors_are_structured(api) -> None:
    _, ref = _entry_ref(api)
    tools = _read_tools(api)

    for limit in (0, -1, MAX_MEMORY_FIND_LIMIT + 1):
        result = tools.memory_find(limit=limit)
        assert result["ok"] is False
        assert result["error"]["code"] == "validation_error"
        assert result["error"]["details"]["field"] == "limit"

    for limit in (0, -5, MAX_MEMORY_READ_LIMIT + 1):
        result = tools.memory_read(ref, limit=limit)
        assert result["ok"] is False
        assert result["error"]["code"] == "validation_error"
        assert result["error"]["details"]["field"] == "limit"

    for offset in (-1, 1_000_001):
        result = tools.memory_read(ref, offset=offset)
        assert result["ok"] is False
        assert result["error"]["code"] == "validation_error"
        assert result["error"]["details"]["field"] == "offset"

    assert tools.memory_find(limit="ten")["error"]["code"] == "validation_error"  # type: ignore[arg-type]
    assert tools.memory_read("")["error"]["details"]["field"] == "ref"
    assert tools.memory_read("not-a-ref")["error"]["code"] in {
        "memory_invalid_ref",
        "validation_error",
    }
    assert tools.memory_read("iwmem1.unknown")["error"]["code"] == (
        "memory_invalid_ref"
    )

    # Bounds at the documented maxima are accepted.
    assert tools.memory_find(limit=MAX_MEMORY_FIND_LIMIT)["ok"] is True
    assert tools.memory_read(ref, limit=MAX_MEMORY_READ_LIMIT)["ok"] is True


def test_memory_read_output_stays_within_the_output_budget(api) -> None:
    created = api.memory_upsert(
        kind="note", title="Long memory", content="x" * 4_000
    )
    ref = api.memory_find(query="Long memory")["entries"][0]["ref"]
    assert created["entry_id"]

    tools = InfoWorldTools(
        api,
        policy=McpPolicy(
            memory_scopes=frozenset({MEMORY_READ_SCOPE}),
            max_output_chars=800,
        ),
    )
    result = tools.memory_read(ref, limit=MAX_MEMORY_READ_LIMIT)
    serialized = json.dumps(result, ensure_ascii=False, indent=2)
    assert result["ok"] is True
    assert len(serialized) <= 800
    assert result["output_truncated"] is True
    assert result["content_truncated"] is True
    assert len(result["content"]) < 4_000


def test_memory_status_payload_drops_free_text_job_errors() -> None:
    from infoworld.mcp_server import _memory_status_payload

    payload = {
        "counts": {"entries": 0},
        "jobs": {
            "memory_rebuild": {
                "queued": 0,
                "failed": 1,
                "latest": {
                    "error_code": "memory_invalid_query",
                    "error_message": "boom C:\\Users\\someone\\data",
                },
            }
        },
    }
    cleaned = _memory_status_payload(payload)
    assert cleaned["counts"] == {"entries": 0}
    assert cleaned["jobs"]["memory_rebuild"]["latest"] == {
        "error_code": "memory_invalid_query"
    }
    # The caller's payload is copied, never mutated.
    assert payload["jobs"]["memory_rebuild"]["latest"]["error_message"]


def test_memory_tool_errors_do_not_leak_internals(api, monkeypatch) -> None:
    tools = _read_tools(api)

    def explode(*args, **kwargs):
        raise RuntimeError("boom C:/secret/path")

    monkeypatch.setattr(api, "memory_find", explode)
    result = tools.memory_find(query="anything")
    rendered = json.dumps(result)
    assert result["error"]["code"] == "internal_error"
    assert "boom" not in rendered
    assert "C:/secret/path" not in rendered
    assert "Traceback" not in rendered
