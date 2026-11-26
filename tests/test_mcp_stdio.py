"""Low-cost end-to-end MCP stdio test using the official SDK client.

This starts a real child process running ``infoworld.mcp_server.serve_stdio``
and talks to it through the MCP stdio transport.  It does not involve any
external agent or network access.
"""

from __future__ import annotations

import asyncio
import json
import os
import sys
from pathlib import Path

import pytest


def test_stdio_round_trip(tmp_path) -> None:
    pytest.importorskip("mcp")
    from mcp.client.session import ClientSession
    from mcp.client.stdio import StdioServerParameters, stdio_client

    data_dir = (tmp_path / "stdio-data").as_posix()
    script = (
        "from infoworld.mcp_server import McpPolicy, serve_stdio\n"
        f"serve_stdio({data_dir!r}, "
        "policy=McpPolicy(allow_write=True, max_output_chars=4096))\n"
    )
    source_root = Path(__file__).resolve().parents[1] / "src"
    env = dict(os.environ)
    env["PYTHONPATH"] = str(source_root) + os.pathsep + env.get(
        "PYTHONPATH", ""
    )
    env.setdefault("PYTHONIOENCODING", "utf-8")
    params = StdioServerParameters(
        command=sys.executable,
        args=["-c", script],
        env=env,
    )

    async def scenario():
        async with stdio_client(params) as (read_stream, write_stream):
            async with ClientSession(read_stream, write_stream) as session:
                await session.initialize()
                listed = await session.list_tools()
                capture = await session.call_tool(
                    "info_capture", {"text": "stdio round trip"}
                )
                search = await session.call_tool(
                    "info_search", {"query": "stdio"}
                )
                item_id = capture.structured_content["item_id"]
                detail = await session.call_tool(
                    "info_get", {"item_id": item_id}
                )
                return listed, capture, search, detail

    listed, capture, search, detail = asyncio.run(
        asyncio.wait_for(scenario(), timeout=30)
    )

    assert {tool.name for tool in listed.tools} == {
        "info_search",
        "info_get",
        "info_capture",
    }
    assert capture.is_error is False
    assert capture.structured_content["ok"] is True
    assert capture.structured_content["captured"] == "text"
    assert capture.structured_content["item_id"]

    assert search.structured_content["ok"] is True
    assert search.structured_content["count"] == 1
    assert search.structured_content["results"][0]["item_id"] == capture.structured_content["item_id"]

    assert detail.structured_content["ok"] is True
    assert detail.structured_content["document"]["text"] == "stdio round trip"

    payload = json.dumps(
        search.structured_content, ensure_ascii=False, indent=2
    )
    assert json.loads(payload) == search.structured_content
