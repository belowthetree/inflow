"""Versioned evidence links for semantic memory entries.

``memory_evidence`` is the only place where a memory entry points at the
authoritative data it was derived from.  One row links exactly one source
(``event`` / ``message`` / ``item`` / ``user_confirmation``); the row stores the
source revision, hash and policy observed at link time so a later reader can
prove the entry still describes the same source.

This module owns four things:

* the strict single-source rule (the table CHECK is mirrored by explicit,
  stable validation so callers get a ``memory_invalid_query`` error instead of
  a raw SQLite constraint failure);
* the strictest security/cloud policy of an evidence chain
  (``private > normal``, ``local_only > cloud_allowed``; unknown values fail
  closed);
* source revision/hash change detection: an ``item`` link stores an explicit
  ``source_revision`` and ``source_hash`` -- never "latest" -- and a newer
  authoritative revision, a changed document hash, a deleted item/message or a
  secret escalation turns the link into ``source_changed`` /
  ``source_deleted`` / ``security_escalated``;
* suppression probing helpers that read the local signing key fail-closed.
  ``suppression_signature`` deliberately creates a key on first use; that is
  correct for ``forget`` but never for matching an existing suppression, so the
  helpers here only use :func:`read_suppression_key` once a suppression exists
  and refuse to continue when a stored ``key_id``/``algorithm_version`` cannot
  be verified with the current key.

Policy merging is tighten-only: an evidence refresh can make an entry stricter
(``normal`` -> ``private``, ``cloud_allowed`` -> ``local_only``) but it never
loosens it, so removing an evidence row can never silently re-expose content.

No source content is copied here; only ids, revisions, hashes and policy.
"""

from __future__ import annotations

import sqlite3
import uuid
from dataclasses import dataclass
from datetime import datetime
from typing import Any, Iterable, Mapping

from ..domain.enums import CloudPolicy, SecurityLevel
from ..domain.errors import (
    MemoryNotFoundError,
    MemorySourceChangedError,
    MemorySuppressionKeyError,
    ValidationError,
)
from ..domain.memory import (
    SUPPRESSION_ALGORITHM_VERSION,
    MemoryEvidenceState,
    MemoryEvidenceType,
)
from ..domain.validation import (
    coerce_sha256,
    coerce_uuid,
    format_timestamp,
    parse_timestamp,
    utc_now,
)
from .entry_store import EntrySnapshot, confirmation_is_valid
from .suppression_key import (
    compute_signature,
    load_or_create_suppression_key,
    read_suppression_key,
    semantic_key_hash,
    suppression_exists,
)

__all__ = [
    "EVIDENCE_TYPES",
    "EvidenceLink",
    "EvidenceStore",
    "semantic_signature",
    "strictest_cloud_policy",
    "strictest_security_level",
    "suppression_hit",
    "suppression_signing_key",
]

#: Every evidence type; each row uses exactly one of the matching source ids.
EVIDENCE_TYPES: tuple[str, ...] = tuple(
    member.value for member in MemoryEvidenceType
)

_SECURITY_ORDER = {
    SecurityLevel.NORMAL.value: 0,
    SecurityLevel.PRIVATE.value: 1,
    SecurityLevel.SECRET.value: 2,
}
_CLOUD_ORDER = {
    CloudPolicy.CLOUD_ALLOWED.value: 0,
    CloudPolicy.LOCAL_ONLY.value: 1,
}

#: Reasons that mean the authoritative source moved away from the entry.
_SOURCE_CHANGE_CODES = frozenset(
    {"source_changed", "source_deleted", "security_escalated"}
)

#: Columns written by a link, in insert order.
_INSERT_COLUMNS: tuple[str, ...] = (
    "id",
    "entry_id",
    "evidence_type",
    "event_id",
    "message_session_id",
    "message_sequence",
    "item_id",
    "confirmation_revision",
    "source_revision",
    "source_hash",
    "observed_at",
    "created_at",
    "security_level",
    "cloud_policy",
)

_SOURCE_FIELDS: dict[str, frozenset[str]] = {
    MemoryEvidenceType.EVENT.value: frozenset({"event_id"}),
    MemoryEvidenceType.MESSAGE.value: frozenset(
        {"message_session_id", "message_sequence"}
    ),
    MemoryEvidenceType.ITEM.value: frozenset({"item_id"}),
    MemoryEvidenceType.USER_CONFIRMATION.value: frozenset(
        {"confirmation_revision"}
    ),
}


# ----------------------------------------------------------------------
# Strictest policy helpers
# ----------------------------------------------------------------------
def strictest_security_level(values: Iterable[str | None]) -> str:
    """Return the strictest security level (``private`` > ``normal``).

    Unknown values fail closed to ``private``.  ``secret`` is never returned:
    entries and evidence rows cannot store secret content, so a secret source is
    quarantined by the caller instead of being written here.
    """

    result = SecurityLevel.NORMAL.value
    for value in values:
        resolved = (
            value
            if isinstance(value, str) and value in _SECURITY_ORDER
            else SecurityLevel.PRIVATE.value
        )
        if _SECURITY_ORDER[resolved] > _SECURITY_ORDER[result]:
            result = resolved
    if result == SecurityLevel.SECRET.value:
        return SecurityLevel.PRIVATE.value
    return result


def strictest_cloud_policy(values: Iterable[str | None]) -> str:
    """Return the strictest cloud policy (``local_only`` > ``cloud_allowed``).

    Unknown values fail closed to ``local_only``.  An empty iterable is neutral
    (``cloud_allowed``); callers must always include the entry's own policy.
    """

    for value in values:
        if value not in _CLOUD_ORDER or _CLOUD_ORDER[value] >= 1:
            return CloudPolicy.LOCAL_ONLY.value
    return CloudPolicy.CLOUD_ALLOWED.value


def _stricter_security(left: str, right: str) -> str:
    return strictest_security_level((left, right))


def _stricter_cloud(left: str, right: str) -> str:
    return strictest_cloud_policy((left, right))


# ----------------------------------------------------------------------
# Suppression probing (fail closed)
# ----------------------------------------------------------------------
def suppression_signing_key(
    conn: sqlite3.Connection,
    data_dir: Any,
    *,
    allow_create: bool = False,
) -> bytes:
    """Return the key used to verify stored suppressions.

    Matching an existing suppression must never create a replacement key: a new
    key would silently fail to match the forgotten semantic and let it be
    relearned.  ``allow_create`` is only valid for ``forget`` when no
    suppression exists yet (the first suppression may initialise the key).

    A stored suppression whose ``key_id`` or ``algorithm_version`` cannot be
    verified with the current key material is a fail-closed condition.
    """

    stored = conn.execute(
        "SELECT DISTINCT key_id, algorithm_version FROM memory_suppressions"
    ).fetchall()
    if allow_create and not stored:
        key, key_id = load_or_create_suppression_key(data_dir)
    else:
        key, key_id = read_suppression_key(data_dir)
    for row in stored:
        if str(row["key_id"]) != key_id:
            raise MemorySuppressionKeyError(
                "stored suppressions cannot be verified with the current key",
                details={"reason": "key_id_mismatch"},
            )
        if str(row["algorithm_version"]) != SUPPRESSION_ALGORITHM_VERSION:
            raise MemorySuppressionKeyError(
                "stored suppressions use an unsupported algorithm version",
                details={"reason": "algorithm_version_mismatch"},
            )
    return key


def semantic_signature(
    key: bytes,
    *,
    kind: str,
    intent: str | None,
    subject_json: str,
    semantic_text: str,
) -> str:
    """Return the keyed signature of one normalised semantic identity."""

    semantic_key = semantic_key_hash(
        kind=kind,
        intent=intent,
        subject_json=subject_json,
        semantic_text=semantic_text,
    )
    return compute_signature(
        key,
        kind=kind,
        intent=intent,
        subject_json=subject_json,
        semantic_key=semantic_key,
    )


def suppression_hit(
    conn: sqlite3.Connection,
    key: bytes,
    *,
    kind: str,
    intent: str | None,
    subject_json: str,
    semantic_text: str,
) -> tuple[str, str] | None:
    """Return ``(suppression_id, key_id)`` when this semantic is suppressed."""

    signature = semantic_signature(
        key,
        kind=kind,
        intent=intent,
        subject_json=subject_json,
        semantic_text=semantic_text,
    )
    return suppression_exists(conn, signature)


# ----------------------------------------------------------------------
# Row model
# ----------------------------------------------------------------------
@dataclass(frozen=True, slots=True)
class EvidenceLink:
    """One persisted ``memory_evidence`` row."""

    id: str
    entry_id: str
    evidence_type: str
    event_id: str | None
    message_session_id: str | None
    message_sequence: int | None
    item_id: str | None
    confirmation_revision: int | None
    source_revision: int | None
    source_hash: str | None
    observed_at: datetime | None
    created_at: datetime
    security_level: str
    cloud_policy: str

    def to_dict(self) -> dict[str, Any]:
        """Return the JSON-safe DTO (ids only, never source content)."""

        return {
            "evidence_id": self.id,
            "entry_id": self.entry_id,
            "evidence_type": self.evidence_type,
            "event_id": self.event_id,
            "message_session_id": self.message_session_id,
            "message_sequence": self.message_sequence,
            "item_id": self.item_id,
            "confirmation_revision": self.confirmation_revision,
            "source_revision": self.source_revision,
            "source_hash": self.source_hash,
            "observed_at": _ts(self.observed_at),
            "created_at": _ts(self.created_at),
            "security_level": self.security_level,
            "cloud_policy": self.cloud_policy,
        }


class EvidenceStore:
    """Read/write ``memory_evidence`` and evaluate source freshness.

    The store never changes an entry row itself; :meth:`refresh` reports the
    entry's new evidence state/policy and updates the *link* policies, and the
    entry service applies the entry revision (plus audit/outbox).
    """

    # ------------------------------------------------------------------
    # Queries
    # ------------------------------------------------------------------
    def get(
        self, conn: sqlite3.Connection, evidence_id: str
    ) -> EvidenceLink | None:
        canonical = coerce_uuid(evidence_id, field="evidence_id")
        row = conn.execute(
            "SELECT * FROM memory_evidence WHERE id = ?", (canonical,)
        ).fetchone()
        return _row_to_link(row) if row is not None else None

    def list(
        self, conn: sqlite3.Connection, entry_id: str
    ) -> list[EvidenceLink]:
        canonical = coerce_uuid(entry_id, field="entry_id")
        rows = conn.execute(
            "SELECT * FROM memory_evidence WHERE entry_id = ? "
            "ORDER BY created_at, id",
            (canonical,),
        ).fetchall()
        return [_row_to_link(row) for row in rows]

    def find(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        evidence_type: MemoryEvidenceType | str,
        event_id: str | None = None,
        item_id: str | None = None,
        message_session_id: str | None = None,
        message_sequence: int | None = None,
        confirmation_revision: int | None = None,
        source_revision: int | None = None,
        source_hash: str | None = None,
    ) -> EvidenceLink | None:
        """Return the existing link with exactly this source identity."""

        resolved = MemoryEvidenceType.parse(
            evidence_type, field="evidence_type"
        ).value
        canonical_entry = coerce_uuid(entry_id, field="entry_id")
        row = conn.execute(
            "SELECT * FROM memory_evidence WHERE entry_id = ? "
            "AND evidence_type = ? AND event_id IS ? AND item_id IS ? "
            "AND message_session_id IS ? AND message_sequence IS ? "
            "AND confirmation_revision IS ? AND source_revision IS ? "
            "AND source_hash IS ?",
            (
                canonical_entry,
                resolved,
                event_id,
                item_id,
                message_session_id,
                message_sequence,
                confirmation_revision,
                source_revision,
                source_hash,
            ),
        ).fetchone()
        return _row_to_link(row) if row is not None else None

    def count(self, conn: sqlite3.Connection, entry_id: str) -> int:
        canonical = coerce_uuid(entry_id, field="entry_id")
        row = conn.execute(
            "SELECT COUNT(*) AS total FROM memory_evidence WHERE entry_id = ?",
            (canonical,),
        ).fetchone()
        return int(row["total"]) if row is not None else 0

    def strictest_policy(
        self, conn: sqlite3.Connection, entry_id: str
    ) -> tuple[str, str]:
        """Return ``(security_level, cloud_policy)`` strictest over all links."""

        levels: list[str] = []
        policies: list[str] = []
        for link in self.list(conn, entry_id):
            levels.append(link.security_level)
            policies.append(link.cloud_policy)
        return (
            strictest_security_level(levels),
            strictest_cloud_policy(policies),
        )

    # ------------------------------------------------------------------
    # Writes
    # ------------------------------------------------------------------
    def link(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        evidence_type: MemoryEvidenceType | str,
        event_id: str | None = None,
        item_id: str | None = None,
        message_session_id: str | None = None,
        message_sequence: int | None = None,
        source_revision: int | None = None,
        source_hash: str | None = None,
        confirmation_revision: int | None = None,
        observed_at: datetime | None = None,
        now: datetime | None = None,
    ) -> EvidenceLink:
        """Link exactly one source to an entry (idempotent per source identity)."""

        link, _ = self._link(
            conn,
            entry_id=entry_id,
            evidence_type=evidence_type,
            event_id=event_id,
            item_id=item_id,
            message_session_id=message_session_id,
            message_sequence=message_sequence,
            source_revision=source_revision,
            source_hash=source_hash,
            confirmation_revision=confirmation_revision,
            observed_at=observed_at,
            now=now,
        )
        return link

    def link_with_status(
        self, conn: sqlite3.Connection, **link_kwargs: Any
    ) -> tuple[EvidenceLink, bool]:
        """Like :meth:`link` but also report whether a new row was inserted."""

        return self._link(conn, **link_kwargs)

    def delete(self, conn: sqlite3.Connection, evidence_id: str) -> bool:
        """Delete one link; returns whether a row was removed."""

        canonical = coerce_uuid(evidence_id, field="evidence_id")
        cursor = conn.execute(
            "DELETE FROM memory_evidence WHERE id = ?", (canonical,)
        )
        return bool(cursor.rowcount)

    def delete_type(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        evidence_type: MemoryEvidenceType | str,
    ) -> int:
        """Delete every link of one type for an entry (e.g. withdrawn confirm)."""

        resolved = MemoryEvidenceType.parse(
            evidence_type, field="evidence_type"
        ).value
        canonical = coerce_uuid(entry_id, field="entry_id")
        cursor = conn.execute(
            "DELETE FROM memory_evidence WHERE entry_id = ? "
            "AND evidence_type = ?",
            (canonical, resolved),
        )
        return int(cursor.rowcount)

    # ------------------------------------------------------------------
    # Freshness evaluation
    # ------------------------------------------------------------------
    def evaluate(
        self, conn: sqlite3.Connection, entry: EntrySnapshot
    ) -> dict[str, Any]:
        """Read-only freshness report (no write, safe for DTO building)."""

        return self._evaluate(conn, entry, apply_policy=False)

    def refresh(
        self, conn: sqlite3.Connection, entry: EntrySnapshot
    ) -> dict[str, Any]:
        """Evaluate freshness and tighten stored link policies in place."""

        return self._evaluate(conn, entry, apply_policy=True)

    # ------------------------------------------------------------------
    # Internals
    # ------------------------------------------------------------------
    def _link(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        evidence_type: MemoryEvidenceType | str,
        event_id: str | None = None,
        item_id: str | None = None,
        message_session_id: str | None = None,
        message_sequence: int | None = None,
        source_revision: int | None = None,
        source_hash: str | None = None,
        confirmation_revision: int | None = None,
        observed_at: datetime | None = None,
        now: datetime | None = None,
    ) -> tuple[EvidenceLink, bool]:
        canonical_entry = coerce_uuid(entry_id, field="entry_id")
        entry_row = conn.execute(
            "SELECT id, security_level, cloud_policy FROM memory_entries "
            "WHERE id = ?",
            (canonical_entry,),
        ).fetchone()
        if entry_row is None:
            raise MemoryNotFoundError(details={"entry_id": canonical_entry})
        resolved = MemoryEvidenceType.parse(
            evidence_type, field="evidence_type"
        ).value
        source = self._validate_source_shape(
            resolved,
            event_id=event_id,
            item_id=item_id,
            message_session_id=message_session_id,
            message_sequence=message_sequence,
            confirmation_revision=confirmation_revision,
        )
        revision_value = self._optional_positive_int(
            source_revision, field="source_revision"
        )
        hash_value = self._optional_sha256(source_hash, field="source_hash")
        if resolved == MemoryEvidenceType.ITEM.value:
            # An item link must pin an explicit revision and hash; taking
            # "latest" at read time would silently claim a source it never saw.
            if revision_value is None:
                raise ValidationError(
                    "item evidence requires an explicit source_revision",
                    field="source_revision",
                    code="memory_invalid_query",
                )
            if hash_value is None:
                raise ValidationError(
                    "item evidence requires an explicit source_hash",
                    field="source_hash",
                    code="memory_invalid_query",
                )
        source_level, source_policy = self._source_policy(conn, resolved, source)
        security_level = _stricter_security(
            str(entry_row["security_level"]), source_level
        )
        cloud_policy = _stricter_cloud(
            str(entry_row["cloud_policy"]), source_policy
        )
        existing = self.find(
            conn,
            entry_id=canonical_entry,
            evidence_type=resolved,
            event_id=source.get("event_id"),
            item_id=source.get("item_id"),
            message_session_id=source.get("message_session_id"),
            message_sequence=source.get("message_sequence"),
            confirmation_revision=source.get("confirmation_revision"),
            source_revision=revision_value,
            source_hash=hash_value,
        )
        if existing is not None:
            return existing, False
        timestamp = utc_now() if now is None else now
        if not isinstance(timestamp, datetime):
            raise ValidationError("now must be a datetime", field="now")
        observed = timestamp if observed_at is None else observed_at
        if not isinstance(observed, datetime):
            raise ValidationError(
                "observed_at must be a datetime", field="observed_at"
            )
        evidence_id = str(uuid.uuid4())
        conn.execute(
            "INSERT INTO memory_evidence("
            + ", ".join(_INSERT_COLUMNS)
            + ") VALUES ("
            + ", ".join("?" for _ in _INSERT_COLUMNS)
            + ")",
            (
                evidence_id,
                canonical_entry,
                resolved,
                source.get("event_id"),
                source.get("message_session_id"),
                source.get("message_sequence"),
                source.get("item_id"),
                source.get("confirmation_revision"),
                revision_value,
                hash_value,
                format_timestamp(observed),
                format_timestamp(timestamp),
                security_level,
                cloud_policy,
            ),
        )
        created = self.get(conn, evidence_id)
        assert created is not None  # just inserted in this transaction
        return created, True

    def _validate_source_shape(
        self,
        evidence_type: str,
        *,
        event_id: str | None,
        item_id: str | None,
        message_session_id: str | None,
        message_sequence: int | None,
        confirmation_revision: int | None,
    ) -> dict[str, Any]:
        provided = {
            "event_id": event_id,
            "item_id": item_id,
            "message_session_id": message_session_id,
            "message_sequence": message_sequence,
            "confirmation_revision": confirmation_revision,
        }
        allowed = _SOURCE_FIELDS[evidence_type]
        unexpected = sorted(
            key
            for key, value in provided.items()
            if value is not None and key not in allowed
        )
        if unexpected:
            raise ValidationError(
                "an evidence link accepts exactly one source",
                field=unexpected[0],
                code="memory_invalid_query",
                details={"evidence_type": evidence_type},
            )
        missing = sorted(key for key in allowed if provided[key] is None)
        if missing:
            raise ValidationError(
                "evidence source is incomplete",
                field=missing[0],
                code="memory_invalid_query",
                details={"evidence_type": evidence_type, "missing": missing},
            )
        source: dict[str, Any] = {}
        if event_id is not None:
            source["event_id"] = coerce_uuid(event_id, field="event_id")
        if item_id is not None:
            source["item_id"] = coerce_uuid(item_id, field="item_id")
        if message_session_id is not None:
            if (
                not isinstance(message_session_id, str)
                or not 1 <= len(message_session_id) <= 200
            ):
                raise ValidationError(
                    "message_session_id must be 1-200 characters",
                    field="message_session_id",
                )
            source["message_session_id"] = message_session_id
        if message_sequence is not None:
            if (
                isinstance(message_sequence, bool)
                or not isinstance(message_sequence, int)
                or message_sequence < 0
            ):
                raise ValidationError(
                    "message_sequence must be a non-negative integer",
                    field="message_sequence",
                )
            source["message_sequence"] = message_sequence
        if confirmation_revision is not None:
            if (
                isinstance(confirmation_revision, bool)
                or not isinstance(confirmation_revision, int)
                or confirmation_revision < 1
            ):
                raise ValidationError(
                    "confirmation_revision must be a positive integer",
                    field="confirmation_revision",
                )
            source["confirmation_revision"] = confirmation_revision
        return source

    def _source_policy(
        self,
        conn: sqlite3.Connection,
        evidence_type: str,
        source: Mapping[str, Any],
    ) -> tuple[str, str]:
        """Resolve the source's own policy at link time (fail closed)."""

        if evidence_type == MemoryEvidenceType.EVENT.value:
            row = conn.execute(
                "SELECT security_level, cloud_policy FROM memory_events "
                "WHERE id = ?",
                (source["event_id"],),
            ).fetchone()
            if row is None:
                raise MemoryNotFoundError(
                    details={"event_id": source["event_id"]}
                )
            return str(row["security_level"]), str(row["cloud_policy"])
        if evidence_type == MemoryEvidenceType.ITEM.value:
            row = conn.execute(
                "SELECT security_level, cloud_policy, deleted_at FROM items "
                "WHERE id = ?",
                (source["item_id"],),
            ).fetchone()
            if row is None or row["deleted_at"] is not None:
                raise MemoryNotFoundError(
                    details={"item_id": source["item_id"]}
                )
            if str(row["security_level"]) == SecurityLevel.SECRET.value:
                raise MemorySourceChangedError(
                    "a secret item cannot be used as evidence",
                    details={"item_id": source["item_id"]},
                )
            return str(row["security_level"]), str(row["cloud_policy"])
        if evidence_type == MemoryEvidenceType.MESSAGE.value:
            row = conn.execute(
                "SELECT 1 FROM agent_messages WHERE session_id = ? "
                "AND sequence = ?",
                (
                    source["message_session_id"],
                    source["message_sequence"],
                ),
            ).fetchone()
            if row is None:
                raise MemoryNotFoundError(
                    details={
                        "message_session_id": source["message_session_id"],
                        "message_sequence": source["message_sequence"],
                    }
                )
            # Conversation messages carry no policy column.  They are local
            # agent history, so linking one fails closed to private/local_only.
            return SecurityLevel.PRIVATE.value, CloudPolicy.LOCAL_ONLY.value
        # user_confirmation adds no restriction beyond the entry's own policy.
        return SecurityLevel.NORMAL.value, CloudPolicy.CLOUD_ALLOWED.value

    def _evaluate(
        self,
        conn: sqlite3.Connection,
        entry: EntrySnapshot,
        *,
        apply_policy: bool,
    ) -> dict[str, Any]:
        links = self.list(conn, entry.id)
        reasons: dict[str, int] = {}
        valid = 0
        stale = 0
        quarantined = 0
        policy_changes = 0
        latest: datetime | None = None
        inspected: list[dict[str, Any]] = []
        levels: list[str] = [entry.security_level]
        policies: list[str] = [entry.cloud_policy]
        for link in links:
            verdict = self._source_verdict(conn, entry, link)
            level = str(verdict["security_level"] or link.security_level)
            policy = str(verdict["cloud_policy"] or link.cloud_policy)
            tightened_level = _stricter_security(link.security_level, level)
            tightened_policy = _stricter_cloud(link.cloud_policy, policy)
            if (
                tightened_level != link.security_level
                or tightened_policy != link.cloud_policy
            ):
                if apply_policy:
                    conn.execute(
                        "UPDATE memory_evidence SET security_level = ?, "
                        "cloud_policy = ? WHERE id = ?",
                        (tightened_level, tightened_policy, link.id),
                    )
                policy_changes += 1
            level = tightened_level
            policy = tightened_policy
            if verdict["quarantined"]:
                # A secret source can never be written into an evidence row, so
                # the entry is quarantined instead of silently downgraded.
                quarantined += 1
                level = SecurityLevel.PRIVATE.value
                policy = CloudPolicy.LOCAL_ONLY.value
            levels.append(level)
            policies.append(policy)
            if verdict["valid"]:
                valid += 1
                stamp = link.observed_at or link.created_at
                if latest is None or stamp > latest:
                    latest = stamp
            else:
                stale += 1
                code = str(verdict["reason"])
                reasons[code] = reasons.get(code, 0) + 1
            inspected.append(
                {
                    **link.to_dict(),
                    "validation": "valid" if verdict["valid"] else "invalid",
                    "reason": verdict["reason"],
                    "current_security_level": level,
                    "current_cloud_policy": policy,
                }
            )
        if not links:
            state = MemoryEvidenceState.MISSING.value
            reasons["no_evidence"] = 1
        elif quarantined:
            state = MemoryEvidenceState.QUARANTINED.value
        elif stale:
            state = MemoryEvidenceState.STALE.value
        else:
            state = MemoryEvidenceState.SUPPORTED.value
        return {
            "state": state,
            "security_level": strictest_security_level(levels),
            "cloud_policy": strictest_cloud_policy(policies),
            "reasons": [
                {"code": code, "count": count}
                for code, count in sorted(reasons.items())
            ],
            "link_count": len(links),
            "valid_count": valid,
            "stale_count": stale,
            "quarantined_count": quarantined,
            "source_changes": sum(
                count
                for code, count in reasons.items()
                if code in _SOURCE_CHANGE_CODES
            ),
            "policy_changes": policy_changes,
            "last_evidence_at": latest,
            "links": inspected,
        }

    def _source_verdict(
        self,
        conn: sqlite3.Connection,
        entry: EntrySnapshot,
        link: EvidenceLink,
    ) -> dict[str, Any]:
        valid = {
            "valid": True,
            "reason": None,
            "quarantined": False,
            "security_level": link.security_level,
            "cloud_policy": link.cloud_policy,
        }
        if link.evidence_type == MemoryEvidenceType.EVENT.value:
            row = conn.execute(
                "SELECT security_level, cloud_policy FROM memory_events "
                "WHERE id = ?",
                (link.event_id,),
            ).fetchone()
            if row is None:
                return _invalid("source_deleted")
            return {
                **valid,
                "security_level": str(row["security_level"]),
                "cloud_policy": str(row["cloud_policy"]),
            }
        if link.evidence_type == MemoryEvidenceType.ITEM.value:
            row = conn.execute(
                "SELECT security_level, cloud_policy, current_revision, "
                "deleted_at FROM items WHERE id = ?",
                (link.item_id,),
            ).fetchone()
            if row is None or row["deleted_at"] is not None:
                return _invalid("source_deleted")
            if str(row["security_level"]) == SecurityLevel.SECRET.value:
                return {
                    **_invalid("security_escalated"),
                    "quarantined": True,
                    "security_level": SecurityLevel.PRIVATE.value,
                    "cloud_policy": CloudPolicy.LOCAL_ONLY.value,
                }
            if (
                link.source_revision is None
                or link.source_revision != int(row["current_revision"])
            ):
                return _invalid("source_changed")
            if link.source_hash is not None:
                document = conn.execute(
                    "SELECT content_hash FROM documents "
                    "WHERE item_id = ? AND revision = ?",
                    (link.item_id, link.source_revision),
                ).fetchone()
                if (
                    document is not None
                    and str(document["content_hash"]) != link.source_hash
                ):
                    return _invalid("source_changed")
            return {
                **valid,
                "security_level": str(row["security_level"]),
                "cloud_policy": str(row["cloud_policy"]),
            }
        if link.evidence_type == MemoryEvidenceType.MESSAGE.value:
            row = conn.execute(
                "SELECT 1 FROM agent_messages WHERE session_id = ? "
                "AND sequence = ?",
                (link.message_session_id, link.message_sequence),
            ).fetchone()
            if row is None:
                return _invalid("source_deleted")
            return valid
        # user_confirmation: valid only while the stored confirmation still
        # binds the entry's current revision, content hash and evidence epoch.
        if (
            not confirmation_is_valid(entry)
            or link.confirmation_revision != entry.confirmed_revision
        ):
            return _invalid("confirmation_stale")
        return valid

    @staticmethod
    def _optional_positive_int(value: Any, *, field: str) -> int | None:
        if value is None:
            return None
        if isinstance(value, bool) or not isinstance(value, int) or value < 1:
            raise ValidationError(
                f"{field} must be a positive integer", field=field
            )
        return value

    @staticmethod
    def _optional_sha256(value: Any, *, field: str) -> str | None:
        if value is None:
            return None
        return coerce_sha256(value, field=field)


def _invalid(reason: str) -> dict[str, Any]:
    """An unusable link; policy falls back to the link's last known values."""

    return {
        "valid": False,
        "reason": reason,
        "quarantined": False,
        "security_level": None,
        "cloud_policy": None,
    }


def _row_to_link(row: sqlite3.Row) -> EvidenceLink:
    return EvidenceLink(
        id=str(row["id"]),
        entry_id=str(row["entry_id"]),
        evidence_type=str(row["evidence_type"]),
        event_id=row["event_id"],
        message_session_id=row["message_session_id"],
        message_sequence=row["message_sequence"],
        item_id=row["item_id"],
        confirmation_revision=row["confirmation_revision"],
        source_revision=row["source_revision"],
        source_hash=row["source_hash"],
        observed_at=_parse(row["observed_at"]),
        created_at=_parse(row["created_at"]) or utc_now(),
        security_level=str(row["security_level"]),
        cloud_policy=str(row["cloud_policy"]),
    )


def _ts(value: datetime | None) -> str | None:
    return format_timestamp(value) if value is not None else None


def _parse(value: Any) -> datetime | None:
    if value is None:
        return None
    return parse_timestamp(str(value), field="memory_evidence.timestamp")
