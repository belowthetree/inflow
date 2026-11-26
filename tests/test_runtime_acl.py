"""Runtime directory ACL hardening (Windows).

The token in ``runtime/core.json`` must never be readable by another local
user, even when the data directory itself is a shared folder.  These tests read
the effective DACL back and assert it contains only the current user and
SYSTEM.
"""

from __future__ import annotations

import os
import uuid

import pytest

from infoworld.runtime.acl import (
    _current_user_sid,
    read_directory_acl,
    secure_runtime_directory,
)
from infoworld.runtime.connection import (
    new_connection_info,
    write_connection_file,
)
from infoworld.runtime.paths import runtime_directory

pytestmark = pytest.mark.skipif(
    os.name != "nt", reason="the resident core is Windows-only"
)


def _expected_sids() -> set[str]:
    return {"S-1-5-18", _current_user_sid()}


def test_secure_runtime_directory_creates_a_private_directory(tmp_path) -> None:
    directory = secure_runtime_directory(tmp_path / "data")

    assert directory.is_dir()
    acl = read_directory_acl(directory)
    assert acl.protected is True
    assert set(acl.allowed_sids) == _expected_sids()
    assert set(acl.inheritable_sids) == _expected_sids()
    assert acl.denied_sids == ()

    # Hardening is idempotent and keeps the same restricted descriptor.
    secure_runtime_directory(tmp_path / "data")
    assert read_directory_acl(directory).allowed_sids == acl.allowed_sids


def test_new_files_inherit_the_private_acl(tmp_path) -> None:
    directory = secure_runtime_directory(tmp_path / "data")
    probe = directory / "probe.txt"
    probe.write_text("token-like", encoding="utf-8")

    acl = read_directory_acl(probe)
    assert set(acl.allowed_sids) == _expected_sids()
    assert "S-1-5-32-545" not in acl.allowed_sids  # Users
    assert "S-1-5-11" not in acl.allowed_sids  # Authenticated Users


def test_connection_file_is_private_even_in_a_shared_data_dir(tmp_path) -> None:
    data_dir = tmp_path / "shared"
    info = new_connection_info(rf"\\.\pipe\infoworld-{uuid.uuid4().hex[:16]}")

    path = write_connection_file(data_dir, info)

    directory_acl = read_directory_acl(runtime_directory(data_dir))
    assert directory_acl.protected is True
    assert set(directory_acl.allowed_sids) == _expected_sids()

    file_acl = read_directory_acl(path)
    assert set(file_acl.allowed_sids) == _expected_sids()
    assert "S-1-5-32-545" not in file_acl.allowed_sids


def test_resident_core_hardens_the_runtime_directory(tmp_path) -> None:
    from infoworld.runtime.core import CoreService

    data_dir = tmp_path / "data"
    service = CoreService(
        data_dir,
        pipe_name=rf"\\.\pipe\infoworld-{uuid.uuid4().hex[:16]}",
        worker_interval=0.05,
    )
    service.start()
    try:
        acl = read_directory_acl(runtime_directory(data_dir))
        assert acl.protected is True
        assert set(acl.allowed_sids) == _expected_sids()
    finally:
        service.stop()
