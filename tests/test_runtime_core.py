"""Runtime discovery, validation, and idempotent lifecycle tests."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

from infoworld.ipc.errors import CoreConnectionFileError
from infoworld.runtime.connection import CoreConnectionInfo
from infoworld.runtime.core import CoreService
from infoworld.runtime.paths import (
    data_dir_fingerprint,
    default_pipe_name,
    runtime_directory,
)


def test_fingerprint_and_default_pipe_name_are_stable(tmp_path: Path) -> None:
    data_dir = tmp_path / "Data Dir"
    first = data_dir_fingerprint(data_dir)
    second = data_dir_fingerprint(data_dir)
    assert first == second
    assert re.fullmatch(r"[0-9a-f]{16}", first)
    assert default_pipe_name(data_dir) == rf"\\.\pipe\infoworld-{first}"
    assert runtime_directory(data_dir) == data_dir.resolve() / "runtime"


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("protocol_version", 2),
        ("protocol_version", True),
        ("pipe_name", "\\\\.\\pipe\\not-infoworld"),
        ("pipe_name", "\\\\.\\pipe\\infoworld-ABCDEF0123456789"),
        ("token", "short"),
        ("pid", 0),
        ("pid", "123"),
        ("started_at", ""),
    ],
)
def test_connection_file_validation_rejects_bad_fields(
    field: str, value: object
) -> None:
    payload = {
        "protocol_version": 1,
        "pipe_name": "\\\\.\\pipe\\infoworld-0123456789abcdef",
        "token": "t" * 48,
        "pid": 123,
        "started_at": "2026-11-26T12:00:00.000000+00:00",
    }
    payload[field] = value
    with pytest.raises(CoreConnectionFileError):
        CoreConnectionInfo.from_dict(payload)


def test_connection_info_roundtrip() -> None:
    payload = {
        "protocol_version": 1,
        "pipe_name": "\\\\.\\pipe\\infoworld-0123456789abcdef",
        "token": "t" * 48,
        "pid": 123,
        "started_at": "2026-11-26T12:00:00.000000+00:00",
    }
    info = CoreConnectionInfo.from_dict(payload)
    assert info.to_dict() == payload
    assert "token" in info.to_dict()
    assert payload["token"] not in repr(info)
    assert "infoworld-" in repr(info)


def test_core_start_and_stop_are_idempotent(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    service = CoreService(
        data_dir,
        pipe_name="\\\\.\\pipe\\infoworld-0123456789abcdef",
        worker_interval=0.05,
    )
    service.stop()  # before start is a no-op
    service.start()
    service.start()
    try:
        assert service.started is True
        assert (data_dir / "runtime" / "core.json").exists()
    finally:
        service.stop()
        service.stop()
    assert service.started is False
    assert not (data_dir / "runtime" / "core.json").exists()
