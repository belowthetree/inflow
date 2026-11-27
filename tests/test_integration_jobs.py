"""Cross-layer review tests for capture, Outbox jobs, API, and CLI."""

from __future__ import annotations

import json

import pytest

from infoworld.api import ApplicationAPI
from infoworld.cli import EXIT_INPUT, EXIT_NOT_FOUND, EXIT_OK, main
from infoworld.domain.errors import InfoWorldError
from infoworld.jobs import JobStatus
from infoworld.mcp_server import InfoWorldTools, McpPolicy
from infoworld.services import InfoService


def test_file_capture_and_job_commit_together(tmp_path) -> None:
    source = tmp_path / "note.txt"
    source.write_text("transactional parse body", encoding="utf-8")
    data_dir = tmp_path / "data"

    with InfoService(data_dir) as service:
        without_job = service.capture_file(source)
        assert service.list_jobs(item_id=without_job.id) == []

        with_job = service.capture_file(source, enqueue_parse=True)
        jobs = service.list_jobs(item_id=with_job.id)
        assert len(jobs) == 1
        assert jobs[0].status is JobStatus.QUEUED
        assert jobs[0].item_id == with_job.id

    with InfoService(data_dir) as reopened:
        persisted = reopened.list_jobs(item_id=with_job.id)
        assert [job.id for job in persisted] == [jobs[0].id]


def test_enqueue_failure_rolls_back_item_metadata(tmp_path, monkeypatch) -> None:
    source = tmp_path / "rollback.txt"
    source.write_text("must roll back", encoding="utf-8")

    with InfoService(tmp_path / "data") as service:
        def fail_enqueue(item_id: str):
            raise InfoWorldError("injected enqueue failure", code="injected_failure")

        monkeypatch.setattr(service._jobs, "enqueue_item", fail_enqueue)
        with pytest.raises(InfoWorldError, match="injected_failure"):
            service.capture_file(source, enqueue_parse=True)

        assert service.list_items() == []
        assert service.list_jobs() == []


def test_api_file_capture_processes_to_searchable_document(tmp_path) -> None:
    source = tmp_path / "api.txt"
    source.write_text("api integration unique-search-token", encoding="utf-8")

    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_file(source)
        assert captured["job_id"]

        queued = api.get_job(captured["job_id"])
        assert queued["status"] == "queued"
        assert api.list_jobs(item_id=captured["item_id"])["count"] == 1

        processed = api.process_jobs()
        assert processed["count"] == 1
        assert processed["jobs"][0]["status"] == "succeeded"
        assert api.get_job(captured["job_id"])["progress"] == 100

        detail = api.get(captured["item_id"])
        assert detail["documents"][0]["canonical_text"] == (
            "api integration unique-search-token"
        )
        assert api.search("unique-search-token")["results"][0]["item_id"] == (
            captured["item_id"]
        )

        # Inline text already has a document; URL capture performs no fetch.
        # The default local embedder runs synchronously, so no job is queued.
        api.capture_text("inline")
        api.capture_url("https://example.com")
        assert api.process_jobs()["count"] == 0


def test_cli_file_job_process_search_and_errors(tmp_path, capsys) -> None:
    source = tmp_path / "cli.txt"
    source.write_text("cli background searchable-content", encoding="utf-8")
    data_dir = tmp_path / "cli-data"

    rc = main(["--data-dir", str(data_dir), "--json", "add", str(source)])
    assert rc == EXIT_OK
    captured = json.loads(capsys.readouterr().out)["data"]
    assert captured["job_id"]

    assert main(["--data-dir", str(data_dir), "--json", "jobs"]) == EXIT_OK
    jobs = json.loads(capsys.readouterr().out)["data"]
    assert jobs["count"] == 1
    assert jobs["jobs"][0]["id"] == captured["job_id"]
    assert jobs["jobs"][0]["status"] == "queued"

    assert main(["--data-dir", str(data_dir), "--json", "process"]) == EXIT_OK
    processed = json.loads(capsys.readouterr().out)["data"]
    assert processed["jobs"][0]["status"] == "succeeded"

    assert (
        main(["--data-dir", str(data_dir), "--json", "search", "searchable-content"])
        == EXIT_OK
    )
    found = json.loads(capsys.readouterr().out)["data"]
    assert found["results"][0]["item_id"] == captured["item_id"]

    # A succeeded job cannot be retried; the state error is an input error.
    assert main(["--data-dir", str(data_dir), "retry", captured["job_id"]]) == EXIT_INPUT
    assert "job_state_error" in capsys.readouterr().err

    missing = "00000000-0000-0000-0000-000000000000"
    assert main(["--data-dir", str(data_dir), "retry", missing]) == EXIT_NOT_FOUND
    assert "job_not_found" in capsys.readouterr().err


def test_mcp_search_includes_parsed_source_locator(tmp_path) -> None:
    source = tmp_path / "citation.txt"
    source.write_text("mcp citation needle", encoding="utf-8")

    with ApplicationAPI(tmp_path / "data") as api:
        api.capture_file(source)
        api.process_jobs()
        tools = InfoWorldTools(api, policy=McpPolicy())
        result = tools.info_search("citation")

        assert result["ok"] is True
        assert result["count"] == 1
        hit = result["results"][0]
        assert hit["document_id"]
        assert hit["source_locator"].startswith("object:")
