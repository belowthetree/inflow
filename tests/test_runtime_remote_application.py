"""CLI/MCP must reuse a running core instead of opening another database."""

from __future__ import annotations

import json
import threading
import time
import uuid
from pathlib import Path

from infoworld import cli
from infoworld.api import ApplicationAPI
from infoworld.cli import EXIT_NOT_FOUND, EXIT_OK
from infoworld.ipc.application import RemoteApplicationAPI
from infoworld.ipc.client import CoreClient
from infoworld.mcp_server import InfoWorldTools
from infoworld.runtime.core import CoreService


def _wait_until(predicate, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError("condition was not met before the deadline")


def test_cli_and_mcp_reuse_resident_core(tmp_path: Path, capsys, monkeypatch) -> None:
    data_dir = tmp_path / "data"
    service = CoreService(
        data_dir,
        pipe_name=rf"\\.\pipe\infoworld-{uuid.uuid4().hex[:16]}",
        worker_interval=0.05,
    )
    thread = threading.Thread(target=service.serve_forever, daemon=True)
    thread.start()
    try:
        _wait_until(lambda: service.started)
        client = CoreClient.from_data_dir(str(data_dir))

        real_api = ApplicationAPI

        class ForbiddenLocalAPI:
            error_response = staticmethod(real_api.error_response)

            def __init__(self, *args, **kwargs):
                raise AssertionError("CLI bypassed the resident core")

        monkeypatch.setattr(cli, "ApplicationAPI", ForbiddenLocalAPI)

        assert (
            cli.main(
                [
                    "--data-dir",
                    str(data_dir),
                    "--json",
                    "add-text",
                    "remote cli note",
                ]
            )
            == EXIT_OK
        )
        note = json.loads(capsys.readouterr().out)["data"]
        assert note["item_id"]

        assert (
            cli.main(["--data-dir", str(data_dir), "--json", "search", "remote"])
            == EXIT_OK
        )
        found = json.loads(capsys.readouterr().out)["data"]
        assert found["results"][0]["item_id"] == note["item_id"]

        remote_api = RemoteApplicationAPI(client, data_dir)
        remote_list = remote_api.list_details(limit=5)
        assert remote_list["items"]
        assert any(item["documents"] for item in remote_list["items"])
        remote_search = remote_api.search_details("remote")
        assert remote_search["items"][0]["id"] == note["item_id"]
        assert remote_search["items"][0]["documents"][0][
            "canonical_text"
        ] == "remote cli note"

        settings = remote_api.get_parsing_settings()
        assert settings["ocr_engine"] == "auto"
        updated = remote_api.update_parsing_settings({"ocr_engine": "off"})
        assert updated["ocr_engine"] == "off"
        parsing = remote_api.parsing_status()
        assert parsing["ocr"]["available"] is False
        assert parsing["ocr"]["engine"] == "null"

        source = tmp_path / "remote.txt"
        source.write_text("remote background parse token", encoding="utf-8")
        assert (
            cli.main(["--data-dir", str(data_dir), "--json", "add", str(source)])
            == EXIT_OK
        )
        file_capture = json.loads(capsys.readouterr().out)["data"]

        def parsed() -> bool:
            job = client.request("get_job", {"job_id": file_capture["job_id"]})
            return job["status"] == "succeeded"

        _wait_until(parsed)

        status = client.request("core.status", {})
        assert status["jobs"]["succeeded"] >= 1
        assert status["jobs"]["truncated"] is False
        listed_jobs = client.request("list_jobs", {})
        assert sum(
            int(status["jobs"][name])
            for name in (
                "queued",
                "running",
                "retry_wait",
                "succeeded",
                "failed",
                "cancelled",
            )
        ) == listed_jobs["count"]
        assert (
            cli.main(
                ["--data-dir", str(data_dir), "--json", "search", "background"]
            )
            == EXIT_OK
        )
        parsed_results = json.loads(capsys.readouterr().out)["data"]
        assert parsed_results["results"][0]["item_id"] == file_capture["item_id"]

        assert (
            cli.main(["--data-dir", str(data_dir), "--json", "process"])
            == EXIT_OK
        )
        managed = json.loads(capsys.readouterr().out)["data"]
        assert managed["managed_by_core"] is True

        missing = "00000000-0000-0000-0000-000000000000"
        assert cli.main(["--data-dir", str(data_dir), "show", missing]) == (
            EXIT_NOT_FOUND
        )
        assert "item_not_found" in capsys.readouterr().err

        remote = RemoteApplicationAPI(client, data_dir)
        mcp_result = InfoWorldTools(remote).info_search("   ")
        assert mcp_result["ok"] is False
        assert mcp_result["error"]["code"] == "invalid_query"
    finally:
        service.stop()
        thread.join(10.0)
