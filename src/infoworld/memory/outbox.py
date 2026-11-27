"""Transactional memory outbox and per-projection checkpoints.

Authoritative writes (capture, update, delete, security/cloud changes,
generation switches, event writes, entry feedback, settings changes) append one
outbox row **in the same transaction**.  Rows carry only ids, revisions,
generations and policy versions -- never content -- so they can be replayed,
audited and used as a durable watermark.

Each projection keeps its own checkpoint.  Advancing a checkpoint and writing
the projection result must happen in the same transaction, which is why
:meth:`MemoryOutbox.mark_done` accepts the projections it completes.
``sequence`` is a monotonic durable watermark assigned inside the writer
transaction (``BEGIN IMMEDIATE`` plus a single writer connection).
"""

from __future__ import annotations

import sqlite3
from dataclasses import dataclass
from datetime import datetime, timedelta
from typing import Any, Iterable, Mapping, Sequence

from ..domain.errors import ValidationError
from ..domain.memory import (
    MemoryOutboxStatus,
    canonical_json,
    sha256_hex,
)
from ..domain.validation import format_timestamp, parse_timestamp, utc_now

__all__ = [
    "MEMORY_PROJECTIONS",
    "MemoryOutbox",
    "OutboxRow",
    "PROJECTION_COMPLETENESS",
    "PROJECTION_COMPOSITION",
    "PROJECTION_CONTEXT",
    "PROJECTION_DEMANDS",
    "PROJECTION_ENTRIES",
]

PROJECTION_DEMANDS = "demands"
PROJECTION_COMPOSITION = "composition"
PROJECTION_COMPLETENESS = "completeness"
PROJECTION_ENTRIES = "entries"
PROJECTION_CONTEXT = "context"

#: Every projection that owns a checkpoint row.
MEMORY_PROJECTIONS: tuple[str, ...] = (
    PROJECTION_DEMANDS,
    PROJECTION_COMPOSITION,
    PROJECTION_COMPLETENESS,
    PROJECTION_ENTRIES,
    PROJECTION_CONTEXT,
)

_DEFAULT_RETRY_SECONDS = 30


@dataclass(frozen=True, slots=True)
class OutboxRow:
    """One durable change-feed row."""

    id: str
    sequence: int
    aggregate_type: str
    aggregate_id: str
    operation: str
    payload: dict[str, Any]
    watermark: dict[str, Any]
    status: str
    attempts: int
    available_at: datetime
    processed_at: datetime | None
    last_error_code: str | None
    created_at: datetime

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "sequence": self.sequence,
            "aggregate_type": self.aggregate_type,
            "aggregate_id": self.aggregate_id,
            "operation": self.operation,
            "payload": dict(self.payload),
            "watermark": dict(self.watermark),
            "status": self.status,
            "attempts": self.attempts,
            "available_at": format_timestamp(self.available_at),
            "processed_at": (
                format_timestamp(self.processed_at)
                if self.processed_at is not None
                else None
            ),
            "last_error_code": self.last_error_code,
            "created_at": format_timestamp(self.created_at),
        }


def _text(value: Any, *, field: str, maximum: int) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip()
    if not cleaned or len(cleaned) > maximum:
        raise ValidationError(
            f"{field} must be 1-{maximum} characters", field=field
        )
    return cleaned


def _json_object(
    value: Mapping[str, Any] | None, *, field: str
) -> dict[str, Any]:
    if value is None:
        return {}
    if not isinstance(value, Mapping):
        raise ValidationError(f"{field} must be an object", field=field)
    copied = dict(value)
    canonical_json(copied)  # validates JSON-serialisability
    return copied


class MemoryOutbox:
    """Append and consume rows of ``memory_outbox``."""

    def ensure_checkpoints(self, conn: sqlite3.Connection) -> None:
        """Insert missing checkpoint rows without changing existing ones."""

        now = format_timestamp(utc_now())
        for projection in MEMORY_PROJECTIONS:
            conn.execute(
                "INSERT INTO memory_checkpoints(projection, outbox_sequence, "
                "updated_at) VALUES (?, 0, ?) "
                "ON CONFLICT(projection) DO NOTHING",
                (projection, now),
            )

    # ------------------------------------------------------------------
    # Append
    # ------------------------------------------------------------------
    def append(
        self,
        conn: sqlite3.Connection,
        *,
        aggregate_type: str,
        aggregate_id: str,
        operation: str,
        payload: Mapping[str, Any] | None = None,
        watermark: Mapping[str, Any] | None = None,
        now: datetime | None = None,
    ) -> int | None:
        """Append one row; an identical watermark is idempotent.

        Returns the assigned ``sequence``, or ``None`` when the same
        ``(aggregate_type, aggregate_id, operation, watermark_json)`` was
        already queued.
        """

        aggregate = _text(aggregate_type, field="aggregate_type", maximum=40)
        identifier = _text(aggregate_id, field="aggregate_id", maximum=80)
        action = _text(operation, field="operation", maximum=40)
        payload_json = canonical_json(_json_object(payload, field="payload"))
        watermark_json = canonical_json(
            _json_object(watermark, field="watermark")
        )
        timestamp = utc_now() if now is None else now
        if not isinstance(timestamp, datetime):
            raise ValidationError("now must be a datetime", field="now")
        stamp = format_timestamp(timestamp)
        import uuid

        row_id = str(uuid.uuid4())
        try:
            cursor = conn.execute(
                "INSERT INTO memory_outbox("
                "id, sequence, aggregate_type, aggregate_id, operation, "
                "payload_json, watermark_json, status, attempts, available_at, "
                "created_at) VALUES (?, "
                "(SELECT COALESCE(MAX(sequence), 0) + 1 FROM memory_outbox), "
                "?, ?, ?, ?, ?, 'pending', 0, ?, ?) "
                "ON CONFLICT DO NOTHING",
                (
                    row_id,
                    aggregate,
                    identifier,
                    action,
                    payload_json,
                    watermark_json,
                    stamp,
                    stamp,
                ),
            )
        except sqlite3.Error as exc:  # pragma: no cover - storage layer maps it
            raise ValidationError(
                "failed to append a memory outbox row", field="outbox"
            ) from exc
        if cursor.rowcount == 0:
            return None
        row = conn.execute(
            "SELECT sequence FROM memory_outbox WHERE id = ?", (row_id,)
        ).fetchone()
        return int(row["sequence"]) if row is not None else None

    # ------------------------------------------------------------------
    # Consume
    # ------------------------------------------------------------------
    def pending(
        self,
        conn: sqlite3.Connection,
        *,
        limit: int = 100,
        now: datetime | None = None,
    ) -> list[OutboxRow]:
        """Return pending rows ordered by durable sequence."""

        if isinstance(limit, bool) or not isinstance(limit, int) or not 1 <= limit <= 1000:
            raise ValidationError("limit must be 1-1000", field="limit")
        stamp = format_timestamp(utc_now() if now is None else now)
        rows = conn.execute(
            "SELECT * FROM memory_outbox WHERE status = 'pending' "
            "AND available_at <= ? ORDER BY sequence LIMIT ?",
            (stamp, limit),
        ).fetchall()
        return [_row(row) for row in rows]

    def get(self, conn: sqlite3.Connection, sequence: int) -> OutboxRow | None:
        row = conn.execute(
            "SELECT * FROM memory_outbox WHERE sequence = ?", (sequence,)
        ).fetchone()
        return _row(row) if row is not None else None

    def mark_processing(
        self,
        conn: sqlite3.Connection,
        sequence: int,
        *,
        now: datetime | None = None,
    ) -> None:
        conn.execute(
            "UPDATE memory_outbox SET status = 'processing', "
            "attempts = attempts + 1 WHERE sequence = ? AND status = 'pending'",
            (sequence,),
        )

    def mark_done(
        self,
        conn: sqlite3.Connection,
        sequences: int | Sequence[int],
        *,
        projections: Iterable[str] = (),
        now: datetime | None = None,
    ) -> None:
        """Mark rows done and advance the given checkpoints in one statement set."""

        sequence_list = sorted(
            {sequences} if isinstance(sequences, int) else set(sequences)
        )
        if not sequence_list:
            return
        stamp = format_timestamp(utc_now() if now is None else now)
        highest = max(sequence_list)
        conn.executemany(
            "UPDATE memory_outbox SET status = 'done', processed_at = ? "
            "WHERE sequence = ?",
            [(stamp, sequence) for sequence in sequence_list],
        )
        for projection in projections:
            self.advance_checkpoint(
                conn,
                projection,
                highest,
                now=utc_now() if now is None else now,
            )

    def mark_failed(
        self,
        conn: sqlite3.Connection,
        sequence: int,
        *,
        error_code: str,
        retry_after_seconds: int | None = None,
        now: datetime | None = None,
    ) -> None:
        """Fail one row terminally, or requeue it when a retry delay is given."""

        code = _text(error_code, field="error_code", maximum=64)
        timestamp = utc_now() if now is None else now
        if retry_after_seconds is None:
            conn.execute(
                "UPDATE memory_outbox SET status = 'failed', "
                "last_error_code = ?, processed_at = ? WHERE sequence = ?",
                (code, format_timestamp(timestamp), sequence),
            )
            return
        if (
            isinstance(retry_after_seconds, bool)
            or not isinstance(retry_after_seconds, int)
            or retry_after_seconds < 1
        ):
            raise ValidationError(
                "retry_after_seconds must be a positive integer",
                field="retry_after_seconds",
            )
        available = timestamp + timedelta(seconds=retry_after_seconds)
        conn.execute(
            "UPDATE memory_outbox SET status = 'pending', "
            "available_at = ?, last_error_code = ? WHERE sequence = ?",
            (
                format_timestamp(available),
                code,
                sequence,
            ),
        )

    # ------------------------------------------------------------------
    # Checkpoints
    # ------------------------------------------------------------------
    def checkpoint(self, conn: sqlite3.Connection, projection: str) -> int:
        name = _text(projection, field="projection", maximum=40)
        row = conn.execute(
            "SELECT outbox_sequence FROM memory_checkpoints WHERE projection = ?",
            (name,),
        ).fetchone()
        return int(row["outbox_sequence"]) if row is not None else 0

    def advance_checkpoint(
        self,
        conn: sqlite3.Connection,
        projection: str,
        sequence: int,
        *,
        now: datetime | None = None,
    ) -> int:
        name = _text(projection, field="projection", maximum=40)
        if isinstance(sequence, bool) or not isinstance(sequence, int) or sequence < 0:
            raise ValidationError(
                "sequence must be a non-negative integer", field="sequence"
            )
        stamp = format_timestamp(utc_now() if now is None else now)
        conn.execute(
            "INSERT INTO memory_checkpoints(projection, outbox_sequence, "
            "updated_at) VALUES (?, ?, ?) "
            "ON CONFLICT(projection) DO UPDATE SET "
            "outbox_sequence = MAX(memory_checkpoints.outbox_sequence, "
            "excluded.outbox_sequence), updated_at = excluded.updated_at",
            (name, sequence, stamp),
        )
        return self.checkpoint(conn, name)

    def lag(self, conn: sqlite3.Connection, projection: str) -> int:
        """Return how many sequences the projection is behind the head."""

        head_row = conn.execute(
            "SELECT COALESCE(MAX(sequence), 0) AS head FROM memory_outbox"
        ).fetchone()
        head = int(head_row["head"]) if head_row is not None else 0
        return max(0, head - self.checkpoint(conn, projection))

    # ------------------------------------------------------------------
    # Maintenance
    # ------------------------------------------------------------------
    def stats(self, conn: sqlite3.Connection) -> dict[str, Any]:
        rows = conn.execute(
            "SELECT status, COUNT(*) AS total FROM memory_outbox GROUP BY status"
        ).fetchall()
        counts = {str(row["status"]): int(row["total"]) for row in rows}
        head_row = conn.execute(
            "SELECT COALESCE(MAX(sequence), 0) AS head FROM memory_outbox"
        ).fetchone()
        checkpoints = {
            str(row["projection"]): int(row["outbox_sequence"])
            for row in conn.execute(
                "SELECT projection, outbox_sequence FROM memory_checkpoints"
            ).fetchall()
        }
        return {
            "head_sequence": int(head_row["head"]) if head_row is not None else 0,
            "counts": counts,
            "checkpoints": checkpoints,
        }

    def prune_done(
        self, conn: sqlite3.Connection, *, keep_sequence: int
    ) -> int:
        """Delete consumed rows below every given watermark (retention)."""

        cursor = conn.execute(
            "DELETE FROM memory_outbox WHERE status = 'done' AND sequence <= ?",
            (keep_sequence,),
        )
        return int(cursor.rowcount)


def _row(row: sqlite3.Row) -> OutboxRow:
    import json

    try:
        payload = json.loads(str(row["payload_json"]))
        watermark = json.loads(str(row["watermark_json"]))
    except (ValueError, TypeError) as exc:  # pragma: no cover - corrupt row
        raise ValidationError(
            "stored memory outbox payload is not valid JSON", field="outbox"
        ) from exc
    return OutboxRow(
        id=str(row["id"]),
        sequence=int(row["sequence"]),
        aggregate_type=str(row["aggregate_type"]),
        aggregate_id=str(row["aggregate_id"]),
        operation=str(row["operation"]),
        payload=payload if isinstance(payload, dict) else {},
        watermark=watermark if isinstance(watermark, dict) else {},
        status=MemoryOutboxStatus.parse(row["status"], field="status").value,
        attempts=int(row["attempts"]),
        available_at=parse_timestamp(row["available_at"], field="available_at"),
        processed_at=(
            parse_timestamp(row["processed_at"], field="processed_at")
            if row["processed_at"] is not None
            else None
        ),
        last_error_code=row["last_error_code"],
        created_at=parse_timestamp(row["created_at"], field="created_at"),
    )


def watermark_hash(watermark: Mapping[str, Any]) -> str:
    """Return the canonical hash of a watermark (for diagnostics only)."""

    return sha256_hex(canonical_json(_json_object(watermark, field="watermark")))
