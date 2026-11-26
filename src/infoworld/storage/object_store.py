"""SHA-256 content-addressed object store.

Managed assets are streamed into a temporary file while hashing, fsynced, and
then atomically moved into ``objects/ab/cd/<sha256>``.  Identical content is
stored only once.  Reference assets never pass through this store; their live
source files are only hashed and read.
"""

from __future__ import annotations

import hashlib
import os
import re
import tempfile
from dataclasses import dataclass
from pathlib import Path

from ..domain.errors import ObjectStoreError

_OBJECT_KEY_RE = re.compile(r"^[0-9a-f]{2}/[0-9a-f]{2}/[0-9a-f]{64}$")
_READ_CHUNK = 1024 * 1024


@dataclass(frozen=True, slots=True)
class StoredObject:
    """Result of storing or deduplicating a content-addressed object."""

    key: str
    sha256: str
    size_bytes: int
    created: bool


def sha256_file(path: str | Path) -> tuple[str, int]:
    """Hash a file without modifying it; returns ``(hexdigest, size)``."""

    source = Path(path)
    digest = hashlib.sha256()
    size = 0
    try:
        with source.open("rb") as handle:
            while True:
                chunk = handle.read(_READ_CHUNK)
                if not chunk:
                    break
                digest.update(chunk)
                size += len(chunk)
    except (OSError, ValueError) as exc:
        raise ObjectStoreError(
            f"failed to hash source file: {source.name}",
            details={"path": str(source)},
        ) from exc
    return digest.hexdigest(), size


class ObjectStore:
    """A local content-addressed store rooted at a data directory."""

    def __init__(self, root: str | Path) -> None:
        self._root = Path(root).expanduser().resolve()
        self._tmp_dir = self._root / ".tmp"
        try:
            self._root.mkdir(parents=True, exist_ok=True)
            self._tmp_dir.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            raise ObjectStoreError(
                f"failed to create object store: {self._root}"
            ) from exc

    @property
    def root(self) -> Path:
        return self._root

    @property
    def temporary_directory(self) -> Path:
        return self._tmp_dir

    @staticmethod
    def is_valid_key(key: str) -> bool:
        return isinstance(key, str) and bool(_OBJECT_KEY_RE.match(key))

    @staticmethod
    def key_for_sha256(sha256: str) -> str:
        """Return the bucket key for a lower-case SHA-256 hex digest."""

        if not isinstance(sha256, str) or not re.fullmatch(r"[0-9a-f]{64}", sha256):
            raise ObjectStoreError("sha256 must be a lower-case hex digest")
        return f"{sha256[:2]}/{sha256[2:4]}/{sha256}"

    def put_file(self, source: str | Path) -> StoredObject:
        """Copy a file into the store, deduplicating by content hash."""

        path = Path(source)
        try:
            is_file = path.is_file()
        except (OSError, ValueError) as exc:
            raise ObjectStoreError(
                "source path is invalid", details={"path": str(path)}
            ) from exc
        if not is_file:
            raise ObjectStoreError(
                "source is not a regular file", details={"path": str(path)}
            )

        temp_path: Path | None = None
        digest = hashlib.sha256()
        size = 0
        try:
            fd, temp_name = tempfile.mkstemp(
                prefix="put-", suffix=".tmp", dir=str(self._tmp_dir)
            )
            temp_path = Path(temp_name)
            with os.fdopen(fd, "wb") as target, path.open("rb") as handle:
                while True:
                    chunk = handle.read(_READ_CHUNK)
                    if not chunk:
                        break
                    digest.update(chunk)
                    target.write(chunk)
                    size += len(chunk)
                target.flush()
                os.fsync(target.fileno())

            sha256 = digest.hexdigest()
            key = self.key_for_sha256(sha256)
            final_path = self._root / Path(key)
            created = False
            if final_path.is_file():
                temp_path.unlink(missing_ok=True)
            else:
                final_path.parent.mkdir(parents=True, exist_ok=True)
                os.replace(temp_path, final_path)
                temp_path = None
                created = True
            return StoredObject(
                key=key, sha256=sha256, size_bytes=size, created=created
            )
        except ObjectStoreError:
            raise
        except (OSError, ValueError) as exc:
            raise ObjectStoreError(
                f"failed to store object: {path.name}",
                details={"path": str(path)},
            ) from exc
        finally:
            if temp_path is not None:
                try:
                    temp_path.unlink(missing_ok=True)
                except OSError:
                    pass

    def put_bytes(self, data: bytes) -> StoredObject:
        """Store in-memory bytes, deduplicating by content hash."""

        if not isinstance(data, (bytes, bytearray, memoryview)):
            raise ObjectStoreError("data must be bytes-like")
        payload = bytes(data)
        sha256 = hashlib.sha256(payload).hexdigest()
        key = self.key_for_sha256(sha256)
        final_path = self._root / Path(key)
        if final_path.is_file():
            return StoredObject(
                key=key, sha256=sha256, size_bytes=len(payload), created=False
            )

        temp_path: Path | None = None
        try:
            fd, temp_name = tempfile.mkstemp(
                prefix="put-", suffix=".tmp", dir=str(self._tmp_dir)
            )
            temp_path = Path(temp_name)
            with os.fdopen(fd, "wb") as handle:
                handle.write(payload)
                handle.flush()
                os.fsync(handle.fileno())
            final_path.parent.mkdir(parents=True, exist_ok=True)
            os.replace(temp_path, final_path)
            temp_path = None
            return StoredObject(
                key=key, sha256=sha256, size_bytes=len(payload), created=True
            )
        except OSError as exc:
            raise ObjectStoreError("failed to store object bytes") from exc
        finally:
            if temp_path is not None:
                try:
                    temp_path.unlink(missing_ok=True)
                except OSError:
                    pass

    def path_for(self, key: str, *, must_exist: bool = True) -> Path:
        """Resolve an object key to a path, rejecting traversal or bad keys."""

        if not self.is_valid_key(key):
            raise ObjectStoreError(
                "invalid object key", details={"key": key}
            )
        path = self._root / Path(key)
        if must_exist and not path.is_file():
            raise ObjectStoreError(
                "object does not exist", details={"key": key}
            )
        return path

    def exists(self, key: str) -> bool:
        return self.is_valid_key(key) and self.path_for(key, must_exist=False).is_file()

    def cleanup_temporary_files(self) -> int:
        """Remove abandoned upload temp files; returns the count removed."""

        removed = 0
        try:
            for entry in self._tmp_dir.glob("*.tmp"):
                if entry.is_file():
                    entry.unlink(missing_ok=True)
                    removed += 1
        except OSError as exc:
            raise ObjectStoreError(
                "failed to clean object store temporary files"
            ) from exc
        return removed
