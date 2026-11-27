"""Rebuildable high-frequency demand projection (``memory_demands``).

A demand entry is the semantic layer for "the user keeps asking for this".
It is derived entirely from retained, counted behaviour events, so the rolling
counters in ``memory_demands`` can be deleted and replayed at any time:

* three fixed windows (7/30/90 local calendar days, left-closed right-open,
  DST-correct) are computed through :mod:`infoworld.memory.timezones`;
* only ``is_counted=1 AND promotion_eligible=1`` events qualify, so a folded
  burst duplicate or an ``open`` can never push a demand over the thresholds;
* ``active_days`` and ``distinct_sessions`` are counted in the user's zone and
  from stable sessions only, and ``decayed_score`` is a *secondary* ordering
  hint (``0.5 ** (age_days / half_life_days)``) that never replaces the
  deterministic thresholds.

State changes follow the design's fixed priority:
``forget/suppression > reject > valid confirmation > threshold evaluation >
90-day archive``.  Every semantic transition writes a revision through
:class:`~infoworld.memory.entry_store.EntryStore` with ``actor="rule"``; a pure
counter refresh only calls ``touch_statistics`` and never bumps
``current_revision``.  ``pinned`` only affects ordering and retention, never
promotion.

Two watermarks are deliberately simple and documented here:

* ``event_watermark`` is the row count of ``memory_events`` at projection time
  (an event-row watermark, not an outbox sequence);
* ``window_coverage`` is ``partial`` when the window starts before
  ``observation_started_at``, or before the event-retention horizon where
  evidence may already have been pruned.

``ensure_entry``/``refresh_entry`` re-check the forget suppression of an
identity and fail closed when the signing key is unavailable; ``list_demands``
never writes and reports a never-projected window as an explicit ``partial``
zero row.  A suppressed demand entry is labelled ``activity_state="suppressed"``
and is never promoted, demoted or archived by a refresh.
"""

from __future__ import annotations

import json
import sqlite3
from dataclasses import dataclass
from datetime import date, datetime, timedelta
from pathlib import Path
from typing import Any, Mapping, Sequence

from ..domain.enums import ActorKind, CloudPolicy, SecurityLevel
from ..domain.errors import (
    InfoWorldError,
    MemorySuppressionKeyError,
    ValidationError,
)
from ..domain.memory import (
    DEMAND_ALGORITHM_VERSION,
    MAX_MEMORY_TITLE_LENGTH,
    MemoryBackfillStatus,
    MemoryEvidenceState,
    MemoryIntent,
    MemoryKind,
    MemoryStatus,
    MemorySubjectType,
    MemoryWindowCoverage,
    canonical_json,
    normalize_subject_filters,
    sha256_hex,
)
from ..domain.validation import ensure_utc, format_timestamp, parse_timestamp
from .entry_store import EntrySnapshot, EntryStore, confirmation_is_valid
from .outbox import MemoryOutbox
from .permissions import observation_started_at
from .settings import MemorySettings, load_memory_settings
from .suppression_key import suppression_exists, suppression_signature
from .timezones import (
    MemoryTimeZone,
    local_day,
    previous_window_bounds,
    resolve_time_zone,
    window_bounds,
)

__all__ = [
    "DEFAULT_LIMIT",
    "MAX_LIMIT",
    "DemandProjector",
    "DemandWindow",
]

#: The three fixed rolling windows; a row exists per ``(entry, window)``.
WINDOW_CHOICES: tuple[int, int, int] = (7, 30, 90)
DEFAULT_LIMIT = 50
MAX_LIMIT = 200
MAX_REFRESH_LIMIT = 1000

#: Semantic revision reasons written by the projector (``actor="rule"``).
REASON_PROMOTION = "promotion"
REASON_DEMOTE = "demote"
REASON_ARCHIVE = "archive"
REASON_REVIVE = "revive"

_OPEN_EVENT = "open"

_DEMAND_COLUMNS: tuple[str, ...] = (
    "entry_id",
    "window_days",
    "raw_event_count",
    "qualified_count",
    "active_days",
    "distinct_sessions",
    "retained_window_first",
    "retained_window_last",
    "previous_qualified_count",
    "delta",
    "decayed_score",
    "half_life_days",
    "window_start",
    "window_end",
    "time_zone",
    "as_of",
    "observation_started_at",
    "backfill_status",
    "window_coverage",
    "algorithm_version",
    "event_watermark",
    "settings_hash",
    "updated_at",
)

_UPSERT_SQL = (
    f"INSERT INTO memory_demands({', '.join(_DEMAND_COLUMNS)}) "
    f"VALUES ({', '.join('?' for _ in _DEMAND_COLUMNS)}) "
    "ON CONFLICT(entry_id, window_days) DO UPDATE SET "
    + ", ".join(
        f"{column} = excluded.{column}"
        for column in _DEMAND_COLUMNS
        if column not in {"entry_id", "window_days"}
    )
)

#: ``raw_event_count`` explains collection volume; it includes folded duplicates.
_AGGREGATE_SQL = (
    "SELECT COUNT(*) AS raw_event_count, "
    "COALESCE(SUM(CASE WHEN is_counted = 1 AND promotion_eligible = 1 "
    "THEN 1 ELSE 0 END), 0) AS qualified_count "
    "FROM memory_events "
    "WHERE intent = ? AND subject_hash = ? AND event_type <> ? "
    "AND occurred_at >= ? AND occurred_at < ?"
)

_QUALIFIED_SQL = (
    "SELECT occurred_at, session_id FROM memory_events "
    "WHERE intent = ? AND subject_hash = ? AND event_type <> ? "
    "AND is_counted = 1 AND promotion_eligible = 1 "
    "AND occurred_at >= ? AND occurred_at < ? "
    "ORDER BY occurred_at"
)

_PREVIOUS_SQL = (
    "SELECT COUNT(*) AS qualified_count FROM memory_events "
    "WHERE intent = ? AND subject_hash = ? AND event_type <> ? "
    "AND is_counted = 1 AND promotion_eligible = 1 "
    "AND occurred_at >= ? AND occurred_at < ?"
)

_ENTRY_LOOKUP_SQL = (
    "SELECT id FROM memory_entries "
    "WHERE kind = 'demand' AND intent = ? AND subject_hash = ? "
    "ORDER BY (status = 'rejected') ASC, updated_at DESC, id DESC LIMIT 1"
)

_EVIDENCE_POLICY_SQL = (
    "SELECT COALESCE(SUM(CASE WHEN security_level = 'private' THEN 1 ELSE 0 END), 0) "
    "AS private_count FROM memory_events WHERE intent = ? AND subject_hash = ?"
)


# ---------------------------------------------------------------------------
# Small helpers
# ---------------------------------------------------------------------------
def _stamp(value: datetime) -> str:
    return format_timestamp(value)


def _stamp_or_none(value: datetime | None) -> str | None:
    return format_timestamp(value) if value is not None else None


def _parse_or_none(value: Any, *, field: str) -> datetime | None:
    if value is None:
        return None
    return parse_timestamp(str(value), field=field)


def _decode_subject(value: str) -> list[dict[str, str]]:
    try:
        decoded = json.loads(value)
    except (TypeError, ValueError):  # pragma: no cover - corrupt row
        return []
    return decoded if isinstance(decoded, list) else []


def _canonical_subject(value: Any) -> str:
    """Validate an explicit filter list and return its canonical JSON."""

    if not isinstance(value, str):
        raise ValidationError("subject_json must be text", field="subject_json")
    try:
        decoded = json.loads(value)
    except (TypeError, ValueError) as exc:
        raise ValidationError(
            "subject_json must be valid JSON", field="subject_json"
        ) from exc
    if not isinstance(decoded, list):
        raise ValidationError(
            "subject_json must be a JSON array", field="subject_json"
        )
    filters = normalize_subject_filters(decoded)
    return canonical_json([dict(entry) for entry in filters])


def _semantic_text(intent: str | None, subject_json: str) -> str:
    """Stable semantic identity mixed into a forget-suppression signature."""

    return f"demand {intent or 'unknown'} {subject_json}"


def _normalise_windows(values: Sequence[int] | None) -> tuple[int, ...]:
    if values is None:
        return WINDOW_CHOICES
    if isinstance(values, (str, bytes)) or not isinstance(values, (list, tuple)):
        raise ValidationError(
            "windows must be a list of 7, 30, or 90", field="windows"
        )
    collected: list[int] = []
    for value in values:
        if isinstance(value, bool) or not isinstance(value, int) or (
            value not in WINDOW_CHOICES
        ):
            raise ValidationError(
                "windows must contain only 7, 30, or 90",
                field="windows",
                details={"allowed": list(WINDOW_CHOICES)},
            )
        collected.append(value)
    if not collected:
        raise ValidationError("windows must not be empty", field="windows")
    return tuple(sorted(set(collected)))


def _window_value(window: Any, key: str) -> int:
    if isinstance(window, Mapping):
        value = window.get(key)
    else:
        value = getattr(window, key, None)
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(
            f"window.{key} must be an integer", field=f"window.{key}"
        )
    return value


def _item_payload(
    entry: EntrySnapshot,
    windows: Sequence["DemandWindow"],
    *,
    activity_state: str,
    emerging: bool,
) -> dict[str, Any]:
    """Return the shared demand DTO: the entry plus its rolling windows."""

    return {
        "entry_id": entry.id,
        "kind": entry.kind,
        "status": entry.status,
        "origin": entry.origin,
        "is_derived": entry.is_derived,
        "title": entry.title,
        "content": entry.content,
        "intent": entry.intent,
        "subject": _decode_subject(entry.subject_json),
        "subject_hash": entry.subject_hash,
        "security_level": entry.security_level,
        "cloud_policy": entry.cloud_policy,
        "pinned": entry.pinned,
        "user_confirmed": entry.user_confirmed_at is not None,
        "confirmed_assertion": confirmation_is_valid(entry),
        "revision": entry.current_revision,
        "content_hash": entry.content_hash,
        "evidence_state": entry.evidence_state,
        "last_activity_at": _stamp_or_none(entry.last_activity_at),
        "updated_at": _stamp(entry.updated_at),
        "activity_state": activity_state,
        "emerging": emerging,
        "windows": [window.to_dict() for window in windows],
    }


@dataclass(frozen=True, slots=True)
class DemandWindow:
    """One ``(entry, window_days)`` rolling counter snapshot."""

    window_days: int
    raw_event_count: int
    qualified_count: int
    active_days: int
    distinct_sessions: int
    retained_window_first: datetime | None
    retained_window_last: datetime | None
    previous_qualified_count: int
    delta: int
    decayed_score: float
    half_life_days: int
    window_start: datetime
    window_end: datetime
    time_zone: str
    as_of: datetime
    observation_started_at: datetime | None
    backfill_status: str
    window_coverage: str
    algorithm_version: str
    event_watermark: int
    settings_hash: str
    #: ``False`` for a placeholder that was never computed (read paths only).
    computed: bool = True

    def to_dict(self) -> dict[str, Any]:
        """Return the JSON-safe DTO (no query text, no internal flags)."""

        return {
            "window_days": self.window_days,
            "raw_event_count": self.raw_event_count,
            "qualified_count": self.qualified_count,
            "active_days": self.active_days,
            "distinct_sessions": self.distinct_sessions,
            "retained_window_first": _stamp_or_none(self.retained_window_first),
            "retained_window_last": _stamp_or_none(self.retained_window_last),
            "previous_qualified_count": self.previous_qualified_count,
            "delta": self.delta,
            "decayed_score": self.decayed_score,
            "half_life_days": self.half_life_days,
            "window_start": _stamp(self.window_start),
            "window_end": _stamp(self.window_end),
            "time_zone": self.time_zone,
            "as_of": _stamp(self.as_of),
            "observation_started_at": _stamp_or_none(
                self.observation_started_at
            ),
            "backfill_status": self.backfill_status,
            "window_coverage": self.window_coverage,
            "algorithm_version": self.algorithm_version,
            "event_watermark": self.event_watermark,
            "settings_hash": self.settings_hash,
        }

    def to_row(self, entry_id: str, *, updated_at: datetime) -> tuple[Any, ...]:
        """Return the SQL-bound row values in :data:`_DEMAND_COLUMNS` order."""

        values: dict[str, Any] = {
            "entry_id": entry_id,
            "window_days": self.window_days,
            "raw_event_count": self.raw_event_count,
            "qualified_count": self.qualified_count,
            "active_days": self.active_days,
            "distinct_sessions": self.distinct_sessions,
            "retained_window_first": _stamp_or_none(self.retained_window_first),
            "retained_window_last": _stamp_or_none(self.retained_window_last),
            "previous_qualified_count": self.previous_qualified_count,
            "delta": self.delta,
            "decayed_score": self.decayed_score,
            "half_life_days": self.half_life_days,
            "window_start": _stamp(self.window_start),
            "window_end": _stamp(self.window_end),
            "time_zone": self.time_zone,
            "as_of": _stamp(self.as_of),
            "observation_started_at": _stamp_or_none(
                self.observation_started_at
            ),
            "backfill_status": self.backfill_status,
            "window_coverage": self.window_coverage,
            "algorithm_version": self.algorithm_version,
            "event_watermark": self.event_watermark,
            "settings_hash": self.settings_hash,
            "updated_at": _stamp(updated_at),
        }
        return tuple(values[column] for column in _DEMAND_COLUMNS)

    @classmethod
    def from_row(cls, row: sqlite3.Row) -> "DemandWindow":
        """Rehydrate a persisted row."""

        return cls(
            window_days=int(row["window_days"]),
            raw_event_count=int(row["raw_event_count"]),
            qualified_count=int(row["qualified_count"]),
            active_days=int(row["active_days"]),
            distinct_sessions=int(row["distinct_sessions"]),
            retained_window_first=_parse_or_none(
                row["retained_window_first"], field="retained_window_first"
            ),
            retained_window_last=_parse_or_none(
                row["retained_window_last"], field="retained_window_last"
            ),
            previous_qualified_count=int(row["previous_qualified_count"]),
            delta=int(row["delta"]),
            decayed_score=float(row["decayed_score"]),
            half_life_days=int(row["half_life_days"]),
            window_start=parse_timestamp(row["window_start"], field="window_start"),
            window_end=parse_timestamp(row["window_end"], field="window_end"),
            time_zone=str(row["time_zone"]),
            as_of=parse_timestamp(row["as_of"], field="as_of"),
            observation_started_at=_parse_or_none(
                row["observation_started_at"], field="observation_started_at"
            ),
            backfill_status=str(row["backfill_status"]),
            window_coverage=str(row["window_coverage"]),
            algorithm_version=str(row["algorithm_version"]),
            event_watermark=int(row["event_watermark"]),
            settings_hash=str(row["settings_hash"]),
        )


class DemandProjector:
    """Create demand entries and keep their rolling counters current.

    ``data_dir`` is optional and defaults to the directory holding the SQLite
    file (the application stores its database inside the data directory); it is
    only used to resolve the local suppression-signing key.  ``settings_loader``
    lets read-only callers omit ``settings`` from :meth:`list_demands`.
    ``outbox`` is accepted for symmetry with the other projections and is
    reserved for the facade; this projector never queues its own rows.
    """

    def __init__(
        self,
        database: Any,
        *,
        settings_loader: Any = load_memory_settings,
        outbox: MemoryOutbox | None = None,
        data_dir: str | Path | None = None,
    ) -> None:
        self._database = database
        self._settings_loader = settings_loader
        self._outbox = outbox if outbox is not None else MemoryOutbox()
        self._store = EntryStore()
        if data_dir is not None:
            self._data_dir: Path | None = Path(data_dir).expanduser()
        else:
            path = getattr(database, "path", None)
            self._data_dir = path.parent if path is not None else None

    # ------------------------------------------------------------------
    # Entry creation
    # ------------------------------------------------------------------
    def ensure_entry(
        self,
        conn: sqlite3.Connection,
        *,
        intent: str,
        subject_type: str,
        subject_id: str | None,
        subject_json: str,
        subject_hash: str,
        settings: MemorySettings,
        now: datetime,
    ) -> EntrySnapshot | None:
        """Return the demand entry for one identity, creating it if needed.

        ``None`` means the identity is covered by a forget suppression: the
        caller must not recreate it.  The subject is supplied by the caller
        (already normalised from explicit filters) and is copied, not
        re-inferred.
        """

        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        now_utc = ensure_utc(now, field="now")
        intent_value = MemoryIntent.parse(intent, field="intent").value
        subject_type_value = MemorySubjectType.parse(
            subject_type, field="subject_type"
        ).value
        if subject_id is not None and (
            not isinstance(subject_id, str) or not subject_id.strip()
        ):
            raise ValidationError(
                "subject_id must be text or null", field="subject_id"
            )
        encoded_subject = _canonical_subject(subject_json)
        if (
            not isinstance(subject_hash, str)
            or subject_hash.lower() != sha256_hex(encoded_subject)
        ):
            raise ValidationError(
                "subject_hash does not match the canonical subject_json",
                field="subject_hash",
            )
        digest = subject_hash.lower()

        existing = self._find_demand_entry(conn, intent_value, digest)
        if existing is not None:
            return existing
        if self._is_identity_suppressed(
            conn, intent=intent_value, subject_json=encoded_subject
        ):
            return None

        filters = _decode_subject(encoded_subject)
        label = ", ".join(
            f"{entry['type']}={entry['value']}" for entry in filters
        ) or subject_type_value
        title = f"Frequent {intent_value}: {label}"[:MAX_MEMORY_TITLE_LENGTH]
        content = (
            f"Repeated explicit {intent_value} actions on {label}. "
            "Derived only from counted behaviour events; no query text is "
            "stored."
        )
        return self._store.create(
            conn,
            kind=MemoryKind.DEMAND.value,
            title=title,
            content=content,
            status=MemoryStatus.CANDIDATE.value,
            origin=ActorKind.RULE.value,
            is_derived=True,
            intent=intent_value,
            subject=[dict(entry) for entry in filters],
            security_level=self._evidence_security(conn, intent_value, digest),
            cloud_policy=CloudPolicy.LOCAL_ONLY.value,
            pinned=False,
            evidence_state=MemoryEvidenceState.SUPPORTED.value,
            algorithm_version=DEMAND_ALGORITHM_VERSION,
            actor=ActorKind.RULE.value,
            reason="create",
            now=now_utc,
        )

    # ------------------------------------------------------------------
    # Rolling refresh
    # ------------------------------------------------------------------
    def refresh_entry(
        self,
        conn: sqlite3.Connection,
        entry_id: str,
        *,
        settings: MemorySettings,
        now: datetime,
        time_zone: MemoryTimeZone | None = None,
    ) -> dict[str, Any]:
        """Recompute the three windows and apply the state machine.

        Must run inside the caller's write transaction: window rows, the entry
        revision (only for a real state change) and the statistics refresh are
        committed or rolled back together.
        """

        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        now_utc = ensure_utc(now, field="now")
        entry = self._store.require(conn, entry_id)
        if entry.kind != MemoryKind.DEMAND.value:
            raise ValidationError(
                "only demand entries have rolling windows",
                field="entry_id",
                code="memory_invalid_query",
            )
        zone = (
            time_zone
            if time_zone is not None
            else resolve_time_zone(settings.time_zone, now=now_utc)
        )
        if not isinstance(zone, MemoryTimeZone):
            raise TypeError("time_zone must be MemoryTimeZone")
        observation = observation_started_at(conn)
        watermark = self._event_watermark(conn)
        windows = [
            self._compute_window(
                conn,
                intent=entry.intent or MemoryIntent.UNKNOWN.value,
                subject_hash=entry.subject_hash or "",
                days=days,
                settings=settings,
                now=now_utc,
                zone=zone,
                observation=observation,
                watermark=watermark,
            )
            for days in WINDOW_CHOICES
        ]
        for window in windows:
            conn.execute(_UPSERT_SQL, window.to_row(entry.id, updated_at=now_utc))

        suppressed = self._is_entry_suppressed(conn, entry)
        target, reason, activity_state = self._evaluate_transition(
            entry, windows, settings=settings, suppressed=suppressed
        )
        if target != entry.status:
            changes: dict[str, Any] = {"status": target}
            if confirmation_is_valid(entry):
                # Keep the user's confirmation bound to the new revision; a
                # status change must never silently drop a valid assertion.
                changes.update(
                    {
                        "user_confirmed_at": entry.user_confirmed_at,
                        "confirmed_revision": entry.current_revision + 1,
                        "confirmed_content_hash": entry.confirmed_content_hash,
                        "confirmed_evidence_epoch": (
                            entry.confirmed_evidence_epoch
                        ),
                    }
                )
            entry = self._store.update(
                conn,
                entry.id,
                changes=changes,
                actor=ActorKind.RULE.value,
                reason=reason or "evaluate",
                now=now_utc,
            )
        self._touch_activity(conn, entry, windows, now=now_utc)
        fresh = self._store.require(conn, entry.id)
        by_days = {window.window_days: window for window in windows}
        emerging = (
            fresh.status == MemoryStatus.CANDIDATE.value
            and not self.thresholds_met(
                by_days[settings.high_frequency.window_days], settings
            )
        )
        return _item_payload(
            fresh,
            windows,
            activity_state=activity_state,
            emerging=emerging,
        )

    def refresh_all(
        self,
        conn: sqlite3.Connection,
        *,
        settings: MemorySettings,
        now: datetime,
        limit: int = 500,
    ) -> dict[str, Any]:
        """Refresh up to ``limit`` demand entries, one savepoint each.

        One failing entry is rolled back to its own savepoint and reported by a
        stable error code instead of aborting the whole job.  Must run inside
        the caller's write transaction.
        """

        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        if isinstance(limit, bool) or not isinstance(limit, int) or not (
            1 <= limit <= MAX_REFRESH_LIMIT
        ):
            raise ValidationError(
                f"limit must be 1-{MAX_REFRESH_LIMIT}", field="limit"
            )
        now_utc = ensure_utc(now, field="now")
        rows = conn.execute(
            "SELECT id FROM memory_entries WHERE kind = 'demand' "
            "ORDER BY updated_at DESC, id DESC LIMIT ?",
            (limit,),
        ).fetchall()
        refreshed: list[str] = []
        failures: list[dict[str, str]] = []
        for index, row in enumerate(rows):
            identifier = str(row["id"])
            savepoint = f"infoworld_demand_refresh_{index}"
            conn.execute(f"SAVEPOINT {savepoint}")
            try:
                self.refresh_entry(
                    conn, identifier, settings=settings, now=now_utc
                )
            except InfoWorldError as exc:
                conn.execute(f"ROLLBACK TO SAVEPOINT {savepoint}")
                conn.execute(f"RELEASE SAVEPOINT {savepoint}")
                failures.append({"entry_id": identifier, "code": exc.code})
                continue
            conn.execute(f"RELEASE SAVEPOINT {savepoint}")
            refreshed.append(identifier)
        zone = resolve_time_zone(settings.time_zone, now=now_utc)
        return {
            "refreshed": len(refreshed),
            "failed": len(failures),
            "failures": failures,
            "entry_ids": refreshed,
            "as_of": _stamp(now_utc),
            "time_zone": zone.name,
            "algorithm_version": DEMAND_ALGORITHM_VERSION,
            "settings_hash": settings.settings_hash,
            "backfill_status": MemoryBackfillStatus.NONE.value,
        }

    # ------------------------------------------------------------------
    # Reads
    # ------------------------------------------------------------------
    def list_demands(
        self,
        conn: sqlite3.Connection,
        *,
        settings: MemorySettings | None = None,
        now: datetime,
        windows: Sequence[int] = WINDOW_CHOICES,
        limit: int = DEFAULT_LIMIT,
        status: str | None = None,
    ) -> dict[str, Any]:
        """List demand entries with their persisted windows.

        Ordering is fixed: ``pinned DESC, qualified_count DESC,
        decayed_score DESC, updated_at DESC`` where the counters come from the
        threshold-driving window.  A window that was never projected is
        returned as an explicit ``partial`` zero row instead of being invented.
        """

        if settings is None:
            settings = self._settings_loader(conn)
        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        if isinstance(limit, bool) or not isinstance(limit, int) or not (
            1 <= limit <= MAX_LIMIT
        ):
            raise ValidationError(f"limit must be 1-{MAX_LIMIT}", field="limit")
        now_utc = ensure_utc(now, field="now")
        requested = _normalise_windows(windows)
        status_value = (
            None
            if status is None
            else MemoryStatus.parse(status, field="status").value
        )
        driving_days = settings.high_frequency.window_days
        # The 90-day and driving windows are always read: they decide
        # ``activity_state`` and ``emerging`` even when not requested.
        fetch_days = tuple(
            sorted(set(requested) | {driving_days, max(WINDOW_CHOICES)})
        )
        zone = resolve_time_zone(settings.time_zone, now=now_utc)
        observation = observation_started_at(conn)
        watermark = self._event_watermark(conn)

        query = (
            "SELECT e.id AS entry_id, "
            "COALESCE(d.qualified_count, 0) AS sort_qualified, "
            "COALESCE(d.decayed_score, 0.0) AS sort_decayed "
            "FROM memory_entries e "
            "LEFT JOIN memory_demands d ON d.entry_id = e.id "
            "AND d.window_days = ? "
            "WHERE e.kind = 'demand'"
        )
        params: list[Any] = [driving_days]
        if status_value is not None:
            query += " AND e.status = ?"
            params.append(status_value)
        query += (
            " ORDER BY e.pinned DESC, sort_qualified DESC, "
            "sort_decayed DESC, e.updated_at DESC, e.id DESC LIMIT ?"
        )
        params.append(limit)
        identifiers = [str(row["entry_id"]) for row in conn.execute(query, params)]

        stored: dict[str, dict[int, DemandWindow]] = {}
        if identifiers:
            entry_placeholders = ", ".join("?" for _ in identifiers)
            day_placeholders = ", ".join("?" for _ in fetch_days)
            rows = conn.execute(
                "SELECT * FROM memory_demands "
                f"WHERE entry_id IN ({entry_placeholders}) "
                f"AND window_days IN ({day_placeholders})",
                (*identifiers, *fetch_days),
            ).fetchall()
            for row in rows:
                stored.setdefault(str(row["entry_id"]), {})[
                    int(row["window_days"])
                ] = DemandWindow.from_row(row)

        items: list[dict[str, Any]] = []
        for identifier in identifiers:
            entry = self._store.get(conn, identifier)
            if entry is None:  # pragma: no cover - deleted after the id query
                continue
            by_days = {
                days: stored.get(identifier, {}).get(days)
                or self._placeholder_window(
                    days,
                    settings=settings,
                    now=now_utc,
                    zone=zone,
                    observation=observation,
                    watermark=watermark,
                )
                for days in fetch_days
            }
            activity_state = self._activity_state(
                entry, list(by_days.values())
            )
            emerging = (
                entry.status == MemoryStatus.CANDIDATE.value
                and not self.thresholds_met(by_days[driving_days], settings)
            )
            items.append(
                _item_payload(
                    entry,
                    [by_days[days] for days in requested],
                    activity_state=activity_state,
                    emerging=emerging,
                )
            )
        return {
            "demands": items,
            "count": len(items),
            "limit": limit,
            "windows": list(requested),
            "status": status_value,
            "as_of": _stamp(now_utc),
            "time_zone": zone.name,
            "algorithm_version": DEMAND_ALGORITHM_VERSION,
            "settings_hash": settings.settings_hash,
            "backfill_status": MemoryBackfillStatus.NONE.value,
            "observation_started_at": _stamp_or_none(observation),
        }

    def thresholds_met(
        self, window: Mapping[str, Any] | DemandWindow, settings: MemorySettings
    ) -> bool:
        """Return whether one window clears the configured high-frequency bar.

        The caller passes the window selected by
        ``settings.high_frequency.window_days``; the decayed score, pin state and
        confirmation never participate.
        """

        if not isinstance(settings, MemorySettings):
            raise TypeError("settings must be MemorySettings")
        thresholds = settings.high_frequency
        return (
            _window_value(window, "qualified_count") >= thresholds.min_count
            and _window_value(window, "active_days")
            >= thresholds.min_active_days
            and _window_value(window, "distinct_sessions")
            >= thresholds.min_distinct_sessions
        )

    # ------------------------------------------------------------------
    # Window computation
    # ------------------------------------------------------------------
    def _compute_window(
        self,
        conn: sqlite3.Connection,
        *,
        intent: str,
        subject_hash: str,
        days: int,
        settings: MemorySettings,
        now: datetime,
        zone: MemoryTimeZone,
        observation: datetime | None,
        watermark: int,
    ) -> DemandWindow:
        start, end = window_bounds(now, days, zone)
        previous_start, previous_end = previous_window_bounds(now, days, zone)
        aggregate = conn.execute(
            _AGGREGATE_SQL,
            (
                intent,
                subject_hash,
                _OPEN_EVENT,
                _stamp(start),
                _stamp(end),
            ),
        ).fetchone()
        raw_count = int(aggregate["raw_event_count"]) if aggregate else 0
        qualified = (
            int(aggregate["qualified_count"]) if aggregate else 0
        )
        previous_row = conn.execute(
            _PREVIOUS_SQL,
            (
                intent,
                subject_hash,
                _OPEN_EVENT,
                _stamp(previous_start),
                _stamp(previous_end),
            ),
        ).fetchone()
        previous_count = (
            int(previous_row["qualified_count"]) if previous_row else 0
        )
        rows = conn.execute(
            _QUALIFIED_SQL,
            (intent, subject_hash, _OPEN_EVENT, _stamp(start), _stamp(end)),
        ).fetchall()
        instants: list[datetime] = []
        days_seen: set[date] = set()
        sessions: set[str] = set()
        half_life_days = settings.half_life_days
        score = 0.0
        for row in rows:
            occurred = parse_timestamp(row["occurred_at"], field="occurred_at")
            instants.append(occurred)
            days_seen.add(local_day(occurred, zone))
            session = row["session_id"]
            if session:
                sessions.add(str(session))
            age_days = max(0.0, (now - occurred).total_seconds() / 86400.0)
            score += 0.5 ** (age_days / half_life_days)
        coverage = MemoryWindowCoverage.FULL.value
        if observation is None or start < observation:
            coverage = MemoryWindowCoverage.PARTIAL.value
        elif start < now - timedelta(days=settings.event_retention_days):
            # Evidence older than the retention horizon may already be gone.
            coverage = MemoryWindowCoverage.PARTIAL.value
        return DemandWindow(
            window_days=days,
            raw_event_count=raw_count,
            qualified_count=qualified,
            active_days=len(days_seen),
            distinct_sessions=len(sessions),
            retained_window_first=instants[0] if instants else None,
            retained_window_last=instants[-1] if instants else None,
            previous_qualified_count=previous_count,
            delta=qualified - previous_count,
            decayed_score=score,
            half_life_days=half_life_days,
            window_start=start,
            window_end=end,
            time_zone=zone.name,
            as_of=now,
            observation_started_at=observation,
            backfill_status=MemoryBackfillStatus.NONE.value,
            window_coverage=coverage,
            algorithm_version=DEMAND_ALGORITHM_VERSION,
            event_watermark=watermark,
            settings_hash=settings.settings_hash,
        )

    def _placeholder_window(
        self,
        days: int,
        *,
        settings: MemorySettings,
        now: datetime,
        zone: MemoryTimeZone,
        observation: datetime | None,
        watermark: int,
    ) -> DemandWindow:
        start, end = window_bounds(now, days, zone)
        return DemandWindow(
            window_days=days,
            raw_event_count=0,
            qualified_count=0,
            active_days=0,
            distinct_sessions=0,
            retained_window_first=None,
            retained_window_last=None,
            previous_qualified_count=0,
            delta=0,
            decayed_score=0.0,
            half_life_days=settings.half_life_days,
            window_start=start,
            window_end=end,
            time_zone=zone.name,
            as_of=now,
            observation_started_at=observation,
            backfill_status=MemoryBackfillStatus.NONE.value,
            window_coverage=MemoryWindowCoverage.PARTIAL.value,
            algorithm_version=DEMAND_ALGORITHM_VERSION,
            event_watermark=watermark,
            settings_hash=settings.settings_hash,
            computed=False,
        )

    # ------------------------------------------------------------------
    # State machine
    # ------------------------------------------------------------------
    def _evaluate_transition(
        self,
        entry: EntrySnapshot,
        windows: Sequence[DemandWindow],
        *,
        settings: MemorySettings,
        suppressed: bool,
    ) -> tuple[str, str | None, str]:
        """Return ``(target_status, revision_reason, activity_state)``.

        Priority is fixed: suppression, reject, valid confirmation, threshold
        evaluation, then the 90-day archive.  ``pinned`` never promotes and only
        prevents the idle archive.
        """

        by_days = {window.window_days: window for window in windows}
        ninety = by_days[max(WINDOW_CHOICES)]
        driving = by_days[settings.high_frequency.window_days]
        status = entry.status
        if suppressed:
            return status, None, "suppressed"
        if status == MemoryStatus.REJECTED.value:
            return status, None, "rejected"
        if status == MemoryStatus.ARCHIVED.value:
            latest = ninety.retained_window_last
            if (
                not confirmation_is_valid(entry)
                and latest is not None
                and latest >= entry.updated_at
            ):
                # Only evidence that arrived after the archive revives the
                # projection, and it stays a candidate: a shadow rebuild must
                # not override a user's manual archive, and one event must not
                # jump straight back to a threshold-backed active.
                return MemoryStatus.CANDIDATE.value, REASON_REVIVE, "candidate"
            return status, None, "archived"
        if confirmation_is_valid(entry):
            idle = ninety.qualified_count == 0
            target = MemoryStatus.ACTIVE.value
            reason = None if status == target else REASON_PROMOTION
            return target, reason, ("stale" if idle else "confirmed_assertion")
        if ninety.qualified_count == 0:
            if entry.pinned:
                return status, None, "stale"
            return MemoryStatus.ARCHIVED.value, REASON_ARCHIVE, "archived"
        if self.thresholds_met(driving, settings):
            target = MemoryStatus.ACTIVE.value
            reason = None if status == target else REASON_PROMOTION
            return target, reason, "active"
        if status == MemoryStatus.ACTIVE.value:
            return MemoryStatus.CANDIDATE.value, REASON_DEMOTE, "candidate"
        return status, None, "candidate"

    def _activity_state(
        self,
        entry: EntrySnapshot,
        windows: Sequence[DemandWindow],
    ) -> str:
        """Derive the read-only ``activity_state`` label (never writes)."""

        by_days = {window.window_days: window for window in windows}
        ninety = by_days.get(max(WINDOW_CHOICES))
        idle = (
            ninety is not None
            and ninety.computed
            and ninety.qualified_count == 0
        )
        status = entry.status
        if status == MemoryStatus.REJECTED.value:
            return "rejected"
        if status == MemoryStatus.ARCHIVED.value:
            return "archived"
        if confirmation_is_valid(entry):
            return "stale" if idle else "confirmed_assertion"
        if idle:
            return "stale"
        if status == MemoryStatus.ACTIVE.value:
            return "active"
        return "candidate"

    def _touch_activity(
        self,
        conn: sqlite3.Connection,
        entry: EntrySnapshot,
        windows: Sequence[DemandWindow],
        *,
        now: datetime,
    ) -> None:
        """Forward-only ``last_activity_at``/``last_evidence_at`` refresh."""

        latest: datetime | None = None
        for window in windows:
            candidate = window.retained_window_last
            if candidate is not None and (latest is None or candidate > latest):
                latest = candidate
        if latest is None:
            return
        activity_forward = (
            entry.last_activity_at is None or latest > entry.last_activity_at
        )
        evidence_forward = (
            entry.last_evidence_at is None or latest > entry.last_evidence_at
        )
        if not (activity_forward or evidence_forward):
            return
        self._store.touch_statistics(
            conn,
            entry.id,
            last_activity_at=latest if activity_forward else None,
            last_evidence_at=latest if evidence_forward else None,
            now=now,
        )

    # ------------------------------------------------------------------
    # Suppression / evidence helpers
    # ------------------------------------------------------------------
    def _find_demand_entry(
        self, conn: sqlite3.Connection, intent: str, subject_hash: str
    ) -> EntrySnapshot | None:
        row = conn.execute(
            _ENTRY_LOOKUP_SQL, (intent, subject_hash)
        ).fetchone()
        if row is None:
            return None
        return self._store.get(conn, str(row["id"]))

    def _is_identity_suppressed(
        self,
        conn: sqlite3.Connection,
        *,
        intent: str | None,
        subject_json: str,
    ) -> bool:
        signature = self._signature(intent, subject_json)
        return suppression_exists(conn, signature) is not None

    def _is_entry_suppressed(
        self, conn: sqlite3.Connection, entry: EntrySnapshot
    ) -> bool:
        return self._is_identity_suppressed(
            conn, intent=entry.intent, subject_json=entry.subject_json
        )

    def _signature(self, intent: str | None, subject_json: str) -> str:
        directory = self._require_data_dir()
        signature, _key_id, _semantic = suppression_signature(
            directory,
            kind=MemoryKind.DEMAND.value,
            intent=intent,
            subject_json=subject_json,
            semantic_text=_semantic_text(intent, subject_json),
        )
        return signature

    def _require_data_dir(self) -> Path:
        if self._data_dir is None:
            raise MemorySuppressionKeyError(
                "the suppression signing key directory is unknown"
            )
        return self._data_dir

    def _evidence_security(
        self, conn: sqlite3.Connection, intent: str, subject_hash: str
    ) -> str:
        """Derived demands inherit the strictest level of their evidence."""

        row = conn.execute(
            _EVIDENCE_POLICY_SQL, (intent, subject_hash)
        ).fetchone()
        private_count = int(row["private_count"]) if row is not None else 0
        return (
            SecurityLevel.PRIVATE.value
            if private_count
            else SecurityLevel.NORMAL.value
        )

    @staticmethod
    def _event_watermark(conn: sqlite3.Connection) -> int:
        """Row-count watermark of ``memory_events`` (fixed, documented)."""

        row = conn.execute(
            "SELECT COUNT(*) AS total FROM memory_events"
        ).fetchone()
        return int(row["total"]) if row is not None else 0
