"""Unit tests for domain enums, entities, and validation helpers."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain import (
    Asset,
    Document,
    Item,
    ItemFormat,
    ItemType,
    Revision,
    SearchResult,
    SecurityLevel,
    Source,
    SourceKind,
    StorageMode,
)
from infoworld.domain.errors import InvalidUrlError, ValidationError
from infoworld.domain.validation import (
    derive_title,
    format_timestamp,
    normalize_format,
    normalize_http_url,
    parse_timestamp,
    utc_now,
)

ITEM_ID = "123e4567-e89b-42d3-a456-426614174000"
ITEM_ID_2 = "123e4567-e89b-42d3-a456-426614174001"
DOCUMENT_ID = "123e4567-e89b-42d3-a456-426614174002"
SHA = "a" * 64


def test_enum_parsing_is_case_and_space_tolerant() -> None:
    assert StorageMode.parse(" MANAGED ") is StorageMode.MANAGED
    assert ItemType.parse("WebPage") is ItemType.WEBPAGE
    assert ItemFormat.parse(" Markdown ") is ItemFormat.MARKDOWN
    assert SecurityLevel.parse("private") is SecurityLevel.PRIVATE
    with pytest.raises(ValidationError) as caught:
        ItemType.parse("unsupported", field="item_type")
    assert caught.value.code == "validation_error"
    assert caught.value.details["field"] == "item_type"


def test_normalize_format_accepts_enum_and_text_but_rejects_unknown() -> None:
    assert normalize_format(None) is None
    assert normalize_format("   ") is None
    assert normalize_format(ItemFormat.PDF) == "pdf"
    assert normalize_format(" Word ") == "word"
    with pytest.raises(ValidationError) as caught:
        normalize_format("document")
    assert caught.value.field == "format"


def test_item_normalizes_optional_format() -> None:
    item = Item(
        id=ITEM_ID,
        title="format note",
        format=" Markdown ",
    )
    assert item.format == "markdown"
    assert Item(id=ITEM_ID, title="unformatted note").format is None
    with pytest.raises(ValidationError) as caught:
        Item(id=ITEM_ID, title="bad format", format="document")
    assert caught.value.field == "format"


def test_item_normalises_timezone_and_uuid() -> None:
    created = datetime(2026, 1, 2, 3, 4, 5, tzinfo=timezone(timedelta(hours=8)))
    updated = created + timedelta(minutes=1)
    item = Item(
        id=ITEM_ID.upper(),
        title="  My   note  ",
        primary_type="note",
        security_level="normal",
        cloud_policy="local_only",
        created_at=created,
        updated_at=updated,
    )
    assert item.id == ITEM_ID
    assert item.title == "My note"
    assert item.created_at.tzinfo is timezone.utc
    assert item.created_at.hour == 19
    assert item.updated_at.hour == 19
    assert item.primary_type is ItemType.NOTE


def test_item_rejects_naive_timestamps_and_bad_values() -> None:
    with pytest.raises(ValidationError) as caught:
        Item(
            id=ITEM_ID,
            title="note",
            created_at=datetime(2026, 1, 1),
        )
    assert caught.value.details["field"] == "created_at"

    with pytest.raises(ValidationError):
        Item(id="not-a-uuid", title="note")
    with pytest.raises(ValidationError):
        Item(id=ITEM_ID, title="   ")
    with pytest.raises(ValidationError):
        Item(id=ITEM_ID, title="note", current_revision=0)
    with pytest.raises(ValidationError):
        Item(
            id=ITEM_ID,
            title="note",
            created_at=datetime(2026, 1, 1, tzinfo=timezone.utc),
            updated_at=datetime(2025, 1, 1, tzinfo=timezone.utc),
        )


def test_source_metadata_is_immutable_copy() -> None:
    original = {"tag": "value"}
    source = Source(
        id=ITEM_ID_2,
        item_id=ITEM_ID,
        kind=SourceKind.TEXT,
        uri=f"inline:{ITEM_ID}",
        metadata=original,
    )
    original["tag"] = "changed"
    assert source.metadata["tag"] == "value"
    with pytest.raises(TypeError):
        source.metadata["new"] = "value"  # type: ignore[index]


def test_asset_enforces_storage_invariants() -> None:
    managed = Asset(
        id=ITEM_ID_2,
        item_id=ITEM_ID,
        storage_mode=StorageMode.MANAGED,
        original_name="  report.txt ",
        mime_type="Text/Plain; charset=utf-8",
        size_bytes=4,
        sha256=SHA.upper(),
        object_key=f"aa/aa/{SHA}",
    )
    assert managed.original_name == "report.txt"
    assert managed.mime_type == "text/plain"
    assert managed.sha256 == SHA

    with pytest.raises(ValidationError):
        Asset(
            id=ITEM_ID_2,
            item_id=ITEM_ID,
            storage_mode=StorageMode.MANAGED,
            original_name="report.txt",
            mime_type="text/plain",
            size_bytes=4,
            sha256=SHA,
        )
    with pytest.raises(ValidationError):
        Asset(
            id=ITEM_ID_2,
            item_id=ITEM_ID,
            storage_mode=StorageMode.REFERENCE,
            original_name="report.txt",
            mime_type="text/plain",
            size_bytes=4,
            sha256=SHA,
            object_key=f"aa/aa/{SHA}",
        )
    with pytest.raises(ValidationError):
        Asset(
            id=ITEM_ID_2,
            item_id=ITEM_ID,
            storage_mode=StorageMode.MANAGED,
            original_name="report.txt",
            mime_type="text/plain",
            size_bytes=4,
            sha256="b" * 64,
            object_key=f"aa/aa/{SHA}",
        )


def test_document_and_revision_validation() -> None:
    document = Document(
        id=DOCUMENT_ID,
        item_id=ITEM_ID,
        revision=1,
        canonical_text="hello",
        parser_id="core.text",
        parser_version="1",
        content_hash=SHA,
    )
    assert document.canonical_text == "hello"
    with pytest.raises(ValidationError):
        Document(
            id=DOCUMENT_ID,
            item_id=ITEM_ID,
            revision=1,
            canonical_text="hello",
            parser_id="core.text",
            parser_version="1",
            content_hash="bad",
        )

    revision = Revision(
        id=ITEM_ID_2,
        item_id=ITEM_ID,
        revision=1,
        patch={"operation": "capture", "details": {"ok": True}},
    )
    assert revision.patch["operation"] == "capture"
    with pytest.raises(TypeError):
        revision.patch["operation"] = "x"  # type: ignore[index]


def test_search_result_requires_finite_score() -> None:
    result = SearchResult(
        item_id=ITEM_ID,
        document_id=DOCUMENT_ID,
        title="note",
        snippet="[hit]",
        score=1.5,
    )
    assert result.score == 1.5
    with pytest.raises(ValidationError):
        SearchResult(
            item_id=ITEM_ID,
            document_id=DOCUMENT_ID,
            title="note",
            snippet="",
            score=float("inf"),
        )


def test_timestamp_round_trip_is_utc() -> None:
    now = utc_now()
    encoded = format_timestamp(now)
    decoded = parse_timestamp(encoded)
    assert decoded == now
    assert decoded.tzinfo is timezone.utc
    assert encoded.endswith("+00:00")


def test_derive_title_uses_first_meaningful_heading_line() -> None:
    assert derive_title("\n#  Meeting notes  \nbody") == "Meeting notes"
    assert derive_title("line one\nline two") == "line one"
    assert derive_title("   \n\n") == "Untitled note"
    long_title = derive_title("x" * 800)
    assert long_title.endswith("…")
    assert len(long_title) == 500


@pytest.mark.parametrize(
    "url",
    [
        "https://example.com",
        "http://example.com/path?q=1#fragment",
        " https://例子.example/文档 ",
        "http://[::1]:8080/health",
    ],
)
def test_normalize_http_url_accepts_http_urls(url: str) -> None:
    normalised = normalize_http_url(url)
    assert normalised == url.strip()


@pytest.mark.parametrize(
    "url",
    [
        "",
        "example.com",
        "ftp://example.com/file",
        "javascript:alert(1)",
        "file:///C:/secret.txt",
        "https://",
        "https://user:password@example.com",
        "https://exa mple.com/a",
        "https://example.com:99999",
        "https://example.com/\nnext",
        "http://example.com/" + "a" * 5000,
    ],
)
def test_normalize_http_url_rejects_invalid_input(url: str) -> None:
    with pytest.raises(InvalidUrlError):
        normalize_http_url(url)


def test_normalize_http_url_rejects_non_text() -> None:
    with pytest.raises(InvalidUrlError):
        normalize_http_url(123)  # type: ignore[arg-type]
