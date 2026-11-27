"""Real-time data composition: what the library is made of (design §6).

Metric one answers "what is my data made of" strictly from the authoritative
tables (``items`` / ``assets`` / ``sources``).  It never reads files, never
hashes objects, never touches the memory projection tables and never degrades
into one query per item: each dimension is computed by one or two batched
aggregate statements plus an independently computed total, so callers can run
everything inside one read snapshot (``Database.snapshot_read``).

Security is fail closed and applied *before* aggregation:

* the default range is ``items.deleted_at IS NULL`` and
  ``items.security_level IN ('normal','private')``; ``secret`` and unknown
  security values never enter a JOIN, a bucket, a count or an error message;
* ``audience='cloud'`` additionally requires ``cloud_policy='cloud_allowed'``
  and drops ``private`` because this service cannot prove a separate private
  cloud grant, so a caller cannot widen its own scope by passing ``cloud``;
* ``include_deleted`` only widens the deleted-item range; it never widens the
  security range;
* totals are recomputed from the same scope instead of summing buckets, and a
  bucket is only marked ``additive_item_count`` when its item counts provably
  partition the total.

Metric semantics follow design §6.2.  ``logical_bytes``/
``managed_logical_bytes``/``referenced_bytes`` are registered logical sizes,
never SQLite/WAL/cache/disk usage.  ``managed_unique_bytes`` de-duplicates
managed assets by ``sha256``; the same hash stored at two different sizes is an
integrity conflict, so the affected ``managed_unique_bytes`` becomes ``null``
and ``coverage`` reports a ``hash_size_conflict`` count instead of inventing a
total or picking one size.

Unknowns are explicit buckets, never silent zeros or guessed values: NULL,
empty strings, malformed tags and unknown enum values all land in the
``unknown`` bucket.  Those are classified values (the metrics of that bucket
are still exact), so they do not by themselves make ``coverage`` partial.
``coverage`` only turns ``partial`` when a measurement is genuinely unknowable
(``hash_size_conflict``), in which case that measurement is ``null``.

``as_of`` is the statistics watermark, not a ``timeBasis``: a live call
aggregates the current rows and echoes the watermark, it does not pretend to
reconstruct a past state.  Historical composition must be read from a ready
snapshot (``memory_snapshots``), never from this live service.
"""

from __future__ import annotations

import sqlite3
from dataclasses import dataclass
from datetime import datetime
from typing import Any, Callable, Mapping, Sequence

from ..domain.enums import (
    CloudPolicy,
    ItemType,
    SecurityLevel,
    SourceKind,
    StorageMode,
)
from ..domain.errors import ValidationError
from ..domain.memory import (
    COMPOSITION_ALGORITHM_VERSION,
    COMPOSITION_METRICS,
    MemoryAudience,
    MemoryCompositionDimension,
    MemoryCoverageState,
    coverage,
)
from ..domain.validation import UTC, ensure_utc, format_timestamp
from ..storage.database import Database
from .settings import MemorySettings, load_memory_settings
from .timezones import MemoryTimeZone

__all__ = [
    "ASSET_DIMENSIONS",
    "COMPOSITION_DIMENSIONS",
    "HASH_SIZE_CONFLICT",
    "MULTI_VALUE_DIMENSIONS",
    "SINGLE_VALUE_ITEM_DIMENSIONS",
    "SOURCE_DIMENSIONS",
    "SOURCE_NOT_APPLICABLE",
    "UNKNOWN_BUCKET",
    "CompositionService",
]

#: Bucket key for NULL, empty, missing and unknown dimension values.
UNKNOWN_BUCKET = "unknown"

#: Coverage reason code for one hash stored at two different sizes.
HASH_SIZE_CONFLICT = "hash_size_conflict"

#: Single-valued item dimensions: an item belongs to exactly one bucket, so
#: ``item_count`` is the only metric that may be additive (and only when the
#: buckets provably partition the total, ``unknown`` included).
SINGLE_VALUE_ITEM_DIMENSIONS: frozenset[MemoryCompositionDimension] = frozenset(
    {
        MemoryCompositionDimension.PRIMARY_TYPE,
        MemoryCompositionDimension.CATEGORY,
        MemoryCompositionDimension.SECURITY_LEVEL,
        MemoryCompositionDimension.CREATED_MONTH,
    }
)

#: Dimensions where one item/asset can appear in several buckets: bucket
#: measurements must never be summed into a total.
MULTI_VALUE_DIMENSIONS: frozenset[MemoryCompositionDimension] = frozenset(
    {
        MemoryCompositionDimension.TAG,
        MemoryCompositionDimension.SOURCE_KIND,
        MemoryCompositionDimension.SOURCE_APP,
        MemoryCompositionDimension.STORAGE_MODE,
        MemoryCompositionDimension.MIME_TYPE,
    }
)

#: Source dimensions: v4 has no asset -> source attribution, so asset/bytes
#: metrics are N/A rather than fabricated.
SOURCE_DIMENSIONS: frozenset[MemoryCompositionDimension] = frozenset(
    {
        MemoryCompositionDimension.SOURCE_KIND,
        MemoryCompositionDimension.SOURCE_APP,
    }
)

#: Dimensions that describe matching assets; ``item_count`` is the distinct
#: count of the items those assets belong to.
ASSET_DIMENSIONS: frozenset[MemoryCompositionDimension] = frozenset(
    {
        MemoryCompositionDimension.STORAGE_MODE,
        MemoryCompositionDimension.MIME_TYPE,
    }
)

COMPOSITION_DIMENSIONS: frozenset[MemoryCompositionDimension] = frozenset(
    MemoryCompositionDimension
)

#: Metrics that cannot be attributed to a source bucket (stable order).
SOURCE_NOT_APPLICABLE: tuple[str, ...] = (
    "asset_count",
    "inline_bytes",
    "logical_bytes",
    "managed_logical_bytes",
    "referenced_bytes",
    "managed_unique_bytes",
)

_ASSET_METRIC_NAMES: tuple[str, ...] = (
    "asset_count",
    "inline_bytes",
    "logical_bytes",
    "managed_logical_bytes",
    "referenced_bytes",
)

_TOTALS_SQL = (
    "SELECT COUNT(DISTINCT i.id) AS item_count, "
    "COUNT(DISTINCT a.id) AS asset_count, "
    "COALESCE(SUM(CASE WHEN a.storage_mode = 'inline' "
    "THEN a.size_bytes ELSE 0 END), 0) AS inline_bytes, "
    "COALESCE(SUM(a.size_bytes), 0) AS logical_bytes, "
    "COALESCE(SUM(CASE WHEN a.storage_mode = 'managed' "
    "THEN a.size_bytes ELSE 0 END), 0) AS managed_logical_bytes, "
    "COALESCE(SUM(CASE WHEN a.storage_mode = 'reference' "
    "THEN a.size_bytes ELSE 0 END), 0) AS referenced_bytes "
    "FROM items i LEFT JOIN assets a ON a.item_id = i.id WHERE {where}"
)

_MANAGED_TOTALS_SQL = (
    "SELECT COALESCE(SUM(CASE WHEN size_count > 1 THEN 1 ELSE 0 END), 0) "
    "AS conflict_count, "
    "COALESCE(SUM(CASE WHEN size_count = 1 THEN hash_size ELSE 0 END), 0) "
    "AS unique_bytes "
    "FROM ("
    "SELECT a.sha256 AS sha256, "
    "COUNT(DISTINCT a.size_bytes) AS size_count, "
    "MAX(a.size_bytes) AS hash_size "
    "FROM items i JOIN assets a ON a.item_id = i.id "
    "WHERE {where} AND a.storage_mode = 'managed' "
    "GROUP BY a.sha256)"
)


@dataclass(frozen=True, slots=True)
class _Scope:
    """Visibility, audience and range predicates shared by all statements."""

    clauses: tuple[str, ...]
    params: tuple[Any, ...]

    @property
    def where(self) -> str:
        return " AND ".join(self.clauses)


def _build_scope(
    *,
    audience: MemoryAudience,
    include_deleted: bool,
    from_time: datetime | None,
    to_time: datetime | None,
) -> _Scope:
    """Translate the request into bound, closed-world visibility predicates."""

    clauses: list[str] = []
    params: list[Any] = []
    if not include_deleted:
        clauses.append("i.deleted_at IS NULL")
    if audience is MemoryAudience.CLOUD:
        # Unknown cloud policy and private content fail closed: this service
        # has no cloud grant to prove, so it cannot justify sending them.
        clauses.append("i.security_level = ?")
        params.append(SecurityLevel.NORMAL.value)
        clauses.append("i.cloud_policy = ?")
        params.append(CloudPolicy.CLOUD_ALLOWED.value)
    else:
        # Whitelist, never ``<> 'secret'``: an unknown security value must be
        # excluded before it can influence any JOIN, bucket or count.
        clauses.append("i.security_level IN (?, ?)")
        params.extend(
            (SecurityLevel.NORMAL.value, SecurityLevel.PRIVATE.value)
        )
    if from_time is not None:
        clauses.append("i.created_at >= ?")
        params.append(format_timestamp(from_time))
    if to_time is not None:
        clauses.append("i.created_at < ?")
        params.append(format_timestamp(to_time))
    return _Scope(tuple(clauses), tuple(params))


def _text_key_sql(column: str, *, lowercase: bool = False) -> str:
    """Return a bucket-key expression that maps NULL/blank text to ``unknown``."""

    trimmed = f"TRIM({column})"
    if lowercase:
        trimmed = f"LOWER({trimmed})"
    return (
        f"CASE WHEN {trimmed} IS NULL OR {trimmed} = '' "
        f"THEN '{UNKNOWN_BUCKET}' ELSE {trimmed} END"
    )


def _enum_key_sql(
    column: str, values: Sequence[str]
) -> tuple[str, tuple[Any, ...]]:
    """Return a whitelist bucket-key expression plus its bound parameters.

    Unknown enum values (and NULL) fall into ``unknown``; every value is bound,
    so a stored value can never become SQL syntax.
    """

    normalized = f"LOWER(TRIM({column}))"
    placeholders = ", ".join("?" for _ in values)
    return (
        f"CASE WHEN {normalized} IN ({placeholders}) THEN {normalized} "
        f"ELSE '{UNKNOWN_BUCKET}' END",
        tuple(values),
    )


def _item_key_sql(
    dimension: MemoryCompositionDimension,
) -> tuple[str, tuple[Any, ...]]:
    if dimension is MemoryCompositionDimension.PRIMARY_TYPE:
        return _enum_key_sql(
            "i.primary_type", [member.value for member in ItemType]
        )
    if dimension is MemoryCompositionDimension.CATEGORY:
        return _text_key_sql("i.category"), ()
    if dimension is MemoryCompositionDimension.SECURITY_LEVEL:
        return _enum_key_sql(
            "i.security_level",
            [SecurityLevel.NORMAL.value, SecurityLevel.PRIVATE.value],
        )
    raise AssertionError(f"not a single-valued item dimension: {dimension}")


def _asset_key_sql(
    dimension: MemoryCompositionDimension,
) -> tuple[str, tuple[Any, ...]]:
    if dimension is MemoryCompositionDimension.STORAGE_MODE:
        return _enum_key_sql(
            "a.storage_mode", [member.value for member in StorageMode]
        )
    if dimension is MemoryCompositionDimension.MIME_TYPE:
        return _text_key_sql("a.mime_type", lowercase=True), ()
    raise AssertionError(f"not an asset dimension: {dimension}")


def _source_key_sql(
    dimension: MemoryCompositionDimension,
) -> tuple[str, tuple[Any, ...]]:
    if dimension is MemoryCompositionDimension.SOURCE_KIND:
        return _enum_key_sql(
            "s.kind", [member.value for member in SourceKind]
        )
    if dimension is MemoryCompositionDimension.SOURCE_APP:
        return _text_key_sql("s.source_app"), ()
    raise AssertionError(f"not a source dimension: {dimension}")


def _tag_map_cte(scope: _Scope) -> tuple[str, tuple[Any, ...]]:
    """Return ``WITH tag_map(item_id, bucket_key)`` for ``items.tags_json``.

    ``tags_json`` must be a JSON array.  Non-text elements, blank tags,
    malformed JSON and non-array JSON are all ``unknown``; items with no tags at
    all simply do not appear in a tag bucket (a tag dimension only lists tag
    values).
    """

    tag_expression = (
        "CASE WHEN j.type = 'text' "
        f"THEN COALESCE(NULLIF(TRIM(j.value), ''), '{UNKNOWN_BUCKET}') "
        f"ELSE '{UNKNOWN_BUCKET}' END"
    )
    is_tag_array = "json_valid(i.tags_json) AND json_type(i.tags_json) = 'array'"
    sql = (
        "WITH tag_map AS ("
        "SELECT DISTINCT item_id, bucket_key FROM ("
        f"SELECT i.id AS item_id, {tag_expression} AS bucket_key "
        "FROM items i JOIN json_each(CASE WHEN "
        f"{is_tag_array} THEN i.tags_json ELSE '[]' END) AS j "
        f"WHERE {scope.where} "
        "UNION ALL "
        f"SELECT i.id AS item_id, '{UNKNOWN_BUCKET}' AS bucket_key "
        f"FROM items i WHERE {scope.where} AND NOT ({is_tag_array})"
        ")) "
    )
    # The scoped predicate occurs twice (one branch per tag-storage shape).
    return sql, scope.params * 2


def _parse_stored_timestamp(value: Any) -> datetime | None:
    """Parse a stored timestamp leniently; unparsable values become ``unknown``."""

    if not isinstance(value, str) or not value.strip():
        return None
    try:
        parsed = datetime.fromisoformat(value.strip())
    except ValueError:
        return None
    if parsed.tzinfo is None or parsed.utcoffset() is None:
        return None
    return parsed.astimezone(UTC)


def _created_month_key(value: Any, time_zone: MemoryTimeZone) -> str:
    """Return the local ``YYYY-MM`` bucket of a stored UTC timestamp."""

    parsed = _parse_stored_timestamp(value)
    if parsed is None:
        return UNKNOWN_BUCKET
    local = parsed.astimezone(time_zone.zone)
    return f"{local.year:04d}-{local.month:02d}"


def _parse_sizes(value: Any) -> set[int]:
    """Parse the comma-separated sizes produced by ``GROUP_CONCAT``."""

    if value is None:
        return set()
    sizes: set[int] = set()
    for part in str(value).split(","):
        part = part.strip()
        if not part:
            continue
        try:
            sizes.add(int(part))
        except ValueError:
            continue
    return sizes


def _zero_metrics() -> dict[str, int]:
    """Return the six countable metrics of a fresh bucket."""

    return {
        "item_count": 0,
        "asset_count": 0,
        "inline_bytes": 0,
        "logical_bytes": 0,
        "managed_logical_bytes": 0,
        "referenced_bytes": 0,
    }


def _coverage_block(conflict_count: int) -> dict[str, Any]:
    """Return the shared coverage block for a composition result.

    ``unknown_count`` counts undeterminable hashes (the only source of
    indeterminacy here): every ``unknown`` *bucket* is an exact, classified
    value and therefore does not make the result partial.  The reason carries a
    count only -- never a hash, path, tag, secret bucket or content.
    """

    if conflict_count:
        return coverage(
            state=MemoryCoverageState.PARTIAL,
            unknown_count=conflict_count,
            reasons=[{"code": HASH_SIZE_CONFLICT, "count": conflict_count}],
        )
    return coverage(state=MemoryCoverageState.FULL)


def _resolve_time_zone(value: Any) -> MemoryTimeZone:
    if not isinstance(value, MemoryTimeZone):
        raise ValidationError(
            "time_zone must be a resolved MemoryTimeZone",
            field="time_zone",
            code="memory_invalid_query",
        )
    return value


def _resolve_audience(value: Any) -> MemoryAudience:
    return MemoryAudience.parse(value, field="audience")


def _resolve_bool(value: Any, *, field: str) -> bool:
    if not isinstance(value, bool):
        raise ValidationError(
            f"{field} must be a boolean",
            field=field,
            code="memory_invalid_query",
        )
    return value


def _optional_utc(value: Any, *, field: str) -> datetime | None:
    if value is None:
        return None
    return ensure_utc(value, field=field)


class CompositionService:
    """Composition aggregates over the authoritative core tables.

    The caller always supplies the connection so one request uses one
    consistent read snapshot; this service never opens its own connection and
    never writes.  ``settings_loader`` resolves the current settings so every
    result can be tied to the ``settings_hash`` that produced it.
    """

    def __init__(
        self,
        database: Database,
        *,
        settings_loader: Callable[
            [sqlite3.Connection], MemorySettings
        ] = load_memory_settings,
    ) -> None:
        if not isinstance(database, Database):
            raise TypeError("database must be a Database instance")
        if not callable(settings_loader):
            raise TypeError("settings_loader must be callable")
        # Kept for task wiring and future snapshot reads; aggregates always run
        # on the caller's connection so they share its read snapshot.
        self._database = database
        self._settings_loader = settings_loader

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------
    def totals(
        self,
        conn: sqlite3.Connection,
        *,
        as_of: datetime,
        time_zone: MemoryTimeZone,
        audience: str = "local",
        include_deleted: bool = False,
    ) -> dict[str, Any]:
        """Return the seven totals of the default (or deleted-inclusive) scope.

        This is exactly the ``totals`` block embedded in :meth:`composition`
        and :meth:`overview`.  Because it is a totals-only call it does not
        return the coverage envelope; use :meth:`composition` or
        :meth:`overview` when the caller needs ``coverage`` as well.
        """

        ensure_utc(as_of, field="as_of")
        _resolve_time_zone(time_zone)
        resolved_audience = _resolve_audience(audience)
        resolved_include_deleted = _resolve_bool(
            include_deleted, field="include_deleted"
        )
        scope = _build_scope(
            audience=resolved_audience,
            include_deleted=resolved_include_deleted,
            from_time=None,
            to_time=None,
        )
        block, _conflicts = self._totals_block(conn, scope)
        return block

    def composition(
        self,
        conn: sqlite3.Connection,
        *,
        dimension: str,
        as_of: datetime,
        time_zone: MemoryTimeZone,
        from_time: datetime | None = None,
        to_time: datetime | None = None,
        audience: str = "local",
        include_deleted: bool = False,
    ) -> dict[str, Any]:
        """Return every bucket of one dimension plus independent totals."""

        resolved_dimension = MemoryCompositionDimension.parse(
            dimension, field="dimension"
        )
        as_of_utc = ensure_utc(as_of, field="as_of")
        resolved_zone = _resolve_time_zone(time_zone)
        resolved_audience = _resolve_audience(audience)
        resolved_include_deleted = _resolve_bool(
            include_deleted, field="include_deleted"
        )
        start = _optional_utc(from_time, field="from_time")
        end = _optional_utc(to_time, field="to_time")
        if start is not None and end is not None and start > end:
            raise ValidationError(
                "from_time must not be after to_time",
                field="range",
                code="memory_invalid_query",
            )
        scope = _build_scope(
            audience=resolved_audience,
            include_deleted=resolved_include_deleted,
            from_time=start,
            to_time=end,
        )
        settings = self._settings_loader(conn)
        totals_block, conflicts = self._totals_block(conn, scope)
        buckets = self._dimension_buckets(
            conn,
            scope,
            resolved_dimension,
            resolved_zone,
            totals_block,
        )
        return {
            "dimension": resolved_dimension.value,
            "buckets": buckets,
            "totals": totals_block,
            "range": {
                "from": format_timestamp(start) if start is not None else None,
                "to": format_timestamp(end) if end is not None else None,
            },
            "as_of": format_timestamp(as_of_utc),
            "time_zone": resolved_zone.name,
            "algorithm_version": COMPOSITION_ALGORITHM_VERSION,
            "settings_hash": settings.settings_hash,
            "audience": resolved_audience.value,
            "coverage": _coverage_block(conflicts),
            "additive": False,
        }

    def overview(
        self,
        conn: sqlite3.Connection,
        *,
        as_of: datetime,
        time_zone: MemoryTimeZone,
        audience: str = "local",
    ) -> dict[str, Any]:
        """Return totals plus the two dashboard dimensions.

        Always the default active, non-secret scope: the overview deliberately
        has no ``include_deleted`` escape hatch, so a deleted/secret item can
        never leak into a dashboard summary by parameter mistake.
        """

        as_of_utc = ensure_utc(as_of, field="as_of")
        resolved_zone = _resolve_time_zone(time_zone)
        resolved_audience = _resolve_audience(audience)
        scope = _build_scope(
            audience=resolved_audience,
            include_deleted=False,
            from_time=None,
            to_time=None,
        )
        settings = self._settings_loader(conn)
        totals_block, conflicts = self._totals_block(conn, scope)
        by_primary_type = self._dimension_buckets(
            conn,
            scope,
            MemoryCompositionDimension.PRIMARY_TYPE,
            resolved_zone,
            totals_block,
        )
        by_storage_mode = self._dimension_buckets(
            conn,
            scope,
            MemoryCompositionDimension.STORAGE_MODE,
            resolved_zone,
            totals_block,
        )
        return {
            "totals": totals_block,
            "by_primary_type": by_primary_type,
            "by_storage_mode": by_storage_mode,
            "as_of": format_timestamp(as_of_utc),
            "time_zone": resolved_zone.name,
            "algorithm_version": COMPOSITION_ALGORITHM_VERSION,
            "settings_hash": settings.settings_hash,
            "audience": resolved_audience.value,
            "coverage": _coverage_block(conflicts),
        }

    # ------------------------------------------------------------------
    # Totals
    # ------------------------------------------------------------------
    def _totals_block(
        self, conn: sqlite3.Connection, scope: _Scope
    ) -> tuple[dict[str, Any], int]:
        row = conn.execute(
            _TOTALS_SQL.format(where=scope.where), scope.params
        ).fetchone()
        managed = conn.execute(
            _MANAGED_TOTALS_SQL.format(where=scope.where), scope.params
        ).fetchone()
        totals: dict[str, Any] = {}
        for name in COMPOSITION_METRICS:
            if name == "managed_unique_bytes":
                continue
            totals[name] = int(row[name]) if row is not None else 0
        conflicts = (
            int(managed["conflict_count"]) if managed is not None else 0
        )
        unique_bytes = int(managed["unique_bytes"]) if managed is not None else 0
        # One conflicting hash makes the whole-scope unique total unknowable:
        # never pick a size, never treat unknown as zero.
        totals["managed_unique_bytes"] = None if conflicts else unique_bytes
        totals["additive"] = False
        totals["not_applicable"] = []
        return totals, conflicts

    # ------------------------------------------------------------------
    # Dimensions
    # ------------------------------------------------------------------
    def _dimension_buckets(
        self,
        conn: sqlite3.Connection,
        scope: _Scope,
        dimension: MemoryCompositionDimension,
        time_zone: MemoryTimeZone,
        totals_block: Mapping[str, Any],
    ) -> list[dict[str, Any]]:
        unique: Mapping[str, int | None] = {}
        if dimension is MemoryCompositionDimension.CREATED_MONTH:
            metrics, unique = self._created_month_dimension(
                conn, scope, time_zone
            )
        elif dimension in SINGLE_VALUE_ITEM_DIMENSIONS:
            metrics, unique = self._item_dimension(conn, scope, dimension)
        elif dimension is MemoryCompositionDimension.TAG:
            metrics, unique = self._tag_dimension(conn, scope)
        elif dimension in SOURCE_DIMENSIONS:
            metrics = self._source_dimension(conn, scope, dimension)
        elif dimension in ASSET_DIMENSIONS:
            metrics, unique = self._asset_dimension(conn, scope, dimension)
        else:  # pragma: no cover - the enum is exhaustive
            raise AssertionError(f"unsupported dimension: {dimension}")
        # Single-valued item dimensions partition the items, so their item
        # counts are additive only when the buckets really do add up to the
        # independently computed total (the unknown bucket included).
        additive_item_count = dimension in SINGLE_VALUE_ITEM_DIMENSIONS and (
            sum(int(values["item_count"]) for values in metrics.values())
            == int(totals_block["item_count"])
        )
        return self._bucket_list(
            dimension=dimension,
            metrics=metrics,
            unique_bytes=unique,
            additive_item_count=additive_item_count,
        )

    def _item_dimension(
        self,
        conn: sqlite3.Connection,
        scope: _Scope,
        dimension: MemoryCompositionDimension,
    ) -> tuple[dict[str, dict[str, int]], dict[str, int | None]]:
        key_sql, key_params = _item_key_sql(dimension)
        return self._aggregate_dimension(
            conn,
            from_sql="items i LEFT JOIN assets a ON a.item_id = i.id",
            item_id_sql="i.id",
            key_sql=key_sql,
            key_params=key_params,
            where_sql=f" WHERE {scope.where}",
            where_params=scope.params,
        )

    def _asset_dimension(
        self,
        conn: sqlite3.Connection,
        scope: _Scope,
        dimension: MemoryCompositionDimension,
    ) -> tuple[dict[str, dict[str, int]], dict[str, int | None]]:
        key_sql, key_params = _asset_key_sql(dimension)
        return self._aggregate_dimension(
            conn,
            from_sql="items i JOIN assets a ON a.item_id = i.id",
            item_id_sql="i.id",
            key_sql=key_sql,
            key_params=key_params,
            where_sql=f" WHERE {scope.where}",
            where_params=scope.params,
        )

    def _tag_dimension(
        self,
        conn: sqlite3.Connection,
        scope: _Scope,
    ) -> tuple[dict[str, dict[str, int]], dict[str, int | None]]:
        cte_sql, cte_params = _tag_map_cte(scope)
        return self._aggregate_dimension(
            conn,
            cte_sql=cte_sql,
            cte_params=cte_params,
            from_sql="tag_map t LEFT JOIN assets a ON a.item_id = t.item_id",
            item_id_sql="t.item_id",
            key_sql="t.bucket_key",
            # tag_map is already scoped; no second visibility predicate here.
            where_sql="",
            where_params=(),
        )

    def _aggregate_dimension(
        self,
        conn: sqlite3.Connection,
        *,
        from_sql: str,
        item_id_sql: str,
        key_sql: str,
        key_params: tuple[Any, ...] = (),
        where_sql: str,
        where_params: tuple[Any, ...],
        cte_sql: str = "",
        cte_params: tuple[Any, ...] = (),
    ) -> tuple[dict[str, dict[str, int]], dict[str, int | None]]:
        """Run the two batched aggregates of one asset-capable dimension.

        Statement one counts items/assets and sums the registered sizes;
        statement two de-duplicates managed assets by hash inside each bucket
        and flags buckets where one hash has two different sizes.  No statement
        is issued per item or per asset.
        """

        params = cte_params + key_params + where_params
        base_sql = cte_sql + (
            f"SELECT {key_sql} AS bucket_key, "
            f"COUNT(DISTINCT {item_id_sql}) AS item_count, "
            "COUNT(DISTINCT a.id) AS asset_count, "
            "COALESCE(SUM(CASE WHEN a.storage_mode = 'inline' "
            "THEN a.size_bytes ELSE 0 END), 0) AS inline_bytes, "
            "COALESCE(SUM(a.size_bytes), 0) AS logical_bytes, "
            "COALESCE(SUM(CASE WHEN a.storage_mode = 'managed' "
            "THEN a.size_bytes ELSE 0 END), 0) AS managed_logical_bytes, "
            "COALESCE(SUM(CASE WHEN a.storage_mode = 'reference' "
            "THEN a.size_bytes ELSE 0 END), 0) AS referenced_bytes "
            f"FROM {from_sql}{where_sql} GROUP BY bucket_key"
        )
        metrics: dict[str, dict[str, int]] = {}
        for row in conn.execute(base_sql, params).fetchall():
            key = str(row["bucket_key"])
            metrics[key] = {
                "item_count": int(row["item_count"]),
                "asset_count": int(row["asset_count"]),
                "inline_bytes": int(row["inline_bytes"]),
                "logical_bytes": int(row["logical_bytes"]),
                "managed_logical_bytes": int(row["managed_logical_bytes"]),
                "referenced_bytes": int(row["referenced_bytes"]),
            }
        managed_where = (
            f"{where_sql} AND a.storage_mode = 'managed'"
            if where_sql
            else " WHERE a.storage_mode = 'managed'"
        )
        managed_sql = cte_sql + (
            "SELECT bucket_key, "
            "COALESCE(SUM(CASE WHEN size_count > 1 THEN 1 ELSE 0 END), 0) "
            "AS conflict_count, "
            "COALESCE(SUM(CASE WHEN size_count = 1 THEN hash_size ELSE 0 END), 0) "
            "AS unique_bytes "
            "FROM ("
            f"SELECT {key_sql} AS bucket_key, a.sha256 AS sha256, "
            "COUNT(DISTINCT a.size_bytes) AS size_count, "
            "MAX(a.size_bytes) AS hash_size "
            f"FROM {from_sql}{managed_where} "
            "GROUP BY bucket_key, a.sha256)"
            " GROUP BY bucket_key"
        )
        # A bucket without managed assets has a known unique total of zero.
        unique: dict[str, int | None] = {key: 0 for key in metrics}
        for row in conn.execute(managed_sql, params).fetchall():
            key = str(row["bucket_key"])
            conflicts = int(row["conflict_count"])
            unique[key] = None if conflicts else int(row["unique_bytes"])
        return metrics, unique

    def _source_dimension(
        self,
        conn: sqlite3.Connection,
        scope: _Scope,
        dimension: MemoryCompositionDimension,
    ) -> dict[str, dict[str, int]]:
        key_sql, key_params = _source_key_sql(dimension)
        sql = (
            f"SELECT {key_sql} AS bucket_key, "
            "COUNT(DISTINCT s.item_id) AS item_count, "
            "COUNT(DISTINCT s.id) AS source_count "
            "FROM items i JOIN sources s ON s.item_id = i.id "
            f"WHERE {scope.where} GROUP BY bucket_key"
        )
        rows = conn.execute(sql, key_params + scope.params).fetchall()
        return {
            str(row["bucket_key"]): {
                "item_count": int(row["item_count"]),
                "source_count": int(row["source_count"]),
            }
            for row in rows
        }

    def _created_month_dimension(
        self,
        conn: sqlite3.Connection,
        scope: _Scope,
        time_zone: MemoryTimeZone,
    ) -> tuple[dict[str, dict[str, int]], dict[str, int | None]]:
        """Aggregate ``created_month`` locally.

        SQLite does not know IANA time zones, so the item -> local month map is
        computed once in Python from a single scoped item statement and the
        asset metrics come from two per-item *grouped* statements.  Still a
        fixed number of statements: no per-item round trip.
        """

        item_rows = conn.execute(
            "SELECT i.id AS item_id, i.created_at AS created_at FROM items i "
            f"WHERE {scope.where}",
            scope.params,
        ).fetchall()
        asset_rows = conn.execute(
            "SELECT i.id AS item_id, COUNT(DISTINCT a.id) AS asset_count, "
            "COALESCE(SUM(CASE WHEN a.storage_mode = 'inline' "
            "THEN a.size_bytes ELSE 0 END), 0) AS inline_bytes, "
            "COALESCE(SUM(a.size_bytes), 0) AS logical_bytes, "
            "COALESCE(SUM(CASE WHEN a.storage_mode = 'managed' "
            "THEN a.size_bytes ELSE 0 END), 0) AS managed_logical_bytes, "
            "COALESCE(SUM(CASE WHEN a.storage_mode = 'reference' "
            "THEN a.size_bytes ELSE 0 END), 0) AS referenced_bytes "
            "FROM items i JOIN assets a ON a.item_id = i.id "
            f"WHERE {scope.where} GROUP BY i.id",
            scope.params,
        ).fetchall()
        managed_rows = conn.execute(
            "SELECT i.id AS item_id, a.sha256 AS sha256, "
            "GROUP_CONCAT(DISTINCT a.size_bytes) AS sizes "
            "FROM items i JOIN assets a ON a.item_id = i.id "
            f"WHERE {scope.where} AND a.storage_mode = 'managed' "
            "GROUP BY i.id, a.sha256",
            scope.params,
        ).fetchall()

        metrics: dict[str, dict[str, int]] = {}
        month_by_item: dict[str, str] = {}
        for row in item_rows:
            item_id = str(row["item_id"])
            key = _created_month_key(row["created_at"], time_zone)
            month_by_item[item_id] = key
            bucket = metrics.setdefault(key, _zero_metrics())
            bucket["item_count"] += 1
        for row in asset_rows:
            item_id = str(row["item_id"])
            bucket = metrics[month_by_item[item_id]]
            for name in _ASSET_METRIC_NAMES:
                bucket[name] += int(row[name])
        sizes_by_bucket: dict[str, dict[str, set[int]]] = {
            key: {} for key in metrics
        }
        for row in managed_rows:
            item_id = str(row["item_id"])
            hashes = sizes_by_bucket[month_by_item[item_id]]
            hashes.setdefault(str(row["sha256"]), set()).update(
                _parse_sizes(row["sizes"])
            )
        unique: dict[str, int | None] = {}
        for key, hashes in sizes_by_bucket.items():
            if any(len(sizes) > 1 for sizes in hashes.values()):
                unique[key] = None
            else:
                unique[key] = sum(
                    next(iter(sizes), 0) for sizes in hashes.values()
                )
        return metrics, unique

    # ------------------------------------------------------------------
    # DTO assembly
    # ------------------------------------------------------------------
    def _bucket_list(
        self,
        *,
        dimension: MemoryCompositionDimension,
        metrics: Mapping[str, Mapping[str, int]],
        unique_bytes: Mapping[str, int | None],
        additive_item_count: bool,
    ) -> list[dict[str, Any]]:
        not_applicable = (
            list(SOURCE_NOT_APPLICABLE) if dimension in SOURCE_DIMENSIONS else []
        )
        buckets: list[dict[str, Any]] = []
        for key, values in metrics.items():
            bucket: dict[str, Any] = {
                "key": key,
                "item_count": int(values.get("item_count", 0)),
            }
            if "source_count" in values:
                bucket["source_count"] = int(values["source_count"])
            for name in COMPOSITION_METRICS:
                if name == "item_count":
                    continue
                if name in not_applicable:
                    # No asset -> source attribution exists: report N/A, never
                    # a fabricated zero.
                    bucket[name] = None
                elif name == "managed_unique_bytes":
                    bucket[name] = unique_bytes.get(key, 0)
                else:
                    bucket[name] = int(values.get(name, 0))
            bucket["additive"] = False
            bucket["additive_item_count"] = additive_item_count
            bucket["not_applicable"] = list(not_applicable)
            buckets.append(bucket)
        # Stable, presentation-friendly order: biggest item counts first, then
        # the bucket key so two runs over the same data never reorder.
        buckets.sort(
            key=lambda item: (-int(item["item_count"]), str(item["key"]))
        )
        return buckets
