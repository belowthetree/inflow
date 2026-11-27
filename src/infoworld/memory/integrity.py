"""Recorded physical-availability checks behind ``source_persisted``.

The completeness metric must never probe a reference path or hash a large
object while a user is looking at a dashboard.  A bounded background
``memory_verify`` task is the only writer of ``memory_integrity_checks``; every
reader (completeness, snapshots, ``memory_status``) only looks at the latest
observation.  "Never checked" and "checked too long ago" are therefore normal,
first-class answers (``unknown`` + ``freshness=never|stale_check``), not errors.

This module is a thin persistence layer: it validates and stores one
observation per call and returns the newest observation per item.  It never
touches ``items``/``assets`` content and never reads the filesystem.
"""

from __future__ import annotations

import sqlite3
import uuid
from datetime import datetime
from typing import Any, Sequence

from ..domain.errors import StorageError, ValidationError
from ..domain.validation import (
    coerce_uuid,
    ensure_utc,
    format_timestamp,
    parse_timestamp,
    utc_now,
)

__all__ = [
    "CHECK_RESULTS",
    "latest_checks",
    "record_check",
]

#: The only persisted result values (mirrors the table CHECK constraint).
CHECK_RESULTS: tuple[str, ...] = ("ok", "missing", "hash_mismatch", "error")

# Keep every ``IN (...)`` list far below SQLite's bound-variable limit so a
# large library is queried in a few deterministic batches instead of failing.
_MAX_ITEMS_PER_QUERY = 900


def _placeholders(count: int) -> str:
    return ", ".join("?" for _ in range(count))


def record_check(
    conn: sqlite3.Connection,
    *,
    item_id: str,
    asset_id: str | None = None,
    result: str,
    checked_at: datetime,
    now: datetime | None = None,
) -> str:
    """Persist one physical-availability observation and return its id.

    ``asset_id`` may be ``None`` for an item-level observation (for example a
    reference path that is not backed by an asset row); when it is given the
    asset must belong to ``item_id`` so a check can never be attributed to the
    wrong item.  ``checked_at`` is when the bytes/path were actually observed;
    ``now`` is when the row is written (defaults to the current time).
    """

    canonical_item = coerce_uuid(item_id, field="item_id")
    canonical_asset = (
        None if asset_id is None else coerce_uuid(asset_id, field="asset_id")
    )
    if not isinstance(result, str) or result not in CHECK_RESULTS:
        raise ValidationError(
            "result must be one of: " + ", ".join(CHECK_RESULTS),
            field="result",
            details={"allowed": list(CHECK_RESULTS)},
        )
    checked = ensure_utc(checked_at, field="checked_at")
    created = utc_now() if now is None else ensure_utc(now, field="now")
    if canonical_asset is not None:
        row = conn.execute(
            "SELECT item_id FROM assets WHERE id = ?", (canonical_asset,)
        ).fetchone()
        if row is None or str(row[0]) != canonical_item:
            raise ValidationError(
                "asset does not belong to the item",
                field="asset_id",
                details={"item_id": canonical_item},
            )
    check_id = str(uuid.uuid4())
    conn.execute(
        "INSERT INTO memory_integrity_checks("
        "id, item_id, asset_id, result, checked_at, created_at"
        ") VALUES (?, ?, ?, ?, ?, ?)",
        (
            check_id,
            canonical_item,
            canonical_asset,
            result,
            format_timestamp(checked),
            format_timestamp(created),
        ),
    )
    return check_id


def latest_checks(
    conn: sqlite3.Connection, item_ids: Sequence[str]
) -> dict[str, dict[str, Any]]:
    """Return the newest recorded check per item.

    The mapping is ``item_id -> {"result", "checked_at", "asset_id"}``.
    ``checked_at`` is a UTC :class:`datetime` (or ``None`` when the stored
    timestamp is unreadable, which callers must treat as "never checked").
    Items without any observation are absent from the mapping.
    """

    if isinstance(item_ids, (str, bytes)) or not isinstance(item_ids, Sequence):
        raise ValidationError(
            "item_ids must be a sequence of item ids", field="item_ids"
        )
    ordered: list[str] = []
    seen: set[str] = set()
    for value in item_ids:
        canonical = coerce_uuid(value, field="item_ids")
        if canonical not in seen:
            seen.add(canonical)
            ordered.append(canonical)
    latest: dict[str, dict[str, Any]] = {}
    for start in range(0, len(ordered), _MAX_ITEMS_PER_QUERY):
        batch = ordered[start : start + _MAX_ITEMS_PER_QUERY]
        rows = conn.execute(
            "SELECT item_id, asset_id, result, checked_at FROM ("
            "  SELECT item_id, asset_id, result, checked_at, "
            "    ROW_NUMBER() OVER ("
            "      PARTITION BY item_id "
            "      ORDER BY checked_at DESC, created_at DESC, id DESC"
            "    ) AS position "
            "  FROM memory_integrity_checks "
            f"  WHERE item_id IN ({_placeholders(len(batch))})"
            ") WHERE position = 1",
            tuple(batch),
        ).fetchall()
        for row in rows:
            try:
                checked: datetime | None = parse_timestamp(
                    str(row[3]),
                    field="memory_integrity_checks.checked_at",
                )
            except StorageError:
                # A corrupt timestamp cannot order or age a check; report it as
                # "never checked" instead of failing the whole aggregate.
                checked = None
            latest[str(row[0])] = {
                "asset_id": None if row[1] is None else str(row[1]),
                "result": str(row[2]),
                "checked_at": checked,
            }
    return latest
