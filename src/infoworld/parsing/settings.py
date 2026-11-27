"""Persisted parsing-engine settings (OCR and ASR).

Settings live in the existing ``app_metadata`` table so no schema migration is
needed.  They are deliberately data-only: no executable is run while loading a
setting, and paths are validated again when an engine is actually invoked.

Defaults are chosen for a zero-install Windows experience: Windows' built-in
OCR is preferred, and ASR auto-detects an installed engine.  Users can pin a
specific engine/path in the desktop settings dialog.
"""

from __future__ import annotations

import json
import sqlite3
from dataclasses import asdict, dataclass
from typing import Any, Mapping

from ..domain.errors import ValidationError

__all__ = [
    "PARSING_SETTINGS_KEY",
    "ParsingSettings",
    "load_settings",
    "merge_settings",
    "save_settings",
]

PARSING_SETTINGS_KEY = "parsing_settings"
_SETTINGS_VERSION = 1
_MAX_PATH_LENGTH = 1024
_MAX_LANGUAGE_LENGTH = 100
_MAX_MODEL_LENGTH = 260

_OCR_MODES = frozenset({"auto", "windows", "tesseract", "off"})
_ASR_MODES = frozenset(
    {"auto", "faster_whisper", "whisper", "whisper_cpp", "off"}
)


@dataclass(frozen=True, slots=True)
class ParsingSettings:
    """User-selectable OCR/ASR engines and paths."""

    ocr_engine: str = "auto"
    tesseract_path: str = ""
    ocr_languages: str = "chi_sim+eng"
    windows_ocr_language: str = ""
    asr_engine: str = "auto"
    asr_command: str = ""
    asr_model: str = ""
    asr_language: str = "zh"
    faster_whisper_model: str = "base"

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "ocr_engine", _choice(self.ocr_engine, _OCR_MODES, "ocr_engine")
        )
        object.__setattr__(
            self, "asr_engine", _choice(self.asr_engine, _ASR_MODES, "asr_engine")
        )
        object.__setattr__(
            self,
            "tesseract_path",
            _text(self.tesseract_path, "tesseract_path", _MAX_PATH_LENGTH),
        )
        object.__setattr__(
            self,
            "ocr_languages",
            _text(self.ocr_languages, "ocr_languages", _MAX_LANGUAGE_LENGTH)
            or "chi_sim+eng",
        )
        object.__setattr__(
            self,
            "windows_ocr_language",
            _text(
                self.windows_ocr_language,
                "windows_ocr_language",
                _MAX_LANGUAGE_LENGTH,
            ),
        )
        object.__setattr__(
            self,
            "asr_command",
            _text(self.asr_command, "asr_command", _MAX_PATH_LENGTH),
        )
        object.__setattr__(
            self,
            "asr_model",
            _text(self.asr_model, "asr_model", _MAX_MODEL_LENGTH),
        )
        object.__setattr__(
            self,
            "asr_language",
            _text(self.asr_language, "asr_language", _MAX_LANGUAGE_LENGTH)
            or "zh",
        )
        object.__setattr__(
            self,
            "faster_whisper_model",
            _text(
                self.faster_whisper_model,
                "faster_whisper_model",
                _MAX_MODEL_LENGTH,
            )
            or "base",
        )

    def to_dict(self) -> dict[str, str]:
        return {key: str(value) for key, value in asdict(self).items()}

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "ParsingSettings":
        if not isinstance(value, Mapping):
            raise ValidationError(
                "parsing settings must be an object", field="settings"
            )
        unknown = set(value) - set(cls.__dataclass_fields__)
        if unknown:
            raise ValidationError(
                "unknown parsing setting",
                field="settings",
                details={"unknown": sorted(unknown)},
            )
        converted: dict[str, str] = {}
        for key, item in value.items():
            if item is None:
                converted[key] = ""
            elif isinstance(item, str):
                converted[key] = item
            else:
                raise ValidationError(
                    f"{key} must be text", field=f"settings.{key}"
                )
        return cls(**converted)


def load_settings(conn: sqlite3.Connection) -> ParsingSettings:
    """Load settings; missing or corrupt values fall back to defaults."""

    row = conn.execute(
        "SELECT value FROM app_metadata WHERE key = ?",
        (PARSING_SETTINGS_KEY,),
    ).fetchone()
    if row is None:
        return ParsingSettings()
    try:
        decoded = json.loads(str(row["value"]))
        if not isinstance(decoded, dict):
            return ParsingSettings()
        version = decoded.pop("version", _SETTINGS_VERSION)
        if version != _SETTINGS_VERSION:
            return ParsingSettings()
        return ParsingSettings.from_dict(decoded)
    except (json.JSONDecodeError, ValidationError, TypeError):
        return ParsingSettings()


def save_settings(conn: sqlite3.Connection, settings: ParsingSettings) -> None:
    if not isinstance(settings, ParsingSettings):
        raise TypeError("settings must be ParsingSettings")
    payload = settings.to_dict()
    payload["version"] = _SETTINGS_VERSION
    encoded = json.dumps(
        payload, ensure_ascii=False, sort_keys=True, separators=(",", ":")
    )
    conn.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (PARSING_SETTINGS_KEY, encoded),
    )


def merge_settings(
    current: ParsingSettings, patch: Mapping[str, Any]
) -> ParsingSettings:
    """Validate and merge a partial settings update."""

    if not isinstance(patch, Mapping):
        raise ValidationError(
            "settings patch must be an object", field="settings"
        )
    updates = ParsingSettings.from_dict(
        {**current.to_dict(), **dict(patch)}
    )
    return updates


def _choice(value: str, allowed: frozenset[str], field: str) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip().lower()
    if cleaned not in allowed:
        raise ValidationError(
            f"{field} must be one of: {', '.join(sorted(allowed))}",
            field=field,
            details={"allowed": sorted(allowed)},
        )
    return cleaned


def _text(value: str, field: str, maximum: int) -> str:
    if value is None:
        return ""
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip()
    if len(cleaned) > maximum:
        raise ValidationError(
            f"{field} must be at most {maximum} characters", field=field
        )
    if "\x00" in cleaned:
        raise ValidationError(f"{field} contains a NUL byte", field=field)
    return cleaned
