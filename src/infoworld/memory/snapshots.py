"""Day/month memory snapshots, the atomic ready switch, and retention cleanup.

A snapshot is one persisted, permission-scoped aggregate (composition,
completeness or the combined overview) for the left-closed window
``[period_start, period_end)`` ending at ``as_of``.  The rules implemented here
come from the persistent-memory design (§5.7, §9.3, §13.3):

* :meth:`SnapshotStore.begin` always inserts a *fresh* ``building`` row, so a
  shadow rebuild can never overwrite the row a reader is still using;
* :meth:`SnapshotStore.mark_ready` is the only way a row becomes readable and it
  runs inside one savepoint: the previous ``ready`` row for the same key is
  first demoted to ``stale`` (``coverage.state=partial`` + reason
  ``superseded``) and only then does the new row become ``ready``.  The partial
  unique index ``uq_memory_snapshots_ready`` guarantees a key can never expose
  two readable rows, so a half-built or superseded payload is unreadable;
* :meth:`SnapshotStore.mark_failed` never rewrites an existing payload: the new
  row is ``failed`` with a stable error code in ``coverage``, and the previous
  readable row is demoted to ``stale`` + partial so :meth:`SnapshotStore.find_ready`
  stops answering with it while :meth:`SnapshotStore.find_latest` can still show
  it *with its explicit state*;
* :meth:`SnapshotStore.find_ready` matches **every** key column (kind,
  granularity, scope, audience, settings hash, algorithm version, permission
  epoch, and optionally period/as-of) and never falls back to a ``stale`` row: a
  result produced under other settings, another audience or an older permission
  epoch is not an answer to the current question.

``payload_json``/``coverage_json``/``scope_json``/``source_watermark`` are JSON
text inside SQLite; every DTO returned from this module decodes them into
objects.  Payloads hold aggregates only (counts, breakdowns, rates) -- never
content, raw queries, absolute paths or behaviour logs.
"""

from __future__ import annotations

import itertools
import json
import sqlite3
import uuid
from contextlib import contextmanager
from datetime import date, datetime, time, timedelta
from typing import Any, Iterator, Mapping, Sequence

from ..domain.errors import (
    InfoWorldError,
    MemoryError,
    MemorySnapshotNotFoundError,
    StorageError,
    ValidationError,
)
from ..domain.memory import (
    SNAPSHOT_ALGORITHM_VERSION,
    MemoryAudience,
    MemoryCoverageState,
    MemoryGranularity,
    MemorySnapshotKind,
    MemorySnapshotState,
    canonical_json,
    coverage as _coverage,
    sha256_hex,
)
from ..domain.validation import (
    coerce_sha256,
    coerce_uuid,
    ensure_utc,
    format_timestamp,
    parse_timestamp,
)
from ..storage.database import Database
from ..storage.index import ACTIVE_GENERATION_KEY
from ..storage.vectors import EMBEDDING_ACTIVE_KEY
from .outbox import MemoryOutbox
from .permissions import permission_epoch as read_permission_epoch
from .settings import MemorySettings
from .timezones import (
    MemoryTimeZone,
    local_day,
    local_to_utc,
    resolve_time_zone,
    utc_subtract_days,
)

__all__ = [
    "MAX_SNAPSHOT_PAYLOAD_BYTES",
    "SNAPSHOT_BUILD_FAILED",
    "SUPERSEDED_REASON",
    "SnapshotStore",
    "memory_row_counts",
    "snapshot_to_dict",
]

#: Hard cap on one stored ``payload_json`` (design §13.3: bounded DTOs).
MAX_SNAPSHOT_PAYLOAD_BYTES = 262_144

#: Stable error code surfaced when an overview build fails unexpectedly.
SNAPSHOT_BUILD_FAILED = "memory_snapshot_build_failed"

#: Fallback error code written into the failed row's coverage reasons.
_FALLBACK_ERROR_CODE = "snapshot_build_failed"

#: Reason recorded when a newer ready row replaces an older one.
SUPERSEDED_REASON = "superseded"

_SNAPSHOT_COLUMNS = (
    "id, snapshot_kind, granularity, scope_json, scope_hash, period_start, "
    "period_end, as_of, time_zone, state, payload_json, algorithm_version, "
    "source_watermark, settings_hash, permission_epoch, audience, coverage_json, "
    "created_at, completed_at, stale_at"
)

_COUNTED_TABLES: tuple[tuple[str, str], ...] = (
    ("entries", "memory_entries"),
    ("events", "memory_events"),
    ("suppressions", "memory_suppressions"),
    ("demands", "memory_demands"),
)

_RETENTABLE_STATES = (
    MemorySnapshotState.READY.value,
    MemorySnapshotState.STALE.value,
    MemorySnapshotState.FAILED.value,
)

_savepoints = itertools.count(1)


# ---------------------------------------------------------------------------
# Small validators / serialisers
# ---------------------------------------------------------------------------


def _enum(value: Any, enum_type: type, *, field: str) -> str:
    return enum_type.parse(value, field=field).value


def _text(value: Any, *, field: str, minimum: int = 1, maximum: int) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip()
    if not minimum <= len(cleaned) <= maximum:
        raise ValidationError(
            f"{field} must be {minimum}-{maximum} characters", field=field
        )
    return cleaned


def _algorithm_version(value: Any) -> str:
    cleaned = _text(value, field="algorithm_version", maximum=64)
    if not all(char.isalnum() or char in "_.:-" for char in cleaned):
        raise ValidationError(
            "algorithm_version must be a stable identifier",
            field="algorithm_version",
        )
    return cleaned


def _settings_hash(value: Any) -> str:
    return _text(value, field="settings_hash", minimum=8, maximum=80)


def _non_negative_int(value: Any, *, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{field} must be an integer", field=field)
    if value < 0:
        raise ValidationError(f"{field} must be non-negative", field=field)
    return value


def _stable_code(value: Any, *, field: str) -> str:
    """Validate a stable coverage reason code (``^[A-Za-z][A-Za-z0-9_]{0,63}$``)."""

    if (
        not isinstance(value, str)
        or not 1 <= len(value) <= 64
        or not value[0].isalpha()
        or not all(char.isalnum() or char == "_" for char in value)
    ):
        raise ValidationError(
            f"{field} must be a stable identifier", field=field
        )
    return value


def _is_stable_code(value: Any) -> bool:
    return (
        isinstance(value, str)
        and 1 <= len(value) <= 64
        and value[0].isalpha()
        and all(char.isalnum() or char == "_" for char in value)
    )


def _json_object(value: Any, *, field: str) -> dict[str, Any]:
    if value is None:
        return {}
    if not isinstance(value, Mapping):
        raise ValidationError(f"{field} must be an object", field=field)
    copied = dict(value)
    canonical_json(copied)  # raises ValidationError when not JSON-serialisable
    return copied


def _json_text(value: Any, *, field: str, maximum: int | None = None) -> str:
    encoded = canonical_json(_json_object(value, field=field))
    if maximum is not None and len(encoded) > maximum:
        raise ValidationError(
            f"{field} is larger than the {maximum}-character limit", field=field
        )
    return encoded


def _scope_payload(scope: Any) -> tuple[str, str]:
    encoded = canonical_json(_json_object(scope, field="scope"))
    return encoded, sha256_hex(encoded)


def _decode_json(text: Any) -> Any:
    """Decode a stored JSON column, degrading to ``{}`` on corruption.

    Every one of these columns is written by this module through
    ``canonical_json``; a decode failure therefore means the database was
    edited externally.  Returning an empty object keeps ``memory_status``
    usable instead of letting one damaged row break every diagnostic.
    """

    if text is None:
        return {}
    if isinstance(text, (dict, list)):
        return text
    try:
        decoded = json.loads(str(text))
    except (TypeError, ValueError):
        return {}
    return decoded if decoded is not None else {}


def _coverage_object(value: Any) -> dict[str, Any]:
    """Normalise a caller-supplied coverage block through the domain helper."""

    if value is None:
        return _coverage()
    if isinstance(value, MemoryCoverageState):
        return _coverage(state=value)
    if not isinstance(value, Mapping):
        raise ValidationError("coverage must be an object", field="coverage")
    return _coverage(
        state=value.get("state", MemoryCoverageState.FULL.value),
        unknown_count=value.get("unknown_count", 0),
        stale=value.get("stale", False),
        reasons=value.get("reasons") or (),
    )


def _read_coverage(text: Any) -> tuple[bool, int, dict[str, int]]:
    """Tolerantly read ``(stale, unknown_count, reasons)`` from stored JSON."""

    decoded = _decode_json(text)
    block = decoded if isinstance(decoded, Mapping) else {}
    raw_unknown = block.get("unknown_count")
    unknown = (
        raw_unknown
        if isinstance(raw_unknown, int)
        and not isinstance(raw_unknown, bool)
        and raw_unknown >= 0
        else 0
    )
    reasons: dict[str, int] = {}
    raw_reasons = block.get("reasons")
    if isinstance(raw_reasons, (list, tuple)):
        for reason in raw_reasons:
            if not isinstance(reason, Mapping):
                continue
            code = reason.get("code")
            if not _is_stable_code(code):
                continue
            count = reason.get("count", 1)
            if isinstance(count, bool) or not isinstance(count, int) or count < 0:
                count = 1
            reasons[str(code)] = max(reasons.get(str(code), 0), int(count))
    return block.get("stale") is True, unknown, reasons


def _stale_coverage_text(text: Any, reason_code: str) -> str:
    """Demote a coverage block: partial + stale + one extra stable reason."""

    _stale, unknown, reasons = _read_coverage(text)
    reasons.setdefault(reason_code, 1)
    return canonical_json(
        _coverage(
            state=MemoryCoverageState.PARTIAL,
            unknown_count=unknown,
            stale=True,
            reasons=[
                {"code": code, "count": count}
                for code, count in sorted(reasons.items())
            ],
        )
    )


def _merge_coverage(payloads: Sequence[Any]) -> dict[str, Any]:
    """Union the coverage of the aggregates a snapshot is built from.

    A snapshot is complete only when every aggregate inside it is complete, so
    partial inputs make the snapshot partial while their reason codes are kept
    (counts summed per code).  Malformed input is reported as
    ``invalid_coverage`` instead of making the build fail.
    """

    unknown = 0
    partial = False
    stale = False
    reasons: dict[str, int] = {}
    for payload in payloads:
        block = payload.get("coverage") if isinstance(payload, Mapping) else None
        if not isinstance(block, Mapping):
            continue
        try:
            normalised = _coverage_object(block)
        except ValidationError:
            partial = True
            reasons["invalid_coverage"] = max(reasons.get("invalid_coverage", 0), 1)
            continue
        unknown += int(normalised["unknown_count"])
        partial = partial or normalised["state"] == MemoryCoverageState.PARTIAL.value
        stale = stale or bool(normalised["stale"])
        for reason in normalised["reasons"]:
            code = str(reason["code"])
            reasons[code] = reasons.get(code, 0) + int(reason["count"])
    return _coverage(
        state=(
            MemoryCoverageState.PARTIAL if partial else MemoryCoverageState.FULL
        ),
        unknown_count=unknown,
        stale=stale,
        reasons=[
            {"code": code, "count": count} for code, count in sorted(reasons.items())
        ],
    )


def _optional_timestamp(value: Any, *, field: str) -> str | None:
    if value is None:
        return None
    if isinstance(value, str):
        return format_timestamp(parse_timestamp(value, field=field))
    if isinstance(value, datetime):
        return format_timestamp(ensure_utc(value, field=field))
    raise ValidationError(f"{field} must be a datetime", field=field)


def _resolve_zone(
    value: Any, *, now: datetime | None = None, field: str = "time_zone"
) -> MemoryTimeZone:
    if isinstance(value, MemoryTimeZone):
        return value
    if value is None:
        return resolve_time_zone(None, now=now)
    if isinstance(value, str):
        return resolve_time_zone(value, now=now)
    raise ValidationError(f"{field} must be 'system' or an IANA zone", field=field)


def _require_settings(settings: Any) -> MemorySettings:
    if not isinstance(settings, MemorySettings):
        raise ValidationError(
            "settings must be MemorySettings", field="settings"
        )
    return settings


def _error_code(exc: BaseException) -> str:
    code = getattr(exc, "code", None)
    return code if _is_stable_code(code) else _FALLBACK_ERROR_CODE


# ---------------------------------------------------------------------------
# DTO
# ---------------------------------------------------------------------------


def snapshot_to_dict(row: sqlite3.Row) -> dict[str, Any]:
    """Return the public snapshot DTO (JSON columns decoded into objects)."""

    return {
        "snapshot_id": str(row["id"]),
        "snapshot_kind": str(row["snapshot_kind"]),
        "granularity": str(row["granularity"]),
        "state": str(row["state"]),
        "read_mode": "snapshot",
        "scope": _decode_json(row["scope_json"]),
        "scope_hash": str(row["scope_hash"]),
        "period_start": str(row["period_start"]),
        "period_end": str(row["period_end"]),
        "as_of": str(row["as_of"]),
        "time_zone": str(row["time_zone"]),
        "audience": str(row["audience"]),
        "algorithm_version": str(row["algorithm_version"]),
        "settings_hash": str(row["settings_hash"]),
        "permission_epoch": int(row["permission_epoch"]),
        "source_watermark": _decode_json(row["source_watermark"]),
        "coverage": _decode_json(row["coverage_json"]),
        "payload": _decode_json(row["payload_json"]),
        "created_at": str(row["created_at"]),
        "completed_at": row["completed_at"],
        "stale_at": row["stale_at"],
    }


def memory_row_counts(conn: sqlite3.Connection) -> dict[str, int]:
    """Return row counts of the semantic memory tables (aggregates only)."""

    counts: dict[str, int] = {}
    for key, table in _COUNTED_TABLES:
        row = conn.execute(f"SELECT COUNT(*) AS total FROM {table}").fetchone()
        counts[key] = int(row["total"]) if row is not None else 0
    return counts


def _overview_counts(
    conn: sqlite3.Connection, value: Mapping[str, int] | None
) -> dict[str, int]:
    """Merge caller-provided row counts over the ones read from ``conn``."""

    merged = memory_row_counts(conn)
    if value is None:
        return merged
    if not isinstance(value, Mapping):
        raise ValidationError("counts must be an object", field="counts")
    for key, raw in value.items():
        if not isinstance(key, str) or not key.strip():
            raise ValidationError("counts keys must be text", field="counts")
        name = _text(key, field="counts", maximum=40)
        merged[name] = _non_negative_int(raw, field=f"counts.{name}")
    return merged


def _metadata_generation(conn: sqlite3.Connection, key: str) -> int | None:
    row = conn.execute(
        "SELECT value FROM app_metadata WHERE key = ?", (key,)
    ).fetchone()
    if row is None:
        return None
    try:
        value = int(str(row["value"]).strip())
    except (TypeError, ValueError):
        return None
    return value if value > 0 else None


def _subtract_months(
    instant: datetime, months: int, zone: MemoryTimeZone
) -> datetime:
    """Return the local first day of the month ``months`` months before."""

    local = ensure_utc(instant, field="now").astimezone(zone.zone)
    index = local.year * 12 + (local.month - 1) - months
    year, month = divmod(index, 12)
    if year < 1:  # pragma: no cover - settings cap the retention at 120 months
        year, month = 1, 0
    first_day = date(year, month + 1, 1)
    return local_to_utc(datetime.combine(first_day, time(0, 0)), zone)


# ---------------------------------------------------------------------------
# Store
# ---------------------------------------------------------------------------


class SnapshotStore:
    """Persist, switch and read day/month memory snapshots."""

    def __init__(
        self, database: Database, *, outbox: MemoryOutbox | None = None
    ) -> None:
        self.database = database
        self.outbox = outbox if outbox is not None else MemoryOutbox()

    # ------------------------------------------------------------------
    # Transaction helper
    # ------------------------------------------------------------------
    @contextmanager
    def _atomic(self, conn: sqlite3.Connection) -> Iterator[None]:
        """Run several statements as one unit on ``conn``.

        The caller normally owns the transaction (``Database.transaction()``);
        wrapping the work in a savepoint additionally makes the ready switch
        atomic -- and fully rolled back on failure -- when a caller passes a
        shared connection outside an explicit transaction.
        """

        name = f"memory_snapshot_sp_{next(_savepoints)}"
        try:
            conn.execute(f"SAVEPOINT {name}")
        except sqlite3.Error as exc:
            raise StorageError(
                "failed to start the memory snapshot transaction"
            ) from exc
        try:
            yield
        except BaseException:
            try:
                conn.execute(f"ROLLBACK TO SAVEPOINT {name}")
                conn.execute(f"RELEASE SAVEPOINT {name}")
            except sqlite3.Error:  # pragma: no cover - defensive
                pass
            raise
        try:
            conn.execute(f"RELEASE SAVEPOINT {name}")
        except sqlite3.Error as exc:  # pragma: no cover - defensive
            raise StorageError(
                "failed to commit the memory snapshot transaction"
            ) from exc

    # ------------------------------------------------------------------
    # Write
    # ------------------------------------------------------------------
    def begin(
        self,
        conn: sqlite3.Connection,
        *,
        kind: str,
        granularity: str,
        period_start: datetime,
        period_end: datetime,
        as_of: datetime,
        time_zone: str | MemoryTimeZone,
        scope: Mapping[str, Any] | None,
        settings: MemorySettings,
        audience: str = "local",
        permission_epoch: int = 0,
        source_watermark: Mapping[str, Any] | None = None,
        algorithm_version: str,
        payload: Mapping[str, Any] | None = None,
        coverage: Mapping[str, Any] | None = None,
        now: datetime,
    ) -> str:
        """Insert one ``building`` row and return its id.

        A building row is never readable: it becomes readable only through
        :meth:`mark_ready`.
        """

        kind_value = _enum(kind, MemorySnapshotKind, field="kind")
        granularity_value = _enum(
            granularity, MemoryGranularity, field="granularity"
        )
        audience_value = _enum(audience, MemoryAudience, field="audience")
        zone = _resolve_zone(time_zone)
        stamp = format_timestamp(ensure_utc(now, field="now"))
        start = format_timestamp(ensure_utc(period_start, field="period_start"))
        end = format_timestamp(ensure_utc(period_end, field="period_end"))
        if start >= end:
            raise ValidationError(
                "period_start must be earlier than period_end",
                field="period_start",
            )
        as_of_text = format_timestamp(ensure_utc(as_of, field="as_of"))
        epoch = _non_negative_int(permission_epoch, field="permission_epoch")
        configured = _require_settings(settings)
        version = _algorithm_version(algorithm_version)
        scope_text, scope_digest = _scope_payload(scope)
        watermark_text = _json_text(source_watermark, field="source_watermark")
        payload_text = _json_text(
            payload, field="payload", maximum=MAX_SNAPSHOT_PAYLOAD_BYTES
        )
        coverage_text = canonical_json(_coverage_object(coverage))
        snapshot_id = str(uuid.uuid4())

        with self._atomic(conn):
            conn.execute(
                "INSERT INTO memory_snapshots("
                "id, snapshot_kind, granularity, scope_json, scope_hash, "
                "period_start, period_end, as_of, time_zone, state, payload_json, "
                "algorithm_version, source_watermark, settings_hash, "
                "permission_epoch, audience, coverage_json, created_at, "
                "completed_at, stale_at) VALUES ("
                "?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL)",
                (
                    snapshot_id,
                    kind_value,
                    granularity_value,
                    scope_text,
                    scope_digest,
                    start,
                    end,
                    as_of_text,
                    zone.name,
                    MemorySnapshotState.BUILDING.value,
                    payload_text,
                    version,
                    watermark_text,
                    configured.settings_hash,
                    epoch,
                    audience_value,
                    coverage_text,
                    stamp,
                ),
            )
        return snapshot_id

    def mark_ready(
        self,
        conn: sqlite3.Connection,
        snapshot_id: str,
        *,
        payload: Mapping[str, Any] | None = None,
        coverage: Mapping[str, Any] | None = None,
        now: datetime,
    ) -> dict[str, Any]:
        """Atomically publish one snapshot as the readable row for its key.

        ``payload``/``coverage`` default to what :meth:`begin` stored, so a
        builder may write the result at either step.  The previous ``ready`` row
        for the same key is demoted *before* this row is switched, inside one
        savepoint, and the payload of the demoted row is left untouched.
        """

        stamp = format_timestamp(ensure_utc(now, field="now"))
        row = self._require_row(conn, snapshot_id)
        if str(row["state"]) == MemorySnapshotState.READY.value:
            return snapshot_to_dict(row)
        if str(row["state"]) == MemorySnapshotState.FAILED.value:
            raise ValidationError(
                "a failed snapshot cannot be published as ready",
                field="snapshot_id",
            )

        payload_text = (
            _json_text(payload, field="payload", maximum=MAX_SNAPSHOT_PAYLOAD_BYTES)
            if payload is not None
            else str(row["payload_json"])
        )
        coverage_text = (
            canonical_json(_coverage_object(coverage))
            if coverage is not None
            else str(row["coverage_json"])
        )

        with self._atomic(conn):
            for previous in self._previous_ready(conn, row):
                conn.execute(
                    "UPDATE memory_snapshots SET state = ?, stale_at = ?, "
                    "coverage_json = ? WHERE id = ? AND state = ?",
                    (
                        MemorySnapshotState.STALE.value,
                        stamp,
                        _stale_coverage_text(
                            previous["coverage_json"], SUPERSEDED_REASON
                        ),
                        str(previous["id"]),
                        MemorySnapshotState.READY.value,
                    ),
                )
            cursor = conn.execute(
                "UPDATE memory_snapshots SET state = ?, payload_json = ?, "
                "coverage_json = ?, completed_at = ?, stale_at = NULL "
                "WHERE id = ? AND state <> ?",
                (
                    MemorySnapshotState.READY.value,
                    payload_text,
                    coverage_text,
                    stamp,
                    str(row["id"]),
                    MemorySnapshotState.READY.value,
                ),
            )
            if cursor.rowcount == 0:  # pragma: no cover - row vanished
                raise MemorySnapshotNotFoundError(
                    "memory snapshot not found",
                    details={"snapshot_id": str(row["id"])},
                )
        return snapshot_to_dict(self._require_row(conn, snapshot_id))

    def mark_failed(
        self,
        conn: sqlite3.Connection,
        snapshot_id: str,
        *,
        error_code: str,
        now: datetime,
    ) -> dict[str, Any]:
        """Fail one build while keeping the previous readable payload intact.

        The failed row carries the stable ``error_code`` as its only coverage
        reason.  Any ``ready`` row for the same key is demoted to ``stale`` +
        partial (payload untouched) so it is never mistaken for a current,
        caught-up result.
        """

        code = _stable_code(error_code, field="error_code")
        stamp = format_timestamp(ensure_utc(now, field="now"))
        row = self._require_row(conn, snapshot_id)
        if str(row["state"]) == MemorySnapshotState.READY.value:
            raise ValidationError(
                "a ready snapshot cannot be marked failed", field="snapshot_id"
            )
        failed_coverage = canonical_json(
            _coverage(
                state=MemoryCoverageState.PARTIAL,
                reasons=[{"code": code, "count": 1}],
            )
        )
        with self._atomic(conn):
            conn.execute(
                "UPDATE memory_snapshots SET state = ?, coverage_json = ?, "
                "completed_at = NULL WHERE id = ?",
                (
                    MemorySnapshotState.FAILED.value,
                    failed_coverage,
                    str(row["id"]),
                ),
            )
            for previous in self._previous_ready(conn, row):
                conn.execute(
                    "UPDATE memory_snapshots SET state = ?, stale_at = ?, "
                    "coverage_json = ? WHERE id = ? AND state = ?",
                    (
                        MemorySnapshotState.STALE.value,
                        stamp,
                        _stale_coverage_text(previous["coverage_json"], code),
                        str(previous["id"]),
                        MemorySnapshotState.READY.value,
                    ),
                )
        return snapshot_to_dict(self._require_row(conn, snapshot_id))

    def mark_stale(
        self,
        conn: sqlite3.Connection,
        *,
        scope_hash: str | None = None,
        kind: str | None = None,
        reason_code: str = "invalidated",
        now: datetime,
    ) -> int:
        """Demote every matching ``ready`` row to ``stale`` + partial.

        Without a ``scope_hash``/``kind`` filter every readable snapshot is
        invalidated (the right response to a forgetting request or a security
        tightening).  Payloads are preserved; the return value is the number of
        demoted rows.
        """

        code = _stable_code(reason_code, field="reason_code")
        stamp = format_timestamp(ensure_utc(now, field="now"))
        clauses = [f"state = '{MemorySnapshotState.READY.value}'"]
        params: list[Any] = []
        if scope_hash is not None:
            clauses.append("scope_hash = ?")
            params.append(coerce_sha256(scope_hash, field="scope_hash"))
        if kind is not None:
            clauses.append("snapshot_kind = ?")
            params.append(_enum(kind, MemorySnapshotKind, field="kind"))
        query = (
            "SELECT id, coverage_json FROM memory_snapshots WHERE "
            + " AND ".join(clauses)
        )
        with self._atomic(conn):
            rows = conn.execute(query, params).fetchall()
            for row in rows:
                conn.execute(
                    "UPDATE memory_snapshots SET state = ?, stale_at = ?, "
                    "coverage_json = ? WHERE id = ? AND state = ?",
                    (
                        MemorySnapshotState.STALE.value,
                        stamp,
                        _stale_coverage_text(row["coverage_json"], code),
                        str(row["id"]),
                        MemorySnapshotState.READY.value,
                    ),
                )
        return len(rows)

    # ------------------------------------------------------------------
    # Read
    # ------------------------------------------------------------------
    def find_ready(
        self,
        conn: sqlite3.Connection,
        *,
        kind: str,
        granularity: str,
        scope_hash: str,
        audience: str,
        settings_hash: str,
        algorithm_version: str,
        permission_epoch: int,
        period_start: datetime | str | None = None,
        as_of: datetime | str | None = None,
        limit: int = 1,
    ) -> dict[str, Any] | None:
        """Return the newest ``ready`` row for the full key, or ``None``.

        Every argument is part of the key: a row produced under another
        settings hash, permission epoch, audience or algorithm version is never
        substituted, and a ``stale``/``failed``/``building`` row is never
        returned as current.
        """

        clauses = [
            f"state = '{MemorySnapshotState.READY.value}'",
            "snapshot_kind = ?",
            "granularity = ?",
            "scope_hash = ?",
            "audience = ?",
            "settings_hash = ?",
            "algorithm_version = ?",
            "permission_epoch = ?",
        ]
        params: list[Any] = [
            _enum(kind, MemorySnapshotKind, field="kind"),
            _enum(granularity, MemoryGranularity, field="granularity"),
            coerce_sha256(scope_hash, field="scope_hash"),
            _enum(audience, MemoryAudience, field="audience"),
            _settings_hash(settings_hash),
            _algorithm_version(algorithm_version),
            _non_negative_int(permission_epoch, field="permission_epoch"),
        ]
        start = _optional_timestamp(period_start, field="period_start")
        if start is not None:
            clauses.append("period_start = ?")
            params.append(start)
        stamp = _optional_timestamp(as_of, field="as_of")
        if stamp is not None:
            clauses.append("as_of = ?")
            params.append(stamp)
        params.append(self._limit(limit))
        query = (
            f"SELECT {_SNAPSHOT_COLUMNS} FROM memory_snapshots WHERE "
            + " AND ".join(clauses)
            + " ORDER BY as_of DESC, created_at DESC, rowid DESC LIMIT ?"
        )
        row = conn.execute(query, params).fetchone()
        return snapshot_to_dict(row) if row is not None else None

    def find_latest(
        self,
        conn: sqlite3.Connection,
        *,
        kind: str,
        granularity: str,
        scope_hash: str,
        audience: str,
        limit: int = 1,
    ) -> list[dict[str, Any]]:
        """Return the newest rows for a scope in **any** state.

        This is the "show the user the last result and say it is stale" read
        path: the explicit ``state``/``coverage`` on each row tells the caller
        whether it is still current.
        """

        params: list[Any] = [
            _enum(kind, MemorySnapshotKind, field="kind"),
            _enum(granularity, MemoryGranularity, field="granularity"),
            coerce_sha256(scope_hash, field="scope_hash"),
            _enum(audience, MemoryAudience, field="audience"),
            self._limit(limit),
        ]
        rows = conn.execute(
            f"SELECT {_SNAPSHOT_COLUMNS} FROM memory_snapshots "
            "WHERE snapshot_kind = ? AND granularity = ? AND scope_hash = ? "
            "AND audience = ? "
            "ORDER BY as_of DESC, created_at DESC, rowid DESC LIMIT ?",
            params,
        ).fetchall()
        return [snapshot_to_dict(row) for row in rows]

    def latest(
        self,
        conn: sqlite3.Connection,
        *,
        kind: str | None = None,
        limit: int = 10,
    ) -> list[dict[str, Any]]:
        """Return the most recent snapshots of one kind (or all kinds)."""

        params: list[Any] = []
        clause = ""
        if kind is not None:
            clause = "WHERE snapshot_kind = ? "
            params.append(_enum(kind, MemorySnapshotKind, field="kind"))
        params.append(self._limit(limit, maximum=100))
        rows = conn.execute(
            f"SELECT {_SNAPSHOT_COLUMNS} FROM memory_snapshots {clause}"
            "ORDER BY as_of DESC, created_at DESC, rowid DESC LIMIT ?",
            params,
        ).fetchall()
        return [snapshot_to_dict(row) for row in rows]

    # ------------------------------------------------------------------
    # Overview build
    # ------------------------------------------------------------------
    def build_overview_snapshot(
        self,
        conn: sqlite3.Connection,
        *,
        composition_overview: Mapping[str, Any] | None = None,
        completeness_payload: Mapping[str, Any] | None = None,
        demands_payload: Mapping[str, Any] | None = None,
        settings: MemorySettings,
        now: datetime,
        granularity: str = "day",
        time_zone: str | MemoryTimeZone | None = None,
        audience: str = "local",
        permission_epoch: int | None = None,
        scope: Mapping[str, Any] | None = None,
        algorithm_version: str = SNAPSHOT_ALGORITHM_VERSION,
        counts: Mapping[str, int] | None = None,
        composition: Mapping[str, Any] | None = None,
        completeness: Mapping[str, Any] | None = None,
        demands: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Assemble, publish and return one overview snapshot.

        The caller passes the **already computed** aggregates (this service
        never imports the composition/completeness/demand modules and never
        opens its own connection); the payload is ``{"composition",
        "completeness", "demands", "counts"}``.  ``conn`` must be a writable
        connection (``Database.transaction()``): the aggregates are read on a
        consistent read snapshot by the caller, and the result is written and
        published here.

        ``composition``/``completeness``/``demands`` are accepted as aliases for
        ``composition_overview``/``completeness_payload``/``demands_payload`` so
        either spelling of the contract works.  ``counts`` may carry the row
        counts the caller already read from its consistent snapshot; missing
        keys are filled from ``conn``.

        Any failure marks the fresh row ``failed`` with a stable code and is
        re-raised: an ``InfoWorldError`` with its own code, otherwise a
        :class:`~infoworld.domain.errors.MemoryError` carrying
        ``memory_snapshot_build_failed``.  Persisting the failed marker requires
        the caller to commit the transaction it passed (the row is written on
        ``conn``, never on a second connection).
        """

        stamp = ensure_utc(now, field="now")
        publication = _require_settings(settings)
        granularity_value = _enum(
            granularity, MemoryGranularity, field="granularity"
        )
        audience_value = _enum(audience, MemoryAudience, field="audience")
        zone = _resolve_zone(
            time_zone if time_zone is not None else publication.time_zone,
            now=stamp,
        )
        epoch = (
            read_permission_epoch(conn)
            if permission_epoch is None
            else _non_negative_int(permission_epoch, field="permission_epoch")
        )
        version = _algorithm_version(algorithm_version)

        composition_value = (
            composition_overview if composition_overview is not None else composition
        )
        completeness_value = (
            completeness_payload
            if completeness_payload is not None
            else completeness
        )
        demands_value = demands_payload if demands_payload is not None else demands
        if composition_value is None:
            raise ValidationError(
                "a composition overview payload is required",
                field="composition_overview",
            )
        if completeness_value is None:
            raise ValidationError(
                "a completeness payload is required",
                field="completeness_payload",
            )
        if demands_value is None:
            raise ValidationError(
                "a demand payload is required", field="demands_payload"
            )

        period_start, period_end = self._period_bounds(
            stamp, granularity_value, zone
        )
        payload = {
            "composition": _json_object(
                composition_value, field="composition_overview"
            ),
            "completeness": _json_object(
                completeness_value, field="completeness_payload"
            ),
            "demands": _json_object(demands_value, field="demands_payload"),
            "counts": _overview_counts(conn, counts),
        }
        coverage_block = _merge_coverage(
            [payload["composition"], payload["completeness"], payload["demands"]]
        )

        snapshot_id: str | None = None
        try:
            snapshot_id = self.begin(
                conn,
                kind=MemorySnapshotKind.OVERVIEW.value,
                granularity=granularity_value,
                period_start=period_start,
                period_end=period_end,
                as_of=stamp,
                time_zone=zone,
                scope=scope,
                settings=publication,
                audience=audience_value,
                permission_epoch=epoch,
                source_watermark=self.source_watermark(conn),
                algorithm_version=version,
                payload=payload,
                coverage=coverage_block,
                now=stamp,
            )
            return self.mark_ready(conn, snapshot_id, now=stamp)
        except Exception as exc:
            if snapshot_id is not None:
                try:
                    self.mark_failed(
                        conn, snapshot_id, error_code=_error_code(exc), now=stamp
                    )
                except Exception:  # noqa: BLE001 - never mask the real failure
                    pass
            if isinstance(exc, InfoWorldError):
                raise
            raise MemoryError(
                "failed to build the memory overview snapshot",
                code=SNAPSHOT_BUILD_FAILED,
                details={"error_code": _error_code(exc)},
            ) from exc

    def source_watermark(self, conn: sqlite3.Connection) -> dict[str, Any]:
        """Return the durable watermark a snapshot is declared complete for.

        ``outbox_sequence`` is the current change-feed head; the index and
        embedding generations are read from the ``app_metadata`` keys that
        :mod:`infoworld.storage.index` and :mod:`infoworld.storage.vectors`
        own (``None`` when they were never recorded).
        """

        stats = self.outbox.stats(conn)
        return {
            "outbox_sequence": int(stats["head_sequence"]),
            "index_generation": _metadata_generation(conn, ACTIVE_GENERATION_KEY),
            "embedding_generation": _metadata_generation(
                conn, EMBEDDING_ACTIVE_KEY
            ),
        }

    # ------------------------------------------------------------------
    # Retention
    # ------------------------------------------------------------------
    def cleanup(
        self,
        conn: sqlite3.Connection,
        *,
        settings: MemorySettings,
        now: datetime,
    ) -> int:
        """Delete expired day/month snapshots and return how many went away.

        Only ``ready``/``stale``/``failed`` rows whose window ended before the
        retention boundary are removed; ``building`` rows belong to a live
        build and entries, revisions, evidence, suppressions, events, demands,
        audit rows and outbox rows are never touched here.
        """

        publication = _require_settings(settings)
        stamp = ensure_utc(now, field="now")
        zone = resolve_time_zone(publication.time_zone, now=stamp)
        day_boundary = format_timestamp(
            utc_subtract_days(stamp, publication.daily_snapshot_retention_days, zone)
        )
        month_boundary = format_timestamp(
            _subtract_months(stamp, publication.monthly_snapshot_retention_months, zone)
        )
        states = ", ".join(f"'{state}'" for state in _RETENTABLE_STATES)
        removed = 0
        with self._atomic(conn):
            for granularity, boundary in (
                (MemoryGranularity.DAY.value, day_boundary),
                (MemoryGranularity.MONTH.value, month_boundary),
            ):
                cursor = conn.execute(
                    "DELETE FROM memory_snapshots WHERE granularity = ? "
                    f"AND state IN ({states}) AND period_end < ?",
                    (granularity, boundary),
                )
                removed += int(cursor.rowcount)
        return removed

    # ------------------------------------------------------------------
    # Internal helpers
    # ------------------------------------------------------------------
    @staticmethod
    def _limit(value: Any, *, maximum: int = 100) -> int:
        if isinstance(value, bool) or not isinstance(value, int):
            raise ValidationError("limit must be an integer", field="limit")
        if not 1 <= value <= maximum:
            raise ValidationError(
                f"limit must be between 1 and {maximum}", field="limit"
            )
        return value

    def _require_row(
        self, conn: sqlite3.Connection, snapshot_id: str
    ) -> sqlite3.Row:
        canonical = coerce_uuid(snapshot_id, field="snapshot_id")
        row = conn.execute(
            f"SELECT {_SNAPSHOT_COLUMNS} FROM memory_snapshots WHERE id = ?",
            (canonical,),
        ).fetchone()
        if row is None:
            raise MemorySnapshotNotFoundError(
                "memory snapshot not found",
                details={"snapshot_id": canonical},
            )
        return row

    def _previous_ready(
        self, conn: sqlite3.Connection, row: sqlite3.Row
    ) -> list[sqlite3.Row]:
        """Return the other ``ready`` rows sharing ``row``'s unique key."""

        return conn.execute(
            "SELECT id, coverage_json FROM memory_snapshots "
            "WHERE state = ? AND id <> ? AND scope_hash = ? "
            "AND snapshot_kind = ? AND granularity = ? AND period_start = ? "
            "AND period_end = ? AND as_of = ? AND algorithm_version = ? "
            "AND settings_hash = ? AND permission_epoch = ? AND audience = ?",
            (
                MemorySnapshotState.READY.value,
                str(row["id"]),
                str(row["scope_hash"]),
                str(row["snapshot_kind"]),
                str(row["granularity"]),
                str(row["period_start"]),
                str(row["period_end"]),
                str(row["as_of"]),
                str(row["algorithm_version"]),
                str(row["settings_hash"]),
                int(row["permission_epoch"]),
                str(row["audience"]),
            ),
        ).fetchall()

    @staticmethod
    def _period_bounds(
        now: datetime, granularity: str, zone: MemoryTimeZone
    ) -> tuple[datetime, datetime]:
        """Return the local day/month window that contains ``now``."""

        today = local_day(now, zone)
        if granularity == MemoryGranularity.DAY.value:
            start_day = today
            end_day = today + timedelta(days=1)
        else:
            start_day = date(today.year, today.month, 1)
            end_day = date(
                today.year + (today.month // 12), (today.month % 12) + 1, 1
            )
        return (
            local_to_utc(datetime.combine(start_day, time(0, 0)), zone),
            local_to_utc(datetime.combine(end_day, time(0, 0)), zone),
        )
