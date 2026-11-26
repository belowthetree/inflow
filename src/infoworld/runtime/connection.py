"""``runtime/core.json`` discovery file with atomic writes and safe cleanup.

The file carries the short-lived bearer token that every request must present.
It is written only after the pipe is listening, replaced atomically, and
removed on shutdown only when its token and PID still identify this core.
"""

from __future__ import annotations

import hmac
import json
import os
import re
import secrets
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from ..ipc.errors import CoreConnectionFileError
from ..ipc.protocol import PROTOCOL_VERSION
from .paths import runtime_directory

__all__ = [
    "CONNECTION_FILENAME",
    "CoreConnectionInfo",
    "connection_path",
    "new_connection_info",
    "read_connection_file",
    "remove_connection_file",
    "remove_owned_connection_file",
    "write_connection_file",
]

CONNECTION_FILENAME = "core.json"
_TOKEN_MIN_CHARS = 32
_PIPE_NAME_RE = re.compile(r"^\\\\\.\\pipe\\infoworld-[0-9a-f]{16}$")


@dataclass(frozen=True, slots=True)
class CoreConnectionInfo:
    """Validated contents of ``<data_dir>/runtime/core.json``."""

    protocol_version: int
    pipe_name: str
    token: str = field(repr=False)
    pid: int
    started_at: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "protocol_version": self.protocol_version,
            "pipe_name": self.pipe_name,
            "token": self.token,
            "pid": self.pid,
            "started_at": self.started_at,
        }

    @classmethod
    def from_dict(cls, payload: Any) -> "CoreConnectionInfo":
        if not isinstance(payload, dict):
            raise CoreConnectionFileError(
                "connection file is not a JSON object",
                code="invalid_connection_file",
            )
        protocol_version = payload.get("protocol_version")
        if (
            isinstance(protocol_version, bool)
            or not isinstance(protocol_version, int)
            or protocol_version != PROTOCOL_VERSION
        ):
            raise CoreConnectionFileError(
                "connection file protocol version is not supported",
                code="unsupported_protocol_version",
            )
        pipe_name = payload.get("pipe_name")
        if not isinstance(pipe_name, str) or not _PIPE_NAME_RE.match(pipe_name):
            raise CoreConnectionFileError(
                "connection file pipe name is invalid",
                code="invalid_connection_file",
            )
        token = payload.get("token")
        if not isinstance(token, str) or len(token) < _TOKEN_MIN_CHARS:
            raise CoreConnectionFileError(
                "connection file token is invalid",
                code="invalid_connection_file",
            )
        pid = payload.get("pid")
        if isinstance(pid, bool) or not isinstance(pid, int) or pid <= 0:
            raise CoreConnectionFileError(
                "connection file pid is invalid",
                code="invalid_connection_file",
            )
        started_at = payload.get("started_at")
        if not isinstance(started_at, str) or not started_at:
            raise CoreConnectionFileError(
                "connection file timestamp is invalid",
                code="invalid_connection_file",
            )
        return cls(
            protocol_version=protocol_version,
            pipe_name=pipe_name,
            token=token,
            pid=pid,
            started_at=started_at,
        )


def new_connection_info(pipe_name: str) -> CoreConnectionInfo:
    """Create fresh cryptographic connection details for one core start."""

    return CoreConnectionInfo(
        protocol_version=PROTOCOL_VERSION,
        pipe_name=pipe_name,
        token=secrets.token_urlsafe(48),
        pid=os.getpid(),
        started_at=datetime.now(timezone.utc).isoformat(timespec="microseconds"),
    )


def connection_path(data_dir: str | Path) -> Path:
    return runtime_directory(data_dir) / CONNECTION_FILENAME


def write_connection_file(
    data_dir: str | Path, info: CoreConnectionInfo
) -> Path:
    """Atomically replace ``runtime/core.json`` with the validated payload."""

    if not isinstance(info, CoreConnectionInfo):
        raise TypeError("info must be a CoreConnectionInfo")
    directory = runtime_directory(data_dir)
    try:
        directory.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        raise CoreConnectionFileError(
            "cannot create the core runtime directory",
            code="runtime_directory_error",
        ) from exc
    target = directory / CONNECTION_FILENAME
    temporary = directory / (
        f".core.{os.getpid()}.{secrets.token_hex(6)}.tmp"
    )
    try:
        with open(temporary, "w", encoding="utf-8", newline="\n") as handle:
            json.dump(
                info.to_dict(),
                handle,
                ensure_ascii=False,
                separators=(",", ":"),
            )
            handle.write("\n")
            handle.flush()
            os.fsync(handle.fileno())
        try:
            os.chmod(temporary, 0o600)
        except OSError:
            pass
        os.replace(temporary, target)
    except OSError as exc:
        try:
            temporary.unlink(missing_ok=True)
        except OSError:
            pass
        raise CoreConnectionFileError(
            "cannot write the core connection file",
            code="connection_file_write_failed",
        ) from exc
    return target


def read_connection_file(data_dir: str | Path) -> CoreConnectionInfo:
    """Read and strictly validate the discovery file."""

    path = connection_path(data_dir)
    try:
        with open(path, "r", encoding="utf-8") as handle:
            payload = json.load(handle)
    except FileNotFoundError as exc:
        raise CoreConnectionFileError(
            "the InfoWorld core is not running",
            code="core_not_running",
        ) from exc
    except (OSError, json.JSONDecodeError, ValueError) as exc:
        raise CoreConnectionFileError(
            "the core connection file cannot be read",
            code="invalid_connection_file",
        ) from exc
    return CoreConnectionInfo.from_dict(payload)


def remove_connection_file(data_dir: str | Path) -> bool:
    """Delete the discovery file unconditionally (startup under the lock)."""

    try:
        connection_path(data_dir).unlink()
        return True
    except FileNotFoundError:
        return False
    except OSError as exc:
        raise CoreConnectionFileError(
            "cannot remove the core connection file",
            code="connection_file_remove_failed",
        ) from exc


def remove_owned_connection_file(
    data_dir: str | Path, *, token: str, pid: int
) -> bool:
    """Remove the file only when it still belongs to this token and PID."""

    try:
        current = read_connection_file(data_dir)
    except CoreConnectionFileError:
        return False
    if current.pid != pid:
        return False
    if not hmac.compare_digest(
        current.token.encode("utf-8"), token.encode("utf-8")
    ):
        return False
    try:
        connection_path(data_dir).unlink()
        return True
    except FileNotFoundError:
        return False
    except OSError:
        return False
