"""Tests for SHA-256 content-addressed object storage."""

from __future__ import annotations

import hashlib

import pytest

from infoworld.domain.errors import ObjectStoreError
from infoworld.storage import ObjectStore, sha256_file

CONTENT = "hello 对象库\n".encode("utf-8")


def test_put_file_uses_bucketed_sha256_and_preserves_source(tmp_path) -> None:
    store = ObjectStore(tmp_path / "objects")
    source = tmp_path / "source.txt"
    source.write_bytes(CONTENT)
    before = source.read_bytes()

    stored = store.put_file(source)

    expected_hash = hashlib.sha256(CONTENT).hexdigest()
    assert stored.sha256 == expected_hash
    assert stored.size_bytes == len(CONTENT)
    assert stored.created is True
    assert stored.key == f"{expected_hash[:2]}/{expected_hash[2:4]}/{expected_hash}"
    object_path = store.path_for(stored.key)
    assert object_path.read_bytes() == CONTENT
    assert source.read_bytes() == before
    assert list(store.temporary_directory.glob("*.tmp")) == []


def test_duplicate_content_is_physically_deduplicated(tmp_path) -> None:
    store = ObjectStore(tmp_path / "objects")
    first = tmp_path / "first.txt"
    second = tmp_path / "second.txt"
    first.write_bytes(CONTENT)
    second.write_bytes(CONTENT)

    one = store.put_file(first)
    two = store.put_file(second)

    assert one.key == two.key
    assert one.created is True
    assert two.created is False
    physical = [
        path
        for path in store.root.rglob("*")
        if path.is_file() and store.temporary_directory not in path.parents
    ]
    assert len(physical) == 1
    assert physical[0].read_bytes() == CONTENT
    assert list(store.temporary_directory.glob("*.tmp")) == []


def test_put_bytes_deduplicates_and_handles_empty_file(tmp_path) -> None:
    store = ObjectStore(tmp_path / "objects")
    first = store.put_bytes(b"abc")
    second = store.put_bytes(b"abc")
    empty = store.put_bytes(b"")

    assert first.key == second.key
    assert first.created is True
    assert second.created is False
    assert empty.size_bytes == 0
    assert empty.sha256 == hashlib.sha256(b"").hexdigest()
    assert store.path_for(empty.key).read_bytes() == b""


def test_sha256_file_only_reads(tmp_path) -> None:
    source = tmp_path / "large.bin"
    source.write_bytes(b"x" * 2_500_000)
    before = source.stat()
    digest, size = sha256_file(source)
    after = source.stat()

    assert digest == hashlib.sha256(b"x" * 2_500_000).hexdigest()
    assert size == 2_500_000
    assert after.st_size == before.st_size
    assert after.st_mtime_ns == before.st_mtime_ns


@pytest.mark.parametrize(
    "key",
    [
        "",
        "../items",
        "aa/bb/nothex",
        "aa/bb/" + "A" * 64,
        "aa/" + "a" * 64,
        "aa/bb/" + "a" * 63,
    ],
)
def test_invalid_object_keys_are_rejected(tmp_path, key: str) -> None:
    store = ObjectStore(tmp_path / "objects")
    with pytest.raises(ObjectStoreError):
        store.path_for(key)


def test_missing_object_and_missing_source_report_structured_errors(tmp_path) -> None:
    store = ObjectStore(tmp_path / "objects")
    missing_key = "aa/bb/" + "a" * 64
    with pytest.raises(ObjectStoreError):
        store.path_for(missing_key)
    assert store.exists(missing_key) is False

    with pytest.raises(ObjectStoreError):
        store.put_file(tmp_path / "does-not-exist.txt")
    with pytest.raises(ObjectStoreError):
        store.put_bytes("not bytes")  # type: ignore[arg-type]


def test_cleanup_temporary_files(tmp_path) -> None:
    store = ObjectStore(tmp_path / "objects")
    abandoned = store.temporary_directory / "abandoned.tmp"
    abandoned.write_bytes(b"partial")
    assert store.cleanup_temporary_files() == 1
    assert not abandoned.exists()
