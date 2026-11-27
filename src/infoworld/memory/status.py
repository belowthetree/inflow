"""Cross-module persistent-memory status for diagnostics and the dashboard.

``memory_status`` is the one read path that intentionally looks at *all* memory
state at once: settings and version identifiers, the behaviour-collection
gates, the durable outbox and per-projection checkpoints, snapshot freshness,
memory background jobs, physical-integrity observations, row counts and the
algorithm versions currently in force.  It never returns content, raw queries,
absolute paths, suppression signatures or secrets -- only stable codes, small
integers and aggregate counts.

The section deliberately degrades instead of failing:

* a database without the ``jobs`` table (core schema v5 can be created before the
  job queue) reports ``jobs: {}`` rather than raising;
* a ``jobs`` table with a different column set is read through the columns that
  actually exist;
* ``coverage`` becomes ``partial`` with stable reason codes when a projection
  lags behind the outbox, when a snapshot is stale/failed, or when a memory job
  failed -- because then the aggregates cannot be claimed complete.
"""

from __future__ import annotations

import sqlite3
from datetime import datetime, timedelta
from typing import Any, Mapping

from ..domain.memory import (
    COMPLETENESS_ALGORITHM_VERSION,
    COMPOSITION_ALGORITHM_VERSION,
    CONTEXT_ALGORITHM_VERSION,
    DEMAND_ALGORITHM_VERSION,
    ENTRY_ALGORITHM_VERSION,
    EVENT_ALGORITHM_VERSION,
    SNAPSHOT_ALGORITHM_VERSION,
    SUPPRESSION_ALGORITHM_VERSION,
    MemoryBackfillStatus,
    MemoryCoverageState,
    coverage as _coverage,
)
from ..domain.validation import ensure_utc, format_timestamp
from ..storage.database import Database
from .outbox import MEMORY_PROJECTIONS, MemoryOutbox
from .permissions import observation_started_at, permission_epoch
from .settings import MemorySettings, memory_settings_payload
from .snapshots import SnapshotStore, memory_row_counts

__all__ = ["MemoryStatusService"]

#: Job statuses reported per memory job type (design §5.11).
_JOB_STATUSES: tuple[str, ...] = (
    "queued",
    "running",
    "retry_wait",
    "failed",
    "succeeded",
    "cancelled",
)

#: Columns read from ``jobs`` when they exist (v1 and v2 both have most of them).
_JOB_COLUMNS: tuple[str, ...] = (
    "id",
    "status",
    "progress",
    "error_code",
    "error_message",
    "attempts",
    "max_attempts",
    "updated_at",
    "created_at",
)

#: Memory job types use this prefix; parse/embed jobs stay item-scoped.
_MEMORY_JOB_PREFIX = "memory_"


def _table_exists(conn: sqlite3.Connection, table: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
        (table,),
    ).fetchone()
    return row is not None


def _job_columns(conn: sqlite3.Connection) -> set[str]:
    try:
        rows = conn.execute("PRAGMA table_info(jobs)").fetchall()
    except sqlite3.Error:  # pragma: no cover - table vanished under us
        return set()
    return {str(row["name"]) for row in rows}


class MemoryStatusService:
    """Assemble the ``memory_status`` payload from one read connection."""

    def __init__(
        self,
        database: Database,
        *,
        outbox: MemoryOutbox | None = None,
        snapshots: SnapshotStore | None = None,
    ) -> None:
        self.database = database
        self.outbox = outbox if outbox is not None else MemoryOutbox()
        self.snapshots = (
            snapshots
            if snapshots is not None
            else SnapshotStore(database, outbox=self.outbox)
        )

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------
    def status(
        self,
        conn: sqlite3.Connection,
        *,
        settings: MemorySettings,
        now: datetime,
    ) -> dict[str, Any]:
        """Return every diagnostic section in one payload."""

        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        stamp = ensure_utc(now, field="now")

        outbox_stats = self.outbox.stats(conn)
        projections = self._projections(conn)
        snapshot_counts = self._snapshot_counts(conn)
        snapshots_latest = self.snapshots.latest(conn, limit=3)
        jobs = self._jobs(conn)
        integrity = self._integrity(conn, settings=settings, now=stamp)
        counts = memory_row_counts(conn)
        started = observation_started_at(conn)

        return {
            "schema_version": self._schema_version(conn),
            "settings": memory_settings_payload(settings),
            "collection": {
                "enabled": settings.demand_collection_enabled,
                "store_query_text": settings.store_query_text,
                "observation_started_at": (
                    format_timestamp(started) if started is not None else None
                ),
                "backfill_status": MemoryBackfillStatus.NONE.value,
            },
            "permission_epoch": permission_epoch(conn),
            "outbox": outbox_stats,
            "projections": projections,
            "snapshots": {
                "latest": snapshots_latest,
                "ready_count": snapshot_counts["ready"],
                "stale_count": snapshot_counts["stale"],
                "failed_count": snapshot_counts["failed"],
                "building_count": snapshot_counts["building"],
            },
            "jobs": jobs,
            "integrity": integrity,
            "counts": counts,
            "algorithm_versions": self._algorithm_versions(),
            "coverage": self._coverage_block(
                projections=projections,
                snapshot_counts=snapshot_counts,
                jobs=jobs,
            ),
        }

    # ------------------------------------------------------------------
    # Sections
    # ------------------------------------------------------------------
    @staticmethod
    def _schema_version(conn: sqlite3.Connection) -> int:
        row = conn.execute("PRAGMA user_version").fetchone()
        return int(row[0]) if row is not None else 0

    def _projections(self, conn: sqlite3.Connection) -> dict[str, dict[str, int]]:
        result: dict[str, dict[str, int]] = {}
        for projection in MEMORY_PROJECTIONS:
            result[projection] = {
                "checkpoint": int(self.outbox.checkpoint(conn, projection)),
                "lag": int(self.outbox.lag(conn, projection)),
            }
        return result

    @staticmethod
    def _snapshot_counts(conn: sqlite3.Connection) -> dict[str, int]:
        counts = {
            "ready": 0,
            "stale": 0,
            "failed": 0,
            "building": 0,
        }
        rows = conn.execute(
            "SELECT state, COUNT(*) AS total FROM memory_snapshots GROUP BY state"
        ).fetchall()
        for row in rows:
            state = str(row["state"])
            # Unknown states stay visible in ``latest`` without breaking counts.
            counts[state] = int(row["total"])
        return counts

    def _jobs(self, conn: sqlite3.Connection) -> dict[str, dict[str, Any]]:
        """Aggregate memory jobs by type; ``{}`` when the table is absent."""

        if not _table_exists(conn, "jobs"):
            return {}
        columns = _job_columns(conn)
        if not {"type", "status"} <= columns:
            return {}
        available = [name for name in _JOB_COLUMNS if name in columns]
        order = (
            "updated_at DESC, rowid DESC"
            if "updated_at" in columns
            else "rowid DESC"
        )

        buckets: dict[str, dict[str, Any]] = {}
        try:
            rows = conn.execute(
                "SELECT type, status, COUNT(*) AS total FROM jobs "
                "WHERE substr(type, 1, ?) = ? GROUP BY type, status",
                (len(_MEMORY_JOB_PREFIX), _MEMORY_JOB_PREFIX),
            ).fetchall()
        except sqlite3.Error:  # pragma: no cover - defensive
            return {}
        for row in rows:
            job_type = str(row["type"])
            bucket = buckets.setdefault(job_type, self._empty_bucket())
            status = str(row["status"])
            bucket[status] = int(row["total"])
            bucket["total"] += int(row["total"])

        selection = ", ".join(available)
        for job_type, bucket in buckets.items():
            try:
                latest = conn.execute(
                    f"SELECT {selection} FROM jobs WHERE type = ? "
                    f"ORDER BY {order} LIMIT 1",
                    (job_type,),
                ).fetchone()
            except sqlite3.Error:  # pragma: no cover - defensive
                latest = None
            bucket["latest"] = self._job_row(latest) if latest is not None else None
        return buckets

    @staticmethod
    def _empty_bucket() -> dict[str, Any]:
        bucket: dict[str, Any] = {status: 0 for status in _JOB_STATUSES}
        bucket["total"] = 0
        bucket["latest"] = None
        return bucket

    @staticmethod
    def _job_row(row: sqlite3.Row) -> dict[str, Any]:
        payload: dict[str, Any] = {}
        for key in row.keys():
            if key == "type":
                continue
            value = row[key]
            payload[str(key)] = value if value is None or isinstance(
                value, (int, str)
            ) else str(value)
        return payload

    @staticmethod
    def _integrity(
        conn: sqlite3.Connection,
        *,
        settings: MemorySettings,
        now: datetime,
    ) -> dict[str, Any]:
        """Summarise the newest physical-integrity observation per item.

        ``items_stale`` counts items whose latest check is not ``ok`` or is
        older than ``integrity_check_max_age_days``; a stored ``secret`` object
        is never probed here.
        """

        cutoff = format_timestamp(
            now - timedelta(days=settings.integrity_check_max_age_days)
        )
        row = conn.execute(
            "SELECT COUNT(*) AS checked, "
            "COALESCE(SUM(CASE WHEN result <> 'ok' OR checked_at < ? "
            "THEN 1 ELSE 0 END), 0) AS stale FROM ("
            "  SELECT item_id, result, checked_at, ROW_NUMBER() OVER ("
            "    PARTITION BY item_id ORDER BY checked_at DESC, created_at DESC"
            "  ) AS rn FROM memory_integrity_checks"
            ") WHERE rn = 1",
            (cutoff,),
        ).fetchone()
        return {
            "items_checked": int(row["checked"]) if row is not None else 0,
            "items_stale": int(row["stale"]) if row is not None else 0,
            "max_age_days": settings.integrity_check_max_age_days,
        }

    @staticmethod
    def _algorithm_versions() -> dict[str, str]:
        return {
            "event": EVENT_ALGORITHM_VERSION,
            "demand": DEMAND_ALGORITHM_VERSION,
            "composition": COMPOSITION_ALGORITHM_VERSION,
            "completeness": COMPLETENESS_ALGORITHM_VERSION,
            "snapshot": SNAPSHOT_ALGORITHM_VERSION,
            "entry": ENTRY_ALGORITHM_VERSION,
            "suppression": SUPPRESSION_ALGORITHM_VERSION,
            "context": CONTEXT_ALGORITHM_VERSION,
        }

    @staticmethod
    def _coverage_block(
        *,
        projections: Mapping[str, Mapping[str, int]],
        snapshot_counts: Mapping[str, int],
        jobs: Mapping[str, Mapping[str, Any]],
    ) -> dict[str, Any]:
        reasons: list[dict[str, Any]] = []
        lagging = sum(1 for entry in projections.values() if entry.get("lag", 0) > 0)
        if lagging:
            reasons.append({"code": "projection_lag", "count": lagging})
        stale = int(snapshot_counts.get("stale", 0))
        if stale:
            reasons.append({"code": "stale_snapshot", "count": stale})
        failed = int(snapshot_counts.get("failed", 0))
        if failed:
            reasons.append({"code": "failed_snapshot", "count": failed})
        failed_jobs = sum(int(bucket.get("failed", 0)) for bucket in jobs.values())
        if failed_jobs:
            reasons.append({"code": "job_failed", "count": failed_jobs})
        return _coverage(
            state=(
                MemoryCoverageState.PARTIAL
                if reasons
                else MemoryCoverageState.FULL
            ),
            unknown_count=0,
            stale=bool(reasons),
            reasons=reasons,
        )
