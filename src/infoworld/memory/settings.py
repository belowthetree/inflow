"""``app_metadata.memory_settings`` version 1.

Behaviour learning is opt-in and the defaults below are the safe defaults: no
behaviour events are recorded, no free-text query is stored, and no history is
backfilled.  Every semantic change is validated, merged atomically, persisted
with a bumped ``settings_revision``, and described by a canonical
``settings_hash`` so derived snapshots and cursors can be invalidated instead of
silently reused under a different formula.
"""

from __future__ import annotations

import json
import sqlite3
from dataclasses import dataclass, field
from typing import Any, Mapping

from ..domain.errors import ValidationError
from ..domain.memory import canonical_json, sha256_hex
from .timezones import resolve_time_zone

__all__ = [
    "MEMORY_SETTINGS_KEY",
    "MEMORY_SETTINGS_VERSION",
    "HighFrequencyThresholds",
    "MemorySettings",
    "load_memory_settings",
    "memory_settings_payload",
    "merge_memory_settings",
    "save_memory_settings",
]

MEMORY_SETTINGS_KEY = "memory_settings"
MEMORY_SETTINGS_VERSION = 1

_MAX_RETENTION_DAYS = 3650
_MAX_MONTHS = 120
_MAX_CONTEXT_ENTRIES = 50
_MAX_CONTEXT_CHARS = 100_000
_MAX_HALF_LIFE_DAYS = 3650
_MAX_BURST_SECONDS = 3600
_MAX_INTEGRITY_AGE_DAYS = 365
_WINDOW_CHOICES = (7, 30, 90)


def _int_setting(
    value: Any,
    *,
    field_name: str,
    minimum: int,
    maximum: int,
) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(
            f"{field_name} must be an integer", field=f"settings.{field_name}"
        )
    if not minimum <= value <= maximum:
        raise ValidationError(
            f"{field_name} must be between {minimum} and {maximum}",
            field=f"settings.{field_name}",
            details={"minimum": minimum, "maximum": maximum},
        )
    return value


def _bool_setting(value: Any, *, field_name: str) -> bool:
    if not isinstance(value, bool):
        raise ValidationError(
            f"{field_name} must be a boolean", field=f"settings.{field_name}"
        )
    return value


@dataclass(frozen=True, slots=True)
class HighFrequencyThresholds:
    """Deterministic promotion thresholds for a derived demand entry."""

    window_days: int = 30
    min_count: int = 5
    min_active_days: int = 3
    min_distinct_sessions: int = 3

    def __post_init__(self) -> None:
        if self.window_days not in _WINDOW_CHOICES:
            raise ValidationError(
                "window_days must be one of 7, 30, 90",
                field="settings.high_frequency.window_days",
                details={"allowed": list(_WINDOW_CHOICES)},
            )
        _int_setting(
            self.min_count,
            field_name="high_frequency.min_count",
            minimum=1,
            maximum=1000,
        )
        _int_setting(
            self.min_active_days,
            field_name="high_frequency.min_active_days",
            minimum=1,
            maximum=90,
        )
        _int_setting(
            self.min_distinct_sessions,
            field_name="high_frequency.min_distinct_sessions",
            minimum=1,
            maximum=90,
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "window_days": self.window_days,
            "min_count": self.min_count,
            "min_active_days": self.min_active_days,
            "min_distinct_sessions": self.min_distinct_sessions,
        }

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "HighFrequencyThresholds":
        if not isinstance(value, Mapping):
            raise ValidationError(
                "high_frequency must be an object",
                field="settings.high_frequency",
            )
        allowed = set(cls.__dataclass_fields__)
        unknown = set(value) - allowed
        if unknown:
            raise ValidationError(
                "unknown high_frequency setting",
                field="settings.high_frequency",
                details={"unknown": sorted(str(key) for key in unknown)},
            )
        kwargs = {key: value[key] for key in allowed if key in value}
        return cls(**kwargs)


@dataclass(frozen=True, slots=True)
class MemorySettings:
    """Validated, versioned memory settings payload."""

    version: int = MEMORY_SETTINGS_VERSION
    demand_collection_enabled: bool = False
    store_query_text: bool = False
    event_retention_days: int = 180
    daily_snapshot_retention_days: int = 90
    monthly_snapshot_retention_months: int = 12
    settings_revision: int = 1
    burst_seconds: int = 60
    half_life_days: int = 30
    high_frequency: HighFrequencyThresholds = field(
        default_factory=HighFrequencyThresholds
    )
    max_context_entries: int = 6
    max_context_chars: int = 2000
    integrity_check_max_age_days: int = 7
    time_zone: str = "system"

    def __post_init__(self) -> None:
        if self.version != MEMORY_SETTINGS_VERSION:
            raise ValidationError(
                "unsupported memory settings version",
                field="settings.version",
                details={"supported": MEMORY_SETTINGS_VERSION},
            )
        _bool_setting(
            self.demand_collection_enabled,
            field_name="demand_collection_enabled",
        )
        _bool_setting(self.store_query_text, field_name="store_query_text")
        _int_setting(
            self.event_retention_days,
            field_name="event_retention_days",
            minimum=1,
            maximum=_MAX_RETENTION_DAYS,
        )
        _int_setting(
            self.daily_snapshot_retention_days,
            field_name="daily_snapshot_retention_days",
            minimum=1,
            maximum=_MAX_RETENTION_DAYS,
        )
        _int_setting(
            self.monthly_snapshot_retention_months,
            field_name="monthly_snapshot_retention_months",
            minimum=1,
            maximum=_MAX_MONTHS,
        )
        _int_setting(
            self.settings_revision,
            field_name="settings_revision",
            minimum=1,
            maximum=1_000_000,
        )
        _int_setting(
            self.burst_seconds,
            field_name="burst_seconds",
            minimum=1,
            maximum=_MAX_BURST_SECONDS,
        )
        _int_setting(
            self.half_life_days,
            field_name="half_life_days",
            minimum=1,
            maximum=_MAX_HALF_LIFE_DAYS,
        )
        _int_setting(
            self.max_context_entries,
            field_name="max_context_entries",
            minimum=1,
            maximum=_MAX_CONTEXT_ENTRIES,
        )
        _int_setting(
            self.max_context_chars,
            field_name="max_context_chars",
            minimum=1,
            maximum=_MAX_CONTEXT_CHARS,
        )
        _int_setting(
            self.integrity_check_max_age_days,
            field_name="integrity_check_max_age_days",
            minimum=1,
            maximum=_MAX_INTEGRITY_AGE_DAYS,
        )
        if not isinstance(self.high_frequency, HighFrequencyThresholds):
            raise ValidationError(
                "high_frequency must be HighFrequencyThresholds",
                field="settings.high_frequency",
            )
        if not isinstance(self.time_zone, str) or not self.time_zone.strip():
            raise ValidationError(
                "time_zone must be text",
                field="settings.time_zone",
            )
        # Validated once here so a persisted setting can never be unresolvable
        # at query time.
        resolve_time_zone(self.time_zone)

    # ------------------------------------------------------------------
    # Serialisation
    # ------------------------------------------------------------------
    def to_dict(self) -> dict[str, Any]:
        return {
            "version": self.version,
            "demand_collection_enabled": self.demand_collection_enabled,
            "store_query_text": self.store_query_text,
            "event_retention_days": self.event_retention_days,
            "daily_snapshot_retention_days": self.daily_snapshot_retention_days,
            "monthly_snapshot_retention_months": (
                self.monthly_snapshot_retention_months
            ),
            "settings_revision": self.settings_revision,
            "burst_seconds": self.burst_seconds,
            "half_life_days": self.half_life_days,
            "high_frequency": self.high_frequency.to_dict(),
            "max_context_entries": self.max_context_entries,
            "max_context_chars": self.max_context_chars,
            "integrity_check_max_age_days": self.integrity_check_max_age_days,
            "time_zone": self.time_zone,
        }

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "MemorySettings":
        """Decode a full or partial payload, filling omitted keys with defaults."""

        if not isinstance(value, Mapping):
            raise ValidationError(
                "memory settings must be an object", field="settings"
            )
        allowed = set(cls.__dataclass_fields__)
        unknown = set(value) - allowed
        if unknown:
            raise ValidationError(
                "unknown memory setting",
                field="settings",
                details={"unknown": sorted(str(key) for key in unknown)},
            )
        kwargs: dict[str, Any] = {}
        for key, raw in value.items():
            if key == "high_frequency":
                kwargs[key] = HighFrequencyThresholds.from_dict(raw)
            elif key == "version":
                if isinstance(raw, bool) or not isinstance(raw, int):
                    raise ValidationError(
                        "version must be an integer", field="settings.version"
                    )
                kwargs[key] = raw
            else:
                kwargs[key] = raw
        return cls(**kwargs)

    # ------------------------------------------------------------------
    # Derived values
    # ------------------------------------------------------------------
    @property
    def settings_hash(self) -> str:
        """Canonical hash of the whole persisted payload.

        ``settings_revision`` is included: every accepted settings write
        invalidates dependent snapshots/cursors instead of reusing a result
        produced under an earlier revision.
        """

        return "sha256:" + sha256_hex(canonical_json(self.to_dict()))

    @property
    def window_days(self) -> tuple[int, int, int]:
        """The three fixed rolling windows every demand row is computed for."""

        return _WINDOW_CHOICES

    def with_patch(self, patch: Mapping[str, Any]) -> "MemorySettings":
        """Validate a partial update and return a new, bumped settings object."""

        merged = self.to_dict()
        merged.pop("version", None)
        merged["settings_revision"] = self.settings_revision + 1
        for key, raw in _normalise_patch(patch).items():
            merged[key] = raw
        merged["version"] = MEMORY_SETTINGS_VERSION
        return MemorySettings.from_dict(merged)


_PATCH_KEYS = frozenset(
    {
        "demand_collection_enabled",
        "store_query_text",
        "event_retention_days",
        "daily_snapshot_retention_days",
        "monthly_snapshot_retention_months",
        "burst_seconds",
        "half_life_days",
        "high_frequency",
        "max_context_entries",
        "max_context_chars",
        "integrity_check_max_age_days",
        "time_zone",
    }
)


def _normalise_patch(patch: Mapping[str, Any]) -> dict[str, Any]:
    if not isinstance(patch, Mapping):
        raise ValidationError(
            "settings patch must be an object", field="settings"
        )
    unknown = set(patch) - _PATCH_KEYS
    if unknown:
        raise ValidationError(
            "unknown memory setting",
            field="settings",
            details={"unknown": sorted(str(key) for key in unknown)},
        )
    if not patch:
        raise ValidationError(
            "settings patch must change at least one setting",
            field="settings",
        )
    normalised: dict[str, Any] = {}
    for key, raw in patch.items():
        if key == "high_frequency":
            normalised[key] = HighFrequencyThresholds.from_dict(raw).to_dict()
        elif key in {"demand_collection_enabled", "store_query_text"}:
            normalised[key] = _bool_setting(raw, field_name=key)
        elif key == "time_zone":
            if not isinstance(raw, str) or not raw.strip():
                raise ValidationError(
                    "time_zone must be text", field="settings.time_zone"
                )
            resolve_time_zone(raw)
            normalised[key] = raw.strip()
        else:
            normalised[key] = raw
    return normalised


def merge_memory_settings(
    current: MemorySettings, patch: Mapping[str, Any]
) -> MemorySettings:
    """Return the merged settings; every update bumps ``settings_revision``."""

    if not isinstance(current, MemorySettings):
        raise TypeError("current must be MemorySettings")
    return current.with_patch(patch)


def load_memory_settings(conn: sqlite3.Connection) -> MemorySettings:
    """Load settings; a missing/corrupt payload falls back to safe defaults."""

    row = conn.execute(
        "SELECT value FROM app_metadata WHERE key = ?", (MEMORY_SETTINGS_KEY,)
    ).fetchone()
    if row is None:
        return MemorySettings()
    try:
        decoded = json.loads(str(row["value"]))
        if not isinstance(decoded, dict):
            return MemorySettings()
        return MemorySettings.from_dict(decoded)
    except (json.JSONDecodeError, ValidationError, TypeError, ValueError):
        return MemorySettings()


def memory_settings_payload(settings: MemorySettings) -> dict[str, Any]:
    """Return the API/DTO payload (non-sensitive settings only)."""

    payload = settings.to_dict()
    payload["settings_hash"] = settings.settings_hash
    return payload


def save_memory_settings(
    conn: sqlite3.Connection, settings: MemorySettings
) -> None:
    """Persist the full payload canonically in the caller's transaction."""

    if not isinstance(settings, MemorySettings):
        raise TypeError("settings must be MemorySettings")
    encoded = canonical_json(settings.to_dict())
    conn.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (MEMORY_SETTINGS_KEY, encoded),
    )
