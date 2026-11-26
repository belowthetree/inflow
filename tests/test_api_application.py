"""Application API boundary tests: JSON payloads, errors, reopen, filters."""

from __future__ import annotations

import json
from datetime import datetime

import pytest

from infoworld.api import ApplicationAPI, default_data_dir
from infoworld.domain.errors import (
    ItemNotFoundError,
    SecurityViolationError,
    ServiceClosedError,
    ValidationError,
)


def test_capture_and_get_return_json_safe_payloads(tmp_path) -> None:
    data_dir = tmp_path / "data"
    text = "第一行：项目 Alpha\n包含 'quotes', \"double\" and emoji 🚀"
    with ApplicationAPI(data_dir) as api:
        captured = api.capture_text(
            text,
            title="Alpha 笔记",
            metadata={"tags": ["one", "二"], "flag": True},
        )
        # The whole payload must be serialisable without a custom encoder.
        encoded = json.dumps(captured, ensure_ascii=False)
        assert "Alpha" in encoded

        item = captured["item"]
        assert captured["item_id"] == item["id"]
        assert item["primary_type"] == "note"
        assert item["security_level"] == "normal"
        assert item["cloud_policy"] == "local_only"
        assert isinstance(item["created_at"], str)
        assert datetime.fromisoformat(item["created_at"]).tzinfo is not None

        detail = api.get(item["id"])
        json.dumps(detail, ensure_ascii=False)
        assert detail["id"] == item["id"]
        assert detail["title"] == "Alpha 笔记"
        assert detail["sources"][0]["kind"] == "text"
        assert detail["sources"][0]["metadata"] == {
            "tags": ["one", "二"],
            "flag": True,
        }
        assert len(detail["documents"]) == 1
        assert detail["documents"][0]["canonical_text"] == text
        assert detail["latest_document_id"] == detail["documents"][0]["id"]
        assert detail["revisions"][0]["patch"]["operation"] == "capture_text"


def test_capture_file_managed_and_reference(tmp_path) -> None:
    source = tmp_path / "attachment.txt"
    source.write_text("file body", encoding="utf-8")
    with ApplicationAPI(tmp_path / "data") as api:
        managed = api.capture_file(source, title="Managed")
        managed_detail = api.get(managed["item_id"])
        asset = managed_detail["assets"][0]
        assert asset["storage_mode"] == "managed"
        assert asset["object_key"]
        assert asset["size_bytes"] == len("file body")
        assert len(asset["sha256"]) == 64
        assert managed_detail["sources"][0]["uri"] == str(source.resolve())

        reference = api.capture_file(
            source, storage_mode="reference", title="Reference"
        )
        reference_detail = api.get(reference["item_id"])
        assert reference_detail["assets"][0]["storage_mode"] == "reference"
        assert reference_detail["assets"][0]["object_key"] is None


def test_capture_url_is_metadata_only(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_url(
            "https://example.com/docs/page?q=1", title="Example"
        )
        detail = api.get(captured["item_id"])
        assert detail["primary_type"] == "webpage"
        assert detail["sources"][0]["kind"] == "url"
        assert detail["sources"][0]["uri"].startswith("https://example.com/")
        assert detail["assets"] == []
        assert detail["documents"] == []


def test_list_and_search_filters(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        note = api.capture_text("alpha beta gamma", title="Alpha")
        private = api.capture_text(
            "private alpha body", title="Private", security_level="private"
        )
        webpage = api.capture_url("https://example.com/alpha", title="Web Alpha")

        listed = api.list()
        assert listed["count"] == 3
        assert {item["id"] for item in listed["items"]} == {
            note["item_id"],
            private["item_id"],
            webpage["item_id"],
        }
        assert api.list(item_type="webpage")["items"][0]["id"] == webpage["item_id"]
        assert api.list(security_level="private")["items"][0]["id"] == private["item_id"]
        assert api.list(limit=1)["count"] == 1
        assert api.list(limit=1, offset=1)["count"] == 1

        found = api.search("alpha")
        assert found["count"] >= 2
        assert note["item_id"] in {hit["item_id"] for hit in found["results"]}
        # URL captures in M1 are metadata-only and have no searchable document.
        assert api.search("alpha", item_type="webpage")["count"] == 0
        assert api.search("alpha", security_level="private")["results"][0]["item_id"] == private["item_id"]

        with pytest.raises(ValidationError):
            api.search("")
        with pytest.raises(ValidationError):
            api.search("alpha", security_level="secret")


def test_aggregate_detail_payloads_match_get(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        note = api.capture_text("aggregate alpha body", title="Aggregate")
        source = tmp_path / "attachment.txt"
        source.write_text("file aggregate body", encoding="utf-8")
        captured_file = api.capture_file(source, title="Attachment")

        listed = api.list_details()
        json.dumps(listed, ensure_ascii=False)
        assert listed["count"] == 2
        assert {item["id"] for item in listed["items"]} == {
            note["item_id"],
            captured_file["item_id"],
        }
        listed_note = next(
            item for item in listed["items"] if item["id"] == note["item_id"]
        )
        assert listed_note == api.get(note["item_id"])

        searched = api.search_details("aggregate")
        json.dumps(searched, ensure_ascii=False)
        assert searched["query"] == "aggregate"
        assert [item["id"] for item in searched["items"]] == [note["item_id"]]
        assert searched["items"][0]["documents"][0]["canonical_text"] == (
            "aggregate alpha body"
        )

        assert api.list_details(item_type="document")["items"][0]["id"] == (
            captured_file["item_id"]
        )
        assert api.list_details(limit=1)["count"] == 1
        assert api.list_details(limit=1, offset=1)["count"] == 1


def test_job_counts_are_exact_per_status(tmp_path) -> None:
    source = tmp_path / "counted.txt"
    source.write_text("counted body", encoding="utf-8")
    with ApplicationAPI(tmp_path / "data") as api:
        api.capture_file(source, title="Counted")

        counts = api.job_counts()
        listed = api.list_jobs()
        assert counts.get("queued") == 1
        assert listed["jobs"][0]["status"] == "queued"
        assert sum(counts.values()) == listed["count"]


def test_task_center_payload_can_cancel_and_retry(tmp_path) -> None:
    source = tmp_path / "task.txt"
    source.write_text("task center body", encoding="utf-8")
    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_file(source, title="任务中心条目")
        job = api.list_jobs(item_id=captured["item_id"])["jobs"][0]

        assert job["item_title"] == "任务中心条目"
        assert job["item_type"] == "document"
        assert job["progress"] == 0
        assert job["max_attempts"] >= 1

        cancelled = api.cancel_job(job["id"])
        assert cancelled["status"] == "cancelled"
        assert api.job_counts().get("cancelled") == 1

        queued = api.retry_job(job["id"])
        assert queued["status"] == "queued"
        assert queued["attempts"] == 0
        assert queued["error_code"] is None

        processed = api.process_jobs()
        assert processed["jobs"][0]["status"] == "succeeded"
        assert processed["jobs"][0]["progress"] == 100
        assert api.job_counts().get("succeeded") == 1


def test_data_survives_reopen(tmp_path) -> None:
    data_dir = tmp_path / "data"
    first = ApplicationAPI(data_dir)
    captured = first.capture_text("persistent alpha", title="Persistent")
    first.close()

    with ApplicationAPI(data_dir) as reopened:
        detail = reopened.get(captured["item_id"])
        assert detail["title"] == "Persistent"
        assert reopened.search("persistent")["results"][0]["item_id"] == captured["item_id"]
        assert reopened.list()["count"] == 1


def test_error_envelope_is_stable_and_hides_internals(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        invalid = api.invoke("get", "not-a-uuid")
        assert invalid["ok"] is False
        assert invalid["error"]["code"] == "validation_error"
        assert invalid["error"]["details"]["field"] == "item_id"
        assert invalid["error"]["operation"] == "get"
        assert "Traceback" not in json.dumps(invalid)

        missing = api.invoke("get", "00000000-0000-0000-0000-000000000000")
        assert missing["ok"] is False
        assert missing["error"]["code"] == "item_not_found"

        with pytest.raises(ItemNotFoundError):
            api.get("00000000-0000-0000-0000-000000000000")

        with pytest.raises(ValueError):
            api.invoke("_service")


def test_unexpected_error_does_not_leak_details(tmp_path, monkeypatch) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        def explode(*args, **kwargs):
            raise RuntimeError("boom at C:/secret/path and SELECT * FROM items")

        monkeypatch.setattr(api._service, "get_item", explode)
        result = api.invoke("get", "00000000-0000-0000-0000-000000000000")
        rendered = json.dumps(result)
        assert result["ok"] is False
        assert result["error"]["code"] == "internal_error"
        assert "boom" not in rendered
        assert "SELECT" not in rendered
        assert "Traceback" not in rendered


def test_secret_and_closed_errors_are_structured(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        secret = api.invoke(
            "capture_text", "password", security_level="secret"
        )
        assert secret["ok"] is False
        assert secret["error"]["code"] == "secret_not_supported"

        try:
            api.capture_text("x", security_level="secret")
        except SecurityViolationError:
            pass
        else:  # pragma: no cover - defensive assertion
            raise AssertionError("secret capture must fail")

        api.close()
        with pytest.raises(ServiceClosedError):
            api.list()
        closed = api.invoke("list")
        assert closed["ok"] is False
        assert closed["error"]["code"] == "service_closed"


def test_special_characters_round_trip(tmp_path) -> None:
    text = "标题\n\"quoted\" \\backslash\\ <tag> & 🚀\n第二行 中文"
    with ApplicationAPI(tmp_path / "data") as api:
        captured = api.capture_text(text)
        assert captured["item"]["title"].startswith("标题")
        raw = json.dumps(captured, ensure_ascii=False)
        parsed = json.loads(raw)
        assert parsed["item"]["title"] == captured["item"]["title"]

        detail = api.get(captured["item_id"])
        assert detail["documents"][0]["canonical_text"] == text


def test_default_data_dir_honours_environment(tmp_path, monkeypatch) -> None:
    target = tmp_path / "env-data"
    monkeypatch.setenv("INFOWORLD_DATA_DIR", str(target))
    assert default_data_dir() == target
    with ApplicationAPI() as api:
        assert api.data_directory == target.resolve()
        api.capture_text("env note")
    assert (target / "infoworld.db").exists()
