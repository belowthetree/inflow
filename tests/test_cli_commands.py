"""CLI adapter tests.  Every test uses an isolated temporary data directory."""

from __future__ import annotations

import io
import json

from infoworld.cli import (
    EXIT_ERROR,
    EXIT_INPUT,
    EXIT_NOT_FOUND,
    EXIT_POLICY,
    EXIT_USAGE,
    main,
)


def _json_out(capsys):
    captured = capsys.readouterr()
    return captured, json.loads(captured.out)


def test_add_text_show_search_list_json(tmp_path, capsys) -> None:
    data_dir = tmp_path / "cli-data"
    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "--json",
            "add-text",
            "Hello CLI",
            "--title",
            "CLI Note",
        ]
    )
    assert rc == 0
    captured, payload = _json_out(capsys)
    assert captured.err == ""
    assert payload["ok"] is True
    item_id = payload["data"]["item_id"]
    assert payload["data"]["item"]["title"] == "CLI Note"

    assert main(["--data-dir", str(data_dir), "--json", "show", item_id]) == 0
    captured, shown = _json_out(capsys)
    assert captured.err == ""
    assert shown["data"]["id"] == item_id
    assert shown["data"]["documents"][0]["canonical_text"] == "Hello CLI"

    assert (
        main(["--data-dir", str(data_dir), "--json", "search", "Hello"])
        == 0
    )
    _, found = _json_out(capsys)
    assert found["data"]["count"] == 1
    assert found["data"]["results"][0]["item_id"] == item_id

    assert main(["--data-dir", str(data_dir), "--json", "list"]) == 0
    _, listed = _json_out(capsys)
    assert listed["data"]["count"] == 1
    assert listed["data"]["items"][0]["id"] == item_id


def test_subcommand_level_common_options(tmp_path, capsys) -> None:
    data_dir = tmp_path / "sub-level"
    rc = main(
        ["add-text", "--data-dir", str(data_dir), "--json", "sub option"]
    )
    assert rc == 0
    captured = capsys.readouterr()
    assert json.loads(captured.out)["ok"] is True

    rc = main(["list", "--data-dir", str(data_dir), "--json"])
    assert rc == 0
    assert json.loads(capsys.readouterr().out)["data"]["count"] == 1


def test_reopen_via_separate_invocations(tmp_path, capsys) -> None:
    data_dir = tmp_path / "reopen"
    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "add-text",
                "persist me",
                "--title",
                "Persist",
            ]
        )
        == 0
    )
    item_id = json.loads(capsys.readouterr().out)["data"]["item_id"]

    assert main(["--data-dir", str(data_dir), "--json", "show", item_id]) == 0
    assert json.loads(capsys.readouterr().out)["data"]["title"] == "Persist"


def test_add_file_managed_and_reference(tmp_path, capsys) -> None:
    source = tmp_path / "sample.txt"
    source.write_text("sample body", encoding="utf-8")
    data_dir = tmp_path / "files"

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "add",
                str(source),
                "--title",
                "Managed",
            ]
        )
        == 0
    )
    managed = json.loads(capsys.readouterr().out)["data"]
    assert managed["item"]["primary_type"] == "document"

    assert main(["--data-dir", str(data_dir), "--json", "show", managed["item_id"]]) == 0
    shown = json.loads(capsys.readouterr().out)["data"]
    assert shown["assets"][0]["storage_mode"] == "managed"

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "add",
                str(source),
                "--mode",
                "reference",
                "--title",
                "Reference",
            ]
        )
        == 0
    )
    reference = json.loads(capsys.readouterr().out)["data"]
    assert main(["--data-dir", str(data_dir), "--json", "show", reference["item_id"]]) == 0
    shown = json.loads(capsys.readouterr().out)["data"]
    assert shown["assets"][0]["storage_mode"] == "reference"


def test_add_url_and_stdin_text(tmp_path, capsys, monkeypatch) -> None:
    data_dir = tmp_path / "url-stdin"
    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "--json",
                "add-url",
                "https://example.com/a",
                "--title",
                "Example",
            ]
        )
        == 0
    )
    url_payload = json.loads(capsys.readouterr().out)["data"]
    assert url_payload["item"]["primary_type"] == "webpage"

    monkeypatch.setattr("sys.stdin", io.StringIO("stdin body"))
    assert (
        main(["--data-dir", str(data_dir), "--json", "add-text", "-"])
        == 0
    )
    stdin_payload = json.loads(capsys.readouterr().out)["data"]
    assert stdin_payload["item"]["title"] == "stdin body"


def test_human_output_goes_to_stdout(tmp_path, capsys) -> None:
    data_dir = tmp_path / "human"
    rc = main(["--data-dir", str(data_dir), "add-text", "human output"])
    captured = capsys.readouterr()
    assert rc == 0
    assert "Captured" in captured.out
    assert captured.err == ""


def test_error_exit_codes_and_stderr(tmp_path, capsys) -> None:
    data_dir = tmp_path / "errors"

    rc = main(["--data-dir", str(data_dir), "--json", "show", "not-a-uuid"])
    captured = capsys.readouterr()
    assert rc == EXIT_INPUT
    assert captured.out == ""
    error = json.loads(captured.err)
    assert error["ok"] is False
    assert error["error"]["code"] == "validation_error"

    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "show",
            "00000000-0000-0000-0000-000000000000",
        ]
    )
    captured = capsys.readouterr()
    assert rc == EXIT_NOT_FOUND
    assert captured.out == ""
    assert "item_not_found" in captured.err

    rc = main(["--data-dir", str(data_dir), "search", "   "])
    captured = capsys.readouterr()
    assert rc == EXIT_INPUT
    assert "invalid_query" in captured.err

    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "add-text",
            "secret",
            "--security-level",
            "secret",
        ]
    )
    captured = capsys.readouterr()
    assert rc == EXIT_POLICY
    assert "secret_not_supported" in captured.err

    rc = main(["--data-dir", str(data_dir), "--json", "no-such-command"])
    captured = capsys.readouterr()
    assert rc == EXIT_USAGE
    assert json.loads(captured.err)["error"]["code"] == "usage_error"

    rc = main(["--data-dir", str(data_dir), "mcp", "serve"])
    captured = capsys.readouterr()
    assert rc == EXIT_USAGE
    assert "stdio" in captured.err


def test_special_characters_json_round_trip(tmp_path, capsys) -> None:
    data_dir = tmp_path / "unicode"
    text = "标题 \"quoted\" \\backslash\\ 🚀\n第二行"
    assert main(["--data-dir", str(data_dir), "--json", "add-text", text]) == 0
    captured = capsys.readouterr()
    payload = json.loads(captured.out)
    assert payload["data"]["item"]["title"].startswith("标题")

    assert main(["--data-dir", str(data_dir), "--json", "search", "标题"]) == 0
    found = json.loads(capsys.readouterr().out)
    assert found["data"]["count"] == 1


def test_environment_data_dir_override(tmp_path, capsys, monkeypatch) -> None:
    data_dir = tmp_path / "from-env"
    monkeypatch.setenv("INFOWORLD_DATA_DIR", str(data_dir))
    assert main(["--json", "add-text", "env payload"]) == 0
    assert json.loads(capsys.readouterr().out)["ok"] is True
    assert (data_dir / "infoworld.db").exists()


def test_invalid_limit_and_unknown_type(tmp_path, capsys) -> None:
    data_dir = tmp_path / "bad-input"
    rc = main(["--data-dir", str(data_dir), "list", "--limit", "0"])
    captured = capsys.readouterr()
    assert rc == EXIT_INPUT
    assert "validation_error" in captured.err

    rc = main(
        [
            "--data-dir",
            str(data_dir),
            "add-text",
            "note",
            "--type",
            "not-a-type",
        ]
    )
    captured = capsys.readouterr()
    assert rc == EXIT_INPUT
    assert "validation_error" in captured.err


def test_missing_file_is_input_error(tmp_path, capsys) -> None:
    data_dir = tmp_path / "missing-file"
    rc = main(
        ["--data-dir", str(data_dir), "--json", "add", str(tmp_path / "nope.txt")]
    )
    captured = capsys.readouterr()
    assert rc == EXIT_INPUT
    error = json.loads(captured.err)
    assert error["error"]["code"] == "validation_error"


def test_data_directory_failure_is_generic_error(tmp_path, capsys) -> None:
    # A directory path that is actually a file cannot be used as a data root.
    blocker = tmp_path / "blocker"
    blocker.write_text("x", encoding="utf-8")
    rc = main(["--data-dir", str(blocker), "add-text", "x"])
    captured = capsys.readouterr()
    assert rc == EXIT_ERROR
    assert captured.out == ""
    assert "error" in captured.err.lower()


def test_mcp_serve_permission_flags(tmp_path, monkeypatch) -> None:
    from infoworld import mcp_server

    seen = {}

    def fake_run(api, policy):
        seen["api"] = api
        seen["policy"] = policy

    monkeypatch.setattr(mcp_server, "run_stdio", fake_run)
    monkeypatch.delenv("INFOWORLD_MCP_ALLOW_WRITE", raising=False)
    data_dir = tmp_path / "mcp-policy"

    assert main(["--data-dir", str(data_dir), "mcp", "serve", "--stdio"]) == 0
    assert seen["policy"].allow_read is True
    assert seen["policy"].allow_write is False

    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "mcp",
                "serve",
                "--stdio",
                "--allow-write",
                "--no-read",
                "--max-output-chars",
                "2048",
            ]
        )
        == 0
    )
    assert seen["policy"].allow_read is False
    assert seen["policy"].allow_write is True
    assert seen["policy"].max_output_chars == 2048

    monkeypatch.setenv("INFOWORLD_MCP_ALLOW_WRITE", "1")
    assert main(["--data-dir", str(data_dir), "mcp", "serve", "--stdio"]) == 0
    assert seen["policy"].allow_write is True


def test_index_status_and_rebuild_are_json_safe(tmp_path, capsys) -> None:
    data_dir = tmp_path / "index-cli"
    assert (
        main(
            [
                "--data-dir",
                str(data_dir),
                "add-text",
                "索引 CLI 正文 uniqueindexword",
                "--title",
                "索引命令",
            ]
        )
        == 0
    )
    capsys.readouterr()

    assert (
        main(["--data-dir", str(data_dir), "--json", "index", "status"]) == 0
    )
    _, status = _json_out(capsys)
    assert status["data"]["active_generation"] == 1
    assert status["data"]["chunk_count"] >= 1
    assert status["data"]["status"] == "ready"

    assert (
        main(["--data-dir", str(data_dir), "--json", "index", "rebuild"]) == 0
    )
    _, rebuilt = _json_out(capsys)
    assert rebuilt["data"]["active_generation"] == 2
    assert rebuilt["data"]["document_count"] == 1


def test_cancel_cli_marks_a_queued_file_job(tmp_path, capsys) -> None:
    data_dir = tmp_path / "cancel-cli"
    source = tmp_path / "queued.txt"
    source.write_text("queued body", encoding="utf-8")

    assert (
        main(["--data-dir", str(data_dir), "--json", "add", str(source)]) == 0
    )
    _, captured = _json_out(capsys)
    job_id = captured["data"]["job_id"]
    assert job_id

    assert (
        main(["--data-dir", str(data_dir), "--json", "cancel", job_id]) == 0
    )
    _, cancelled = _json_out(capsys)
    assert cancelled["data"]["status"] == "cancelled"
    assert cancelled["data"]["id"] == job_id
