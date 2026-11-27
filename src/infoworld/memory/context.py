"""Bounded, permission-filtered automatic memory context for the Agent.

Only entries that satisfy **all** conditions of design §10.2 are injected:

1. ``status=active`` **and** the entry is a trusted user-authored assertion, has
   a confirmation that still binds the current revision/content hash/evidence
   epoch, or is a deterministically promoted derived entry with supported
   evidence.  ``pinned`` alone never satisfies this rule;
2. the entry is structurally relevant to the current intent/subject (an entry
   with no intent or no subject is treated as global and stays relevant);
3. a derived entry needs ``evidence_state=supported``; ``stale``/``missing``/
   ``quarantined`` evidence is never injected;
4. the current reader may read it (visibility whitelist; unknown values fail
   closed);
5. for ``audience=cloud`` only ``security_level=normal`` + explicit
   ``cloud_policy=cloud_allowed`` entries are eligible (unknown policies fail
   closed, ``private`` needs a separate grant this layer does not have);
6. no effective suppression / reject / un-reviewed source deletion.

The result is bounded twice: at most ``settings.max_context_entries`` entries
(default 6) and at most ``settings.max_context_chars`` Unicode code points
(default 2000); call parameters may only tighten those budgets.  A single
excerpt is at most :data:`MAX_EXCERPT_CHARS` code points and always starts with
the title.  Candidates, unconfirmed model preferences and raw behaviour logs are
never injected -- this module reads ``memory_entries`` only.
"""

from __future__ import annotations

import json
import sqlite3
from datetime import datetime
from typing import Any, Callable, Mapping, Sequence

from ..domain.enums import ActorKind, CloudPolicy, SecurityLevel
from ..domain.errors import MemorySuppressionKeyError, ValidationError
from ..domain.memory import (
    CONTEXT_ALGORITHM_VERSION,
    ENTRY_ALGORITHM_VERSION,
    MemoryAudience,
    MemoryEvidenceState,
    MemoryIntent,
    MemoryKind,
    MemoryStatus,
    coverage,
    encode_ref,
    normalize_subject_filters,
)
from .entry_store import EntrySnapshot, EntryStore, confirmation_is_valid
from .evidence import suppression_hit, suppression_signing_key
from .settings import MemorySettings, load_memory_settings

__all__ = [
    "CANDIDATE_POOL_LIMIT",
    "ContextBuilder",
    "MAX_EXCERPT_CHARS",
]

#: Maximum length of one injected excerpt (Unicode code points, ellipsis incl.).
MAX_EXCERPT_CHARS = 280

#: Hard bound on how many active entries are scored per context build.  The
#: ordering is pinned/updated_at first, so the budgeted top-N is inside the pool
#: in practice; hitting the bound is reported as partial coverage.
CANDIDATE_POOL_LIMIT = 500

_MIN_BUDGET_SLICE = 40
_VISIBLE_SECURITY = frozenset(
    {SecurityLevel.NORMAL.value, SecurityLevel.PRIVATE.value}
)
_INELIGIBLE_EVIDENCE = frozenset(
    {
        MemoryEvidenceState.STALE.value,
        MemoryEvidenceState.QUARANTINED.value,
    }
)


def _tightened_limit(
    configured: int, requested: int | None, *, field: str
) -> int:
    if requested is None:
        return configured
    if isinstance(requested, bool) or not isinstance(requested, int):
        raise ValidationError(
            f"{field} must be an integer", field=field, code="memory_invalid_query"
        )
    if requested < 1:
        raise ValidationError(
            f"{field} must be a positive integer",
            field=field,
            code="memory_invalid_query",
        )
    return min(requested, configured)


def _decode_subject(encoded: str) -> list[dict[str, str]]:
    try:
        decoded = json.loads(encoded)
    except (TypeError, ValueError):  # pragma: no cover - corrupt row
        return []
    return decoded if isinstance(decoded, list) else []


def _subject_relevant(
    entry: EntrySnapshot, requested: Sequence[Mapping[str, str]]
) -> bool:
    """Global entries stay relevant; otherwise require one matching filter."""

    entry_filters = {
        (str(item.get("type")), str(item.get("value")))
        for item in _decode_subject(entry.subject_json)
        if isinstance(item, Mapping)
    }
    if not entry_filters:
        return True
    return any(
        (str(item["type"]), str(item["value"])) in entry_filters
        for item in requested
    )


def _excerpt(title: str, content: str) -> tuple[str, bool]:
    text = f"{title}\n{content}" if content else title
    if len(text) <= MAX_EXCERPT_CHARS:
        return text, False
    return text[: MAX_EXCERPT_CHARS - 1] + "\u2026", True


class ContextBuilder:
    """Build the bounded, permission-filtered Agent memory context."""

    def __init__(
        self,
        settings_loader: Callable[[sqlite3.Connection], MemorySettings] = (
            load_memory_settings
        ),
        *,
        data_dir: Any = None,
    ) -> None:
        self._settings_loader = settings_loader
        # ``data_dir`` is optional for API symmetry, but suppression condition
        # 6 can only be verified with the local signing key.  Without it, a
        # non-empty suppression set makes the builder fail closed instead of
        # injecting a possibly-forgotten semantic.
        self._data_dir = data_dir

    def build(
        self,
        conn: sqlite3.Connection,
        *,
        settings: MemorySettings | None = None,
        now: datetime,
        intent: MemoryIntent | str | None = None,
        subject: Sequence[Mapping[str, str]] | None = None,
        audience: MemoryAudience | str = MemoryAudience.LOCAL,
        max_entries: int | None = None,
        max_chars: int | None = None,
    ) -> dict[str, Any]:
        """Return the context payload for one Agent turn."""

        resolved_settings = (
            settings
            if isinstance(settings, MemorySettings)
            else self._settings_loader(conn)
        )
        resolved_audience = MemoryAudience.parse(audience, field="audience")
        resolved_intent = (
            MemoryIntent.parse(intent, field="intent").value
            if intent is not None
            else None
        )
        normalized_subject = (
            normalize_subject_filters(subject) if subject else ()
        )
        effective_entries = _tightened_limit(
            resolved_settings.max_context_entries, max_entries, field="max_entries"
        )
        effective_chars = _tightened_limit(
            resolved_settings.max_context_chars, max_chars, field="max_chars"
        )
        reasons: list[dict[str, Any]] = []
        suppression_key: bytes | None = None
        suppression_checked = True
        total_suppressions = self._count_suppressions(conn)
        if total_suppressions:
            if self._data_dir is None:
                suppression_checked = False
            else:
                try:
                    suppression_key = suppression_signing_key(
                        conn, self._data_dir
                    )
                except MemorySuppressionKeyError:
                    suppression_checked = False
        if not suppression_checked:
            # Fail closed: never inject content that might be forgotten.
            reasons.append({"code": "suppression_unchecked", "count": 1})
            return self._result(
                [],
                total_chars=0,
                truncated=False,
                max_entries=effective_entries,
                max_chars=effective_chars,
                audience=resolved_audience.value,
                reasons=reasons,
            )
        store = EntryStore()
        where = ["status = ?", "security_level IN (?, ?)"]
        params: list[Any] = [
            MemoryStatus.ACTIVE.value,
            SecurityLevel.NORMAL.value,
            SecurityLevel.PRIVATE.value,
        ]
        if resolved_intent is not None:
            where.append("(intent IS NULL OR intent = ?)")
            params.append(resolved_intent)
        if resolved_audience is MemoryAudience.CLOUD:
            where.append("cloud_policy = ? AND security_level = ?")
            params.extend([CloudPolicy.CLOUD_ALLOWED.value, SecurityLevel.NORMAL.value])
        rows = conn.execute(
            "SELECT id FROM memory_entries WHERE "
            + " AND ".join(where)
            + " ORDER BY pinned DESC, updated_at DESC, id DESC LIMIT ?",
            (*params, CANDIDATE_POOL_LIMIT + 1),
        ).fetchall()
        overflow = len(rows) > CANDIDATE_POOL_LIMIT
        if overflow:
            reasons.append({"code": "candidate_limit", "count": 1})
        candidates: list[tuple[EntrySnapshot, bool]] = []
        for row in rows[:CANDIDATE_POOL_LIMIT]:
            entry = store.get(conn, str(row["id"]))
            if entry is None:
                continue
            confirmed = confirmation_is_valid(entry)
            if not self._eligible(
                entry,
                confirmed=confirmed,
                intent=resolved_intent,
                subject=normalized_subject,
                audience=resolved_audience,
            ):
                continue
            if suppression_key is not None:
                hit = suppression_hit(
                    conn,
                    suppression_key,
                    kind=entry.kind,
                    intent=entry.intent,
                    subject_json=entry.subject_json,
                    semantic_text=f"{entry.title}\n{entry.content}",
                )
                if hit is not None:
                    continue
            candidates.append((entry, confirmed))
        candidates.sort(
            key=lambda pair: self._sort_key(
                pair[0],
                confirmed=pair[1],
                intent=resolved_intent,
                subject=normalized_subject,
            )
        )
        items: list[dict[str, Any]] = []
        total_chars = 0
        truncated = False
        for entry, confirmed in candidates:
            if len(items) >= effective_entries:
                truncated = True
                break
            excerpt, cut = _excerpt(entry.title, entry.content)
            truncated = truncated or cut
            remaining = effective_chars - total_chars
            if remaining <= 0:
                truncated = True
                break
            if len(excerpt) > remaining:
                if remaining < _MIN_BUDGET_SLICE:
                    truncated = True
                    break
                excerpt = excerpt[: remaining - 1] + "\u2026"
                truncated = True
            items.append(
                {
                    "entry_id": entry.id,
                    "kind": entry.kind,
                    "title": entry.title,
                    "excerpt": excerpt,
                    "revision": entry.current_revision,
                    "ref": encode_ref(
                        entry_id=entry.id,
                        revision=entry.current_revision,
                        content_hash=entry.content_hash,
                        algorithm_version=(
                            entry.algorithm_version or ENTRY_ALGORITHM_VERSION
                        ),
                    ),
                    "pinned": entry.pinned,
                    "user_confirmed": confirmed,
                }
            )
            total_chars += len(excerpt)
        return self._result(
            items,
            total_chars=total_chars,
            truncated=truncated,
            max_entries=effective_entries,
            max_chars=effective_chars,
            audience=resolved_audience.value,
            reasons=reasons,
        )

    # ------------------------------------------------------------------
    # Rules
    # ------------------------------------------------------------------
    @staticmethod
    def _eligible(
        entry: EntrySnapshot,
        *,
        confirmed: bool,
        intent: str | None,
        subject: Sequence[Mapping[str, str]],
        audience: MemoryAudience,
    ) -> bool:
        if entry.status != MemoryStatus.ACTIVE.value:
            return False
        if entry.security_level not in _VISIBLE_SECURITY:
            return False
        if audience is MemoryAudience.CLOUD and (
            entry.cloud_policy != CloudPolicy.CLOUD_ALLOWED.value
            or entry.security_level != SecurityLevel.NORMAL.value
        ):
            return False
        # Rule 1: active + trustworthy provenance.  A derived entry only counts
        # as trustworthy once deterministic promotion is backed by supported
        # evidence (rule 3 checks the evidence itself).
        trusted_original = (
            not entry.is_derived
            and entry.origin == ActorKind.USER.value
            and entry.kind == MemoryKind.NOTE.value
        )
        # Only a deterministic rule promotion of a demand counts as trustworthy
        # without a user confirmation: a model/agent/parser entry can never
        # reach the context merely by claiming supported evidence.
        derived_supported = (
            entry.is_derived
            and entry.kind == MemoryKind.DEMAND.value
            and entry.origin == ActorKind.RULE.value
            and entry.evidence_state == MemoryEvidenceState.SUPPORTED.value
        )
        if not (trusted_original or confirmed or derived_supported):
            return False
        # Rule 3: derived entries need supported evidence; stale/quarantined
        # evidence never qualifies (a trusted user note may be missing evidence).
        if entry.is_derived and (
            entry.evidence_state != MemoryEvidenceState.SUPPORTED.value
        ):
            return False
        if entry.evidence_state in _INELIGIBLE_EVIDENCE:
            return False
        # Rule 2 (structural relevance).
        if intent is not None and entry.intent is not None and entry.intent != intent:
            return False
        if subject and not _subject_relevant(entry, subject):
            return False
        return True

    @staticmethod
    def _sort_key(
        entry: EntrySnapshot,
        *,
        confirmed: bool,
        intent: str | None,
        subject: Sequence[Mapping[str, str]],
    ) -> tuple[Any, ...]:
        relevance = 0
        if intent is not None and entry.intent == intent:
            relevance += 2
        if subject and _subject_relevant(entry, subject):
            relevance += 1
        freshness = entry.last_evidence_at or entry.updated_at
        return (
            0 if entry.pinned else 1,
            0 if confirmed else 1,
            -relevance,
            -freshness.timestamp(),
            -entry.updated_at.timestamp(),
            entry.id,
        )

    @staticmethod
    def _count_suppressions(conn: sqlite3.Connection) -> int:
        row = conn.execute(
            "SELECT COUNT(*) AS total FROM memory_suppressions"
        ).fetchone()
        return int(row["total"]) if row is not None else 0

    def _result(
        self,
        items: Sequence[Mapping[str, Any]],
        *,
        total_chars: int,
        truncated: bool,
        max_entries: int,
        max_chars: int,
        audience: str,
        reasons: Sequence[Mapping[str, Any]],
    ) -> dict[str, Any]:
        return {
            "entries": [dict(item) for item in items],
            "total_chars": total_chars,
            "max_entries": max_entries,
            "max_chars": max_chars,
            "truncated": truncated,
            "audience": audience,
            "algorithm_version": CONTEXT_ALGORITHM_VERSION,
            "coverage": coverage(
                state="partial" if reasons else "full",
                unknown_count=0,
                stale=False,
                reasons=reasons,
            ),
        }
