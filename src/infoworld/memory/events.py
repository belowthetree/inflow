"""Desensitised explicit behaviour events (``memory_events``).

An event is written only from an explicit user entry point and only while
behaviour learning is enabled.  The record is deliberately lossy:

* the free-text query is dropped unless the user opted in with
  ``store_query_text=true``; when it is kept the event is forced to
  ``private`` + ``local_only`` and the text never leaves this table;
* the subject comes only from explicit metadata filters, never from inference;
* ``open`` is a supporting signal only and is never promotion eligible.

Three rules make the table safe to replay:

1. ``action_id`` is globally unique.  A replay with the same normalised payload
   returns the original event without touching any count or timestamp; a
   replay with a different payload raises ``memory_action_conflict``.
2. A repeated identical action inside one non-empty session within
   ``settings.burst_seconds`` is stored with ``is_counted=0`` and linked to the
   event it repeats.  The lookup intentionally considers the most recent
   matching event, counted or already folded, so one burst chain stays collapsed
   until the repetition cadence slows past the window.  The decision uses a
   keyed HMAC of the canonical action *and* the normalised query, so two
   genuinely different searches in the same session are not folded while the
   query text itself is never stored.
3. Events are appended in the same transaction as one ``memory_outbox`` row, so
   the demand projection can always be rebuilt from durably queued changes.
"""

from __future__ import annotations

import hashlib
import hmac
import json
import sqlite3
import uuid
from dataclasses import dataclass
from datetime import datetime, timedelta
from pathlib import Path
from typing import Any, Mapping, Sequence

from ..domain.enums import CloudPolicy, SecurityLevel
from ..domain.errors import MemoryActionConflictError, ValidationError
from ..domain.memory import (
    EVENT_ALGORITHM_VERSION,
    MEMORY_EVENT_ORIGIN,
    MemoryEventType,
    MemoryIntent,
    canonical_json,
    classify_intent,
    derive_subject,
)
from ..domain.validation import (
    ensure_utc,
    format_timestamp,
    parse_timestamp,
)
from .outbox import MemoryOutbox
from .permissions import mark_observation_started
from .settings import MemorySettings
from .suppression_key import load_or_create_suppression_key

__all__ = [
    "DEFAULT_LIST_LIMIT",
    "MAX_LIST_LIMIT",
    "EventRequest",
    "MemoryEventService",
]

#: Maximum accepted ``action_id``/``session_id`` length (matches the DDL).
MAX_IDENTIFIER_LENGTH = 200
#: Maximum accepted stored query length; longer text is refused, not truncated.
MAX_QUERY_TEXT_LENGTH = 2000
DEFAULT_LIST_LIMIT = 100
MAX_LIST_LIMIT = 500

_INSERT_SQL = (
    "INSERT INTO memory_events("
    "id, action_id, event_type, origin, intent, session_id, subject_type, "
    "subject_id, subject_json, subject_hash, burst_fingerprint, occurred_at, "
    "captured_at, is_counted, duplicate_of_event_id, promotion_eligible, "
    "security_level, cloud_policy, query_text, algorithm_version, created_at"
    ") VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
)


@dataclass(frozen=True, slots=True)
class EventRequest:
    """One explicit user action submitted by an entry point.

    ``occurred_at`` defaults to the ``now`` passed to :meth:`record`; a replay
    may omit it and still be recognised as the same payload.  ``filters`` may
    only contain existing metadata identifiers -- a free-text subject is never
    accepted.
    """

    action_id: str
    event_type: str
    session_id: str | None = None
    intent: str | None = None
    filters: Sequence[Mapping[str, str]] = ()
    query_text: str | None = None
    occurred_at: datetime | None = None
    promotion_eligible: bool | None = None
    security_level: str = "normal"
    cloud_policy: str = "local_only"


@dataclass(frozen=True, slots=True)
class _NormalisedEvent:
    """Validated, canonical event payload (never returns ``query_text``)."""

    action_id: str
    event_type: str
    intent: str
    session_id: str | None
    subject_type: str
    subject_id: str | None
    subject_json: str
    subject_hash: str
    occurred_at: datetime
    occurred_at_stamp: str
    security_level: str
    cloud_policy: str
    store_query_text: str | None
    normalised_query: str
    promotion_eligible: bool

    def payload(self, occurred_at_stamp: str | None = None) -> dict[str, Any]:
        """Return the canonical idempotency payload for this action."""

        return {
            "event_type": self.event_type,
            "intent": self.intent,
            "subject_type": self.subject_type,
            "subject_id": self.subject_id,
            "subject_json": self.subject_json,
            "session_id": self.session_id,
            "occurred_at": occurred_at_stamp or self.occurred_at_stamp,
        }


def _text(value: Any, *, field: str, maximum: int) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip()
    if not cleaned or len(cleaned) > maximum:
        raise ValidationError(
            f"{field} must be 1-{maximum} characters",
            field=field,
            details={"maximum": maximum},
        )
    if any(ord(char) < 0x20 for char in cleaned):
        raise ValidationError(
            f"{field} must not contain control characters", field=field
        )
    return cleaned


def _optional_identifier(value: Any, *, field: str) -> str | None:
    if value is None:
        return None
    return _text(value, field=field, maximum=MAX_IDENTIFIER_LENGTH)


def _normalise_query(value: Any) -> str:
    """Collapse whitespace of the ephemeral query (never logged or returned)."""

    if value is None:
        return ""
    if not isinstance(value, str):
        raise ValidationError(
            "query_text must be text",
            field="query_text",
            code="memory_invalid_query",
        )
    cleaned = " ".join(value.split())
    if len(cleaned) > MAX_QUERY_TEXT_LENGTH:
        raise ValidationError(
            f"query_text must be at most {MAX_QUERY_TEXT_LENGTH} characters",
            field="query_text",
            code="memory_invalid_query",
        )
    return cleaned


def _canonical_subject_json(value: Any) -> str:
    """Return the canonical form of a stored ``subject_json`` text."""

    try:
        decoded = json.loads(value)
    except (TypeError, ValueError) as exc:  # pragma: no cover - corrupt row
        raise ValidationError(
            "stored subject_json is not valid JSON", field="subject_json"
        ) from exc
    return canonical_json(decoded)


def _decode_subject(value: str) -> list[dict[str, str]]:
    try:
        decoded = json.loads(value)
    except (TypeError, ValueError):  # pragma: no cover - corrupt row
        return []
    return decoded if isinstance(decoded, list) else []


def _stamp(value: Any, *, field: str) -> str:
    return format_timestamp(parse_timestamp(str(value), field=field))


def _event_dto(row: sqlite3.Row) -> dict[str, Any]:
    """Return the redacted event DTO (no query text, no burst fingerprint)."""

    return {
        "event_id": str(row["id"]),
        "action_id": str(row["action_id"]),
        "event_type": str(row["event_type"]),
        "intent": str(row["intent"]),
        "subject_type": str(row["subject_type"]),
        "subject_id": row["subject_id"],
        "subject": _decode_subject(str(row["subject_json"])),
        "session_id": row["session_id"],
        "occurred_at": _stamp(row["occurred_at"], field="occurred_at"),
        "is_counted": bool(row["is_counted"]),
        "duplicate_of_event_id": row["duplicate_of_event_id"],
        "promotion_eligible": bool(row["promotion_eligible"]),
        "security_level": str(row["security_level"]),
        "cloud_policy": str(row["cloud_policy"]),
        "algorithm_version": str(row["algorithm_version"]),
    }


class MemoryEventService:
    """Record, replay, list, and expire desensitised behaviour events.

    ``data_dir`` is the application data directory holding the local
    suppression key; the same keyed HMAC is used for the burst fingerprint so no
    plaintext query needs to be compared or stored.  The service never opens its
    own transaction: ``record``/``cleanup`` run inside the caller's unit of work.
    """

    def __init__(
        self,
        database: Any,
        data_dir: str | Path,
        *,
        outbox: MemoryOutbox | None = None,
    ) -> None:
        self._database = database
        self._data_dir = Path(data_dir).expanduser()
        self._outbox = outbox if outbox is not None else MemoryOutbox()

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------
    def record(
        self,
        conn: sqlite3.Connection,
        request: EventRequest,
        *,
        settings: MemorySettings,
        now: datetime,
    ) -> dict[str, Any] | None:
        """Record one explicit action; ``None`` while learning is disabled.

        Disabled learning is not an error: entry points call this
        unconditionally and skip the result.  Nothing is written in that case.
        """

        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        if not isinstance(request, EventRequest):
            raise TypeError("request must be an EventRequest")
        now_utc = ensure_utc(now, field="now")
        if not settings.demand_collection_enabled:
            return None

        normalised = self._normalise(request, settings=settings, now=now_utc)
        existing = self._row_by_action(conn, normalised.action_id)
        if existing is not None:
            self._ensure_replay_matches(existing, normalised, request)
            return _event_dto(existing)

        fingerprint = self._fingerprint_for(normalised)
        duplicate_of = self._burst_duplicate(
            conn, normalised, fingerprint=fingerprint, settings=settings
        )
        captured_stamp = format_timestamp(now_utc)
        event_id = str(uuid.uuid4())
        conn.execute(
            _INSERT_SQL,
            (
                event_id,
                normalised.action_id,
                normalised.event_type,
                MEMORY_EVENT_ORIGIN,
                normalised.intent,
                normalised.session_id,
                normalised.subject_type,
                normalised.subject_id,
                normalised.subject_json,
                normalised.subject_hash,
                fingerprint,
                normalised.occurred_at_stamp,
                captured_stamp,
                0 if duplicate_of is not None else 1,
                duplicate_of,
                int(normalised.promotion_eligible),
                normalised.security_level,
                normalised.cloud_policy,
                normalised.store_query_text,
                EVENT_ALGORITHM_VERSION,
                captured_stamp,
            ),
        )
        self._outbox.append(
            conn,
            aggregate_type="memory_event",
            aggregate_id=event_id,
            operation="recorded",
            watermark={
                "event_id": event_id,
                "occurred_at": normalised.occurred_at_stamp,
            },
            now=now_utc,
        )
        # First counted observation fixes the coverage watermark; the helper is
        # idempotent so a later enable does not move it.
        mark_observation_started(conn, now=now_utc)
        row = self._row_by_action(conn, normalised.action_id)
        if row is None:  # pragma: no cover - insert above would have failed
            raise ValidationError(
                "the recorded memory event disappeared", field="action_id"
            )
        return _event_dto(row)

    def find_by_action(
        self, conn: sqlite3.Connection, action_id: str
    ) -> dict[str, Any] | None:
        """Return the redacted DTO of an action, or ``None``."""

        row = self._row_by_action(
            conn, _text(action_id, field="action_id", maximum=MAX_IDENTIFIER_LENGTH)
        )
        return _event_dto(row) if row is not None else None

    def list_events(
        self,
        conn: sqlite3.Connection,
        *,
        intent: str | None = None,
        subject_hash: str | None = None,
        session_id: str | None = None,
        from_time: datetime | None = None,
        to_time: datetime | None = None,
        limit: int = DEFAULT_LIST_LIMIT,
    ) -> list[dict[str, Any]]:
        """List redacted events newest first inside ``[from_time, to_time)``."""

        if isinstance(limit, bool) or not isinstance(limit, int) or not (
            1 <= limit <= MAX_LIST_LIMIT
        ):
            raise ValidationError(
                f"limit must be 1-{MAX_LIST_LIMIT}", field="limit"
            )
        conditions: list[str] = []
        params: list[Any] = []
        if intent is not None:
            conditions.append("intent = ?")
            params.append(MemoryIntent.parse(intent, field="intent").value)
        if subject_hash is not None:
            if not isinstance(subject_hash, str) or len(subject_hash) != 64:
                raise ValidationError(
                    "subject_hash must be a SHA-256 hex digest",
                    field="subject_hash",
                )
            conditions.append("subject_hash = ?")
            params.append(subject_hash.lower())
        if session_id is not None:
            conditions.append("session_id = ?")
            params.append(
                _text(
                    session_id,
                    field="session_id",
                    maximum=MAX_IDENTIFIER_LENGTH,
                )
            )
        if from_time is not None:
            conditions.append("occurred_at >= ?")
            params.append(format_timestamp(ensure_utc(from_time, field="from_time")))
        if to_time is not None:
            conditions.append("occurred_at < ?")
            params.append(format_timestamp(ensure_utc(to_time, field="to_time")))
        where = f" WHERE {' AND '.join(conditions)}" if conditions else ""
        rows = conn.execute(
            "SELECT * FROM memory_events"
            f"{where} ORDER BY occurred_at DESC, created_at DESC, id DESC "
            "LIMIT ?",
            (*params, limit),
        ).fetchall()
        return [_event_dto(row) for row in rows]

    def cleanup(
        self,
        conn: sqlite3.Connection,
        *,
        settings: MemorySettings,
        now: datetime,
    ) -> int:
        """Delete events older than ``event_retention_days``; return the count.

        Only ``memory_events`` rows expire.  Folded duplicates and event
        evidence links are removed by their foreign-key cascades; suppressions,
        items, entries and demand rows are never touched here.
        """

        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        now_utc = ensure_utc(now, field="now")
        cutoff = format_timestamp(
            now_utc - timedelta(days=settings.event_retention_days)
        )
        row = conn.execute(
            "SELECT COUNT(*) AS total FROM memory_events WHERE occurred_at < ?",
            (cutoff,),
        ).fetchone()
        total = int(row["total"]) if row is not None else 0
        if total:
            conn.execute(
                "DELETE FROM memory_events WHERE occurred_at < ?", (cutoff,)
            )
        return total

    def burst_fingerprint(
        self,
        *,
        event_type: str,
        intent: str,
        subject_json: str,
        query_text: str | None,
    ) -> str:
        """Return the keyed HMAC used to tell same-session actions apart.

        The canonical message covers the event type, the deterministic intent,
        the canonical subject, and the *normalised* query.  The query itself is
        ephemeral: it is never part of the digest output and never persisted by
        this method.
        """

        resolved_type = MemoryEventType.parse(
            event_type, field="event_type"
        ).value
        resolved_intent = MemoryIntent.parse(intent, field="intent").value
        canonical_subject = _canonical_subject_json(subject_json)
        message = canonical_json(
            {
                "event_type": resolved_type,
                "intent": resolved_intent,
                "subject_json": canonical_subject,
                "query": _normalise_query(query_text),
            }
        )
        key, _key_id = load_or_create_suppression_key(self._data_dir)
        return hmac.new(
            key, message.encode("utf-8"), hashlib.sha256
        ).hexdigest()

    # ------------------------------------------------------------------
    # Internals
    # ------------------------------------------------------------------
    @staticmethod
    def _normalise(
        request: EventRequest, *, settings: MemorySettings, now: datetime
    ) -> _NormalisedEvent:
        action_id = _text(
            request.action_id, field="action_id", maximum=MAX_IDENTIFIER_LENGTH
        )
        event_type = MemoryEventType.parse(
            request.event_type, field="event_type"
        ).value
        intent = classify_intent(event_type, request.intent).value
        session_id = _optional_identifier(request.session_id, field="session_id")
        subject_type, subject_id, encoded_subject, digest = derive_subject(
            event_type, request.filters
        )
        occurred_at = (
            now
            if request.occurred_at is None
            else ensure_utc(request.occurred_at, field="occurred_at")
        )
        security = SecurityLevel.parse(
            request.security_level, field="security_level"
        )
        if security is SecurityLevel.SECRET:
            # A secret subject must never become behaviour evidence, not even a
            # redacted row: the intent/subject combination itself is sensitive.
            raise ValidationError(
                "secret events are never recorded as behaviour evidence",
                field="security_level",
                code="memory_invalid_query",
            )
        cloud_policy = CloudPolicy.parse(
            request.cloud_policy, field="cloud_policy"
        ).value
        normalised_query = _normalise_query(request.query_text)
        store_query_text = (
            normalised_query
            if settings.store_query_text and normalised_query
            else None
        )
        if store_query_text is not None:
            # Storing the query text always forces the strictest local policy,
            # regardless of what the caller passed.
            security_level = SecurityLevel.PRIVATE.value
            cloud_policy = CloudPolicy.LOCAL_ONLY.value
        else:
            security_level = security.value
        if event_type == MemoryEventType.OPEN.value:
            # Opening an item is a supporting signal only: it never promotes a
            # demand, so the flag is fixed rather than caller-controlled.
            promotion_eligible = False
        elif request.promotion_eligible is None:
            promotion_eligible = True
        else:
            if not isinstance(request.promotion_eligible, bool):
                raise ValidationError(
                    "promotion_eligible must be a boolean",
                    field="promotion_eligible",
                )
            promotion_eligible = request.promotion_eligible
        return _NormalisedEvent(
            action_id=action_id,
            event_type=event_type,
            intent=intent,
            session_id=session_id,
            subject_type=subject_type,
            subject_id=subject_id,
            subject_json=encoded_subject,
            subject_hash=digest,
            occurred_at=occurred_at,
            occurred_at_stamp=format_timestamp(occurred_at),
            security_level=security_level,
            cloud_policy=cloud_policy,
            store_query_text=store_query_text,
            normalised_query=normalised_query,
            promotion_eligible=promotion_eligible,
        )

    def _ensure_replay_matches(
        self,
        existing: sqlite3.Row,
        normalised: _NormalisedEvent,
        request: EventRequest,
    ) -> None:
        """Reject a replayed ``action_id`` whose payload changed.

        ``occurred_at`` is only compared when the caller supplied it: an
        entry point retrying an already-recorded action does not know the
        timestamp the first attempt defaulted to, and folding it into the
        comparison would turn a legitimate retry into a conflict.
        """

        stored = {
            "event_type": str(existing["event_type"]),
            "intent": str(existing["intent"]),
            "subject_type": str(existing["subject_type"]),
            "subject_id": existing["subject_id"],
            "subject_json": _canonical_subject_json(existing["subject_json"]),
            "session_id": existing["session_id"],
            "occurred_at": _stamp(existing["occurred_at"], field="occurred_at"),
        }
        replay = normalised.payload(
            None if request.occurred_at is not None else stored["occurred_at"]
        )
        if replay == stored:
            return
        differing = sorted(
            key for key in stored if stored[key] != replay.get(key)
        )
        raise MemoryActionConflictError(
            "the same action_id was replayed with a different payload",
            details={
                "action_id": normalised.action_id,
                "event_id": str(existing["id"]),
                "fields": differing,
            },
        )

    def _burst_duplicate(
        self,
        conn: sqlite3.Connection,
        normalised: _NormalisedEvent,
        *,
        fingerprint: str | None,
        settings: MemorySettings,
    ) -> str | None:
        """Return the event this one folds into, or ``None``.

        A NULL session means there is no stable interaction context to fold
        inside, so such events only ever de-duplicate by ``action_id``.
        """

        if normalised.session_id is None or fingerprint is None:
            return None
        earliest = format_timestamp(
            normalised.occurred_at - timedelta(seconds=settings.burst_seconds)
        )
        row = conn.execute(
            "SELECT id FROM memory_events "
            "WHERE session_id = ? AND event_type = ? AND intent = ? "
            "AND subject_hash = ? AND burst_fingerprint = ? "
            "AND occurred_at >= ? AND occurred_at <= ? "
            "ORDER BY occurred_at DESC, created_at DESC, id DESC LIMIT 1",
            (
                normalised.session_id,
                normalised.event_type,
                normalised.intent,
                normalised.subject_hash,
                fingerprint,
                earliest,
                normalised.occurred_at_stamp,
            ),
        ).fetchone()
        return str(row["id"]) if row is not None else None

    def _fingerprint_for(self, normalised: _NormalisedEvent) -> str | None:
        if normalised.session_id is None:
            # Burst fingerprints are a per-session signal; a session-less event
            # has nothing to fold into and does not need the keyed digest.
            return None
        return self.burst_fingerprint(
            event_type=normalised.event_type,
            intent=normalised.intent,
            subject_json=normalised.subject_json,
            query_text=normalised.normalised_query,
        )

    @staticmethod
    def _row_by_action(
        conn: sqlite3.Connection, action_id: str
    ) -> sqlite3.Row | None:
        return conn.execute(
            "SELECT * FROM memory_events WHERE action_id = ?", (action_id,)
        ).fetchone()
