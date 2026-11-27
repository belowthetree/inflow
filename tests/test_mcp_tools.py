"""Tests for the MCP tool layer, permissions, errors, and output limits.

The tool implementations are transport-independent, so these tests do not need
a real external agent.  An in-process registration/call test exercises the
official MCP SDK; a full stdio client/server round-trip is intentionally not
started here.
"""

from __future__ import annotations

import asyncio
import inspect
import json

import pytest

from infoworld.api import ApplicationAPI
from infoworld.mcp_server import (
    InfoWorldTools,
    McpPolicy,
    build_mcp_server,
)


@pytest.fixture
def api(tmp_path):
    instance = ApplicationAPI(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


def _error_code(payload):
    assert payload["ok"] is False
    return payload["error"]["code"]


def test_write_is_denied_by_default(api) -> None:
    tools = InfoWorldTools(api)
    assert tools.policy.allow_write is False
    assert tools.policy.allow_read is True

    denied = tools.info_capture(text="must not be written")
    assert _error_code(denied) == "write_not_allowed"
    assert denied["error"]["details"]["operation"] == "info_capture"
    assert api.list()["count"] == 0


def test_explicit_write_allows_text_and_url_only(api) -> None:
    tools = InfoWorldTools(api, policy=McpPolicy(allow_write=True))

    text_result = tools.info_capture(text="hello MCP", title="MCP Note")
    assert text_result["ok"] is True
    assert text_result["captured"] == "text"
    assert text_result["sources"][0]["kind"] == "text"

    url_result = tools.info_capture(url="https://example.com/page")
    assert url_result["ok"] is True
    assert url_result["captured"] == "url"
    assert url_result["sources"][0]["kind"] == "url"

    assert api.list()["count"] == 2
    # The capture signature deliberately has no file/SQL/shell/delete knobs.
    parameters = set(inspect.signature(tools.info_capture).parameters)
    assert parameters == {"text", "url", "title", "security_level"}
    for forbidden in ("path", "command", "sql", "delete", "file"):
        assert forbidden not in parameters


def test_read_tools_return_item_id_and_source_locator(api) -> None:
    writer = InfoWorldTools(api, policy=McpPolicy(allow_write=True))
    captured = writer.info_capture(
        text="readable alpha body", title="Read Alpha"
    )
    item_id = captured["item_id"]

    reader = InfoWorldTools(api)
    found = reader.info_search("alpha")
    assert found["ok"] is True
    assert found["count"] == 1
    hit = found["results"][0]
    assert hit["item_id"] == item_id
    assert hit["sources"][0]["kind"] == "text"
    assert hit["sources"][0]["uri"].startswith("inline:")

    detail = reader.info_get(item_id)
    assert detail["ok"] is True
    assert detail["item_id"] == item_id
    assert detail["item"]["title"] == "Read Alpha"
    assert detail["item"]["format"] == "text"
    assert detail["sources"][0]["uri"].startswith("inline:")
    assert detail["document"]["text"] == "readable alpha body"
    assert detail["document"]["text_truncated"] is False

    metadata_only = reader.info_get(item_id, include_text=False)
    assert metadata_only["document"]["text"] == ""
    assert metadata_only["document"]["text_truncated"] is False


def test_read_can_be_disabled(api) -> None:
    tools = InfoWorldTools(api, policy=McpPolicy(allow_read=False))
    assert _error_code(tools.info_search("anything")) == "read_not_allowed"
    assert _error_code(tools.info_get("00000000-0000-0000-0000-000000000000")) == "read_not_allowed"


def test_secret_capture_is_rejected(api) -> None:
    tools = InfoWorldTools(api, policy=McpPolicy(allow_write=True))
    rejected = tools.info_capture(text="password", security_level="secret")
    assert _error_code(rejected) == "secret_not_supported"
    assert api.list()["count"] == 0

    private = tools.info_capture(text="private note", security_level="private")
    assert private["ok"] is True
    assert private["item"]["security_level"] == "private"


def test_secret_read_is_rejected() -> None:
    class SecretAPI:
        @staticmethod
        def error_response(error, *, operation=None):
            return ApplicationAPI.error_response(error, operation=operation)

        def get(self, item_id):
            return {
                "id": item_id,
                "security_level": "secret",
                "documents": [],
                "sources": [],
                "assets": [],
            }

    tools = InfoWorldTools(SecretAPI())  # type: ignore[arg-type]
    result = tools.info_get("00000000-0000-0000-0000-000000000000")
    assert _error_code(result) == "secret_not_supported"


@pytest.mark.parametrize(
    "kwargs",
    [
        {},
        {"text": "x", "url": "https://example.com"},
        {"text": ""},
        {"url": ""},
        {"url": "ftp://example.com/file"},
        {"url": "https://user:password@example.com/"},
    ],
)
def test_invalid_capture_inputs_are_structured(api, kwargs) -> None:
    tools = InfoWorldTools(api, policy=McpPolicy(allow_write=True))
    result = tools.info_capture(**kwargs)
    assert result["ok"] is False
    assert result["error"]["code"] in {
        "validation_error",
        "invalid_url",
    }


def test_invalid_read_inputs_are_structured(api) -> None:
    tools = InfoWorldTools(api)
    assert _error_code(tools.info_search("alpha", limit=0)) == "validation_error"
    assert _error_code(tools.info_search("alpha", limit=21)) == "validation_error"
    assert _error_code(tools.info_search("alpha", limit="ten")) == "validation_error"  # type: ignore[arg-type]
    assert _error_code(tools.info_search("")) == "invalid_query"
    assert _error_code(tools.info_search("alpha", item_type="bogus")) == "validation_error"
    assert _error_code(tools.info_get("not-a-uuid")) == "validation_error"
    assert _error_code(tools.info_get("00000000-0000-0000-0000-000000000000")) == "item_not_found"


def test_output_size_limit_for_get(api) -> None:
    tools = InfoWorldTools(
        api,
        policy=McpPolicy(allow_write=True, max_output_chars=700),
    )
    captured = tools.info_capture(text="x" * 5000)
    result = tools.info_get(captured["item_id"])
    serialized = json.dumps(result, ensure_ascii=False, indent=2)

    assert result["ok"] is True
    assert len(serialized) <= 700
    assert result["output_truncated"] is True
    assert "document" in result
    assert result["document"]["text_truncated"] is True
    assert len(result["document"]["text"]) < 5000


def test_output_size_limit_for_search(api) -> None:
    tools = InfoWorldTools(
        api,
        policy=McpPolicy(allow_write=True, max_output_chars=1000),
    )
    for index in range(8):
        tools.info_capture(text=f"needle {index} " + "y" * 600)

    result = tools.info_search("needle", limit=8)
    serialized = json.dumps(result, ensure_ascii=False, indent=2)
    assert result["ok"] is True
    assert len(serialized) <= 1000
    assert result["output_truncated"] is True
    assert result["count"] >= 1
    assert len(result["results"]) <= 8


def test_max_text_chars_is_bounded(api) -> None:
    tools = InfoWorldTools(
        api,
        policy=McpPolicy(allow_write=True, max_text_chars=20),
    )
    captured = tools.info_capture(text="abcdefghijklmnopqrstuvwxyz")
    result = tools.info_get(captured["item_id"], max_text_chars=100)
    assert result["document"]["text"] == "abcdefghijklmnopqrst"
    assert result["document"]["text_truncated"] is True
    assert _error_code(tools.info_get(captured["item_id"], max_text_chars=-1)) == "validation_error"


def test_internal_errors_do_not_leak(api, monkeypatch) -> None:
    tools = InfoWorldTools(api)

    def explode(*args, **kwargs):
        raise RuntimeError("boom C:/secret/path")

    monkeypatch.setattr(api, "search_hybrid", explode)
    result = tools.info_search("alpha")
    rendered = json.dumps(result)
    assert result["error"]["code"] == "internal_error"
    assert "boom" not in rendered
    assert "C:/secret/path" not in rendered
    assert "Traceback" not in rendered


def test_mcp_sdk_registration_and_calls(api) -> None:
    pytest.importorskip("mcp")
    tools = InfoWorldTools(api, policy=McpPolicy(allow_write=True))
    tools.info_capture(text="sdk registered note")
    server = build_mcp_server(tools)

    async def scenario():
        listed = await server.list_tools()
        names = {tool.name for tool in listed}
        search = await server.call_tool(
            "info_search", {"query": "registered"}
        )
        get = await server.call_tool(
            "info_get",
            {"item_id": tools.info_search("registered")["results"][0]["item_id"]},
        )
        capture_allowed = await server.call_tool(
            "info_capture", {"text": "another note"}
        )
        return names, search, get, capture_allowed

    names, search, get, capture_allowed = asyncio.run(scenario())
    assert names == {
        "info_search",
        "info_ask",
        "info_job_status",
        "info_get",
        "info_update",
        "info_capture",
    }
    assert search.is_error is False
    assert search.structured_content["ok"] is True
    assert search.structured_content["results"][0]["item_id"]
    assert get.structured_content["ok"] is True
    assert capture_allowed.structured_content["ok"] is True

    listed = asyncio.run(server.list_tools())
    capture_tool = next(tool for tool in listed if tool.name == "info_capture")
    properties = set(capture_tool.input_schema.get("properties", {}))
    assert properties == {"text", "url", "title", "security_level"}
    assert not properties & {"path", "command", "sql", "delete", "file"}

    read_only_server = build_mcp_server(InfoWorldTools(api))
    denied = asyncio.run(
        read_only_server.call_tool("info_capture", {"text": "denied"})
    )
    assert denied.structured_content["ok"] is False
    assert denied.structured_content["error"]["code"] == "write_not_allowed"
