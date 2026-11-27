"""Persisted Agent conversation history (schema v4).

The desktop Agent keeps a local, append-only transcript per session: the user
turn is written synchronously when a streaming run starts and the agent turn is
written when the run finishes, is cancelled, or fails.  History never leaves the
machine and is never part of retrieval or ordinary item search.

Design rules enforced here:

* a session id must match ``^[A-Za-z0-9._:-]{1,200}$`` (the desktop generates
  ``session-<uuid>``, the core generates ``agent-<uuid>``);
* the title is the first user question, whitespace-collapsed and truncated to
  60 Unicode code points (never UTF-8 bytes, so CJK titles cannot be cut into
  an invalid sequence);
* messages are ordered by an integer ``sequence`` allocated inside the same
  write transaction, so concurrent agent workers never duplicate a position;
* each append also refreshes the session's ``updated_at``;
* ``citations`` is stored as a JSON array of the core's snake_case citation
  dicts; corrupt stored JSON is a :class:`StorageError`, not silent data loss.

The functions take the caller's connection so the service can compose
``ensure_session`` + ``append_message`` in one transaction.
"""

from __future__ import annotations

import json
import re
import sqlite3
import unicodedata
import uuid
from collections.abc import Mapping, Sequence
from datetime import datetime
from typing import Any

from ..domain.errors import InfoWorldError, StorageError, ValidationError
from ..domain.validation import format_timestamp, parse_timestamp, utc_now
from .types import MAX_SESSION_ID_LENGTH

__all__ = [
    "AgentSessionNotFound",
    "DEFAULT_SESSION_TITLE",
    "MAX_SESSION_ID_LENGTH",
    "MAX_SESSION_TITLE_LENGTH",
    "SESSION_ID_PATTERN",
    "append_message",
    "ensure_session",
    "get_session",
    "list_sessions",
    "normalize_history_session_id",
    "truncate_title",
]

#: Longest persisted title, in Unicode code points.
MAX_SESSION_TITLE_LENGTH = 60

#: Frozen session-id shape from the design contract.
SESSION_ID_PATTERN = rf"^[A-Za-z0-9._:-]{{1,{MAX_SESSION_ID_LENGTH}}}$"

#: Title used only if a caller reaches ``ensure_session`` with no usable text.
DEFAULT_SESSION_TITLE = "Untitled conversation"

_SESSION_ID_RE = re.compile(SESSION_ID_PATTERN)
_WHITESPACE_RE = re.compile(r"\s+")
_ROLES = frozenset({"user", "agent"})

_SESSION_COLUMNS = "session_id, title, created_at, updated_at"
_MESSAGE_COLUMNS = (
    "id, role, content, status, mode, steps, citations, created_at"
)


class AgentSessionNotFound(InfoWorldError):
    """The requested persisted agent session does not exist."""

    default_code = "agent_session_not_found"


# ----------------------------------------------------------------------
# Validation helpers
# ----------------------------------------------------------------------
def normalize_history_session_id(value: Any) -> str:
    """Validate and trim a persisted session id.

    ``KeyError``-free validation for every history entry point: a missing,
    empty, non-text, over-long, or wrongly-shaped id is a field-scoped
    :class:`ValidationError` before any SQL runs.
    """

    if not isinstance(value, str):
        raise ValidationError("session_id must be text", field="session_id")
    cleaned = value.strip()
    if not cleaned:
        raise ValidationError("session_id must not be empty", field="session_id")
    if len(cleaned) > MAX_SESSION_ID_LENGTH:
        raise ValidationError(
            f"session_id must be at most {MAX_SESSION_ID_LENGTH} characters",
            field="session_id",
        )
    if not _SESSION_ID_RE.match(cleaned):
        raise ValidationError(
            "session_id may only contain A-Z, a-z, 0-9, '.', '_', ':' and '-'",
            field="session_id",
        )
    return cleaned


def _history_limit(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError("limit must be an integer", field="limit")
    if not 1 <= value <= 100:
        raise ValidationError(
            "limit must be an integer between 1 and 100",
            field="limit",
            details={"max": 100},
        )
    return value


def _history_offset(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValidationError(
            "offset must be a non-negative integer", field="offset"
        )
    return value


def _require_text(value: Any, *, field: str) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    return value


def _optional_text(value: Any, *, field: str) -> str | None:
    if value is None:
        return None
    return _require_text(value, field=field)


def _optional_steps(value: Any) -> int | None:
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError("steps must be an integer", field="steps")
    if value < 0:
        raise ValidationError(
            "steps must not be negative", field="steps"
        )
    return value


def _require_role(value: Any) -> str:
    role = _require_text(value, field="role")
    if role not in _ROLES:
        raise ValidationError(
            "role must be either 'user' or 'agent'", field="role"
        )
    return role


# ----------------------------------------------------------------------
# Title handling
# ----------------------------------------------------------------------
def truncate_title(text: Any, *, limit: int = MAX_SESSION_TITLE_LENGTH) -> str:
    """Return a single-line title of at most ``limit`` Unicode code points.

    Python slicing counts code points, so a CJK (or astral emoji) title is
    never split into invalid UTF-8 or a broken surrogate pair.  A trailing
    combining mark left by the cut is dropped so the clipped text still
    renders cleanly.
    """

    if not isinstance(text, str):
        raise ValidationError("title must be text", field="title")
    if isinstance(limit, bool) or not isinstance(limit, int) or limit < 1:
        raise ValidationError("limit must be a positive integer", field="limit")
    cleaned = _WHITESPACE_RE.sub(" ", text).strip()
    if not cleaned:
        return ""
    if len(cleaned) <= limit:
        return cleaned
    clipped = cleaned[:limit]
    while clipped and (
        clipped[-1].isspace() or unicodedata.combining(clipped[-1])
    ):
        clipped = clipped[:-1]
    return clipped or cleaned[:limit]


def _title_for(question: Any) -> str:
    cleaned = truncate_title(question)
    return cleaned or DEFAULT_SESSION_TITLE


# ----------------------------------------------------------------------
# Citation JSON
# ----------------------------------------------------------------------
def _dump_citations(citations: Any) -> str:
    """Serialise citation dicts, rejecting non-JSON input before any write."""

    if citations is None:
        return "[]"
    if isinstance(citations, (str, bytes)) or not isinstance(
        citations, Sequence
    ):
        raise ValidationError(
            "citations must be a sequence of objects", field="citations"
        )
    entries: list[dict[str, Any]] = []
    for entry in citations:
        if not isinstance(entry, Mapping):
            raise ValidationError(
                "citations must contain objects", field="citations"
            )
        plain = dict(entry)
        try:
            json.dumps(
                plain,
                ensure_ascii=False,
                allow_nan=False,
                sort_keys=True,
            )
        except (TypeError, ValueError) as exc:
            raise ValidationError(
                "citations must contain only JSON-serialisable values",
                field="citations",
            ) from exc
        entries.append(plain)
    return json.dumps(
        entries,
        ensure_ascii=False,
        allow_nan=False,
        separators=(",", ":"),
    )


def _load_citations(value: Any) -> list[dict[str, Any]]:
    try:
        decoded = json.loads(value)
    except (TypeError, json.JSONDecodeError) as exc:
        raise StorageError(
            "stored agent_messages.citations is not valid JSON",
            details={"field": "agent_messages.citations"},
        ) from exc
    if not isinstance(decoded, list):
        raise StorageError(
            "stored agent_messages.citations is not a JSON array",
            details={"field": "agent_messages.citations"},
        )
    citations: list[dict[str, Any]] = []
    for entry in decoded:
        if not isinstance(entry, dict):
            raise StorageError(
                "stored agent_messages.citations contains a non-object entry",
                details={"field": "agent_messages.citations"},
            )
        citations.append(entry)
    return citations


# ----------------------------------------------------------------------
# Writes
# ----------------------------------------------------------------------
def _stamp(now: datetime | None) -> str:
    return format_timestamp(now if now is not None else utc_now())


def _session_payload(row: sqlite3.Row) -> dict[str, Any]:
    return {
        "session_id": str(row["session_id"]),
        "title": str(row["title"]),
        "created_at": format_timestamp(
            parse_timestamp(row["created_at"], field="agent_sessions.created_at")
        ),
        "updated_at": format_timestamp(
            parse_timestamp(row["updated_at"], field="agent_sessions.updated_at")
        ),
    }


def _message_payload(row: sqlite3.Row) -> dict[str, Any]:
    return {
        "id": str(row["id"]),
        "role": str(row["role"]),
        "content": str(row["content"]),
        "status": row["status"],
        "mode": row["mode"],
        "steps": row["steps"],
        "citations": _load_citations(row["citations"]),
        "created_at": format_timestamp(
            parse_timestamp(
                row["created_at"], field="agent_messages.created_at"
            )
        ),
    }


def ensure_session(
    conn: sqlite3.Connection,
    session_id: str,
    title: str,
    now: datetime | None = None,
) -> dict[str, Any]:
    """Create the session row if it does not exist yet; never rename it.

    The stored title comes from the first user question, so a second question
    in the same conversation keeps the original title.  Runs inside the
    caller's transaction.
    """

    cleaned_id = normalize_history_session_id(session_id)
    stamp = _stamp(now)
    conn.execute(
        "INSERT INTO agent_sessions(session_id, title, created_at, updated_at) "
        "VALUES (?, ?, ?, ?) ON CONFLICT(session_id) DO NOTHING",
        (cleaned_id, _title_for(title), stamp, stamp),
    )
    row = conn.execute(
        f"SELECT {_SESSION_COLUMNS} FROM agent_sessions WHERE session_id = ?",
        (cleaned_id,),
    ).fetchone()
    if row is None:  # pragma: no cover - INSERT above guarantees a row
        raise StorageError(
            "agent session could not be persisted",
            details={"session_id": cleaned_id},
        )
    return _session_payload(row)


def append_message(
    conn: sqlite3.Connection,
    session_id: str,
    role: str,
    content: str,
    *,
    status: str | None = None,
    mode: str | None = None,
    steps: int | None = None,
    citations: Sequence[Mapping[str, Any]] | None = None,
    now: datetime | None = None,
) -> dict[str, Any]:
    """Append one conversation turn and refresh the session timestamp.

    The message sequence is ``MAX(sequence) + 1`` for the session, computed in
    the caller's write transaction; SQLite serialises the transaction so two
    concurrent agent workers cannot allocate the same sequence.
    """

    cleaned_id = normalize_history_session_id(session_id)
    cleaned_role = _require_role(role)
    cleaned_content = _require_text(content, field="content")
    cleaned_status = _optional_text(status, field="status")
    cleaned_mode = _optional_text(mode, field="mode")
    cleaned_steps = _optional_steps(steps)
    citations_json = _dump_citations(citations)
    stamp = _stamp(now)

    row = conn.execute(
        "SELECT session_id FROM agent_sessions WHERE session_id = ?",
        (cleaned_id,),
    ).fetchone()
    if row is None:
        raise AgentSessionNotFound(
            "agent session was not found",
            details={"session_id": cleaned_id},
        )

    next_sequence = int(
        conn.execute(
            "SELECT COALESCE(MAX(sequence), 0) + 1 AS next_sequence "
            "FROM agent_messages WHERE session_id = ?",
            (cleaned_id,),
        ).fetchone()["next_sequence"]
    )
    message_id = str(uuid.uuid4())
    conn.execute(
        "INSERT INTO agent_messages("
        "id, session_id, sequence, role, content, status, mode, steps, "
        "citations, created_at"
        ") VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (
            message_id,
            cleaned_id,
            next_sequence,
            cleaned_role,
            cleaned_content,
            cleaned_status,
            cleaned_mode,
            cleaned_steps,
            citations_json,
            stamp,
        ),
    )
    conn.execute(
        "UPDATE agent_sessions SET updated_at = ? WHERE session_id = ?",
        (stamp, cleaned_id),
    )
    return {
        "id": message_id,
        "role": cleaned_role,
        "content": cleaned_content,
        "status": cleaned_status,
        "mode": cleaned_mode,
        "steps": cleaned_steps,
        "citations": _load_citations(citations_json),
        "created_at": stamp,
    }


# ----------------------------------------------------------------------
# Reads
# ----------------------------------------------------------------------
def list_sessions(
    conn: sqlite3.Connection,
    limit: int = 30,
    offset: int = 0,
) -> tuple[list[dict[str, Any]], int]:
    """Return one page of summaries plus the total session count.

    Ordering is ``updated_at DESC, session_id DESC`` as fixed by the contract;
    the message count is computed per row so a summary page never needs a
    second query per session.
    """

    checked_limit = _history_limit(limit)
    checked_offset = _history_offset(offset)
    rows = conn.execute(
        "SELECT s.session_id AS session_id, s.title AS title, "
        "s.created_at AS created_at, s.updated_at AS updated_at, "
        "(SELECT COUNT(*) FROM agent_messages m "
        " WHERE m.session_id = s.session_id) AS message_count "
        "FROM agent_sessions s "
        "ORDER BY s.updated_at DESC, s.session_id DESC "
        "LIMIT ? OFFSET ?",
        (checked_limit, checked_offset),
    ).fetchall()
    total = int(
        conn.execute(
            "SELECT COUNT(*) AS total FROM agent_sessions"
        ).fetchone()["total"]
    )
    sessions: list[dict[str, Any]] = []
    for row in rows:
        payload = _session_payload(row)
        payload["message_count"] = int(row["message_count"])
        sessions.append(payload)
    return sessions, total


def get_session(
    conn: sqlite3.Connection, session_id: str
) -> dict[str, Any] | None:
    """Return the session with its messages in sequence order, or ``None``.

    Read-only: it never touches ``updated_at``.
    """

    cleaned_id = normalize_history_session_id(session_id)
    session_row = conn.execute(
        f"SELECT {_SESSION_COLUMNS} FROM agent_sessions WHERE session_id = ?",
        (cleaned_id,),
    ).fetchone()
    if session_row is None:
        return None
    message_rows = conn.execute(
        f"SELECT {_MESSAGE_COLUMNS} FROM agent_messages "
        "WHERE session_id = ? ORDER BY sequence ASC",
        (cleaned_id,),
    ).fetchall()
    payload = _session_payload(session_row)
    payload["messages"] = [_message_payload(row) for row in message_rows]
    return payload
