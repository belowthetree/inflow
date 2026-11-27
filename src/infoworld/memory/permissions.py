"""Permission epoch and behaviour-observation watermarks.

``permission_epoch`` is deliberately separate from ``memory_settings``: a
security/visibility change must invalidate cursors and snapshots without
pretending a user setting changed.  The observation watermark records when
behaviour learning was first enabled so a rolling window that starts earlier
than that instant is reported as ``partial`` instead of claiming a complete
30-day history.

Both values live in ``app_metadata`` as small integers/timestamps so they are
backed up together with the database.
"""

from __future__ import annotations

import sqlite3
from datetime import datetime

from ..domain.validation import format_timestamp, parse_timestamp, utc_now

__all__ = [
    "OBSERVATION_STARTED_KEY",
    "PERMISSION_EPOCH_KEY",
    "bump_permission_epoch",
    "mark_observation_started",
    "observation_started_at",
    "permission_epoch",
]

PERMISSION_EPOCH_KEY = "memory_permission_epoch"
OBSERVATION_STARTED_KEY = "memory_observation_started_at"


def _read_metadata(conn: sqlite3.Connection, key: str) -> str | None:
    row = conn.execute(
        "SELECT value FROM app_metadata WHERE key = ?", (key,)
    ).fetchone()
    if row is None:
        return None
    return str(row["value"])


def permission_epoch(conn: sqlite3.Connection) -> int:
    """Return the current permission epoch (0 when never bumped)."""

    raw = _read_metadata(conn, PERMISSION_EPOCH_KEY)
    if raw is None:
        return 0
    try:
        value = int(raw)
    except (TypeError, ValueError):
        return 0
    return value if value >= 0 else 0


def bump_permission_epoch(
    conn: sqlite3.Connection, *, now: datetime | None = None
) -> int:
    """Increment the epoch in the caller's transaction and return it.

    Callers must use this inside the same transaction that applies a
    security/visibility change so cursors and snapshots can never be served
    under the old scope.
    """

    timestamp = utc_now() if now is None else now
    next_value = permission_epoch(conn) + 1
    conn.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (PERMISSION_EPOCH_KEY, str(next_value)),
    )
    conn.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        ("memory_permission_epoch_updated_at", format_timestamp(timestamp)),
    )
    return next_value


def observation_started_at(conn: sqlite3.Connection) -> datetime | None:
    """Return when behaviour learning was first enabled, if it ever was."""

    raw = _read_metadata(conn, OBSERVATION_STARTED_KEY)
    if raw is None:
        return None
    try:
        return parse_timestamp(raw, field=OBSERVATION_STARTED_KEY)
    except Exception:  # noqa: BLE001 - a corrupt watermark reads as unknown
        return None


def mark_observation_started(
    conn: sqlite3.Connection, *, now: datetime | None = None
) -> datetime:
    """Record the first observation instant idempotently and return it."""

    existing = observation_started_at(conn)
    if existing is not None:
        return existing
    timestamp = utc_now() if now is None else now
    conn.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO NOTHING",
        (OBSERVATION_STARTED_KEY, format_timestamp(timestamp)),
    )
    stored = observation_started_at(conn)
    return stored if stored is not None else timestamp
