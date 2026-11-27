"""CLI coverage for the RAG / Agent / vector-index entry points.

These tests exercise the real ``infoworld`` CLI adapter against a temporary
data directory; no resident core or network is involved.
"""

from __future__ import annotations

import json

from infoworld.cli import EXIT_INPUT, main


def _data_json(capsys, data_dir, *argv: str):
    code = main(["--data-dir", str(data_dir), "--json", *argv])
    captured = capsys.readouterr()
    assert code == 0, captured.err
    return json.loads(captured.out)["data"]


def test_cli_hybrid_search_and_offline_ask(tmp_path, capsys) -> None:
    data_dir = tmp_path / "data"
    captured = _data_json(
        capsys,
        data_dir,
        "add-text",
        "项目预算由财务部门在季度评审会上确认，向量检索使用 RRF 融合。",
        "--title",
        "预算与检索",
    )
    item_id = captured["item_id"]

    found = _data_json(capsys, data_dir, "search", "预算", "--mode", "hybrid")
    assert found["mode"] == "hybrid"
    assert found["count"] >= 1
    assert found["results"][0]["item_id"] == item_id
    assert found["channels"]["vector"] >= 1

    answer = _data_json(capsys, data_dir, "ask", "预算由谁确认？")
    assert answer["status"] == "answered"
    assert answer["mode"] == "extractive"
    assert "[1]" in answer["answer"]
    assert answer["citations"][0]["item_id"] == item_id

    no_answer = _data_json(
        capsys, data_dir, "ask", "完全不相关的量子色动力学问题"
    )
    assert no_answer["status"] == "no_answer"
    assert no_answer["citations"] == []


def test_cli_rag_commands_and_agent_plan(tmp_path, capsys) -> None:
    data_dir = tmp_path / "data"
    _data_json(
        capsys,
        data_dir,
        "add-text",
        "向量检索与全文检索使用 RRF 融合，预算需要确认。",
        "--title",
        "RAG 方案",
    )

    status = _data_json(capsys, data_dir, "rag", "status")
    assert status["embedding"]["provider"] == "local_hashing"
    assert status["embedding"]["available"] is True
    assert status["vector_index"]["usable"] is True
    assert '"api_key"' not in json.dumps(status)

    rebuilt = _data_json(capsys, data_dir, "index", "vectors")
    assert rebuilt["generation"] >= 1
    assert rebuilt["chunk_count"] >= 1

    pending = _data_json(capsys, data_dir, "index", "pending")
    assert pending["embedded_chunks"] == 0
    assert pending["pending_items"] == []

    agent = _data_json(
        capsys,
        data_dir,
        "agent",
        "ask",
        "预算需要确认吗？",
        "--mode",
        "deterministic",
        "--session-id",
        "cli-session",
    )
    assert agent["mode"] == "deterministic"
    assert agent["status"] == "answered"
    assert agent["steps"] == 2
    assert [step["name"] for step in agent["tool_trace"]] == [
        "info_search",
        "info_ask",
    ]

    audit = _data_json(
        capsys, data_dir, "agent", "audit", "--session-id", "cli-session"
    )
    assert audit["count"] >= 2
    assert {entry["tool"] for entry in audit["entries"]} == {
        "info_search",
        "info_ask",
    }


def test_cli_rag_configure_switches_embedding_dimensions(tmp_path, capsys) -> None:
    data_dir = tmp_path / "data"
    _data_json(capsys, data_dir, "add-text", "配置切换向量维度测试。", "--title", "配置")
    configured = _data_json(
        capsys,
        data_dir,
        "rag",
        "configure",
        "--embedding-dimensions",
        "128",
    )
    assert configured["settings"]["embedding"]["dimensions"] == 128
    assert configured["vector_index"]["dimensions"] == 128
    assert configured["vector_index"]["usable"] is True


def test_cli_search_rejects_empty_query(tmp_path, capsys) -> None:
    data_dir = tmp_path / "data"
    code = main(["--data-dir", str(data_dir), "search", "   "])
    captured = capsys.readouterr()
    assert code == EXIT_INPUT
    assert "invalid_query" in captured.err
