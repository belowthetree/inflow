"""Time-zone resolution and left-closed calendar windows for memory stats.

Memory uses UTC for storage and the user's zone only for display, day/month
buckets, ``active_days`` and rolling window boundaries.  Windows are always
``[from, to)`` and are cut on the user's local calendar, so a window can hold
23 or 25 local hours across a DST transition.

The interpreter may ship without an IANA database (Windows without ``tzdata``).
:func:`resolve_time_zone` therefore prefers :class:`zoneinfo.ZoneInfo`, then a
small built-in rule table for the most common zones, and raises a stable
validation error for anything it cannot resolve instead of silently treating an
unknown zone as UTC.
"""

from __future__ import annotations

import os
from dataclasses import dataclass
from datetime import date, datetime, time, timedelta, timezone, tzinfo
from typing import Iterable

from ..domain.errors import ValidationError
from ..domain.validation import UTC, ensure_utc

__all__ = [
    "MemoryTimeZone",
    "active_day_count",
    "local_day",
    "local_to_utc",
    "local_wall_time",
    "resolve_time_zone",
    "utc_subtract_days",
    "window_bounds",
]

_ZONE_ENV_VARS = ("INFOWORLD_TIME_ZONE", "TZ")
_MAX_WINDOW_DAYS = 3650
_GAP_SEARCH_MINUTES = 180


@dataclass(frozen=True, slots=True)
class MemoryTimeZone:
    """A resolved zone plus the stable name written into memory results."""

    name: str
    zone: tzinfo


def _invalid_zone(value: str) -> ValidationError:
    return ValidationError(
        "time_zone must be 'system' or a resolvable IANA zone name",
        field="time_zone",
        code="memory_invalid_query",
        details={"time_zone": value},
    )


def _try_zoneinfo(name: str) -> tzinfo | None:
    try:
        from zoneinfo import ZoneInfo

        return ZoneInfo(name)
    except Exception:  # noqa: BLE001 - missing tzdata/unknown key both fall back
        return None


def _zone_name(zone: tzinfo) -> str:
    key = getattr(zone, "key", None)
    if isinstance(key, str) and key:
        return key
    label = zone.tzname(None)
    return label or "UTC"


def resolve_time_zone(
    value: str | None = None, *, now: datetime | None = None
) -> MemoryTimeZone:
    """Resolve ``system`` or an explicit IANA name to a usable zone.

    ``system`` first honours ``INFOWORLD_TIME_ZONE``/``TZ`` (which keeps the
    result explicit and reproducible), then the current local offset.  Without
    an IANA database the local fallback is a fixed offset; that limitation is
    reported by the resolved name (``UTC+08:00``) rather than hidden.
    """

    candidate = (value or "system").strip()
    if not candidate:
        candidate = "system"
    if candidate.lower() == "system":
        for env_name in _ZONE_ENV_VARS:
            env_value = os.environ.get(env_name, "").strip()
            if not env_value:
                continue
            zone = _try_zoneinfo(env_value)
            if zone is not None:
                return MemoryTimeZone(env_value, zone)
        instant = (
            ensure_utc(now, field="now") if now is not None else datetime.now(UTC)
        )
        local = instant.astimezone()
        offset = local.utcoffset() or timedelta(0)
        label = _offset_label(offset)
        return MemoryTimeZone(label, timezone(offset, label))
    if candidate.upper() in {"UTC", "GMT", "ETC/UTC", "Z"}:
        return MemoryTimeZone("UTC", UTC)
    zone = _try_zoneinfo(candidate)
    if zone is not None:
        return MemoryTimeZone(candidate, zone)
    fallback = _fallback_zone(candidate)
    if fallback is not None:
        return MemoryTimeZone(candidate, fallback)
    raise _invalid_zone(candidate)


def _offset_label(offset: timedelta) -> str:
    total = int(offset.total_seconds())
    if total == 0:
        return "UTC"
    sign = "+" if total > 0 else "-"
    total = abs(total)
    hours, remainder = divmod(total, 3600)
    minutes = remainder // 60
    return f"UTC{sign}{hours:02d}:{minutes:02d}"


def local_day(value: datetime, zone: MemoryTimeZone) -> date:
    """Return the local calendar day of a UTC instant."""

    return ensure_utc(value, field="timestamp").astimezone(zone.zone).date()


def local_wall_time(value: datetime, zone: MemoryTimeZone) -> datetime:
    """Return the local wall clock of a UTC instant as a naive datetime."""

    local = ensure_utc(value, field="timestamp").astimezone(zone.zone)
    return local.replace(tzinfo=None)


def local_to_utc(naive_local: datetime, zone: MemoryTimeZone) -> datetime:
    """Convert a local wall time to UTC using explicit gap/overlap rules.

    An overlapping local time (DST end) resolves to the earlier instant
    (``fold=0``).  A non-existent local time (DST start) shifts forward until
    the next existing local time, matching the design's window rule.
    """

    if not isinstance(naive_local, datetime) or naive_local.tzinfo is not None:
        raise ValidationError(
            "local time must be a naive datetime", field="local_time"
        )
    first = naive_local.replace(tzinfo=zone.zone, fold=0).astimezone(UTC)
    if _round_trips(first, naive_local, zone):
        second = naive_local.replace(tzinfo=zone.zone, fold=1).astimezone(UTC)
        if _round_trips(second, naive_local, zone) and second < first:
            return second
        return first
    shifted = naive_local
    for _ in range(_GAP_SEARCH_MINUTES):
        shifted = shifted + timedelta(minutes=1)
        candidate = shifted.replace(tzinfo=zone.zone, fold=0).astimezone(UTC)
        if _round_trips(candidate, shifted, zone):
            return candidate
    # Defensive: a zone without any valid mapping for this wall time is
    # treated as its fold=0 interpretation rather than inventing a time.
    return first


def _round_trips(candidate: datetime, naive_local: datetime, zone: MemoryTimeZone) -> bool:
    return candidate.astimezone(zone.zone).replace(tzinfo=None) == naive_local


def utc_subtract_days(
    value: datetime, days: int, zone: MemoryTimeZone
) -> datetime:
    """Subtract ``days`` local calendar days from an instant, keeping wall time.

    The local wall clock is preserved and re-resolved in the same zone, so the
    elapsed UTC time can differ from ``days * 24h`` across a DST transition.
    """

    if isinstance(days, bool) or not isinstance(days, int) or days < 0:
        raise ValidationError(
            "days must be a non-negative integer", field="days"
        )
    instant = ensure_utc(value, field="timestamp")
    local = instant.astimezone(zone.zone)
    target_date = local.date() - timedelta(days=days)
    target_wall = datetime.combine(target_date, local.time().replace(tzinfo=None))
    return local_to_utc(target_wall, zone)


def window_bounds(
    as_of: datetime, window_days: int, zone: MemoryTimeZone
) -> tuple[datetime, datetime]:
    """Return the left-closed ``[start, end)`` window ending at ``as_of``."""

    if (
        isinstance(window_days, bool)
        or not isinstance(window_days, int)
        or not 1 <= window_days <= _MAX_WINDOW_DAYS
    ):
        raise ValidationError(
            f"window_days must be between 1 and {_MAX_WINDOW_DAYS}",
            field="window_days",
        )
    end = ensure_utc(as_of, field="as_of")
    start = utc_subtract_days(end, window_days, zone)
    return start, end


def previous_window_bounds(
    as_of: datetime, window_days: int, zone: MemoryTimeZone
) -> tuple[datetime, datetime]:
    """Return the equal-length window immediately before the current one."""

    start, _end = window_bounds(as_of, window_days, zone)
    return utc_subtract_days(start, window_days, zone), start


def active_day_count(values: Iterable[datetime], zone: MemoryTimeZone) -> int:
    """Count distinct local calendar days that contain at least one instant."""

    days: set[date] = set()
    for value in values:
        days.add(local_day(value, zone))
    return len(days)


# ---------------------------------------------------------------------------
# Fallback rule zones (used only when no IANA database is installed)
# ---------------------------------------------------------------------------


class _RuleTimeZone(tzinfo):
    """A minimal DST zone with explicit EU/US/AU transition rules.

    It exists so memory windows keep DST semantics on interpreters without
    ``tzdata``.  Real IANA zones from :mod:`zoneinfo` always win when present.
    """

    def __init__(
        self,
        name: str,
        *,
        standard: timedelta,
        daylight: timedelta,
        rule: str,
    ) -> None:
        self._name = name
        self._standard = standard
        self._daylight = daylight
        self._rule = rule
        self.key = name

    # -- tzinfo API ---------------------------------------------------
    def utcoffset(self, dt: datetime | None) -> timedelta | None:
        if dt is None:
            return self._standard
        return self._daylight if self._is_dst(dt) else self._standard

    def dst(self, dt: datetime | None) -> timedelta | None:
        if dt is None:
            return timedelta(0)
        return self._daylight - self._standard if self._is_dst(dt) else timedelta(0)

    def tzname(self, dt: datetime | None) -> str | None:
        return self._name

    def fromutc(self, dt: datetime) -> datetime:
        """Convert a UTC instant (labelled with this zone) to local wall time."""

        if dt.tzinfo is not self:
            raise ValueError("fromutc: dt.tzinfo is not this zone")
        utc = dt.replace(tzinfo=UTC)
        return (utc + self._offset_for_instant(utc)).replace(tzinfo=self)

    def __repr__(self) -> str:  # pragma: no cover - debugging aid
        return f"_RuleTimeZone({self._name!r})"

    # -- rules --------------------------------------------------------
    def _offset_for_instant(self, utc: datetime) -> timedelta:
        if self._rule == "none":
            return self._standard
        start, end = self._transitions(utc.year)
        if self._rule == "au":
            in_daylight = utc >= start or utc < end
        else:
            in_daylight = start <= utc < end
        return self._daylight if in_daylight else self._standard

    def _transitions(self, year: int) -> tuple[datetime, datetime]:
        """Return the DST start/end instants in UTC for ``year``."""

        if self._rule == "eu":
            start = datetime.combine(
                _last_weekday(year, 3, 6), time(1, 0), UTC
            )
            end = datetime.combine(
                _last_weekday(year, 10, 6), time(1, 0), UTC
            )
            return start, end
        if self._rule == "us":
            start = (
                datetime.combine(_nth_weekday(year, 3, 6, 2), time(2, 0))
                - self._standard
            ).replace(tzinfo=UTC)
            end = (
                datetime.combine(_nth_weekday(year, 11, 6, 1), time(2, 0))
                - self._daylight
            ).replace(tzinfo=UTC)
            return start, end
        if self._rule == "au":
            start = (
                datetime.combine(_nth_weekday(year, 10, 6, 1), time(2, 0))
                - self._standard
            ).replace(tzinfo=UTC)
            end = (
                datetime.combine(_nth_weekday(year, 4, 6, 1), time(3, 0))
                - self._daylight
            ).replace(tzinfo=UTC)
            return start, end
        return (
            datetime.combine(date(year, 1, 1), time(0, 0), UTC),
            datetime.combine(date(year, 1, 1), time(0, 0), UTC),
        )

    def _is_dst(self, dt: datetime) -> bool:
        fold = int(getattr(dt, "fold", 0) or 0)
        day = dt.date()
        wall = dt.time()
        if self._rule == "none":
            return False
        if self._rule == "eu":
            start_day = _last_weekday(day.year, 3, 6)  # Sunday
            end_day = _last_weekday(day.year, 10, 6)
            if day < start_day or day > end_day:
                return False
            if day == start_day:
                # 01:00 UTC == 02:00 standard == the first missing hour.
                return wall >= time(3, 0)
            if day == end_day:
                # 01:00 UTC == 02:00 daylight; 02:00-03:00 is ambiguous.
                if wall < time(2, 0):
                    return True
                if wall < time(3, 0):
                    return fold == 0
                return False
            return True
        if self._rule == "us":
            start_day = _nth_weekday(day.year, 3, 6, 2)  # second Sunday
            end_day = _nth_weekday(day.year, 11, 6, 1)  # first Sunday
            if day < start_day or day > end_day:
                return False
            if day == start_day:
                return wall >= time(3, 0)
            if day == end_day:
                if wall < time(1, 0):
                    return True
                if wall < time(2, 0):
                    return fold == 0
                return False
            return True
        if self._rule == "au":
            start_day = _nth_weekday(day.year, 10, 6, 1)  # first Sunday
            end_day = _nth_weekday(day.year, 4, 6, 1)  # first Sunday
            if day < end_day:
                return True
            if day == end_day:
                if wall < time(2, 0):
                    return True
                if wall < time(3, 0):
                    return fold == 0
                return False
            if day > start_day:
                return True
            if day == start_day:
                return wall >= time(3, 0)
            return False
        return False  # pragma: no cover - unknown rule


def _nth_weekday(year: int, month: int, weekday: int, nth: int) -> date:
    first = date(year, month, 1)
    offset = (weekday - first.weekday()) % 7
    return first + timedelta(days=offset + (nth - 1) * 7)


def _last_weekday(year: int, month: int, weekday: int) -> date:
    if month == 12:
        last = date(year, 12, 31)
    else:
        last = date(year, month + 1, 1) - timedelta(days=1)
    offset = (last.weekday() - weekday) % 7
    return last - timedelta(days=offset)


_FALLBACK_ZONES: dict[str, _RuleTimeZone] = {
    "Europe/London": _RuleTimeZone(
        "Europe/London",
        standard=timedelta(hours=0),
        daylight=timedelta(hours=1),
        rule="eu",
    ),
    "Europe/Berlin": _RuleTimeZone(
        "Europe/Berlin",
        standard=timedelta(hours=1),
        daylight=timedelta(hours=2),
        rule="eu",
    ),
    "Europe/Paris": _RuleTimeZone(
        "Europe/Paris",
        standard=timedelta(hours=1),
        daylight=timedelta(hours=2),
        rule="eu",
    ),
    "America/New_York": _RuleTimeZone(
        "America/New_York",
        standard=timedelta(hours=-5),
        daylight=timedelta(hours=-4),
        rule="us",
    ),
    "America/Chicago": _RuleTimeZone(
        "America/Chicago",
        standard=timedelta(hours=-6),
        daylight=timedelta(hours=-5),
        rule="us",
    ),
    "Asia/Shanghai": _RuleTimeZone(
        "Asia/Shanghai",
        standard=timedelta(hours=8),
        daylight=timedelta(hours=8),
        rule="none",
    ),
    "Asia/Tokyo": _RuleTimeZone(
        "Asia/Tokyo",
        standard=timedelta(hours=9),
        daylight=timedelta(hours=9),
        rule="none",
    ),
    "Australia/Sydney": _RuleTimeZone(
        "Australia/Sydney",
        standard=timedelta(hours=10),
        daylight=timedelta(hours=11),
        rule="au",
    ),
}


def _fallback_zone(name: str) -> tzinfo | None:
    return _FALLBACK_ZONES.get(name)
