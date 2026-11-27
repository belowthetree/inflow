"""One-time, target-bound confirmation tokens for high-risk memory actions.

The design requires forget, suppression release, and behaviour backfill to be
authorised by a short-lived token bound to the operation, the exact target, the
entry revision/content hash, the audience, and an optional ``action_id``.  A
tool-name-level confirmation is explicitly *not* enough: a token issued for one
target must never authorise another.

Tokens are random, single-use, and stored only as a SHA-256 hash.  Consumption
marks the row in the caller's transaction, so a replayed token fails even across
a crash.
"""

from __future__ import annotations

import secrets
import sqlite3
import uuid
from datetime import datetime, timedelta
from typing import Any, Mapping

from ..domain.errors import MemoryConfirmationRequiredError, ValidationError
from ..domain.memory import MemoryAudience, sha256_hex
from ..domain.validation import coerce_uuid, format_timestamp, parse_timestamp, utc_now

__all__ = [
    "CONFIRMATION_OPERATIONS",
    "DEFAULT_CONFIRMATION_TTL_SECONDS",
    "ConfirmationService",
]

CONFIRMATION_OPERATIONS = frozenset(
    {
        "memory_forget",
        "memory_rebuild",
        "memory_clear_behavior_history",
        "memory_clear_all",
        "memory_release_suppression",
    }
)

DEFAULT_CONFIRMATION_TTL_SECONDS = 300
_MAX_TTL_SECONDS = 3600
_TARGET_KINDS = frozenset({"memory_entry", "memory_suppression", "memory_scope", "memory_store"})


class ConfirmationService:
    """Issue and consume target-bound confirmation tokens."""

    def issue(
        self,
        conn: sqlite3.Connection,
        *,
        operation: str,
        target_kind: str,
        target_id: str | None = None,
        expected_revision: int | None = None,
        content_hash: str | None = None,
        action_id: str | None = None,
        audience: str = "local",
        ttl_seconds: int = DEFAULT_CONFIRMATION_TTL_SECONDS,
        now: datetime | None = None,
    ) -> dict[str, Any]:
        """Create one token; the raw token is returned exactly once."""

        self._validate_operation(operation)
        if target_kind not in _TARGET_KINDS:
            raise ValidationError(
                "unknown confirmation target kind", field="target_kind"
            )
        canonical_target = self._target_id(target_id)
        if target_kind == "memory_entry" and canonical_target is None:
            raise ValidationError(
                "an entry target is required", field="target_id"
            )
        revision = self._revision(expected_revision)
        self._hash(content_hash)
        if action_id is not None and (
            not isinstance(action_id, str) or not 1 <= len(action_id) <= 200
        ):
            raise ValidationError("action_id must be short text", field="action_id")
        resolved_audience = MemoryAudience.parse(audience, field="audience").value
        if (
            isinstance(ttl_seconds, bool)
            or not isinstance(ttl_seconds, int)
            or not 1 <= ttl_seconds <= _MAX_TTL_SECONDS
        ):
            raise ValidationError(
                f"ttl_seconds must be between 1 and {_MAX_TTL_SECONDS}",
                field="ttl_seconds",
            )
        timestamp = utc_now() if now is None else now
        expires_at = timestamp + timedelta(seconds=ttl_seconds)
        token = secrets.token_urlsafe(32)
        token_hash = sha256_hex(token)
        conn.execute(
            "INSERT INTO memory_confirmations("
            "id, token_hash, operation, target_kind, target_id, "
            "expected_revision, content_hash, action_id, audience, expires_at, "
            "created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                str(uuid.uuid4()),
                token_hash,
                operation,
                target_kind,
                canonical_target,
                revision,
                content_hash,
                action_id,
                resolved_audience,
                format_timestamp(expires_at),
                format_timestamp(timestamp),
            ),
        )
        return {
            "confirmation_token": token,
            "operation": operation,
            "target_kind": target_kind,
            "target_id": canonical_target,
            "expected_revision": revision,
            "audience": resolved_audience,
            "expires_at": format_timestamp(expires_at),
        }

    def consume(
        self,
        conn: sqlite3.Connection,
        token: str,
        *,
        operation: str,
        target_kind: str,
        target_id: str | None = None,
        expected_revision: int | None = None,
        content_hash: str | None = None,
        action_id: str | None = None,
        audience: str = "local",
        now: datetime | None = None,
    ) -> dict[str, Any]:
        """Validate and consume one token, or raise a stable error."""

        if not isinstance(token, str) or not token.strip():
            raise MemoryConfirmationRequiredError(
                "a one-time confirmation token is required",
                details={"reason": "missing_token"},
            )
        self._validate_operation(operation)
        canonical_target = self._target_id(target_id)
        timestamp = utc_now() if now is None else now
        row = conn.execute(
            "SELECT * FROM memory_confirmations WHERE token_hash = ?",
            (sha256_hex(token.strip()),),
        ).fetchone()
        if row is None:
            raise MemoryConfirmationRequiredError(
                "the confirmation token is not valid",
                details={"reason": "unknown_token"},
            )
        if row["consumed_at"] is not None:
            raise MemoryConfirmationRequiredError(
                "the confirmation token was already used",
                details={"reason": "consumed"},
            )
        if parse_timestamp(str(row["expires_at"]), field="expires_at") <= timestamp:
            raise MemoryConfirmationRequiredError(
                "the confirmation token expired",
                details={"reason": "expired"},
            )
        if str(row["operation"]) != operation:
            raise MemoryConfirmationRequiredError(
                "the confirmation token is bound to another operation",
                details={"reason": "operation_mismatch"},
            )
        if str(row["target_kind"]) != target_kind:
            raise MemoryConfirmationRequiredError(
                "the confirmation token is bound to another target kind",
                details={"reason": "target_kind_mismatch"},
            )
        if canonical_target is not None and row["target_id"] not in {
            None,
            canonical_target,
        }:
            raise MemoryConfirmationRequiredError(
                "the confirmation token is bound to another target",
                details={"reason": "target_mismatch"},
            )
        if (
            expected_revision is not None
            and row["expected_revision"] is not None
            and int(row["expected_revision"]) != expected_revision
        ):
            raise MemoryConfirmationRequiredError(
                "the confirmation token is bound to another revision",
                details={"reason": "revision_mismatch"},
            )
        if (
            content_hash is not None
            and row["content_hash"] is not None
            and str(row["content_hash"]) != content_hash
        ):
            raise MemoryConfirmationRequiredError(
                "the confirmation token is bound to another content hash",
                details={"reason": "content_mismatch"},
            )
        if action_id is not None and row["action_id"] not in {None, action_id}:
            raise MemoryConfirmationRequiredError(
                "the confirmation token is bound to another action",
                details={"reason": "action_mismatch"},
            )
        resolved_audience = MemoryAudience.parse(audience, field="audience").value
        if str(row["audience"]) != resolved_audience:
            raise MemoryConfirmationRequiredError(
                "the confirmation token is bound to another audience",
                details={"reason": "audience_mismatch"},
            )
        conn.execute(
            "UPDATE memory_confirmations SET consumed_at = ? WHERE id = ?",
            (format_timestamp(timestamp), str(row["id"])),
        )
        return {
            "confirmation_id": str(row["id"]),
            "operation": str(row["operation"]),
            "target_kind": str(row["target_kind"]),
            "target_id": row["target_id"],
            "expected_revision": row["expected_revision"],
        }

    def prune_expired(
        self, conn: sqlite3.Connection, *, now: datetime | None = None
    ) -> int:
        """Delete expired tokens (used and unused) from the store."""

        timestamp = utc_now() if now is None else now
        cursor = conn.execute(
            "DELETE FROM memory_confirmations WHERE expires_at <= ?",
            (format_timestamp(timestamp),),
        )
        return int(cursor.rowcount)

    # ------------------------------------------------------------------
    # Helpers
    # ------------------------------------------------------------------
    @staticmethod
    def _validate_operation(operation: str) -> None:
        if operation not in CONFIRMATION_OPERATIONS:
            raise ValidationError(
                "unknown confirmation operation",
                field="operation",
                details={"allowed": sorted(CONFIRMATION_OPERATIONS)},
            )

    @staticmethod
    def _target_id(value: Any) -> str | None:
        if value is None:
            return None
        if not isinstance(value, str):
            raise ValidationError("target_id must be text", field="target_id")
        cleaned = value.strip()
        if not cleaned or len(cleaned) > 120:
            raise ValidationError(
                "target_id must be 1-120 characters", field="target_id"
            )
        return cleaned

    @staticmethod
    def _revision(value: Any) -> int | None:
        if value is None:
            return None
        if isinstance(value, bool) or not isinstance(value, int) or value < 1:
            raise ValidationError(
                "expected_revision must be a positive integer",
                field="expected_revision",
            )
        return value

    @staticmethod
    def _hash(value: Any) -> None:
        if value is None:
            return
        if not isinstance(value, str) or len(value) != 64:
            raise ValidationError(
                "content_hash must be a SHA-256 hex digest", field="content_hash"
            )


def entry_confirmation_target(entry_id: str) -> str:
    """Return the canonical confirmation target id for an entry."""

    return coerce_uuid(entry_id, field="entry_id")


def confirmation_payload(mapping: Mapping[str, Any]) -> dict[str, Any]:
    """Return a JSON-safe copy of a confirmation payload."""

    return dict(mapping)
