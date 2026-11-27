"""Semantic entry store: current projection plus complete revision history.

``memory_entries`` is the current projection and ``memory_entry_revisions`` is
the full semantic history.  They are always written in the same transaction:

* a *semantic* change (create, confirm, reject, pin/unpin, correction, derived
  promotion, auto archive, evidence-driven state change) increments
  ``current_revision`` and appends a complete revision row;
* a *statistics* refresh (counts, retained window, decayed score, evidence
  watermark) never touches ``current_revision`` and never changes
  ``updated_at`` (the last semantic change time).

The store is deliberately free of policy: modules above it decide *why* a
change happens, and pass an ``actor`` plus ``change_reason`` so the revision is
auditable.
"""

from __future__ import annotations

import sqlite3
import uuid
from dataclasses import dataclass
from datetime import datetime
from typing import Any, Mapping

from ..domain.enums import ActorKind, CloudPolicy, SecurityLevel
from ..domain.errors import (
    MemoryNotFoundError,
    MemoryRevisionConflictError,
    ValidationError,
)
from ..domain.memory import (
    MAX_MEMORY_CONTENT_LENGTH,
    MAX_MEMORY_TITLE_LENGTH,
    MemoryEvidenceState,
    MemoryIntent,
    MemoryKind,
    MemoryStatus,
    canonical_json,
    entry_content_hash,
    sha256_hex,
    subject_hash,
    subject_json,
)
from ..domain.validation import (
    coerce_uuid,
    format_timestamp,
    parse_timestamp,
)

__all__ = [
    "EntrySnapshot",
    "EntryStore",
    "SEMANTIC_FIELDS",
    "confirmation_is_valid",
    "normalise_entry_changes",
]

#: Fields whose change makes the entry semantically different (new revision).
SEMANTIC_FIELDS: frozenset[str] = frozenset(
    {
        "kind",
        "status",
        "origin",
        "is_derived",
        "title",
        "content",
        "intent",
        "subject_json",
        "subject_hash",
        "security_level",
        "cloud_policy",
        "pinned",
        "user_confirmed_at",
        "confirmed_revision",
        "confirmed_content_hash",
        "confirmed_evidence_epoch",
        "evidence_state",
        "evidence_epoch",
        "algorithm_version",
    }
)

_SECRET = SecurityLevel.SECRET.value


def _optional_ts(value: datetime | None, *, field: str) -> datetime | None:
    if value is None:
        return None
    if not isinstance(value, datetime):
        raise ValidationError(f"{field} must be a datetime", field=field)
    return parse_timestamp(format_timestamp(value), field=field)


@dataclass(frozen=True, slots=True)
class EntrySnapshot:
    """One complete semantic snapshot of an entry (current or historical)."""

    id: str
    kind: str
    status: str
    origin: str
    is_derived: bool
    title: str
    content: str
    intent: str | None
    subject_json: str
    subject_hash: str | None
    security_level: str
    cloud_policy: str
    pinned: bool
    user_confirmed_at: datetime | None
    confirmed_revision: int | None
    confirmed_content_hash: str | None
    confirmed_evidence_epoch: int | None
    current_revision: int
    content_hash: str
    algorithm_version: str | None
    evidence_state: str
    evidence_epoch: int
    last_evidence_at: datetime | None
    last_activity_at: datetime | None
    created_at: datetime
    updated_at: datetime

    # ------------------------------------------------------------------
    # Serialisation
    # ------------------------------------------------------------------
    def to_dict(self) -> dict[str, Any]:
        """Return the DTO payload (snake_case, JSON-safe)."""

        return {
            "entry_id": self.id,
            "kind": self.kind,
            "status": self.status,
            "origin": self.origin,
            "is_derived": self.is_derived,
            "title": self.title,
            "content": self.content,
            "intent": self.intent,
            "subject": _decode_subject(self.subject_json),
            "subject_hash": self.subject_hash,
            "security_level": self.security_level,
            "cloud_policy": self.cloud_policy,
            "pinned": self.pinned,
            "user_confirmed_at": _ts(self.user_confirmed_at),
            "confirmed_revision": self.confirmed_revision,
            "confirmed_evidence_epoch": self.confirmed_evidence_epoch,
            "revision": self.current_revision,
            "content_hash": self.content_hash,
            "algorithm_version": self.algorithm_version,
            "evidence_state": self.evidence_state,
            "evidence_epoch": self.evidence_epoch,
            "last_evidence_at": _ts(self.last_evidence_at),
            "last_activity_at": _ts(self.last_activity_at),
            "created_at": _ts(self.created_at),
            "updated_at": _ts(self.updated_at),
        }

    def raw_fields(self) -> dict[str, Any]:
        """Return the persisted column values as Python types."""

        return {
            "id": self.id,
            "kind": self.kind,
            "status": self.status,
            "origin": self.origin,
            "is_derived": self.is_derived,
            "title": self.title,
            "content": self.content,
            "intent": self.intent,
            "subject_json": self.subject_json,
            "subject_hash": self.subject_hash,
            "security_level": self.security_level,
            "cloud_policy": self.cloud_policy,
            "pinned": self.pinned,
            "user_confirmed_at": self.user_confirmed_at,
            "confirmed_revision": self.confirmed_revision,
            "confirmed_content_hash": self.confirmed_content_hash,
            "confirmed_evidence_epoch": self.confirmed_evidence_epoch,
            "current_revision": self.current_revision,
            "content_hash": self.content_hash,
            "algorithm_version": self.algorithm_version,
            "evidence_state": self.evidence_state,
            "evidence_epoch": self.evidence_epoch,
            "last_evidence_at": self.last_evidence_at,
            "last_activity_at": self.last_activity_at,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        }

    def fields(self) -> dict[str, Any]:
        """Return the persisted column values as SQLite-bound values."""

        raw = self.raw_fields()
        raw["is_derived"] = int(raw["is_derived"])
        raw["pinned"] = int(raw["pinned"])
        for key in (
            "user_confirmed_at",
            "last_evidence_at",
            "last_activity_at",
            "created_at",
            "updated_at",
        ):
            value = raw[key]
            raw[key] = format_timestamp(value) if value is not None else None
        return raw


def _ts(value: datetime | None) -> str | None:
    return format_timestamp(value) if value is not None else None


def _decode_subject(encoded: str) -> list[dict[str, str]]:
    import json

    try:
        decoded = json.loads(encoded)
    except (TypeError, ValueError):  # pragma: no cover - corrupt row
        return []
    return decoded if isinstance(decoded, list) else []


def confirmation_is_valid(entry: EntrySnapshot) -> bool:
    """Return whether the stored confirmation still binds current semantics.

    A confirmation is valid only for the exact revision, content hash, and
    evidence epoch it was given for.  Editing the semantics, refreshing evidence
    in a way that changes the epoch, or tightening the security policy therefore
    invalidates it instead of silently carrying over.
    """

    return (
        entry.user_confirmed_at is not None
        and entry.confirmed_revision == entry.current_revision
        and entry.confirmed_content_hash == entry.content_hash
        and entry.confirmed_evidence_epoch == entry.evidence_epoch
    )


_VALID_COLUMNS = frozenset(EntrySnapshot.__dataclass_fields__)


def normalise_entry_changes(changes: Mapping[str, Any]) -> dict[str, Any]:
    """Validate a whitelist of entry fields and return typed column values."""

    if not isinstance(changes, Mapping):
        raise ValidationError("entry changes must be an object", field="changes")
    unknown = set(changes) - _VALID_COLUMNS - {"subject"}
    if unknown:
        raise ValidationError(
            "unknown memory entry field",
            field="changes",
            details={"unknown": sorted(str(key) for key in unknown)},
        )
    normalised: dict[str, Any] = {}
    for key, raw in changes.items():
        if key == "kind":
            normalised[key] = MemoryKind.parse(raw, field="kind").value
        elif key == "status":
            normalised[key] = MemoryStatus.parse(raw, field="status").value
        elif key == "origin":
            normalised[key] = ActorKind.parse(raw, field="origin").value
        elif key in {"is_derived", "pinned"}:
            if not isinstance(raw, bool):
                raise ValidationError(f"{key} must be a boolean", field=key)
            normalised[key] = raw
        elif key == "title":
            if not isinstance(raw, str):
                raise ValidationError("title must be text", field="title")
            cleaned = " ".join(raw.split())
            if not cleaned or len(cleaned) > MAX_MEMORY_TITLE_LENGTH:
                raise ValidationError(
                    f"title must be 1-{MAX_MEMORY_TITLE_LENGTH} characters",
                    field="title",
                )
            normalised[key] = cleaned
        elif key == "content":
            if not isinstance(raw, str):
                raise ValidationError("content must be text", field="content")
            cleaned = raw.strip()
            if len(cleaned) > MAX_MEMORY_CONTENT_LENGTH:
                raise ValidationError(
                    f"content must be at most {MAX_MEMORY_CONTENT_LENGTH} "
                    "characters",
                    field="content",
                )
            normalised[key] = cleaned
        elif key == "intent":
            normalised[key] = (
                None
                if raw is None
                else MemoryIntent.parse(raw, field="intent").value
            )
        elif key == "subject":
            encoded = subject_json(raw)
            normalised["subject_json"] = encoded
            normalised["subject_hash"] = subject_hash(raw)
        elif key == "subject_json":
            if not isinstance(raw, str):
                raise ValidationError(
                    "subject_json must be text", field="subject_json"
                )
            canonical_json(_decode_subject(raw))  # validates JSON shape
            normalised[key] = raw
        elif key == "subject_hash":
            if raw is None:
                normalised[key] = None
            elif isinstance(raw, str) and len(raw) == 64:
                normalised[key] = raw
            else:
                raise ValidationError(
                    "subject_hash must be a SHA-256 hex digest",
                    field="subject_hash",
                )
        elif key == "security_level":
            level = SecurityLevel.parse(raw, field="security_level")
            if level is SecurityLevel.SECRET:
                raise ValidationError(
                    "secret content is never stored in memory entries",
                    field="security_level",
                )
            normalised[key] = level.value
        elif key == "cloud_policy":
            normalised[key] = CloudPolicy.parse(
                raw, field="cloud_policy"
            ).value
        elif key in {
            "user_confirmed_at",
            "last_evidence_at",
            "last_activity_at",
            "created_at",
            "updated_at",
        }:
            normalised[key] = _optional_ts(raw, field=key)
        elif key in {"confirmed_revision", "confirmed_evidence_epoch"}:
            minimum = 1 if key == "confirmed_revision" else 0
            if raw is not None and (
                isinstance(raw, bool)
                or not isinstance(raw, int)
                or raw < minimum
            ):
                raise ValidationError(
                    f"{key} must be an integer >= {minimum} or null",
                    field=key,
                )
            normalised[key] = raw
        elif key in {"confirmed_content_hash", "content_hash"}:
            if raw is None and key == "confirmed_content_hash":
                normalised[key] = None
            elif not isinstance(raw, str) or len(raw) != 64:
                raise ValidationError(
                    f"{key} must be a SHA-256 hex digest", field=key
                )
            else:
                normalised[key] = raw
        elif key == "evidence_state":
            normalised[key] = MemoryEvidenceState.parse(
                raw, field="evidence_state"
            ).value
        elif key == "evidence_epoch":
            if isinstance(raw, bool) or not isinstance(raw, int) or raw < 0:
                raise ValidationError(
                    "evidence_epoch must be a non-negative integer",
                    field="evidence_epoch",
                )
            normalised[key] = raw
        elif key == "algorithm_version":
            if raw is None:
                normalised[key] = None
            elif isinstance(raw, str) and 1 <= len(raw.strip()) <= 64:
                normalised[key] = raw.strip()
            else:
                raise ValidationError(
                    "algorithm_version must be 1-64 characters",
                    field="algorithm_version",
                )
        elif key == "current_revision":
            if isinstance(raw, bool) or not isinstance(raw, int) or raw < 1:
                raise ValidationError(
                    "current_revision must be a positive integer",
                    field="current_revision",
                )
            normalised[key] = raw
        else:  # pragma: no cover - whitelist already checked
            raise ValidationError(
                "unsupported memory entry field", field=key
            )
    return normalised


class EntryStore:
    """Read and write ``memory_entries`` plus its revision history."""

    def get(
        self, conn: sqlite3.Connection, entry_id: str
    ) -> EntrySnapshot | None:
        canonical = coerce_uuid(entry_id, field="entry_id")
        row = conn.execute(
            "SELECT * FROM memory_entries WHERE id = ?", (canonical,)
        ).fetchone()
        return _row_to_snapshot(row) if row is not None else None

    def require(
        self, conn: sqlite3.Connection, entry_id: str
    ) -> EntrySnapshot:
        entry = self.get(conn, entry_id)
        if entry is None:
            raise MemoryNotFoundError(details={"entry_id": entry_id})
        return entry

    def get_revision(
        self, conn: sqlite3.Connection, entry_id: str, revision: int
    ) -> EntrySnapshot | None:
        canonical = coerce_uuid(entry_id, field="entry_id")
        if isinstance(revision, bool) or not isinstance(revision, int) or revision < 1:
            raise ValidationError(
                "revision must be a positive integer", field="revision"
            )
        row = conn.execute(
            "SELECT * FROM memory_entry_revisions "
            "WHERE entry_id = ? AND revision = ?",
            (canonical, revision),
        ).fetchone()
        if row is None:
            return None
        current = self.get(conn, canonical)
        if current is None:
            # Revisions are deleted with the entry (forget); a stray row is
            # treated as missing rather than partially readable.
            return None
        return _revision_row_to_snapshot(row, current)

    # ------------------------------------------------------------------
    # Writes
    # ------------------------------------------------------------------
    def create(
        self,
        conn: sqlite3.Connection,
        *,
        kind: MemoryKind | str,
        title: str,
        content: str,
        status: MemoryStatus | str,
        origin: ActorKind | str,
        is_derived: bool,
        intent: MemoryIntent | str | None = None,
        subject: list[Mapping[str, str]] | None = None,
        security_level: SecurityLevel | str = SecurityLevel.NORMAL,
        cloud_policy: CloudPolicy | str = CloudPolicy.LOCAL_ONLY,
        pinned: bool = False,
        evidence_state: MemoryEvidenceState | str = MemoryEvidenceState.SUPPORTED,
        evidence_epoch: int = 0,
        algorithm_version: str | None = None,
        last_evidence_at: datetime | None = None,
        last_activity_at: datetime | None = None,
        actor: str = "system",
        reason: str = "create",
        now: datetime,
        entry_id: str | None = None,
    ) -> EntrySnapshot:
        """Insert the current projection and revision 1 atomically."""

        values = normalise_entry_changes(
            {
                "kind": kind,
                "title": title,
                "content": content,
                "status": status,
                "origin": origin,
                "is_derived": is_derived,
                "intent": intent,
                "subject": subject or [],
                "security_level": security_level,
                "cloud_policy": cloud_policy,
                "pinned": pinned,
                "evidence_state": evidence_state,
                "evidence_epoch": evidence_epoch,
                "algorithm_version": algorithm_version,
                "last_evidence_at": last_evidence_at,
                "last_activity_at": last_activity_at,
            }
        )
        for optional, default in (
            ("user_confirmed_at", None),
            ("confirmed_revision", None),
            ("confirmed_content_hash", None),
            ("confirmed_evidence_epoch", None),
            ("last_evidence_at", None),
            ("last_activity_at", None),
            ("algorithm_version", None),
        ):
            values.setdefault(optional, default)
        values.setdefault("subject_hash", subject_hash(subject or []))
        values["subject_json"] = values.get(
            "subject_json", subject_json(subject or [])
        )
        identifier = (
            coerce_uuid(entry_id, field="entry_id")
            if entry_id is not None
            else str(uuid.uuid4())
        )
        values["id"] = identifier
        values["current_revision"] = 1
        values["content_hash"] = entry_content_hash(
            kind=values["kind"],
            title=values["title"],
            content=values["content"],
            intent=values["intent"],
            subject=values["subject_json"],
        )
        values["created_at"] = now
        values["updated_at"] = now
        snapshot = EntrySnapshot(**values)
        self._insert_row(conn, snapshot)
        self.insert_revision(conn, snapshot, actor=actor, reason=reason, now=now)
        return snapshot

    def update(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        *,
        changes: Mapping[str, Any],
        actor: str,
        reason: str,
        now: datetime,
        expected_revision: int | None = None,
        bump_revision: bool = True,
    ) -> EntrySnapshot:
        """Apply validated changes, optionally creating a new revision."""

        current = self.require(conn, entry_id)
        if (
            expected_revision is not None
            and expected_revision != current.current_revision
        ):
            raise MemoryRevisionConflictError(
                "memory entry revision conflict",
                details={
                    "entry_id": current.id,
                    "expected_revision": expected_revision,
                    "current_revision": current.current_revision,
                },
            )
        normalised = normalise_entry_changes(changes)
        if not normalised:
            return current
        changed_semantics = bool(set(normalised) & SEMANTIC_FIELDS)
        values = current.raw_fields()
        values.update(normalised)
        confirmation_keys = {
            "user_confirmed_at",
            "confirmed_revision",
            "confirmed_content_hash",
            "confirmed_evidence_epoch",
        }
        if changed_semantics and not (set(normalised) & confirmation_keys):
            # Any other semantic or evidence change invalidates the old
            # confirmation instead of carrying it to the new revision.
            for key in confirmation_keys:
                values[key] = None
                normalised[key] = None
        if not bump_revision or not changed_semantics:
            # Statistics-only refresh: no revision, no semantic updated_at.
            self._update_row(conn, current.id, normalised)
            return self.require(conn, current.id)
        values["current_revision"] = current.current_revision + 1
        values["content_hash"] = entry_content_hash(
            kind=values["kind"],
            title=values["title"],
            content=values["content"],
            intent=values["intent"],
            subject=values["subject_json"],
        )
        values["updated_at"] = now
        self._validate_confirmation(values)
        snapshot = EntrySnapshot(**values)
        update_values = {
            key: value
            for key, value in snapshot.fields().items()
            if key != "id"
        }
        self._update_row(conn, current.id, update_values)
        self.insert_revision(conn, snapshot, actor=actor, reason=reason, now=now)
        return snapshot

    def insert_revision(
        self,
        conn: sqlite3.Connection,
        snapshot: EntrySnapshot,
        *,
        actor: str,
        reason: str,
        now: datetime,
    ) -> None:
        """Append the complete semantic snapshot for ``snapshot.current_revision``."""

        from ..domain.enums import ActorKind

        actor_value = ActorKind.parse(actor, field="actor").value
        if not isinstance(reason, str) or not reason.strip():
            raise ValidationError("change_reason must be text", field="change_reason")
        clean_reason = reason.strip()[:100]
        fields = snapshot.fields()
        conn.execute(
            "INSERT INTO memory_entry_revisions("
            "entry_id, revision, kind, status, origin, is_derived, title, "
            "content, intent, subject_json, security_level, cloud_policy, "
            "pinned, user_confirmed_at, confirmed_revision, "
            "confirmed_content_hash, confirmed_evidence_epoch, evidence_state, "
            "evidence_epoch, content_hash, actor, change_reason, created_at) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, "
            "?, ?, ?, ?, ?)",
            (
                snapshot.id,
                snapshot.current_revision,
                fields["kind"],
                fields["status"],
                fields["origin"],
                fields["is_derived"],
                fields["title"],
                fields["content"],
                fields["intent"],
                fields["subject_json"],
                fields["security_level"],
                fields["cloud_policy"],
                fields["pinned"],
                fields["user_confirmed_at"],
                fields["confirmed_revision"],
                fields["confirmed_content_hash"],
                fields["confirmed_evidence_epoch"],
                fields["evidence_state"],
                fields["evidence_epoch"],
                fields["content_hash"],
                actor_value,
                clean_reason,
                _ts(now),
            ),
        )

    # -- dedicated semantic transitions -------------------------------
    def confirm(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        *,
        expected_revision: int | None,
        actor: str,
        now: datetime,
    ) -> EntrySnapshot:
        current = self.require(conn, entry_id)
        if current.status == MemoryStatus.REJECTED.value:
            raise ValidationError(
                "a rejected entry must be restored before it can be confirmed",
                field="status",
                code="memory_invalid_query",
            )
        return self.update(
            conn,
            current.id,
            changes={
                "user_confirmed_at": now,
                # Confirming itself writes a new revision, so the confirmation
                # binds that revision.  ``content_hash`` covers only semantics,
                # which confirm does not change.
                "confirmed_revision": current.current_revision + 1,
                "confirmed_content_hash": current.content_hash,
                "confirmed_evidence_epoch": current.evidence_epoch,
                "status": MemoryStatus.ACTIVE,
            },
            actor=actor,
            reason="confirm",
            now=now,
            expected_revision=expected_revision,
        )

    def reject(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        *,
        expected_revision: int | None,
        actor: str,
        now: datetime,
    ) -> EntrySnapshot:
        return self.update(
            conn,
            entry_id,
            changes={
                "status": MemoryStatus.REJECTED,
                "user_confirmed_at": None,
                "confirmed_revision": None,
                "confirmed_content_hash": None,
                "confirmed_evidence_epoch": None,
            },
            actor=actor,
            reason="reject",
            now=now,
            expected_revision=expected_revision,
        )

    def set_pinned(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        *,
        pinned: bool,
        expected_revision: int | None,
        actor: str,
        now: datetime,
    ) -> EntrySnapshot:
        return self.update(
            conn,
            entry_id,
            changes={"pinned": bool(pinned)},
            actor=actor,
            reason="pin" if pinned else "unpin",
            now=now,
            expected_revision=expected_revision,
        )

    def touch_statistics(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        *,
        last_activity_at: datetime | None = None,
        last_evidence_at: datetime | None = None,
        evidence_state: MemoryEvidenceState | str | None = None,
        evidence_epoch: int | None = None,
        now: datetime | None = None,
    ) -> None:
        """Refresh non-semantic counters without creating a revision.

        ``evidence_state``/``evidence_epoch`` are semantic by design (they
        invalidate confirmations), so callers that change them must use
        :meth:`update` instead; passing them here is rejected.
        """

        if evidence_state is not None or evidence_epoch is not None:
            raise ValidationError(
                "evidence state changes must go through update()",
                field="evidence_state",
            )
        changes: dict[str, Any] = {}
        if last_activity_at is not None:
            changes["last_activity_at"] = last_activity_at
        if last_evidence_at is not None:
            changes["last_evidence_at"] = last_evidence_at
        if not changes:
            return
        self._update_row(
            conn, coerce_uuid(entry_id, field="entry_id"), normalise_entry_changes(changes)
        )

    def delete(self, conn: sqlite3.Connection, entry_id: str) -> None:
        """Hard-delete one entry (forget); cascades revisions/evidence/demands."""

        canonical = coerce_uuid(entry_id, field="entry_id")
        conn.execute("DELETE FROM memory_entries WHERE id = ?", (canonical,))

    # ------------------------------------------------------------------
    # Internal SQL
    # ------------------------------------------------------------------
    def _insert_row(
        self, conn: sqlite3.Connection, snapshot: EntrySnapshot
    ) -> None:
        fields = snapshot.fields()
        placeholders = ", ".join("?" for _ in fields)
        conn.execute(
            f"INSERT INTO memory_entries ({', '.join(fields)}) "
            f"VALUES ({placeholders})",
            tuple(fields[key] for key in fields),
        )

    def _update_row(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        values: Mapping[str, Any],
    ) -> None:
        if not values:
            return
        assignments = ", ".join(f"{key} = ?" for key in values)
        conn.execute(
            f"UPDATE memory_entries SET {assignments} WHERE id = ?",
            (*values.values(), entry_id),
        )

    @staticmethod
    def _validate_confirmation(values: Mapping[str, Any]) -> None:
        confirmed = (
            values.get("user_confirmed_at"),
            values.get("confirmed_revision"),
            values.get("confirmed_content_hash"),
            values.get("confirmed_evidence_epoch"),
        )
        if all(item is None for item in confirmed):
            return
        if any(item is None for item in confirmed):
            raise ValidationError(
                "a confirmation requires revision, content hash, and evidence "
                "epoch",
                field="user_confirmed_at",
            )
        if values.get("confirmed_revision") != values.get("current_revision"):
            raise ValidationError(
                "a confirmation must bind the current revision",
                field="confirmed_revision",
            )
        if values.get("confirmed_content_hash") != values.get("content_hash"):
            raise ValidationError(
                "a confirmation must bind the current content hash",
                field="confirmed_content_hash",
            )


def _row_to_snapshot(row: sqlite3.Row) -> EntrySnapshot:
    return EntrySnapshot(
        id=str(row["id"]),
        kind=str(row["kind"]),
        status=str(row["status"]),
        origin=str(row["origin"]),
        is_derived=bool(row["is_derived"]),
        title=str(row["title"]),
        content=str(row["content"]),
        intent=row["intent"],
        subject_json=str(row["subject_json"]),
        subject_hash=row["subject_hash"],
        security_level=str(row["security_level"]),
        cloud_policy=str(row["cloud_policy"]),
        pinned=bool(row["pinned"]),
        user_confirmed_at=_parse(row["user_confirmed_at"]),
        confirmed_revision=row["confirmed_revision"],
        confirmed_content_hash=row["confirmed_content_hash"],
        confirmed_evidence_epoch=row["confirmed_evidence_epoch"],
        current_revision=int(row["current_revision"]),
        content_hash=str(row["content_hash"]),
        algorithm_version=row["algorithm_version"],
        evidence_state=str(row["evidence_state"]),
        evidence_epoch=int(row["evidence_epoch"]),
        last_evidence_at=_parse(row["last_evidence_at"]),
        last_activity_at=_parse(row["last_activity_at"]),
        created_at=_parse(row["created_at"]),
        updated_at=_parse(row["updated_at"]),
    )


def _revision_row_to_snapshot(
    row: sqlite3.Row, current: EntrySnapshot
) -> EntrySnapshot:
    encoded_subject = str(row["subject_json"])
    return EntrySnapshot(
        id=str(row["entry_id"]),
        kind=str(row["kind"]),
        status=str(row["status"]),
        origin=str(row["origin"]),
        is_derived=bool(row["is_derived"]),
        title=str(row["title"]),
        content=str(row["content"]),
        intent=row["intent"],
        subject_json=encoded_subject,
        subject_hash=sha256_hex(encoded_subject),
        security_level=str(row["security_level"]),
        cloud_policy=str(row["cloud_policy"]),
        pinned=bool(row["pinned"]),
        user_confirmed_at=_parse(row["user_confirmed_at"]),
        confirmed_revision=row["confirmed_revision"],
        confirmed_content_hash=row["confirmed_content_hash"],
        confirmed_evidence_epoch=row["confirmed_evidence_epoch"],
        current_revision=int(row["revision"]),
        content_hash=str(row["content_hash"]),
        algorithm_version=current.algorithm_version,
        evidence_state=str(row["evidence_state"]),
        evidence_epoch=int(row["evidence_epoch"]),
        last_evidence_at=current.last_evidence_at,
        last_activity_at=current.last_activity_at,
        created_at=_parse(row["created_at"]),
        updated_at=_parse(row["created_at"]),
    )


def _parse(value: Any) -> datetime | None:
    if value is None:
        return None
    return parse_timestamp(str(value), field="memory_entry.timestamp")
