"""Service-level tests for inline text capture, persistence, and lifecycle."""

from __future__ import annotations

import hashlib
from datetime import timezone

import pytest

from infoworld import InfoService
from infoworld.domain import (
    CloudPolicy,
    ItemType,
    SecurityLevel,
    SourceKind,
)
from infoworld.domain.errors import (
    ItemNotFoundError,
    SecurityViolationError,
    ServiceClosedError,
    ValidationError,
)

ITEM_ID = "123e4567-e89b-42d3-a456-426614174020"


@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


def test_capture_text_persists_and_is_searchable_after_reopen(tmp_path, service) -> None:
    text = "# 会议记录\n这是关于数据库设计与备份的笔记。\nAlso mentions Python."
    item = service.capture_text(text)

    assert item.title == "会议记录"
    assert item.primary_type is ItemType.NOTE
    assert item.format == "text"
    assert item.current_revision == 1
    assert item.created_at.tzinfo is timezone.utc

    detail = service.get_item(item.id)
    assert detail.item == item
    assert detail.id == item.id
    assert detail.title == item.title
    assert detail.item.format == "text"
    assert len(detail.sources) == 1
    assert detail.sources[0].kind is SourceKind.TEXT
    assert detail.sources[0].uri == f"inline:{item.id}"
    assert len(detail.documents) == 1
    document = detail.documents[0]
    assert document.canonical_text == text
    assert document.content_hash == hashlib.sha256(text.encode("utf-8")).hexdigest()
    assert detail.latest_document is document
    assert len(detail.revisions) == 1
    assert detail.revisions[0].patch["operation"] == "capture_text"

    assert [result.item_id for result in service.search("数据库")] == [item.id]
    assert [result.item_id for result in service.search("Python")] == [item.id]
    assert "[数据库]" in service.search("数据库")[0].snippet

    service.close()
    reopened = InfoService(tmp_path / "data")
    try:
        loaded = reopened.get_item(item.id)
        assert loaded.item.title == "会议记录"
        assert loaded.documents[0].canonical_text == text
        results = reopened.search("备份")
        assert [result.item_id for result in results] == [item.id]
    finally:
        reopened.close()


def test_capture_text_accepts_explicit_metadata_and_policy(service) -> None:
    item = service.capture_text(
        "Body text",
        title="  Explicit   Title ",
        item_type=ItemType.DOCUMENT,
        security_level=SecurityLevel.PRIVATE,
        cloud_policy=CloudPolicy.CLOUD_ALLOWED,
        source_app="unit-test",
        metadata={"tags": ["alpha"], "nested": {"ok": True}},
    )
    detail = service.get_item(item.id)
    assert item.title == "Explicit Title"
    assert item.primary_type is ItemType.DOCUMENT
    assert item.security_level is SecurityLevel.PRIVATE
    assert item.cloud_policy is CloudPolicy.CLOUD_ALLOWED
    assert detail.sources[0].source_app == "unit-test"
    assert detail.sources[0].metadata["tags"] == ["alpha"]
    assert detail.sources[0].metadata["nested"] == {"ok": True}


def test_capture_text_rolls_back_all_rows_on_failure(service, monkeypatch) -> None:
    def fail(*args, **kwargs):
        raise RuntimeError("simulated revision failure")

    monkeypatch.setattr(service._revisions, "add", fail)
    with pytest.raises(RuntimeError):
        service.capture_text("rollbackneedle should disappear")

    assert service.list_items() == []
    assert service.search("rollbackneedle") == []


@pytest.mark.parametrize("text", ["", "   ", "\n\t", None, 42])
def test_capture_text_rejects_empty_or_non_text(service, text) -> None:
    with pytest.raises(ValidationError):
        service.capture_text(text)  # type: ignore[arg-type]


def test_capture_text_rejects_invalid_arguments(service) -> None:
    with pytest.raises(ValidationError):
        service.capture_text("body", title="   ")
    with pytest.raises(ValidationError):
        service.capture_text("body", item_type="not-a-type")
    with pytest.raises(ValidationError):
        service.capture_text("body", cloud_policy="maybe")
    with pytest.raises(ValidationError):
        service.capture_text("body", metadata={"bad": object()})
    with pytest.raises(ValidationError):
        service.capture_text("body", metadata={"bad": {"nested"}})


def test_secret_text_is_rejected_before_persistence(service) -> None:
    with pytest.raises(SecurityViolationError) as caught:
        service.capture_text(
            "password=correct horse", security_level=SecurityLevel.SECRET
        )
    assert caught.value.code == "secret_not_supported"
    assert service.list_items() == []


def test_get_item_reports_invalid_and_missing_ids(service) -> None:
    with pytest.raises(ValidationError):
        service.get_item("not-a-uuid")
    with pytest.raises(ItemNotFoundError):
        service.get_item(ITEM_ID)


def test_service_close_is_idempotent_and_blocks_further_use(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    service.close()
    service.close()
    with pytest.raises(ServiceClosedError):
        service.capture_text("after close")
    with pytest.raises(ServiceClosedError):
        service.get_item(ITEM_ID)
    with pytest.raises(ServiceClosedError):
        service.list_items()
    with pytest.raises(ServiceClosedError):
        service.search("anything")


def test_service_context_manager_closes(tmp_path) -> None:
    with InfoService(tmp_path / "data") as service:
        item = service.capture_text("context body")
        assert service.get_item(item.id).item.id == item.id
    with pytest.raises(ServiceClosedError):
        service.list_items()
