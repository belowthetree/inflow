"""Resolve the active data directory and its small bootstrap locator.

The bootstrap file lives below the *default root*, never below the directory
it points to.  It contains no credentials and no application data::

    {"version": 1, "data_dir": "C:\\Users\\me\\InfoWorldData"}

Explicit caller input has highest priority, followed by ``INFOWORLD_DATA_DIR``
and the locator.  ``INFOWORLD_HOME`` changes only the default root, which also
makes isolated tests possible without changing the process home directory.
"""

from __future__ import annotations

import json
import os
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Mapping

from ..domain.errors import InfoWorldError, ValidationError
from .paths import canonical_data_dir

__all__ = [
    "BOOTSTRAP_FILENAME",
    "BOOTSTRAP_VERSION",
    "DATA_DIR_ENV",
    "HOME_ENV",
    "DataDirResolution",
    "bootstrap_path",
    "default_root_data_dir",
    "read_bootstrap_data_dir",
    "resolve_data_dir",
    "update_bootstrap_data_dir",
]

DATA_DIR_ENV = "INFOWORLD_DATA_DIR"
HOME_ENV = "INFOWORLD_HOME"
BOOTSTRAP_FILENAME = "bootstrap.json"
BOOTSTRAP_VERSION = 1
_MAX_PATH_CHARS = 4096


@dataclass(frozen=True, slots=True)
class DataDirResolution:
    """The active directory plus immutable facts about how it was selected."""

    data_dir: Path
    default_data_dir: Path
    configured_data_dir: Path
    source: str  # explicit | environment | settings | default

    @property
    def can_update(self) -> bool:
        """Only bootstrap-selected/default cores can change the locator."""

        return self.source in {"settings", "default"}


def default_root_data_dir() -> Path:
    """Return ``INFOWORLD_HOME`` or ``~/.infoworld`` in canonical form."""

    override = os.environ.get(HOME_ENV)
    if override is not None and override.strip():
        return _normalise_path(override, field=HOME_ENV)
    return _normalise_path(Path.home() / ".infoworld", field="data_dir")


def bootstrap_path(default_data_dir: str | Path | None = None) -> Path:
    root = (
        default_root_data_dir()
        if default_data_dir is None
        else _normalise_path(default_data_dir, field="data_dir")
    )
    return root / BOOTSTRAP_FILENAME


def read_bootstrap_data_dir(
    default_data_dir: str | Path | None = None,
) -> Path | None:
    """Read a valid locator, or return ``None`` for absent/corrupt settings.

    Locators produced by InfoWorld are absolute.  For hand-authored files a
    relative path is interpreted relative to the default root, making a
    portable ``INFOWORLD_HOME`` self-contained.  Unknown JSON fields are
    ignored so a newer compatible writer can add non-secret metadata.
    """

    path = bootstrap_path(default_data_dir)
    try:
        with open(path, "r", encoding="utf-8") as handle:
            payload: Any = json.load(handle)
        if not isinstance(payload, Mapping):
            return None
        version = payload.get("version")
        if (
            isinstance(version, bool)
            or not isinstance(version, int)
            or version != BOOTSTRAP_VERSION
        ):
            return None
        value = payload.get("data_dir")
        if not isinstance(value, str) or not value.strip() or "\x00" in value:
            return None
        if len(value) > _MAX_PATH_CHARS:
            return None
        candidate = Path(value.strip()).expanduser()
        if not candidate.is_absolute():
            candidate = path.parent / candidate
        return canonical_data_dir(candidate)
    except (OSError, ValueError, TypeError, RuntimeError, json.JSONDecodeError):
        # A broken optional locator must not prevent an offline default library
        # from opening.  Updating settings atomically replaces the broken file.
        return None


def resolve_data_dir(data_dir: str | Path | None = None) -> DataDirResolution:
    """Resolve explicit > environment > bootstrap > default precedence."""

    default_dir = default_root_data_dir()
    configured_from_settings = read_bootstrap_data_dir(default_dir)
    configured = configured_from_settings or default_dir
    if data_dir is not None:
        return DataDirResolution(
            _normalise_explicit(data_dir), default_dir, configured, "explicit"
        )

    environment = os.environ.get(DATA_DIR_ENV)
    if environment is not None and environment.strip():
        return DataDirResolution(
            _normalise_path(environment, field=DATA_DIR_ENV),
            default_dir,
            configured,
            "environment",
        )

    if configured_from_settings is not None:
        return DataDirResolution(
            configured_from_settings,
            default_dir,
            configured_from_settings,
            "settings",
        )
    return DataDirResolution(default_dir, default_dir, default_dir, "default")


def update_bootstrap_data_dir(data_dir: str | Path) -> DataDirResolution:
    """Validate ``data_dir`` and atomically update only the locator file.

    No database is opened and no old object is copied, moved, or deleted.  A
    tiny temporary file verifies that an already-existing target is writable;
    it is removed immediately and is never named ``infoworld.db``.
    """

    target = _normalise_explicit(data_dir)
    default_dir = default_root_data_dir()
    try:
        target.mkdir(parents=True, exist_ok=True)
        if not target.is_dir():
            raise OSError("not a directory")
        descriptor, probe_name = tempfile.mkstemp(
            prefix=".infoworld-write-test-", dir=target
        )
        os.close(descriptor)
        Path(probe_name).unlink()
    except OSError as exc:
        raise InfoWorldError(
            "cannot create or write the requested data directory",
            code="data_directory_error",
        ) from exc

    locator = bootstrap_path(default_dir)
    temporary: Path | None = None
    try:
        locator.parent.mkdir(parents=True, exist_ok=True)
        descriptor, temporary_name = tempfile.mkstemp(
            prefix=".bootstrap.", suffix=".tmp", dir=locator.parent
        )
        temporary = Path(temporary_name)
        with os.fdopen(descriptor, "w", encoding="utf-8", newline="\n") as handle:
            json.dump(
                {"version": BOOTSTRAP_VERSION, "data_dir": str(target)},
                handle,
                ensure_ascii=False,
                separators=(",", ":"),
            )
            handle.write("\n")
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temporary, locator)
        temporary = None
    except OSError as exc:
        raise InfoWorldError(
            "cannot update the data directory locator",
            code="data_directory_error",
        ) from exc
    finally:
        if temporary is not None:
            try:
                temporary.unlink(missing_ok=True)
            except OSError:
                pass

    return DataDirResolution(target, default_dir, target, "settings")


def _normalise_explicit(value: str | Path) -> Path:
    if isinstance(value, str) and not value.strip():
        raise ValidationError("data_dir must not be empty", field="data_dir")
    return _normalise_path(value, field="data_dir")


def _normalise_path(value: str | Path, *, field: str) -> Path:
    if not isinstance(value, (str, Path)):
        raise ValidationError(f"{field} must be a path", field=field)
    text = str(value)
    if len(text) > _MAX_PATH_CHARS or "\x00" in text:
        raise ValidationError(f"{field} is not a valid path", field=field)
    try:
        return canonical_data_dir(value)
    except (OSError, ValueError, TypeError, RuntimeError) as exc:
        raise ValidationError(f"{field} is not a valid path", field=field) from exc
