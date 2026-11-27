"""Service-level tests for managed and reference file capture."""

from __future__ import annotations

import hashlib
from pathlib import Path

import pytest

from infoworld import InfoService
from infoworld.domain import ItemType, SecurityLevel, StorageMode
from infoworld.domain.errors import (
    SecurityViolationError,
    UnsupportedOperationError,
    ValidationError,
)

CONTENT = "InfoWorld managed object 内容\n".encode("utf-8")


@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


def _physical_objects(data_dir: Path) -> list[Path]:
    objects = data_dir / "objects"
    return [
        path
        for path in objects.rglob("*")
        if path.is_file() and ".tmp" not in path.parts
    ]


def test_managed_file_persists_metadata_and_object(tmp_path, service) -> None:
    source = tmp_path / "report.txt"
    source.write_bytes(CONTENT)
    before_stat = source.stat()

    item = service.capture_file(source)
    detail = service.get_item(item.id)
    asset = detail.assets[0]

    assert item.title == "report.txt"
    assert item.primary_type is ItemType.DOCUMENT
    assert item.format == "text"
    assert asset.storage_mode is StorageMode.MANAGED
    assert asset.original_name == "report.txt"
    assert asset.mime_type == "text/plain"
    assert asset.size_bytes == len(CONTENT)
    assert asset.sha256 == hashlib.sha256(CONTENT).hexdigest()
    assert asset.object_key is not None
    assert asset.object_key.endswith(asset.sha256)
    assert detail.sources[0].uri == str(source.resolve())

    object_path = tmp_path / "data" / "objects" / Path(asset.object_key)
    assert object_path.read_bytes() == CONTENT

    after_stat = source.stat()
    assert source.read_bytes() == CONTENT
    assert after_stat.st_size == before_stat.st_size
    assert after_stat.st_mtime_ns == before_stat.st_mtime_ns

    service.close()
    reopened = InfoService(tmp_path / "data")
    try:
        loaded = reopened.get_item(item.id)
        assert loaded.assets[0].object_key == asset.object_key
        assert loaded.assets[0].sha256 == asset.sha256
        assert reopened.list_items()[0].id == item.id
    finally:
        reopened.close()


def test_markdown_file_keeps_format_after_parse_and_metadata_update(
    tmp_path, service
) -> None:
    source = tmp_path / "plan.md"
    source.write_text("# Plan\n\nproject body\n", encoding="utf-8")

    item = service.capture_file(source)
    assert item.format == "markdown"

    service.enqueue_item(item.id)
    processed = service.process_jobs()
    assert [job.status.value for job in processed] == ["succeeded"]
    assert service.get_item(item.id).item.format == "markdown"

    updated = service.update_item(
        item.id,
        expected_revision=1,
        category="文档",
        tags=["方案"],
    )
    assert updated.format == "markdown"
    detail = service.get_item(item.id)
    assert detail.item.format == "markdown"
    assert detail.revisions[-1].patch["fields"] == {
        "category": "文档",
        "tags": ["方案"],
    }


def test_identical_content_is_physically_deduplicated(tmp_path, service) -> None:
    first = tmp_path / "one.bin"
    second = tmp_path / "two.bin"
    first.write_bytes(CONTENT)
    second.write_bytes(CONTENT)

    one = service.capture_file(first)
    two = service.capture_file(second)
    one_asset = service.get_item(one.id).assets[0]
    two_asset = service.get_item(two.id).assets[0]

    assert one_asset.object_key == two_asset.object_key
    assert one_asset.sha256 == two_asset.sha256
    assert len(_physical_objects(tmp_path / "data")) == 1
    assert first.read_bytes() == CONTENT
    assert second.read_bytes() == CONTENT


def test_reference_file_is_not_copied_or_modified(tmp_path, service) -> None:
    source = tmp_path / "referenced.txt"
    source.write_bytes(CONTENT)
    resolved = source.resolve()
    before_stat = source.stat()

    item = service.capture_file(source, storage_mode=StorageMode.REFERENCE)
    detail = service.get_item(item.id)
    asset = detail.assets[0]

    assert asset.storage_mode is StorageMode.REFERENCE
    assert asset.object_key is None
    assert asset.sha256 == hashlib.sha256(CONTENT).hexdigest()
    assert asset.size_bytes == len(CONTENT)
    assert detail.sources[0].uri == str(resolved)
    assert _physical_objects(tmp_path / "data") == []

    after_stat = source.stat()
    assert source.read_bytes() == CONTENT
    assert after_stat.st_mtime_ns == before_stat.st_mtime_ns


def test_file_options_are_recorded(tmp_path, service) -> None:
    source = tmp_path / "picture.bin"
    source.write_bytes(b"not really an image")
    item = service.capture_file(
        source,
        title="Custom picture",
        mime_type="Image/PNG; charset=binary",
        security_level=SecurityLevel.PRIVATE,
        metadata={"album": "trip"},
    )
    detail = service.get_item(item.id)
    assert item.title == "Custom picture"
    assert item.primary_type is ItemType.IMAGE
    assert detail.assets[0].mime_type == "image/png"
    assert detail.sources[0].metadata["album"] == "trip"


def test_empty_file_is_supported(tmp_path, service) -> None:
    source = tmp_path / "empty.txt"
    source.write_bytes(b"")
    item = service.capture_file(source)
    asset = service.get_item(item.id).assets[0]
    assert asset.size_bytes == 0
    assert asset.sha256 == hashlib.sha256(b"").hexdigest()
    assert (
        tmp_path / "data" / "objects" / Path(asset.object_key)
    ).read_bytes() == b""


def test_directory_capture_is_explicitly_unsupported(tmp_path, service) -> None:
    directory = tmp_path / "folder"
    directory.mkdir()
    with pytest.raises(UnsupportedOperationError) as caught:
        service.capture_file(directory)
    assert caught.value.code == "directory_capture_unsupported"


def test_file_validation_failures_do_not_create_data(tmp_path, service) -> None:
    missing = tmp_path / "missing.txt"
    with pytest.raises(ValidationError):
        service.capture_file(missing)

    source = tmp_path / "source.txt"
    source.write_bytes(b"content")
    with pytest.raises(ValidationError):
        service.capture_file(source, storage_mode=StorageMode.INLINE)
    with pytest.raises(ValidationError):
        service.capture_file(source, mime_type="not a mime type")
    with pytest.raises(ValidationError):
        service.capture_file(source, title="   ")

    with pytest.raises(SecurityViolationError):
        service.capture_file(source, security_level=SecurityLevel.SECRET)
    assert service.list_items() == []
    assert _physical_objects(tmp_path / "data") == []


def test_reference_capture_stores_absolute_path_for_relative_input(
    tmp_path, service, monkeypatch
) -> None:
    source = tmp_path / "relative.txt"
    source.write_bytes(CONTENT)
    monkeypatch.chdir(tmp_path)
    item = service.capture_file("relative.txt", storage_mode=StorageMode.REFERENCE)
    source_record = service.get_item(item.id).sources[0]
    assert Path(source_record.uri).is_absolute()
    assert Path(source_record.uri) == source.resolve()


def test_reference_capture_requires_an_existing_regular_file(tmp_path, service) -> None:
    with pytest.raises(ValidationError):
        service.capture_file(
            tmp_path / "absent.bin", storage_mode=StorageMode.REFERENCE
        )
