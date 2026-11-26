"""Canonical runtime paths and the contract pipe fingerprint."""

from __future__ import annotations

import hashlib
import os
from pathlib import Path

__all__ = [
    "RUNTIME_DIRECTORY",
    "canonical_data_dir",
    "data_dir_fingerprint",
    "default_pipe_name",
    "lock_path",
    "runtime_directory",
]

RUNTIME_DIRECTORY = "runtime"


def canonical_data_dir(data_dir: str | Path) -> Path:
    """Resolve a data directory the same way for server and client discovery."""

    return Path(data_dir).expanduser().resolve()


def data_dir_fingerprint(data_dir: str | Path) -> str:
    """Return the first 16 lowercase hex characters of the path SHA-256.

    Windows path comparison is case-insensitive and separator-insensitive, so
    the canonical string is normalised with ``normpath`` and ``normcase``
    before hashing.  This value is not a secret; it only names the pipe.
    """

    canonical = os.path.normcase(os.path.normpath(str(canonical_data_dir(data_dir))))
    digest = hashlib.sha256(canonical.encode("utf-8")).hexdigest()
    return digest[:16]


def default_pipe_name(data_dir: str | Path) -> str:
    return rf"\\.\pipe\infoworld-{data_dir_fingerprint(data_dir)}"


def runtime_directory(data_dir: str | Path) -> Path:
    return canonical_data_dir(data_dir) / RUNTIME_DIRECTORY


def lock_path(data_dir: str | Path) -> Path:
    return runtime_directory(data_dir) / "core.lock"
