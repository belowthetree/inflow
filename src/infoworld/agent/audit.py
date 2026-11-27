"""Persistence for the ``agent_audit`` table (schema v3).

Only the storage schema owns the table; this module never creates or migrates
it.  The repository records *summaries* only: tool name, risk, scopes, a
truncated/desensitised argument summary, outcome, and error code.  Tool output,
document text, and secrets are never stored.

``record`` is best effort: invalid caller input raises
:class:`~infoworld.domain.errors.ValidationError`, but a database failure is
swallowed so auditing can never break a tool invocation.
"""

from __future__ import annotations

import json
import uuid
from datetime import datetime
from typing import Any, Iterable, Mapping

from ..domain.errors import ValidationError
from ..domain.validation import format_timestamp, utc_now
from .types import (
    AUDIT_OUTCOME_SET,
    AUDIT_OUTCOMES,
    MAX_ACTOR_LENGTH,
    MAX_ERROR_CODE_LENGTH,
    MAX_SESSION_ID_LENGTH,
)

__all__ = ["AgentAuditStore"]

_SELECT_COLUMNS = (
    "id, session_id, tool, risk, scopes_json, arguments_json, outcome, "
    "error_code, confirmed, actor, created_at"
)

_MAX_TOOL_LENGTH = 200
_MAX_RISK_LENGTH = 32
_MAX_SCOPE_LENGTH = 200
_MAX_LIMIT = 1000


class AgentAuditStore:
    """Read/write access to the ``agent_audit`` table of one database."""

    def __init__(self, database: Any) -> None:
        if database is None or not hasattr(database, "transaction") or not hasattr(
            database, "read"
        ):
            raise ValidationError(
                "database must expose read() and transaction()",
                field="database",
            )
        self._database = database

    # ------------------------------------------------------------------
    # Writes
    # ------------------------------------------------------------------
    def record(
        self,
        *,
        session_id: str,
        tool: str,
        risk: str,
        scopes: Iterable[str],
        arguments: Mapping[str, Any],
        outcome: str,
        error_code: str | None = None,
        confirmed: bool = False,
        actor: str = "agent",
        now: datetime | None = None,
    ) -> None:
        """Insert one audit row; validation errors are raised, DB errors not."""

        session = _required_text(
            session_id,
            field_name="session_id",
            maximum=MAX_SESSION_ID_LENGTH,
        )
        tool_name = _required_text(
            tool, field_name="tool", maximum=_MAX_TOOL_LENGTH
        )
        risk_name = _required_text(
            risk, field_name="risk", maximum=_MAX_RISK_LENGTH
        )
        scope_values = _scopes(scopes)
        arguments_json = _arguments_json(arguments)
        outcome_name = _outcome(outcome)
        error = _optional_text(
            error_code,
            field_name="error_code",
            maximum=MAX_ERROR_CODE_LENGTH,
        )
        is_confirmed = _bool(confirmed, field_name="confirmed")
        actor_name = _required_text(
            actor, field_name="actor", maximum=MAX_ACTOR_LENGTH
        )
        if now is None:
            timestamp = format_timestamp(utc_now())
        elif not isinstance(now, datetime):
            raise ValidationError("now must be a datetime", field="now")
        else:
            timestamp = format_timestamp(now)

        record_id = str(uuid.uuid4())
        try:
            with self._database.transaction() as conn:
                conn.execute(
                    "INSERT INTO agent_audit ("
                    "id, session_id, tool, risk, scopes_json, arguments_json, "
                    "outcome, error_code, confirmed, actor, created_at"
                    ") VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    (
                        record_id,
                        session,
                        tool_name,
                        risk_name,
                        json.dumps(scope_values, ensure_ascii=False),
                        arguments_json,
                        outcome_name,
                        error,
                        1 if is_confirmed else 0,
                        actor_name,
                        timestamp,
                    ),
                )
        except Exception:
            # Auditing is best effort: never let a storage problem break the
            # tool invocation that is being audited.
            return

    # ------------------------------------------------------------------
    # Reads
    # ------------------------------------------------------------------
    def list(
        self, session_id: str | None = None, limit: int = 50
    ) -> list[dict[str, Any]]:
        """Return audit rows newest first, with JSON columns decoded."""

        session = None
        if session_id is not None:
            session = _required_text(
                session_id,
                field_name="session_id",
                maximum=MAX_SESSION_ID_LENGTH,
            )
        limit_value = _limit(limit)
        clauses = ""
        params: list[Any] = []
        if session is not None:
            clauses = " WHERE session_id = ?"
            params.append(session)
        params.append(limit_value)
        with self._database.read() as conn:
            rows = conn.execute(
                f"SELECT {_SELECT_COLUMNS} FROM agent_audit{clauses} "
                "ORDER BY created_at DESC, rowid DESC LIMIT ?",
                params,
            ).fetchall()
        return [_row_to_dict(row) for row in rows]


# ----------------------------------------------------------------------
# Validation helpers
# ----------------------------------------------------------------------
def _required_text(value: Any, *, field_name: str, maximum: int) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field_name} must be text", field=field_name)
    cleaned = value.strip()
    if not cleaned:
        raise ValidationError(f"{field_name} must not be empty", field=field_name)
    if len(cleaned) > maximum:
        raise ValidationError(
            f"{field_name} must be at most {maximum} characters",
            field=field_name,
            details={"max_length": maximum},
        )
    return cleaned


def _optional_text(
    value: Any, *, field_name: str, maximum: int
) -> str | None:
    if value is None:
        return None
    return _required_text(value, field_name=field_name, maximum=maximum)


def _bool(value: Any, *, field_name: str) -> bool:
    if not isinstance(value, bool):
        raise ValidationError(f"{field_name} must be a boolean", field=field_name)
    return value


def _limit(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError("limit must be an integer", field="limit")
    if value < 1:
        raise ValidationError("limit must be at least 1", field="limit")
    return min(value, _MAX_LIMIT)


def _scopes(value: Any) -> list[str]:
    if isinstance(value, str) or not isinstance(
        value, (list, tuple, set, frozenset)
    ):
        raise ValidationError(
            "scopes must be a collection of strings", field="scopes"
        )
    cleaned: set[str] = set()
    for item in value:
        if not isinstance(item, str):
            raise ValidationError(
                "scopes must contain only text", field="scopes"
            )
        candidate = item.strip()
        if not candidate:
            raise ValidationError(
                "scopes must not contain empty values", field="scopes"
            )
        if len(candidate) > _MAX_SCOPE_LENGTH:
            raise ValidationError(
                "scope values are too long", field="scopes"
            )
        cleaned.add(candidate)
    return sorted(cleaned)


def _outcome(value: Any) -> str:
    if not isinstance(value, str) or value.strip() not in AUDIT_OUTCOME_SET:
        raise ValidationError(
            "outcome must be one of: " + ", ".join(AUDIT_OUTCOMES),
            field="outcome",
            details={"allowed": list(AUDIT_OUTCOMES)},
        )
    return value.strip()


def _jsonable(value: Any, *, depth: int = 0) -> Any:
    if depth > 12:
        raise ValidationError(
            "arguments must contain only JSON-serialisable values",
            field="arguments",
        )
    if value is None or isinstance(value, (bool, int)):
        return value
    if isinstance(value, float):
        if value != value or value in (float("inf"), float("-inf")):
            raise ValidationError(
                "arguments must contain only JSON-serialisable values",
                field="arguments",
            )
        return value
    if isinstance(value, str):
        return value
    if isinstance(value, Mapping):
        return {
            str(key): _jsonable(item, depth=depth + 1)
            for key, item in value.items()
        }
    if isinstance(value, (list, tuple)):
        return [_jsonable(item, depth=depth + 1) for item in value]
    if isinstance(value, (set, frozenset)):
        return [_jsonable(item, depth=depth + 1) for item in sorted(
            value, key=lambda item: repr(item)
        )]
    raise ValidationError(
        "arguments must contain only JSON-serialisable values",
        field="arguments",
    )


def _arguments_json(value: Any) -> str:
    if not isinstance(value, Mapping):
        raise ValidationError("arguments must be a mapping", field="arguments")
    converted = _jsonable(dict(value))
    if not isinstance(converted, dict):  # pragma: no cover - defensive guard
        raise ValidationError("arguments must be a mapping", field="arguments")
    try:
        return json.dumps(converted, ensure_ascii=False, allow_nan=False)
    except (TypeError, ValueError) as exc:
        raise ValidationError(
            "arguments must contain only JSON-serialisable values",
            field="arguments",
        ) from exc


# ----------------------------------------------------------------------
# Row mapping
# ----------------------------------------------------------------------
def _decode_json(value: Any, *, fallback: Any) -> Any:
    if not isinstance(value, str):
        return fallback
    try:
        decoded = json.loads(value)
    except (TypeError, ValueError):
        return fallback
    return decoded


def _row_to_dict(row: Any) -> dict[str, Any]:
    scopes = _decode_json(row["scopes_json"], fallback=[])
    arguments = _decode_json(row["arguments_json"], fallback={})
    return {
        "id": row["id"],
        "session_id": row["session_id"],
        "tool": row["tool"],
        "risk": row["risk"],
        "scopes": scopes if isinstance(scopes, list) else [],
        "arguments": arguments if isinstance(arguments, dict) else {},
        "outcome": row["outcome"],
        "error_code": row["error_code"],
        "confirmed": bool(row["confirmed"]),
        "actor": row["actor"],
        "created_at": row["created_at"],
    }
