"""Semantic entry service: revisions, feedback, evidence, forget, find/read.

This is the trusted server-side path for everything the user can do to a
semantic memory entry.  The rules it enforces are deliberately asymmetric with
the API surface:

* callers may only supply ``kind`` / ``title`` / ``content`` / ``intent`` /
  ``subject``; ``origin``/``is_derived``/``user_confirmed_at``/``confirmed_*``
  are written from trusted context here (``origin="user"``,
  ``is_derived=False``).  The extra keyword-only policy parameters exist for
  trusted internal callers and are rejected by the IPC parameter whitelist;
* a manual ``preference`` starts as ``candidate`` and only a trusted
  ``confirm`` can make it ``active``; a trusted user-authored ``note`` may be
  created ``active``; a manual ``demand`` is never ``is_derived`` and starts as
  ``candidate``;
* every semantic change goes through :class:`EntryStore` (projection + complete
  revision, same transaction) and appends one ``memory_outbox`` row plus one
  redacted audit row;
* ``expected_revision`` is checked before any write (``memory_revision_conflict``);
* a suppressed semantic is refused **before** any row is written, with the
  stored ``suppression_id`` in the error details.

``find``/``read`` are bounded, literal, case-sensitive reads.  A cursor is a
server-side random id stored in ``memory_cursors``; the raw query text is never
stored (only its hash), and the paging boundary is a captured
``max_updated_at`` so later additions cannot disturb an earlier page.
"""

from __future__ import annotations

import json
import sqlite3
import uuid
from datetime import datetime, timedelta
from typing import Any, Mapping, Sequence

from ..domain.enums import ActorKind, CloudPolicy, SecurityLevel
from ..domain.errors import (
    MemoryConfirmationRequiredError,
    MemoryCursorExpiredError,
    MemoryInvalidRefError,
    MemoryNotFoundError,
    MemoryRevisionConflictError,
    MemoryScopeChangedError,
    MemorySourceChangedError,
    MemorySuppressedError,
    ValidationError,
)
from ..domain.memory import (
    DEFAULT_FIND_LIMIT,
    DEFAULT_READ_LIMIT,
    ENTRY_ALGORITHM_VERSION,
    MAX_FIND_LIMIT,
    MAX_READ_LIMIT,
    MemoryAudience,
    MemoryEvidenceState,
    MemoryFeedbackAction,
    MemoryIntent,
    MemoryKind,
    MemoryStatus,
    canonical_json,
    coverage,
    decode_ref,
    encode_ref,
    normalize_subject_filters,
    sha256_hex,
)
from ..domain.validation import (
    coerce_uuid,
    format_timestamp,
    parse_timestamp,
)
from .audit import MemoryAuditOutcome, record_audit
from .confirmations import ConfirmationService
from .entry_store import (
    EntrySnapshot,
    EntryStore,
    confirmation_is_valid,
    normalise_entry_changes,
)
from .evidence import (
    EvidenceStore,
    semantic_signature,
    suppression_hit,
    suppression_signing_key,
)
from .outbox import MemoryOutbox
from .permissions import permission_epoch
from .settings import MemorySettings, load_memory_settings
from .suppression_key import create_suppression, key_id_for

__all__ = [
    "CURSOR_TTL_SECONDS",
    "EntryService",
    "FIND_ORDER",
]

#: Fixed, documented ordering for every ``find`` page.
FIND_ORDER: tuple[str, ...] = (
    "pinned DESC",
    "updated_at DESC",
    "id DESC",
)

#: A paging cursor lives for one hour; a destructive forget invalidates all of
#: them, so an in-flight page after forget fails closed instead of leaking.
CURSOR_TTL_SECONDS = 3600

_MAX_QUERY_LENGTH = 200
_MAX_CURSOR_SCOPE = 4096

_CREATE_STATUSES: dict[str, frozenset[str]] = {
    MemoryKind.PREFERENCE.value: frozenset({MemoryStatus.CANDIDATE.value}),
    MemoryKind.DEMAND.value: frozenset({MemoryStatus.CANDIDATE.value}),
    MemoryKind.NOTE.value: frozenset(
        {MemoryStatus.CANDIDATE.value, MemoryStatus.ACTIVE.value}
    ),
}

_ARCHIVABLE_STATUSES = frozenset(
    {MemoryStatus.CANDIDATE.value, MemoryStatus.ACTIVE.value}
)


# ----------------------------------------------------------------------
# Small validation helpers
# ----------------------------------------------------------------------
def _bounded_int(
    value: Any,
    *,
    field: str,
    minimum: int,
    maximum: int,
) -> int:
    if (
        isinstance(value, bool)
        or not isinstance(value, int)
        or not minimum <= value <= maximum
    ):
        raise ValidationError(
            f"{field} must be between {minimum} and {maximum}",
            field=field,
            code="memory_invalid_query",
            details={"minimum": minimum, "maximum": maximum},
        )
    return value


def _non_negative_int(value: Any, *, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValidationError(
            f"{field} must be a non-negative integer",
            field=field,
            code="memory_invalid_query",
        )
    return value


def _optional_bool(value: Any, *, field: str) -> bool | None:
    if value is None:
        return None
    if not isinstance(value, bool):
        raise ValidationError(
            f"{field} must be a boolean", field=field, code="memory_invalid_query"
        )
    return value


def _optional_enum(
    enum_type: Any, value: Any, *, field: str
) -> str | None:
    if value is None:
        return None
    return enum_type.parse(value, field=field).value


def _subject_filters(entry: EntrySnapshot) -> list[dict[str, str]]:
    try:
        decoded = json.loads(entry.subject_json)
    except (TypeError, ValueError):  # pragma: no cover - corrupt row
        return []
    return decoded if isinstance(decoded, list) else []


def _semantic_text(title: str, content: str) -> str:
    """Canonical semantic identity text used for suppression signatures."""

    return f"{title}\n{content}"


def _filter_fragment(flt: Mapping[str, str]) -> str:
    """The canonical JSON object of one subject filter (for literal search)."""

    return canonical_json([dict(flt)])[1:-1]


class EntryService:
    """Trusted semantic-entry service (see the module docstring)."""

    def __init__(
        self,
        database: Any,
        data_dir: Any,
        *,
        store: EntryStore | None = None,
        outbox: MemoryOutbox | None = None,
        evidence: EvidenceStore | None = None,
        confirmations: ConfirmationService | None = None,
    ) -> None:
        self._database = database
        self._data_dir = data_dir
        self._store = store or EntryStore()
        self._outbox = outbox or MemoryOutbox()
        self._evidence = evidence or EvidenceStore()
        self._confirmations = confirmations or ConfirmationService()

    # ------------------------------------------------------------------
    # Create / update
    # ------------------------------------------------------------------
    def create(
        self,
        conn: sqlite3.Connection,
        *,
        kind: MemoryKind | str,
        title: str,
        content: str,
        intent: MemoryIntent | str | None = None,
        subject: Sequence[Mapping[str, str]] = (),
        status: MemoryStatus | str = MemoryStatus.CANDIDATE,
        origin: ActorKind | str = ActorKind.USER,
        security_level: SecurityLevel | str = SecurityLevel.NORMAL,
        cloud_policy: CloudPolicy | str = CloudPolicy.LOCAL_ONLY,
        actor: str = "user",
        now: datetime,
    ) -> dict[str, Any]:
        """Create a manual entry (candidate by default; assert rules above).

        ``status="active"`` is accepted only for a trusted user-authored
        ``note``.  ``origin`` must be ``user``: this path never creates rule,
        model, or agent content, so ``is_derived`` is always ``False``.
        """

        resolved_kind = MemoryKind.parse(kind, field="kind")
        resolved_origin = ActorKind.parse(origin, field="origin")
        if resolved_origin is not ActorKind.USER:
            raise ValidationError(
                "entries created through this service are user-authored",
                field="origin",
                code="memory_invalid_query",
            )
        resolved_status = MemoryStatus.parse(status, field="status")
        if resolved_status.value not in _CREATE_STATUSES[resolved_kind.value]:
            raise ValidationError(
                "this entry kind cannot be created in that status",
                field="status",
                code="memory_invalid_query",
                details={
                    "kind": resolved_kind.value,
                    "allowed": sorted(_CREATE_STATUSES[resolved_kind.value]),
                },
            )
        values = normalise_entry_changes(
            {
                "kind": resolved_kind,
                "title": title,
                "content": content,
                "intent": intent,
                "subject": list(subject) if subject else [],
            }
        )
        if (
            resolved_kind is MemoryKind.DEMAND
            and values.get("intent") is None
        ):
            raise ValidationError(
                "a demand entry requires an explicit intent",
                field="intent",
                code="memory_invalid_query",
            )
        self._raise_if_suppressed(
            conn,
            kind=values["kind"],
            intent=values.get("intent"),
            subject_json=values["subject_json"],
            title=values["title"],
            content=values["content"],
        )
        entry = self._store.create(
            conn,
            kind=values["kind"],
            title=values["title"],
            content=values["content"],
            status=resolved_status,
            origin=ActorKind.USER,
            is_derived=False,
            intent=values.get("intent"),
            subject=list(subject) if subject else [],
            security_level=security_level,
            cloud_policy=cloud_policy,
            pinned=False,
            evidence_state=MemoryEvidenceState.MISSING,
            evidence_epoch=0,
            algorithm_version=None,
            actor=actor,
            reason="create",
            now=now,
        )
        self._append_outbox(conn, operation="upsert", entry=entry, now=now)
        record_audit(
            conn,
            operation="entry_create",
            actor=actor,
            outcome=MemoryAuditOutcome.OK,
            target_kind="memory_entry",
            target_id=entry.id,
            details={"entry_revision": entry.current_revision},
            now=now,
        )
        return entry.to_dict()

    def update(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        expected_revision: int,
        title: str | None = None,
        content: str | None = None,
        intent: MemoryIntent | str | None = None,
        subject: Sequence[Mapping[str, str]] | None = None,
        actor: str = "user",
        now: datetime,
    ) -> dict[str, Any]:
        """Apply a user correction with optimistic concurrency.

        ``None`` means "leave unchanged" for every optional field.  A rejected
        entry stays rejected after an edit; restoring it is an explicit
        ``confirm``.
        """

        entry = self._store.require(conn, entry_id)
        expected = _bounded_int(
            expected_revision,
            field="expected_revision",
            minimum=1,
            maximum=2**31 - 1,
        )
        if expected != entry.current_revision:
            raise MemoryRevisionConflictError(
                "memory entry revision conflict",
                details={
                    "entry_id": entry.id,
                    "expected_revision": expected,
                    "current_revision": entry.current_revision,
                }
            )
        changes: dict[str, Any] = {}
        if title is not None:
            changes["title"] = title
        if content is not None:
            changes["content"] = content
        if intent is not None:
            changes["intent"] = intent
        if subject is not None:
            changes["subject"] = list(subject)
        if not changes:
            return entry.to_dict()
        merged = normalise_entry_changes(
            {
                "kind": entry.kind,
                "title": changes.get("title", entry.title),
                "content": changes.get("content", entry.content),
                "intent": changes.get("intent", entry.intent),
                "subject": changes.get("subject", _subject_filters(entry)),
            }
        )
        if entry.kind == MemoryKind.DEMAND.value and merged.get("intent") is None:
            raise ValidationError(
                "a demand entry requires an explicit intent",
                field="intent",
                code="memory_invalid_query",
            )
        self._raise_if_suppressed(
            conn,
            kind=merged["kind"],
            intent=merged.get("intent"),
            subject_json=merged["subject_json"],
            title=merged["title"],
            content=merged["content"],
        )
        updated = self._store.update(
            conn,
            entry.id,
            changes=changes,
            actor=actor,
            reason="correction",
            now=now,
            expected_revision=expected,
        )
        self._append_outbox(conn, operation="upsert", entry=updated, now=now)
        record_audit(
            conn,
            operation="entry_update",
            actor=actor,
            outcome=MemoryAuditOutcome.OK,
            target_kind="memory_entry",
            target_id=updated.id,
            details={"entry_revision": updated.current_revision},
            now=now,
        )
        return updated.to_dict()

    # ------------------------------------------------------------------
    # Feedback
    # ------------------------------------------------------------------
    def feedback(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        action: MemoryFeedbackAction | str,
        expected_revision: int,
        actor: str = "user",
        now: datetime,
    ) -> dict[str, Any]:
        """Apply trusted ``confirm`` / ``reject`` / ``pin`` / ``unpin``.

        * ``confirm`` is the only way to make a preference active and is
          refused for a rejected entry;
        * ``reject`` clears the stored confirmation and stays rejected;
        * ``pin``/``unpin`` only change ordering/retention: they never change
          the confirmation state, never restore a rejected entry and never
          bypass a suppression or missing evidence.
        """

        resolved = MemoryFeedbackAction.parse(action, field="action")
        entry = self._store.require(conn, entry_id)
        expected = _bounded_int(
            expected_revision,
            field="expected_revision",
            minimum=1,
            maximum=2**31 - 1,
        )
        if expected != entry.current_revision:
            raise MemoryRevisionConflictError(
                "memory entry revision conflict",
                details={
                    "entry_id": entry.id,
                    "expected_revision": expected,
                    "current_revision": entry.current_revision,
                }
            )
        audit_operation = {
            MemoryFeedbackAction.CONFIRM: "entry_confirm",
            MemoryFeedbackAction.REJECT: "entry_reject",
            MemoryFeedbackAction.PIN: "entry_pin",
            MemoryFeedbackAction.UNPIN: "entry_unpin",
        }[resolved]
        if resolved in {MemoryFeedbackAction.CONFIRM, MemoryFeedbackAction.PIN}:
            self._raise_if_suppressed(
                conn,
                kind=entry.kind,
                intent=entry.intent,
                subject_json=entry.subject_json,
                title=entry.title,
                content=entry.content,
            )
        if resolved is MemoryFeedbackAction.CONFIRM:
            updated = self._store.confirm(
                conn,
                entry.id,
                expected_revision=expected,
                actor=actor,
                now=now,
            )
        elif resolved is MemoryFeedbackAction.REJECT:
            updated = self._store.reject(
                conn,
                entry.id,
                expected_revision=expected,
                actor=actor,
                now=now,
            )
        else:
            pin = resolved is MemoryFeedbackAction.PIN
            changes: dict[str, Any] = {"pinned": pin}
            preserve = confirmation_is_valid(entry)
            if preserve:
                # A pin is not a semantic edit: keep the confirmation valid by
                # rebinding it to the revision the pin is about to create.
                changes.update(
                    {
                        "user_confirmed_at": entry.user_confirmed_at,
                        "confirmed_revision": entry.current_revision + 1,
                        "confirmed_content_hash": entry.content_hash,
                        "confirmed_evidence_epoch": entry.evidence_epoch,
                    }
                )
            updated = self._store.update(
                conn,
                entry.id,
                changes=changes,
                actor=actor,
                reason="pin" if pin else "unpin",
                now=now,
                expected_revision=expected,
            )
            if preserve:
                conn.execute(
                    "UPDATE memory_evidence SET confirmation_revision = ? "
                    "WHERE entry_id = ? AND evidence_type = 'user_confirmation' "
                    "AND confirmation_revision < ?",
                    (updated.current_revision, updated.id, updated.current_revision),
                )
        self._append_outbox(conn, operation="feedback", entry=updated, now=now)
        record_audit(
            conn,
            operation=audit_operation,
            actor=actor,
            outcome=MemoryAuditOutcome.OK,
            target_kind="memory_entry",
            target_id=updated.id,
            details={
                "entry_revision": updated.current_revision,
                "operation": resolved.value,
            },
            now=now,
        )
        return updated.to_dict()

    # ------------------------------------------------------------------
    # Evidence
    # ------------------------------------------------------------------
    def link_evidence(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        evidence_type: str,
        event_id: str | None = None,
        item_id: str | None = None,
        message_session_id: str | None = None,
        message_sequence: int | None = None,
        source_revision: int | None = None,
        source_hash: str | None = None,
        confirmation_revision: int | None = None,
        observed_at: datetime | None = None,
        now: datetime,
    ) -> dict[str, Any]:
        """Link exactly one source and recompute the entry's evidence state."""

        entry = self._store.require(conn, entry_id)
        link, created = self._evidence.link_with_status(
            conn,
            entry_id=entry.id,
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
        if created:
            watermark: dict[str, Any] = {
                "entry_id": entry.id,
                "revision": entry.current_revision,
                "evidence_id": link.id,
            }
            self._outbox.append(
                conn,
                aggregate_type="memory_entry",
                aggregate_id=entry.id,
                operation="upsert",
                payload={
                    "entry_id": entry.id,
                    "revision": entry.current_revision,
                    "evidence_id": link.id,
                },
                watermark=watermark,
                now=now,
            )
        result = self.recompute_evidence(
            conn, entry_id=entry.id, settings=load_memory_settings(conn), now=now
        )
        return {
            "evidence": link.to_dict(),
            "created": created,
            "entry_id": entry.id,
            "entry_revision": result["entry_revision"],
            "status": result["status"],
            "evidence_state": result["evidence_state"],
            "evidence_epoch": result["evidence_epoch"],
            "security_level": result["security_level"],
            "cloud_policy": result["cloud_policy"],
        }

    def recompute_evidence(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        settings: MemorySettings,
        now: datetime,
    ) -> dict[str, Any]:
        """Re-evaluate sources; write a semantic revision only when needed.

        Source revision/hash changes make the entry ``stale``; a source that
        vanished leaves no link (``missing``); a secret escalation quarantines
        it.  A derived entry without any evidence is archived -- pin or an old
        confirmation never exempts it.  A trusted user-authored note is kept but
        reported as missing evidence.

        A **derived demand** is skipped: its evidence is the
        ``(intent, subject_hash)`` event set maintained by the demand
        projector, not per-event ``memory_evidence`` rows, so rewriting its
        state from an empty link list would archive every promoted demand.  A
        manual (non-derived) demand follows the normal path.
        """

        entry = self._store.require(conn, entry_id)
        if entry.kind == MemoryKind.DEMAND.value and entry.is_derived:
            # A derived demand's evidence is the ``(intent, subject_hash)``
            # event set maintained by the demand projector, not per-event
            # ``memory_evidence`` rows.  Recomputing it from an (always empty)
            # link list would wrongly archive every promoted demand.
            return {
                "entry_id": entry.id,
                "evidence_state": entry.evidence_state,
                "skipped": True,
                "reason": "derived_demand_evidence",
                "entry_revision": entry.current_revision,
                "status": entry.status,
                "evidence_epoch": entry.evidence_epoch,
                "security_level": entry.security_level,
                "cloud_policy": entry.cloud_policy,
                "changed": False,
                "archived": False,
                "source_changes": 0,
                "link_count": self._evidence.count(conn, entry.id),
                "valid_count": 0,
                "stale_count": 0,
                "quarantined_count": 0,
                "reasons": [],
            }
        evaluation = self._evidence.refresh(conn, entry)
        target_state = str(evaluation["state"])
        target_security = str(evaluation["security_level"])
        target_cloud = str(evaluation["cloud_policy"])
        state_changed = target_state != entry.evidence_state
        policy_changed = (
            target_security != entry.security_level
            or target_cloud != entry.cloud_policy
        )
        source_changes = int(evaluation["source_changes"]) + int(
            evaluation["policy_changes"]
        )
        archived = False
        changes: dict[str, Any] = {}
        if state_changed:
            changes["evidence_state"] = target_state
        if policy_changed:
            changes["security_level"] = target_security
            changes["cloud_policy"] = target_cloud
        if state_changed or policy_changed or source_changes:
            # Evidence changes are semantic: bump the epoch so every stored
            # confirmation stops binding (design §5.3).
            changes["evidence_epoch"] = entry.evidence_epoch + 1
        if (
            target_state
            in {
                MemoryEvidenceState.MISSING.value,
                MemoryEvidenceState.QUARANTINED.value,
            }
            and entry.is_derived
            and entry.status in _ARCHIVABLE_STATUSES
        ):
            changes["status"] = MemoryStatus.ARCHIVED.value
            archived = True
        updated = entry
        if changes:
            updated = self._store.update(
                conn,
                entry.id,
                changes=changes,
                actor=ActorKind.RULE.value,
                reason="archive" if archived else "evidence",
                now=now,
            )
            self._append_outbox(
                conn,
                operation="upsert",
                entry=updated,
                now=now,
                extra={"evidence_epoch": updated.evidence_epoch},
            )
            reason_code = (
                str(evaluation["reasons"][0]["code"])
                if evaluation["reasons"]
                else "policy_tightened"
            )
            if target_state == MemoryEvidenceState.MISSING.value:
                audit_operation = "source_deleted"
            elif target_state in {
                MemoryEvidenceState.STALE.value,
                MemoryEvidenceState.QUARANTINED.value,
            }:
                audit_operation = "source_degraded"
            else:
                audit_operation = "source_degraded"
            record_audit(
                conn,
                operation=audit_operation,
                actor=ActorKind.RULE.value,
                outcome=MemoryAuditOutcome.OK,
                target_kind="memory_entry",
                target_id=updated.id,
                details={
                    "entry_revision": updated.current_revision,
                    "reason_code": reason_code,
                    "count": source_changes,
                    "settings_revision": settings.settings_revision,
                },
                now=now,
            )
        if (
            evaluation["last_evidence_at"] is not None
            and evaluation["last_evidence_at"] != entry.last_evidence_at
        ):
            self._store.touch_statistics(
                conn, entry.id, last_evidence_at=evaluation["last_evidence_at"]
            )
        return {
            "entry_id": updated.id,
            "entry_revision": updated.current_revision,
            "status": updated.status,
            "evidence_state": updated.evidence_state,
            "evidence_epoch": updated.evidence_epoch,
            "security_level": updated.security_level,
            "cloud_policy": updated.cloud_policy,
            "changed": bool(changes),
            "archived": archived,
            "source_changes": source_changes,
            "link_count": evaluation["link_count"],
            "valid_count": evaluation["valid_count"],
            "stale_count": evaluation["stale_count"],
            "quarantined_count": evaluation["quarantined_count"],
            "reasons": evaluation["reasons"],
        }

    def evidence_payload(
        self, conn: sqlite3.Connection, entry_id: str
    ) -> dict[str, Any]:
        """Return the evidence chain with per-link validation (read-only)."""

        entry = self._store.require(conn, entry_id)
        evaluation = self._evidence.evaluate(conn, entry)
        by_type: dict[str, int] = {}
        for link in evaluation["links"]:
            key = str(link["evidence_type"])
            by_type[key] = by_type.get(key, 0) + 1
        return {
            "entry_id": entry.id,
            "revision": entry.current_revision,
            "status": entry.status,
            "evidence_state": entry.evidence_state,
            "evidence_epoch": entry.evidence_epoch,
            "security_level": entry.security_level,
            "cloud_policy": entry.cloud_policy,
            "strictest_security_level": evaluation["security_level"],
            "strictest_cloud_policy": evaluation["cloud_policy"],
            "evidence_count": evaluation["link_count"],
            "valid_count": evaluation["valid_count"],
            "stale_count": evaluation["stale_count"],
            "quarantined_count": evaluation["quarantined_count"],
            "by_type": by_type,
            "reasons": evaluation["reasons"],
            "links": evaluation["links"],
        }

    # ------------------------------------------------------------------
    # Forget
    # ------------------------------------------------------------------
    def forget(
        self,
        conn: sqlite3.Connection,
        *,
        entry_id: str,
        expected_revision: int,
        actor: str = "user",
        now: datetime,
        confirmation: Mapping[str, Any],
    ) -> dict[str, Any]:
        """Hard-delete one entry and everything derived from it.

        Order inside the caller's transaction (all-or-nothing):

        1. consume the target-bound one-time confirmation;
        2. write the durable suppression first (a verification failure rolls the
           whole forget back -- no silent "deleted but relearnable" state);
        3. isolate pending outbox rows, hard-delete the entry (cascading
           revisions/evidence/demands) and its evidence-linked events;
        4. invalidate every ready snapshot and every paging cursor (coarse but
           privacy-first: a cursor/aggregate cannot be safely "punched"), then
           recompute entries that shared a deleted event;
        5. append the forget outbox row and the redacted audit row.

        Authoritative tables (items/sources/assets/documents/chunks/jobs/agent
        sessions and messages) are never touched.
        """

        entry = self._store.require(conn, entry_id)
        expected = _bounded_int(
            expected_revision,
            field="expected_revision",
            minimum=1,
            maximum=2**31 - 1,
        )
        if expected != entry.current_revision:
            raise MemoryRevisionConflictError(
                "memory entry revision conflict",
                details={
                    "entry_id": entry.id,
                    "expected_revision": expected,
                    "current_revision": entry.current_revision,
                }
            )
        token, audience = self._confirmation_input(confirmation)
        self._confirmations.consume(
            conn,
            token,
            operation="memory_forget",
            target_kind="memory_entry",
            target_id=entry.id,
            expected_revision=expected,
            audience=audience,
            now=now,
        )

        links = self._evidence.list(conn, entry.id)
        direct_event_ids = sorted(
            {link.event_id for link in links if link.event_id is not None}
        )
        # Burst duplicates point at a counted event with ON DELETE CASCADE, so
        # the whole burst is removed with its parent; collect (and count) the
        # duplicates too so other entries that used them are recomputed as well.
        event_ids = list(direct_event_ids)
        if direct_event_ids:
            duplicates = conn.execute(
                "SELECT id FROM memory_events WHERE duplicate_of_event_id IN ("
                + ", ".join("?" for _ in direct_event_ids)
                + ")",
                tuple(direct_event_ids),
            ).fetchall()
            event_ids = sorted(
                set(direct_event_ids) | {str(row["id"]) for row in duplicates}
            )
        shared_entry_ids = sorted(
            {
                str(row["entry_id"])
                for row in conn.execute(
                    "SELECT DISTINCT entry_id FROM memory_evidence "
                    "WHERE event_id IN ("
                    + ", ".join("?" for _ in event_ids)
                    + ")",
                    tuple(event_ids),
                ).fetchall()
            }
        ) if event_ids else []
        revisions = self._count(
            conn, "SELECT COUNT(*) AS total FROM memory_entry_revisions "
            "WHERE entry_id = ?", (entry.id,)
        )
        demands = self._count(
            conn,
            "SELECT COUNT(*) AS total FROM memory_demands WHERE entry_id = ?",
            (entry.id,),
        )

        # 2. Durable suppression first.
        key = suppression_signing_key(conn, self._data_dir, allow_create=True)
        signature = semantic_signature(
            key,
            kind=entry.kind,
            intent=entry.intent,
            subject_json=entry.subject_json,
            semantic_text=_semantic_text(entry.title, entry.content),
        )
        suppression_id = create_suppression(
            conn,
            signature=signature,
            key_id=key_id_for(key),
            reason_code="memory_forget",
            now=now,
        )

        # 3. Isolate pending work, then hard-delete the memory semantics.
        stamp = format_timestamp(now)
        isolated = self._isolate_outbox(conn, stamp, entry.id, event_ids)
        self._store.delete(conn, entry.id)
        events_deleted = 0
        if event_ids:
            events_deleted = self._count(
                conn,
                "SELECT COUNT(*) AS total FROM memory_events WHERE id IN ("
                + ", ".join("?" for _ in event_ids)
                + ")",
                event_ids,
            )
            conn.execute(
                "DELETE FROM memory_events WHERE id IN ("
                + ", ".join("?" for _ in event_ids)
                + ")",
                tuple(event_ids),
            )

        # 4. Invalidate every readable aggregate/cursor.  Cursors and snapshots
        # carry no entry id, so punching a hole is impossible; a coarse
        # invalidation is the only privacy-safe choice.
        coverage_json = canonical_json(
            coverage(
                state="partial",
                stale=True,
                reasons=[{"code": "entry_forgotten", "count": 1}],
            )
        )
        snapshot_cursor = conn.execute(
            "UPDATE memory_snapshots SET state = 'stale', stale_at = ?, "
            "coverage_json = ? WHERE state = 'ready'",
            (stamp, coverage_json),
        )
        cursor = conn.execute("DELETE FROM memory_cursors")
        cursors_deleted = int(cursor.rowcount)
        if cursors_deleted:
            # Record why the coarse invalidation happened; the rows themselves
            # carry no entry id to punch a hole into.
            record_audit(
                conn,
                operation="cursor_expired",
                actor=ActorKind.SYSTEM.value,
                outcome=MemoryAuditOutcome.DENIED,
                details={
                    "reason_code": "entry_forgotten",
                    "count": cursors_deleted,
                },
                now=now,
            )

        # 5. Same-transaction change feed + audit, then repair shared evidence.
        self._outbox.append(
            conn,
            aggregate_type="memory_entry",
            aggregate_id=entry.id,
            operation="forget",
            payload={
                "entry_id": entry.id,
                "suppression_id": suppression_id,
            },
            watermark={"entry_id": entry.id, "revision": expected},
            now=now,
        )
        recomputed = 0
        moved_settings = load_memory_settings(conn)
        for shared_id in shared_entry_ids:
            if shared_id == entry.id:
                continue
            if self._store.get(conn, shared_id) is None:
                continue
            self.recompute_evidence(
                conn, entry_id=shared_id, settings=moved_settings, now=now
            )
            recomputed += 1
        deleted = {
            "revisions": revisions,
            "evidence": len(links),
            "events": events_deleted,
            "demands": demands,
            "cursors": cursors_deleted,
            "snapshots": int(snapshot_cursor.rowcount),
            "outbox": isolated,
            "recomputed_entries": recomputed,
        }
        record_audit(
            conn,
            operation="entry_forget",
            actor=actor,
            outcome=MemoryAuditOutcome.OK,
            target_kind="memory_entry",
            target_id=entry.id,
            details={
                "suppression_id": suppression_id,
                "entry_revision": expected,
                "count": sum(
                    value
                    for key_name, value in deleted.items()
                    if key_name != "recomputed_entries"
                ),
            },
            now=now,
        )
        return {
            "entry_id": entry.id,
            "suppression_id": suppression_id,
            "forgotten_at": format_timestamp(now),
            "deleted": deleted,
        }

    # ------------------------------------------------------------------
    # Find
    # ------------------------------------------------------------------
    def find(
        self,
        conn: sqlite3.Connection,
        *,
        kind: MemoryKind | str | None = None,
        status: MemoryStatus | str | None = None,
        origin: ActorKind | str | None = None,
        intent: MemoryIntent | str | None = None,
        query: str | None = None,
        subject: Sequence[Mapping[str, str]] | None = None,
        pinned: bool | None = None,
        derived: bool | None = None,
        limit: int = DEFAULT_FIND_LIMIT,
        cursor: str | None = None,
        audience: MemoryAudience | str = MemoryAudience.LOCAL,
        settings: MemorySettings,
        now: datetime,
    ) -> dict[str, Any]:
        """Structured, literal (case-sensitive), keyset-paged entry search."""

        resolved_audience = MemoryAudience.parse(audience, field="audience")
        if not isinstance(settings, MemorySettings):
            raise ValidationError(
                "settings must be MemorySettings", field="settings"
            )
        resolved_limit = _bounded_int(
            limit, field="limit", minimum=1, maximum=MAX_FIND_LIMIT
        )
        filters = {
            "kind": _optional_enum(MemoryKind, kind, field="kind"),
            "status": _optional_enum(MemoryStatus, status, field="status"),
            "origin": _optional_enum(ActorKind, origin, field="origin"),
            "intent": _optional_enum(MemoryIntent, intent, field="intent"),
            "pinned": _optional_bool(pinned, field="pinned"),
            "derived": _optional_bool(derived, field="derived"),
        }
        if query is not None:
            if not isinstance(query, str):
                raise ValidationError(
                    "query must be text", field="query", code="memory_invalid_query"
                )
            if len(query) > _MAX_QUERY_LENGTH:
                raise ValidationError(
                    f"query must be at most {_MAX_QUERY_LENGTH} characters",
                    field="query",
                    code="memory_invalid_query",
                )
            if not query.strip():
                query = None
        normalized_subject = (
            normalize_subject_filters(subject) if subject else ()
        )
        query_hash = self._query_fingerprint(
            filters=filters,
            query=query,
            subject=normalized_subject,
            audience=resolved_audience.value,
        )
        head = self._outbox_head(conn)
        boundary_max = format_timestamp(now)
        last_position: dict[str, Any] | None = None
        if cursor is not None:
            row = self._load_cursor(conn, cursor, now=now)
            self._validate_cursor_scope(
                conn,
                row,
                query_hash=query_hash,
                audience=resolved_audience.value,
                settings=settings,
                now=now,
            )
            scope = self._cursor_scope(row)
            boundary_max = format_timestamp(
                parse_timestamp(
                    str(scope["boundary"]["max_updated_at"]),
                    field="cursor.max_updated_at",
                )
            )
            last_position = scope["boundary"].get("last")
            conn.execute("DELETE FROM memory_cursors WHERE id = ?", (row["id"],))
        else:
            # Opportunistic recycling of abandoned cursors.
            conn.execute(
                "DELETE FROM memory_cursors WHERE expires_at <= ?",
                (format_timestamp(now),),
            )

        where: list[str] = ["security_level IN (?, ?)"]
        params: list[Any] = [SecurityLevel.NORMAL.value, SecurityLevel.PRIVATE.value]
        if filters["kind"] is not None:
            where.append("kind = ?")
            params.append(filters["kind"])
        if filters["status"] is not None:
            where.append("status = ?")
            params.append(filters["status"])
        if filters["origin"] is not None:
            where.append("origin = ?")
            params.append(filters["origin"])
        if filters["intent"] is not None:
            where.append("intent = ?")
            params.append(filters["intent"])
        if query is not None:
            where.append("(instr(title, ?) > 0 OR instr(content, ?) > 0)")
            params.extend([query, query])
        for flt in normalized_subject:
            where.append("instr(subject_json, ?) > 0")
            params.append(_filter_fragment(flt))
        if resolved_audience is MemoryAudience.CLOUD:
            # Cloud reads require both an explicit cloud_allowed policy and the
            # non-private class; `private` needs a separate grant this layer
            # does not have (same rule as ``read`` and the context builder).
            where.append("cloud_policy = ? AND security_level = ?")
            params.extend(
                [CloudPolicy.CLOUD_ALLOWED.value, SecurityLevel.NORMAL.value]
            )
        if filters["pinned"] is not None:
            where.append("pinned = ?")
            params.append(int(bool(filters["pinned"])))
        if filters["derived"] is not None:
            where.append("is_derived = ?")
            params.append(int(bool(filters["derived"])))
        where.append("updated_at <= ?")
        params.append(boundary_max)
        if last_position is not None:
            where.append(
                "(pinned < ? OR (pinned = ? AND (updated_at < ? OR "
                "(updated_at = ? AND id < ?))))"
            )
            params.extend(
                [
                    int(last_position["pinned"]),
                    int(last_position["pinned"]),
                    str(last_position["updated_at"]),
                    str(last_position["updated_at"]),
                    str(last_position["id"]),
                ]
            )
        sql = (
            "SELECT id FROM memory_entries WHERE "
            + " AND ".join(where)
            + " ORDER BY pinned DESC, updated_at DESC, id DESC LIMIT ?"
        )
        rows = conn.execute(sql, (*params, resolved_limit + 1)).fetchall()
        has_more = len(rows) > resolved_limit
        entries = [
            snapshot
            for snapshot in (
                self._store.get(conn, str(row["id"]))
                for row in rows[:resolved_limit]
            )
            if snapshot is not None
        ]
        next_cursor = None
        if has_more and entries:
            scope_payload: dict[str, Any] = {
                "v": 1,
                "order": list(FIND_ORDER),
                "boundary": {
                    "max_updated_at": boundary_max,
                    "last": {
                        "pinned": int(entries[-1].pinned),
                        "updated_at": format_timestamp(entries[-1].updated_at),
                        "id": entries[-1].id,
                    },
                },
            }
            next_cursor = self._insert_cursor(
                conn,
                query_hash=query_hash,
                scope=scope_payload,
                up_to_sequence=head,
                audience=resolved_audience.value,
                settings=settings,
                now=now,
            )
        reasons = (
            [{"code": "truncated", "count": 1}] if has_more else []
        )
        return {
            "entries": [
                self._entry_dto_with_ref(entry) for entry in entries
            ],
            "count": len(entries),
            "limit": resolved_limit,
            "cursor": next_cursor,
            "audience": resolved_audience.value,
            "coverage": coverage(
                state="partial" if has_more else "full",
                unknown_count=0,
                stale=False,
                reasons=reasons,
            ),
        }

    # ------------------------------------------------------------------
    # Read
    # ------------------------------------------------------------------
    def read(
        self,
        conn: sqlite3.Connection,
        *,
        ref: str,
        offset: int = 0,
        limit: int = DEFAULT_READ_LIMIT,
        audience: MemoryAudience | str = MemoryAudience.LOCAL,
        settings: MemorySettings | None = None,
        now: datetime | None = None,
    ) -> dict[str, Any]:
        """Read the current or a retained old revision, split by code point.

        A ref is proof of ``(entry_id, revision, content_hash)``; a mismatch
        means the referenced revision no longer has that content and is reported
        as ``memory_source_changed``.  A structurally corrupt ref is
        ``memory_invalid_ref``; a forgotten entry is ``memory_not_found``.
        Every read is re-authorised against the entry's **current** policy.
        """

        del settings  # accepted for the fixed contract; reads use current policy
        decoded = decode_ref(ref)
        resolved_audience = MemoryAudience.parse(audience, field="audience")
        resolved_offset = _non_negative_int(offset, field="offset")
        resolved_limit = _bounded_int(
            limit,
            field="limit",
            minimum=1,
            maximum=MAX_READ_LIMIT,
        )
        entry = self._store.get(conn, decoded.entry_id)
        if entry is None:
            raise MemoryNotFoundError(details={"entry_id": decoded.entry_id})
        if decoded.revision > entry.current_revision:
            raise MemoryInvalidRefError(
                "memory ref points past the current revision",
                details={
                    "entry_id": entry.id,
                    "revision": decoded.revision,
                },
            )
        if decoded.revision == entry.current_revision:
            snapshot = entry
        else:
            snapshot = self._store.get_revision(
                conn, entry.id, decoded.revision
            )
            if snapshot is None:
                raise MemoryInvalidRefError(
                    "memory ref revision does not exist",
                    details={
                        "entry_id": entry.id,
                        "revision": decoded.revision,
                    },
                )
        if snapshot.content_hash != decoded.content_hash:
            raise MemorySourceChangedError(
                "memory ref no longer matches the stored revision",
                details={
                    "entry_id": entry.id,
                    "revision": decoded.revision,
                },
            )
        self._authorise(entry, resolved_audience)
        full_content = snapshot.content
        total = len(full_content)
        chunk = full_content[resolved_offset : resolved_offset + resolved_limit]
        next_offset = (
            resolved_offset + len(chunk)
            if resolved_offset + len(chunk) < total
            else None
        )
        entry_dto = snapshot.to_dict()
        entry_dto.pop("content", None)
        entry_dto["content_length"] = total
        evidence_reasons: list[dict[str, Any]] = []
        if entry.evidence_state != MemoryEvidenceState.SUPPORTED.value:
            evidence_reasons.append(
                {
                    "code": f"evidence_{entry.evidence_state}",
                    "count": 1,
                }
            )
        return {
            "ref": ref,
            "entry": entry_dto,
            "current": decoded.revision == entry.current_revision,
            "revision": snapshot.current_revision,
            "content": chunk,
            "offset": resolved_offset,
            "next_offset": next_offset,
            "audience": resolved_audience.value,
            "coverage": coverage(
                state="partial" if evidence_reasons else "full",
                unknown_count=0,
                stale=entry.evidence_state
                in {
                    MemoryEvidenceState.STALE.value,
                    MemoryEvidenceState.QUARANTINED.value,
                },
                reasons=evidence_reasons,
            ),
        }

    # ------------------------------------------------------------------
    # Internals
    # ------------------------------------------------------------------
    def _raise_if_suppressed(
        self,
        conn: sqlite3.Connection,
        *,
        kind: str,
        intent: str | None,
        subject_json: str,
        title: str,
        content: str,
    ) -> None:
        hit = self._suppression_hit(
            conn,
            kind=kind,
            intent=intent,
            subject_json=subject_json,
            title=title,
            content=content,
        )
        if hit is not None:
            suppression_id, _key_id = hit
            raise MemorySuppressedError(
                "this semantic memory was forgotten by the user",
                details={"suppression_id": suppression_id},
            )

    def _suppression_hit(
        self,
        conn: sqlite3.Connection,
        *,
        kind: str,
        intent: str | None,
        subject_json: str,
        title: str,
        content: str,
    ) -> tuple[str, str] | None:
        total = self._count(
            conn, "SELECT COUNT(*) AS total FROM memory_suppressions", ()
        )
        if total == 0:
            # No suppression exists inside this write transaction, so no
            # signature can match; this also avoids creating the signing key
            # for users who never forget anything.
            return None
        key = suppression_signing_key(conn, self._data_dir)
        return suppression_hit(
            conn,
            key,
            kind=kind,
            intent=intent,
            subject_json=subject_json,
            semantic_text=_semantic_text(title, content),
        )

    @staticmethod
    def _entry_dto_with_ref(entry: EntrySnapshot) -> dict[str, Any]:
        """Entry DTO plus the opaque ref consumed by :meth:`read`."""

        payload = entry.to_dict()
        payload["ref"] = encode_ref(
            entry_id=entry.id,
            revision=entry.current_revision,
            content_hash=entry.content_hash,
            algorithm_version=(
                entry.algorithm_version or ENTRY_ALGORITHM_VERSION
            ),
        )
        return payload

    def _append_outbox(
        self,
        conn: sqlite3.Connection,
        *,
        operation: str,
        entry: EntrySnapshot,
        now: datetime,
        extra: Mapping[str, Any] | None = None,
    ) -> None:
        watermark: dict[str, Any] = {
            "entry_id": entry.id,
            "revision": entry.current_revision,
        }
        if extra:
            watermark.update(extra)
        self._outbox.append(
            conn,
            aggregate_type="memory_entry",
            aggregate_id=entry.id,
            operation=operation,
            payload={
                "entry_id": entry.id,
                "revision": entry.current_revision,
            },
            watermark=watermark,
            now=now,
        )

    @staticmethod
    def _count(
        conn: sqlite3.Connection, sql: str, params: Sequence[Any]
    ) -> int:
        row = conn.execute(sql, tuple(params)).fetchone()
        return int(row["total"]) if row is not None else 0

    @staticmethod
    def _outbox_head(conn: sqlite3.Connection) -> int:
        row = conn.execute(
            "SELECT COALESCE(MAX(sequence), 0) AS head FROM memory_outbox"
        ).fetchone()
        return int(row["head"]) if row is not None else 0

    @staticmethod
    def _confirmation_input(
        confirmation: Mapping[str, Any]
    ) -> tuple[str, str]:
        if not isinstance(confirmation, Mapping):
            raise ValidationError(
                "confirmation must be an object", field="confirmation"
            )
        token = confirmation.get("token")
        if token is None:
            token = confirmation.get("confirmation_token")
        if not isinstance(token, str) or not token.strip():
            raise MemoryConfirmationRequiredError(
                "a one-time confirmation token is required",
                details={"reason": "missing_token"},
            )
        audience = MemoryAudience.parse(
            confirmation.get("audience", MemoryAudience.LOCAL.value),
            field="audience",
        ).value
        return token.strip(), audience

    def _isolate_outbox(
        self,
        conn: sqlite3.Connection,
        stamp: str,
        entry_id: str,
        event_ids: Sequence[str],
    ) -> int:
        total = 0
        cursor = conn.execute(
            "UPDATE memory_outbox SET status = 'failed', "
            "last_error_code = 'forgotten', processed_at = ? "
            "WHERE aggregate_type = 'memory_entry' AND aggregate_id = ? "
            "AND status IN ('pending', 'processing')",
            (stamp, entry_id),
        )
        total += int(cursor.rowcount)
        if event_ids:
            cursor = conn.execute(
                "UPDATE memory_outbox SET status = 'failed', "
                "last_error_code = 'forgotten', processed_at = ? "
                "WHERE aggregate_type = 'memory_event' AND aggregate_id IN ("
                + ", ".join("?" for _ in event_ids)
                + ") AND status IN ('pending', 'processing')",
                (stamp, *event_ids),
            )
            total += int(cursor.rowcount)
        return total

    # -- authorisation -------------------------------------------------
    @staticmethod
    def _authorise(
        entry: EntrySnapshot, audience: MemoryAudience
    ) -> None:
        if entry.security_level not in {
            SecurityLevel.NORMAL.value,
            SecurityLevel.PRIVATE.value,
        }:
            raise MemoryNotFoundError()
        if audience is MemoryAudience.CLOUD:
            # `private` needs a separate private-cloud grant that this layer
            # does not have; unknown cloud policies fail closed as well.
            if (
                entry.cloud_policy != CloudPolicy.CLOUD_ALLOWED.value
                or entry.security_level != SecurityLevel.NORMAL.value
            ):
                raise MemoryNotFoundError()

    # -- cursor helpers ------------------------------------------------
    @staticmethod
    def _query_fingerprint(
        *,
        filters: Mapping[str, Any],
        query: str | None,
        subject: Sequence[Mapping[str, str]],
        audience: str,
    ) -> str:
        return sha256_hex(
            canonical_json(
                {
                    "v": 1,
                    "filters": {
                        **{key: value for key, value in filters.items()},
                        "query": query,
                        "subject": [dict(item) for item in subject],
                    },
                    "order": list(FIND_ORDER),
                    "audience": audience,
                }
            )
        )

    def _load_cursor(
        self, conn: sqlite3.Connection, cursor: str, *, now: datetime
    ) -> sqlite3.Row:
        if not isinstance(cursor, str) or not 1 <= len(cursor) <= 64:
            raise MemoryCursorExpiredError("the memory cursor is not valid")
        try:
            canonical = coerce_uuid(cursor, field="cursor")
        except ValidationError as exc:
            raise MemoryCursorExpiredError(
                "the memory cursor is not valid"
            ) from exc
        row = conn.execute(
            "SELECT * FROM memory_cursors WHERE id = ?", (canonical,)
        ).fetchone()
        if row is None:
            raise MemoryCursorExpiredError("the memory cursor is no longer valid")
        expires_at = parse_timestamp(str(row["expires_at"]), field="expires_at")
        if expires_at <= now:
            conn.execute("DELETE FROM memory_cursors WHERE id = ?", (canonical,))
            record_audit(
                conn,
                operation="cursor_expired",
                actor=ActorKind.SYSTEM.value,
                outcome=MemoryAuditOutcome.DENIED,
                details={"reason_code": "expired"},
                now=now,
            )
            raise MemoryCursorExpiredError("the memory cursor expired")
        return row

    def _validate_cursor_scope(
        self,
        conn: sqlite3.Connection,
        row: sqlite3.Row,
        *,
        query_hash: str,
        audience: str,
        settings: MemorySettings,
        now: datetime,
    ) -> None:
        def fail(reason: str) -> None:
            record_audit(
                conn,
                operation="cursor_expired",
                actor=ActorKind.SYSTEM.value,
                outcome=MemoryAuditOutcome.DENIED,
                details={"reason_code": reason, "audience": audience},
                now=now,
            )
            raise MemoryScopeChangedError(
                "the memory query scope changed",
                details={"reason": reason},
            )

        if str(row["query_hash"]) != query_hash:
            fail("query_changed")
        if str(row["audience"]) != audience:
            fail("audience_changed")
        if str(row["settings_hash"]) != settings.settings_hash:
            fail("settings_changed")
        if int(row["permission_epoch"]) != permission_epoch(conn):
            fail("permission_changed")

    @staticmethod
    def _cursor_scope(row: sqlite3.Row) -> dict[str, Any]:
        try:
            scope = json.loads(str(row["scope_json"]))
        except (TypeError, ValueError):  # pragma: no cover - corrupt row
            scope = None
        if (
            not isinstance(scope, dict)
            or not isinstance(scope.get("boundary"), dict)
            or "max_updated_at" not in scope["boundary"]
        ):
            raise MemoryCursorExpiredError("the memory cursor is not valid")
        return scope

    @staticmethod
    def _insert_cursor(
        conn: sqlite3.Connection,
        *,
        query_hash: str,
        scope: Mapping[str, Any],
        up_to_sequence: int,
        audience: str,
        settings: MemorySettings,
        now: datetime,
    ) -> str:
        scope_json = canonical_json(dict(scope))
        if len(scope_json) > _MAX_CURSOR_SCOPE:
            raise ValidationError(
                "memory cursor scope is too large", field="cursor"
            )
        cursor_id = str(uuid.uuid4())
        expires_at = now + timedelta(seconds=CURSOR_TTL_SECONDS)
        conn.execute(
            "INSERT INTO memory_cursors("
            "id, query_hash, scope_json, up_to_sequence, snapshot_id, "
            "audience, settings_hash, permission_epoch, created_at, "
            "expires_at) VALUES (?, ?, ?, ?, NULL, ?, ?, ?, ?, ?)",
            (
                cursor_id,
                query_hash,
                scope_json,
                int(up_to_sequence),
                audience,
                settings.settings_hash,
                permission_epoch(conn),
                format_timestamp(now),
                format_timestamp(expires_at),
            ),
        )
        return cursor_id
