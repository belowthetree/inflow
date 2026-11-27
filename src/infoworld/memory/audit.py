"""Redacted security audit trail for persistent-memory lifecycle events.

The design requires an audit entry for enabling/disabling behaviour learning,
retention or threshold changes, forget/confirm/reject/pin/feedback, rebuild,
export, full clear, suppression release, and cloud allow/deny.  Audit rows must
never contain query text, titles, content, paths, refs, error bodies, or
anything that could reconstruct a forgotten semantic.

:func:`record_audit` therefore accepts only an explicit allow-listed metadata
field set; unknown keys are dropped instead of being serialised.  Callers that
need a different field must extend :data:`_ALLOWED_DETAIL_KEYS` deliberately.
"""

from __future__ import annotations

import sqlite3
import uuid
from datetime import datetime
from typing import Any, Mapping

from ..domain.errors import ValidationError
from ..domain.memory import canonical_json
from ..domain.validation import format_timestamp, parse_timestamp, utc_now

__all__ = [
    "MEMORY_AUDIT_OPERATIONS",
    "MemoryAuditOutcome",
    "list_memory_audit",
    "record_audit",
]

#: Lifecycle operations that must be auditable.
MEMORY_AUDIT_OPERATIONS = frozenset(
    {
        "settings_update",
        "collection_enabled",
        "collection_disabled",
        "query_text_enabled",
        "backfill_requested",
        "entry_create",
        "entry_update",
        "entry_confirm",
        "entry_reject",
        "entry_pin",
        "entry_unpin",
        "entry_forget",
        "suppression_release",
        "rebuild",
        "bootstrap",
        "rebuild_requested",
        "cleanup",
        "verify",
        "export",
        "clear_behavior_history",
        "clear_all",
        "source_degraded",
        "source_deleted",
        "permission_change",
        "cloud_send_allowed",
        "cloud_send_denied",
        "cursor_expired",
    }
)

_ALLOWED_DETAIL_KEYS = frozenset(
    {
        "action_id",
        "algorithm_version",
        "audience",
        "confirmation_id",
        "count",
        "entry_revision",
        "event_id",
        "item_count",
        "key_id",
        "limit",
        "operation",
        "read_mode",
        "reason_code",
        "settings_revision",
        "suppression_id",
        "unknown_count",
        "window_days",
    }
)

_MAX_DETAIL_TEXT = 120


class MemoryAuditOutcome:
    """Fixed audit outcomes (kept as constants to avoid an extra enum)."""

    OK = "ok"
    ERROR = "error"
    DENIED = "denied"
    NEEDS_CONFIRMATION = "needs_confirmation"

    ALL: tuple[str, ...] = (OK, ERROR, DENIED, NEEDS_CONFIRMATION)


def _sanitize_details(details: Mapping[str, Any] | None) -> dict[str, Any]:
    if details is None:
        return {}
    if not isinstance(details, Mapping):
        raise ValidationError("audit details must be an object", field="details")
    sanitized: dict[str, Any] = {}
    for key, value in details.items():
        if key not in _ALLOWED_DETAIL_KEYS:
            continue
        if isinstance(value, bool):
            sanitized[key] = value
        elif isinstance(value, int):
            sanitized[key] = value
        elif isinstance(value, str):
            sanitized[key] = value[:_MAX_DETAIL_TEXT]
        elif value is None:
            sanitized[key] = None
        # Everything else (list/dict/bytes/objects) is dropped: it may carry
        # content or path material that the audit must never store.
    canonical_json(sanitized)
    return sanitized


def record_audit(
    conn: sqlite3.Connection,
    *,
    operation: str,
    actor: str = "system",
    outcome: str = MemoryAuditOutcome.OK,
    target_kind: str | None = None,
    target_id: str | None = None,
    details: Mapping[str, Any] | None = None,
    now: datetime | None = None,
) -> str:
    """Append one redacted audit row in the caller's transaction."""

    if operation not in MEMORY_AUDIT_OPERATIONS:
        raise ValidationError(
            "unknown memory audit operation",
            field="operation",
            details={"operation": operation},
        )
    if outcome not in MemoryAuditOutcome.ALL:
        raise ValidationError(
            "unknown memory audit outcome",
            field="outcome",
            details={"allowed": list(MemoryAuditOutcome.ALL)},
        )
    if not isinstance(actor, str) or not actor.strip():
        raise ValidationError("audit actor must be text", field="actor")
    if len(actor.strip()) > 64:
        raise ValidationError(
            "audit actor must be at most 64 characters", field="actor"
        )
    if target_kind is not None and (
        not isinstance(target_kind, str) or len(target_kind) > 40
    ):
        raise ValidationError("target_kind must be short text", field="target_kind")
    if target_id is not None and (
        not isinstance(target_id, str) or len(target_id) > 120
    ):
        raise ValidationError("target_id must be short text", field="target_id")
    timestamp = utc_now() if now is None else now
    row_id = str(uuid.uuid4())
    conn.execute(
        "INSERT INTO memory_audit("
        "id, operation, actor, outcome, target_kind, target_id, "
        "details_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        (
            row_id,
            operation,
            actor.strip(),
            outcome,
            target_kind,
            target_id,
            canonical_json(_sanitize_details(details)),
            format_timestamp(timestamp),
        ),
    )
    return row_id


def list_memory_audit(
    conn: sqlite3.Connection,
    *,
    operation: str | None = None,
    limit: int = 50,
) -> list[dict[str, Any]]:
    """Return recent audit rows newest first (metadata only)."""

    if isinstance(limit, bool) or not isinstance(limit, int) or not 1 <= limit <= 500:
        raise ValidationError("limit must be 1-500", field="limit")
    import json

    if operation is None:
        rows = conn.execute(
            "SELECT * FROM memory_audit ORDER BY created_at DESC, id DESC "
            "LIMIT ?",
            (limit,),
        ).fetchall()
    else:
        rows = conn.execute(
            "SELECT * FROM memory_audit WHERE operation = ? "
            "ORDER BY created_at DESC, id DESC LIMIT ?",
            (operation, limit),
        ).fetchall()
    entries: list[dict[str, Any]] = []
    for row in rows:
        try:
            details = json.loads(str(row["details_json"]))
        except (ValueError, TypeError):  # pragma: no cover - corrupt row
            details = {}
        entries.append(
            {
                "id": str(row["id"]),
                "operation": str(row["operation"]),
                "actor": str(row["actor"]),
                "outcome": str(row["outcome"]),
                "target_kind": row["target_kind"],
                "target_id": row["target_id"],
                "details": details if isinstance(details, dict) else {},
                "created_at": format_timestamp(
                    parse_timestamp(row["created_at"], field="created_at")
                ),
            }
        )
    return entries
