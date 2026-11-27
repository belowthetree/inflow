"""Metric 2: processing / availability completeness (design §7).

The metric answers one question: *can the data that is stored right now be
verified, parsed, classified and retrieved?*  Its base unit is
``current item × capability``:

``source_persisted`` · ``canonical_text`` · ``classification`` · ``fts`` ·
``vector``

Each unit is one of the six fixed states
``succeeded | pending | failed | unsupported | unknown | not_applicable`` and is
mapped independently:

* only the ``items.current_revision`` document, the *active* index generation's
  chunks and the *active* embedding generation's vectors may produce
  ``succeeded``; a historical revision or an older generation never masks a
  current failure;
* each capability binds its own job ``(job_type, item_id, revision,
  index_generation, embedding_generation)``, so a newer ``embed_document``
  success cannot hide a failed ``parse_document``;
* a job only ever supplies *status evidence*; a product that is missing makes
  the unit ``failed`` even when the job says ``succeeded``;
* ``source_persisted`` only reads the latest recorded
  ``memory_integrity_checks`` row — it never probes a path or hashes an object
  while the dashboard is open.

The aggregate is a micro-aggregation of units (not an average of per-item
percentages):

```text
applicable_count   = succeeded + pending + failed + unsupported
known_success_rate = applicable_count > 0 ? succeeded / applicable_count : null
complete           = applicable_count > 0 and succeeded == applicable_count
                     and unknown == 0
```

``unknown`` never enters the denominator but forces ``coverage.state=partial``
and a reason entry, so "100%" can never be shown without the unknowns that
qualify it.  ``metadata_coverage`` and the two unrelated completion rates are
reported as explicit ``null``/``no_schema`` because no type schema exists yet;
empty tags are never penalised.
"""

from __future__ import annotations

import re
import sqlite3
from dataclasses import dataclass
from datetime import datetime, timedelta
from typing import Any, Mapping, Sequence

from ..classification import CATEGORIES
from ..domain.errors import ValidationError
from ..domain.memory import (
    COMPLETENESS_ALGORITHM_VERSION,
    MemoryAudience,
    MemoryCapability,
    MemoryCoverageState,
    MemoryExpectation,
    MemoryUnitState,
    coverage as coverage_payload,
)
from ..domain.validation import coerce_uuid, ensure_utc, format_timestamp
from ..rag.embeddings import build_embedding_provider
from ..rag.settings import load_rag_settings
from ..storage.database import Database
from ..storage.index import ACTIVE_GENERATION_KEY
from ..storage.vectors import EMBEDDING_ACTIVE_KEY
from .integrity import latest_checks
from .settings import MemorySettings, load_memory_settings
from .timezones import MemoryTimeZone

__all__ = [
    "CompletenessService",
    "DEFAULT_ITEM_LIMIT",
    "MAX_ITEM_LIMIT",
]

DEFAULT_ITEM_LIMIT = 200
MAX_ITEM_LIMIT = 1000

_CAPABILITIES: tuple[str, ...] = tuple(
    capability.value for capability in MemoryCapability
)
_UNIT_STATES: tuple[str, ...] = tuple(state.value for state in MemoryUnitState)
_APPLICABLE_STATES: tuple[str, ...] = (
    MemoryUnitState.SUCCEEDED.value,
    MemoryUnitState.PENDING.value,
    MemoryUnitState.FAILED.value,
    MemoryUnitState.UNSUPPORTED.value,
)

_SUCCEEDED = MemoryUnitState.SUCCEEDED.value
_PENDING = MemoryUnitState.PENDING.value
_FAILED = MemoryUnitState.FAILED.value
_UNSUPPORTED = MemoryUnitState.UNSUPPORTED.value
_UNKNOWN = MemoryUnitState.UNKNOWN.value
_NOT_APPLICABLE = MemoryUnitState.NOT_APPLICABLE.value

_PARSE_JOB = "parse_document"
_EMBED_JOB = "embed_document"
_CAPABILITY_JOB_TYPES = frozenset({_PARSE_JOB, _EMBED_JOB})
_ACTIVE_JOB_STATUSES = frozenset({"queued", "running", "retry_wait"})
_CANCELLED_JOB_STATUS = "cancelled"
_FAILED_JOB_STATUS = "failed"
_SUCCEEDED_JOB_STATUS = "succeeded"
_BUILDING = "building"
#: Parser error codes that mean "no parser can ever process this item".
_UNSUPPORTED_FORMAT_CODES = frozenset(
    {"unsupported_format", "parser_dependency_missing"}
)
_REASON_CODE = re.compile(r"^[A-Za-z][A-Za-z0-9_]{0,63}$")
_NO_SCHEMA_METADATA = {
    "score": None,
    "applicable_required_fields": 0,
    "present_required_fields": 0,
    "state": "no_schema",
}


# ---------------------------------------------------------------------------
# Internal aggregates
# ---------------------------------------------------------------------------
@dataclass(frozen=True, slots=True)
class _Item:
    id: str
    primary_type: str
    category: str | None
    current_revision: int


@dataclass(frozen=True, slots=True)
class _GenerationState:
    """The active derived-data pointers plus provider availability."""

    index_generation: int = 0
    index_status: str | None = None
    shadow_index_building: bool = False
    embedding_generation: int = 0
    embedding_status: str | None = None
    embedding_index_generation: int = 0
    shadow_embedding_building: bool = False
    embedding_available: bool = False

    @property
    def vector_applicable(self) -> bool:
        """Whether the vector capability is expected at all.

        A generation that exists but whose provider became unavailable still
        counts as applicable: the design forbids using ``not_applicable`` to
        hide a broken vector index.
        """

        return self.embedding_available or self.embedding_generation > 0


@dataclass(frozen=True, slots=True)
class _JobEvidence:
    job_id: str
    status: str
    error_code: str | None
    revision: int | None
    created_at: str
    updated_at: str


@dataclass(frozen=True, slots=True)
class _AssetSummary:
    asset_count: int = 0
    external: int = 0
    reference: int = 0
    missing_object_key: int = 0
    unknown_mode: int = 0


@dataclass(frozen=True, slots=True)
class _ItemData:
    document_exists: bool = False
    document_has_text: bool = False
    document_chars: int = 0
    fts_present: bool = False
    assets: _AssetSummary = _AssetSummary()
    has_source: bool = False
    chunks_total: int = 0
    chunks_embedded: int = 0
    check: Mapping[str, Any] | None = None
    parse_job: _JobEvidence | None = None
    embed_job: _JobEvidence | None = None


@dataclass(frozen=True, slots=True)
class _UnitResult:
    state: str
    detail: dict[str, Any]


# ---------------------------------------------------------------------------
# Service
# ---------------------------------------------------------------------------
class CompletenessService:
    """Compute metric 2 on one consistent read connection."""

    def __init__(
        self,
        database: Database,
        *,
        settings_loader: Any = load_memory_settings,
    ) -> None:
        if not isinstance(database, Database):
            raise TypeError("database must be a Database")
        if not callable(settings_loader):
            raise TypeError("settings_loader must be callable")
        self._db = database
        self._settings_loader = settings_loader

    @property
    def database(self) -> Database:
        return self._db

    def completeness(
        self,
        conn: sqlite3.Connection,
        *,
        as_of: datetime,
        time_zone: MemoryTimeZone,
        audience: str = "local",
        expectation: str = "semantic",
        limit: int = DEFAULT_ITEM_LIMIT,
        include_items: bool = True,
        expectations: Mapping[str, str] | None = None,
    ) -> dict[str, Any]:
        """Return the completeness aggregate over every in-scope item.

        ``limit`` only bounds the returned ``items`` details; every count,
        rate and ``complete_*`` value always covers all in-scope items.
        ``expectations`` is an optional per-item override (no per-item
        expectation is stored in schema v5 yet), defaulting to ``expectation``.
        """

        if not isinstance(conn, sqlite3.Connection):
            raise TypeError("conn must be a sqlite3 connection")
        resolved_as_of = ensure_utc(as_of, field="as_of")
        if not isinstance(time_zone, MemoryTimeZone):
            raise TypeError("time_zone must be a MemoryTimeZone")
        resolved_audience = MemoryAudience.parse(audience, field="audience")
        resolved_expectation = MemoryExpectation.parse(
            expectation, field="expectation"
        )
        item_limit = _item_limit(limit)
        if not isinstance(include_items, bool):
            raise ValidationError(
                "include_items must be a boolean", field="include_items"
            )
        overrides = _expectation_overrides(expectations)
        settings = self._settings_loader(conn)
        if not isinstance(settings, MemorySettings):
            raise TypeError("settings_loader must return MemorySettings")

        scope_clause = _scope_clause(resolved_audience.value)
        items = _load_items(conn, scope_clause)
        generations = _load_generations(conn)
        data = _load_item_data(conn, items, scope_clause, generations)

        counts = {state: 0 for state in _UNIT_STATES}
        reasons: dict[str, int] = {}
        stale = False
        eligible_items = 0
        complete_items = 0
        details: list[dict[str, Any]] = []
        max_age = timedelta(days=settings.integrity_check_max_age_days)

        for item in items:
            item_expectation = overrides.get(item.id, resolved_expectation.value)
            units, unit_details, unknown_count, complete, eligible = (
                _evaluate_item(
                    item,
                    data[item.id],
                    generations,
                    expectation=item_expectation,
                    as_of=resolved_as_of,
                    max_age=max_age,
                )
            )
            for state in units.values():
                counts[state] += 1
            if eligible:
                eligible_items += 1
            if complete:
                complete_items += 1
            for capability, state in units.items():
                if state != _UNKNOWN:
                    continue
                code = _reason_code(unit_details[capability].get("reason"))
                reasons[code] = reasons.get(code, 0) + 1
            if unit_details["source_persisted"].get("freshness") == "stale_check":
                stale = True
            if include_items and len(details) < item_limit:
                details.append(
                    {
                        "item_id": item.id,
                        "primary_type": item.primary_type,
                        "expectation": item_expectation,
                        "units": dict(units),
                        "unit_details": unit_details,
                        "item_complete": complete,
                        "unknown_count": unknown_count,
                    }
                )

        applicable_count = sum(counts[state] for state in _APPLICABLE_STATES)
        known_success_rate = (
            None
            if applicable_count == 0
            else round(counts[_SUCCEEDED] / applicable_count, 6)
        )
        complete = (
            applicable_count > 0
            and counts[_SUCCEEDED] == applicable_count
            and counts[_UNKNOWN] == 0
        )
        if applicable_count == 0:
            completion_state = "not_applicable"
        elif complete:
            completion_state = "complete"
        else:
            completion_state = "incomplete"
        coverage_state = (
            MemoryCoverageState.PARTIAL
            if counts[_UNKNOWN] > 0
            else MemoryCoverageState.FULL
        )
        return {
            "units": {state: counts[state] for state in _UNIT_STATES},
            "applicable_count": applicable_count,
            "known_success_rate": known_success_rate,
            "complete": complete,
            "completion_state": completion_state,
            "complete_item_count": complete_items,
            "eligible_item_count": eligible_items,
            "metadata_coverage": dict(_NO_SCHEMA_METADATA),
            "business_plan_completion": None,
            "expected_completion": None,
            "items": details,
            "as_of": format_timestamp(resolved_as_of),
            "time_zone": time_zone.name,
            "algorithm_version": COMPLETENESS_ALGORITHM_VERSION,
            "settings_hash": settings.settings_hash,
            "audience": resolved_audience.value,
            "coverage": coverage_payload(
                state=coverage_state,
                unknown_count=counts[_UNKNOWN],
                stale=stale,
                reasons=[
                    {"code": code, "count": reasons[code]}
                    for code in sorted(reasons)
                ],
            ),
        }


# ---------------------------------------------------------------------------
# Unit mapping
# ---------------------------------------------------------------------------
def _evaluate_item(
    item: _Item,
    data: _ItemData,
    generations: _GenerationState,
    *,
    expectation: str,
    as_of: datetime,
    max_age: timedelta,
) -> tuple[dict[str, str], dict[str, dict[str, Any]], int, bool, bool]:
    """Map one item's five capabilities to states plus their details."""

    source = _unit_source_persisted(data, as_of=as_of, max_age=max_age)
    canonical = _unit_canonical_text(data, expectation)
    classification = _unit_classification(
        data, item.category, expectation=expectation
    )
    fts = _unit_fts(data, canonical.state, expectation)
    vector = _unit_vector(data, canonical.state, expectation, generations)
    results = {
        MemoryCapability.SOURCE_PERSISTED.value: source,
        MemoryCapability.CANONICAL_TEXT.value: canonical,
        MemoryCapability.CLASSIFICATION.value: classification,
        MemoryCapability.FTS.value: fts,
        MemoryCapability.VECTOR.value: vector,
    }
    units = {capability: results[capability].state for capability in _CAPABILITIES}
    unit_details = {
        capability: results[capability].detail for capability in _CAPABILITIES
    }
    unknown_count = sum(1 for state in units.values() if state == _UNKNOWN)
    applicable = [
        state
        for state in units.values()
        if state not in (_UNKNOWN, _NOT_APPLICABLE)
    ]
    complete = (
        bool(applicable)
        and unknown_count == 0
        and all(state == _SUCCEEDED for state in applicable)
    )
    return units, unit_details, unknown_count, complete, bool(applicable)


def _unit_source_persisted(
    data: _ItemData, *, as_of: datetime, max_age: timedelta
) -> _UnitResult:
    """Map ``source_persisted`` from records plus the latest integrity check.

    Freshness is reported next to the stage state instead of becoming a
    seventh state: ``unknown`` + ``freshness=never|stale_check`` means "we do
    not know", never "it failed".
    """

    detail: dict[str, Any] = {
        "record_exists": True,
        "availability_state": _SUCCEEDED,
        "checked_at": None,
        "freshness": "fresh",
        "asset_id": None,
    }
    assets = data.assets
    if assets.unknown_mode:
        detail.update(
            availability_state=_UNKNOWN,
            freshness="never",
            reason="unknown_storage_mode",
        )
        return _UnitResult(_UNKNOWN, detail)
    if assets.asset_count == 0:
        if not data.has_source:
            # No source row and no asset: nothing in the authoritative
            # transaction proves the original source was persisted.
            detail.update(
                record_exists=False,
                availability_state=_UNKNOWN,
                freshness="never",
                reason="no_source_record",
            )
            return _UnitResult(_UNKNOWN, detail)
        # Text/URL captures register the source row (and the canonical text in
        # the same transaction); there is no external object to obsolesce, so
        # the registration itself is the persisted record.
        return _UnitResult(_SUCCEEDED, detail)
    if assets.missing_object_key:
        detail.update(
            record_exists=False,
            availability_state=_UNKNOWN,
            freshness="never",
            reason="missing_object_key",
        )
        return _UnitResult(_UNKNOWN, detail)
    if assets.reference and not data.has_source:
        # A reference asset is only resolvable through its source row (the path
        # lives there, not in the asset).
        detail.update(
            record_exists=False,
            availability_state=_UNKNOWN,
            freshness="never",
            reason="no_source_record",
        )
        return _UnitResult(_UNKNOWN, detail)
    if assets.external == 0:
        # Every asset is inline: its bytes are in the authoritative database.
        return _UnitResult(_SUCCEEDED, detail)

    check = data.check
    checked_at = None if check is None else check.get("checked_at")
    detail["asset_id"] = None if check is None else check.get("asset_id")
    if not isinstance(checked_at, datetime):
        detail.update(
            availability_state=_UNKNOWN,
            freshness="never",
            reason="never_checked",
        )
        return _UnitResult(_UNKNOWN, detail)
    detail["checked_at"] = format_timestamp(checked_at)
    if as_of - checked_at > max_age:
        detail.update(
            availability_state=_UNKNOWN,
            freshness="stale_check",
            reason="stale_check",
        )
        return _UnitResult(_UNKNOWN, detail)
    result = None if check is None else check.get("result")
    if result == "ok":
        detail["availability_state"] = _SUCCEEDED
        return _UnitResult(_SUCCEEDED, detail)
    if result in ("missing", "hash_mismatch"):
        detail.update(availability_state=_FAILED, reason=str(result))
        return _UnitResult(_FAILED, detail)
    # ``error`` means the verifier itself could not decide.
    detail.update(availability_state=_UNKNOWN, reason="check_error")
    return _UnitResult(_UNKNOWN, detail)


def _unit_canonical_text(data: _ItemData, expectation: str) -> _UnitResult:
    detail: dict[str, Any] = {"document_exists": data.document_exists}
    if data.document_exists:
        detail["canonical_text_chars"] = data.document_chars
    if expectation == MemoryExpectation.ARCHIVE_ONLY.value:
        detail["reason"] = "archive_only"
        return _UnitResult(_NOT_APPLICABLE, detail)
    _attach_job(detail, data.parse_job)
    if data.document_exists and data.document_has_text:
        return _UnitResult(_SUCCEEDED, detail)
    if data.parse_job is not None:
        return _map_job(data.parse_job, detail)
    if data.document_exists:
        # A document row with no usable text is a definite missing product.
        detail["reason"] = "empty_canonical_text"
        return _UnitResult(_FAILED, detail)
    detail["reason"] = "not_scheduled"
    return _UnitResult(_UNKNOWN, detail)


def _unit_classification(
    data: _ItemData, category: str | None, *, expectation: str
) -> _UnitResult:
    detail: dict[str, Any] = {"category": category}
    if expectation == MemoryExpectation.ARCHIVE_ONLY.value:
        detail["reason"] = "archive_only"
        return _UnitResult(_NOT_APPLICABLE, detail)
    if category:
        if category in CATEGORIES:
            return _UnitResult(_SUCCEEDED, detail)
        detail["reason"] = "unknown_category"
        return _UnitResult(_UNKNOWN, detail)
    if not data.document_has_text:
        # Without canonical text there is nothing to classify yet.
        detail["reason"] = "canonical_text_missing"
        return _UnitResult(_UNKNOWN, detail)
    _attach_job(detail, data.parse_job)
    if data.parse_job is not None:
        return _map_job(data.parse_job, detail)
    detail["reason"] = "not_classified"
    return _UnitResult(_FAILED, detail)


def _unit_fts(
    data: _ItemData,
    canonical_state: str,
    expectation: str,
) -> _UnitResult:
    """Map ``fts`` from the document-scoped ``documents_fts`` row.

    ``documents_fts`` is written in the same transaction as the canonical
    document and is not scoped to an index generation (only ``chunks_fts`` is),
    so no generation state is consulted here.
    """

    detail: dict[str, Any] = {
        "document_exists": data.document_exists,
        "fts_row": data.fts_present,
    }
    if expectation == MemoryExpectation.ARCHIVE_ONLY.value:
        detail["reason"] = "archive_only"
        return _UnitResult(_NOT_APPLICABLE, detail)
    _attach_job(detail, data.parse_job)
    if data.document_exists and data.fts_present:
        return _UnitResult(_SUCCEEDED, detail)
    if data.document_exists:
        job = data.parse_job
        if job is not None and job.revision is not None:
            if job.status in _ACTIVE_JOB_STATUSES:
                return _UnitResult(_PENDING, detail)
            if job.status == _CANCELLED_JOB_STATUS:
                detail["blocked_reason"] = "cancelled"
                return _UnitResult(_PENDING, detail)
        # The canonical document exists but was never indexed: a definite gap.
        detail["reason"] = "fts_row_missing"
        return _UnitResult(_FAILED, detail)
    if data.parse_job is not None:
        return _map_job(data.parse_job, detail)
    # FTS is derived from canonical text, so a missing text keeps the same
    # state instead of inventing a separate failure.
    detail["reason"] = "canonical_text_missing"
    detail["derived_from"] = MemoryCapability.CANONICAL_TEXT.value
    return _UnitResult(canonical_state, detail)


def _unit_vector(
    data: _ItemData,
    canonical_state: str,
    expectation: str,
    generations: _GenerationState,
) -> _UnitResult:
    detail: dict[str, Any] = {
        "provider_available": generations.embedding_available,
        "embedding_generation": generations.embedding_generation,
        "embedding_generation_status": generations.embedding_status,
        "index_generation": generations.index_generation,
        "chunk_count": data.chunks_total,
        "embedded_chunk_count": data.chunks_embedded,
    }
    if expectation == MemoryExpectation.ARCHIVE_ONLY.value:
        detail["reason"] = "archive_only"
        return _UnitResult(_NOT_APPLICABLE, detail)
    if not generations.vector_applicable:
        detail["reason"] = "vector_disabled"
        return _UnitResult(_NOT_APPLICABLE, detail)
    job = data.embed_job
    _attach_job(detail, job)
    if not generations.embedding_available:
        # Vectors were expected (a generation exists) but the provider is
        # unusable: a retry task keeps it pending, otherwise it is a failure.
        if job is not None and job.revision is not None:
            if job.status in _ACTIVE_JOB_STATUSES:
                return _UnitResult(_PENDING, detail)
            if job.status == _CANCELLED_JOB_STATUS:
                detail["blocked_reason"] = "cancelled"
                return _UnitResult(_PENDING, detail)
        detail["reason"] = "embedding_unavailable"
        return _UnitResult(_FAILED, detail)
    if generations.embedding_generation <= 0:
        if job is not None and job.revision is not None:
            if job.status in _ACTIVE_JOB_STATUSES:
                return _UnitResult(_PENDING, detail)
            if job.status == _CANCELLED_JOB_STATUS:
                detail["blocked_reason"] = "cancelled"
                return _UnitResult(_PENDING, detail)
            if job.status == _FAILED_JOB_STATUS:
                detail["reason"] = "job_failed"
                return _UnitResult(_FAILED, detail)
        detail["reason"] = "vector_index_not_built"
        return _UnitResult(_PENDING, detail)
    if generations.embedding_status is None:
        detail["reason"] = "embedding_generation_missing"
        return _UnitResult(_UNKNOWN, detail)
    if generations.embedding_status == "failed":
        detail["reason"] = "embedding_generation_failed"
        return _UnitResult(_FAILED, detail)
    if generations.embedding_status == _BUILDING:
        detail["reason"] = "embedding_generation_building"
        return _UnitResult(_PENDING, detail)
    if generations.embedding_index_generation != generations.index_generation:
        # The vectors were built from another chunk generation: unusable until
        # the embedding generation is rebuilt.
        detail["reason"] = "embedding_generation_stale"
        return _UnitResult(_PENDING, detail)
    if data.chunks_total <= 0:
        if not data.document_exists:
            detail["reason"] = "canonical_text_missing"
            detail["derived_from"] = MemoryCapability.CANONICAL_TEXT.value
            return _UnitResult(canonical_state, detail)
        if generations.index_status == "failed":
            detail["reason"] = "index_generation_failed"
            return _UnitResult(_FAILED, detail)
        if generations.index_generation <= 0:
            detail["reason"] = "chunk_index_missing"
            return _UnitResult(_FAILED, detail)
        if (
            generations.index_status == _BUILDING
            or generations.shadow_index_building
        ):
            detail["reason"] = "chunk_index_building"
            return _UnitResult(_PENDING, detail)
        detail["reason"] = "chunks_missing"
        return _UnitResult(_FAILED, detail)
    if data.chunks_embedded >= data.chunks_total:
        return _UnitResult(_SUCCEEDED, detail)
    # Partial coverage: a queued/running retry is pending work, a failed retry
    # is a failure, anything else is an outstanding backfill.
    if job is not None and job.revision is not None:
        if job.status in _ACTIVE_JOB_STATUSES:
            return _UnitResult(_PENDING, detail)
        if job.status == _CANCELLED_JOB_STATUS:
            detail["blocked_reason"] = "cancelled"
            return _UnitResult(_PENDING, detail)
        if job.status == _FAILED_JOB_STATUS:
            detail["reason"] = "job_failed"
            return _UnitResult(_FAILED, detail)
    detail["reason"] = "chunks_pending"
    return _UnitResult(_PENDING, detail)


def _attach_job(detail: dict[str, Any], job: _JobEvidence | None) -> None:
    if job is None:
        return
    detail["job_status"] = job.status
    if job.error_code:
        detail["error_code"] = job.error_code


def _map_job(job: _JobEvidence, detail: dict[str, Any]) -> _UnitResult:
    """Map the job that owns a capability onto a unit state.

    The product is already known to be missing when this runs, so a
    ``succeeded`` job means the product was lost or never committed.
    """

    if job.revision is None:
        # Legacy/custom idempotency keys cannot be bound to the current
        # revision; guessing could hide a stale success or failure.
        detail["reason"] = "legacy_job_unbound"
        return _UnitResult(_UNKNOWN, detail)
    if job.status in _ACTIVE_JOB_STATUSES:
        return _UnitResult(_PENDING, detail)
    if job.status == _CANCELLED_JOB_STATUS:
        detail["blocked_reason"] = "cancelled"
        return _UnitResult(_PENDING, detail)
    if job.status == _FAILED_JOB_STATUS:
        if job.error_code in _UNSUPPORTED_FORMAT_CODES:
            detail["reason"] = "unsupported_format"
            return _UnitResult(_UNSUPPORTED, detail)
        detail["reason"] = "job_failed"
        return _UnitResult(_FAILED, detail)
    if job.status == _SUCCEEDED_JOB_STATUS:
        detail["reason"] = "product_missing"
        return _UnitResult(_FAILED, detail)
    detail["reason"] = "unknown_job_status"
    return _UnitResult(_UNKNOWN, detail)


# ---------------------------------------------------------------------------
# Batch loading (no per-item queries)
# ---------------------------------------------------------------------------
def _scope_clause(audience: str) -> str:
    clauses = [
        "{alias}.deleted_at IS NULL",
        "{alias}.security_level IN ('normal', 'private')",
    ]
    if audience == MemoryAudience.CLOUD.value:
        # Unknown cloud policies fail closed by not matching the equality.
        clauses.append("{alias}.cloud_policy = 'cloud_allowed'")
    return " AND ".join(clauses)


def _load_items(conn: sqlite3.Connection, scope_clause: str) -> list[_Item]:
    rows = conn.execute(
        "SELECT i.id, i.primary_type, i.category, i.current_revision "
        "FROM items i WHERE " + scope_clause.format(alias="i") + " "
        "ORDER BY i.created_at DESC, i.id DESC"
    ).fetchall()
    items: list[_Item] = []
    for row in rows:
        category = row[2]
        items.append(
            _Item(
                id=str(row[0]),
                primary_type=str(row[1] or "unknown"),
                category=(str(category) if category else None),
                current_revision=int(row[3]),
            )
        )
    return items


def _load_documents(
    conn: sqlite3.Connection, scope_clause: str
) -> dict[str, tuple[bool, int]]:
    rows = conn.execute(
        "SELECT d.item_id, "
        "  CASE WHEN trim("
        "    d.canonical_text, ' ' || char(9) || char(10) || char(13)"
        "  ) = '' THEN 0 ELSE 1 END AS has_text, "
        "  length(d.canonical_text) AS text_chars "
        "FROM documents d JOIN items i ON i.id = d.item_id "
        "WHERE d.revision = i.current_revision AND "
        + scope_clause.format(alias="i")
    ).fetchall()
    documents: dict[str, tuple[bool, int]] = {}
    for row in rows:
        documents[str(row[0])] = (bool(row[1]), int(row[2]))
    return documents


def _load_fts_items(
    conn: sqlite3.Connection, scope_clause: str
) -> set[str]:
    """Item ids whose current-revision document has a ``documents_fts`` row.

    ``documents`` is unique per ``(item_id, revision)``, so mapping FTS rows
    back to the current revision yields at most one document per item.
    """

    rows = conn.execute(
        "SELECT DISTINCT d.item_id "
        "FROM documents_fts f "
        "JOIN documents d ON d.id = f.document_id "
        "JOIN items i ON i.id = d.item_id "
        "WHERE d.revision = i.current_revision AND "
        + scope_clause.format(alias="i")
    ).fetchall()
    return {str(row[0]) for row in rows}


def _load_assets(
    conn: sqlite3.Connection, scope_clause: str
) -> dict[str, _AssetSummary]:
    rows = conn.execute(
        "SELECT a.item_id, "
        "  COUNT(*) AS asset_count, "
        "  SUM(CASE WHEN a.storage_mode IN ('managed', 'reference') "
        "      THEN 1 ELSE 0 END) AS external, "
        "  SUM(CASE WHEN a.storage_mode = 'reference' "
        "      THEN 1 ELSE 0 END) AS reference_count, "
        "  SUM(CASE WHEN a.storage_mode = 'managed' "
        "      AND a.object_key IS NULL THEN 1 ELSE 0 END) AS missing_key, "
        "  SUM(CASE WHEN a.storage_mode NOT IN "
        "      ('inline', 'managed', 'reference') THEN 1 ELSE 0 END) "
        "      AS unknown_mode "
        "FROM assets a JOIN items i ON i.id = a.item_id "
        "WHERE " + scope_clause.format(alias="i") + " "
        "GROUP BY a.item_id"
    ).fetchall()
    assets: dict[str, _AssetSummary] = {}
    for row in rows:
        assets[str(row[0])] = _AssetSummary(
            asset_count=int(row[1] or 0),
            external=int(row[2] or 0),
            reference=int(row[3] or 0),
            missing_object_key=int(row[4] or 0),
            unknown_mode=int(row[5] or 0),
        )
    return assets


def _load_sources(conn: sqlite3.Connection, scope_clause: str) -> set[str]:
    rows = conn.execute(
        "SELECT DISTINCT s.item_id FROM sources s "
        "JOIN items i ON i.id = s.item_id "
        "WHERE " + scope_clause.format(alias="i")
    ).fetchall()
    return {str(row[0]) for row in rows}


def _load_chunk_counts(
    conn: sqlite3.Connection,
    scope_clause: str,
    generations: _GenerationState,
) -> dict[str, int]:
    if generations.index_generation <= 0:
        return {}
    rows = conn.execute(
        "SELECT c.item_id, COUNT(*) AS total "
        "FROM chunks c "
        "JOIN documents d ON d.id = c.document_id "
        "JOIN items i ON i.id = c.item_id "
        "WHERE c.generation = ? AND d.revision = i.current_revision AND "
        + scope_clause.format(alias="i") + " "
        "GROUP BY c.item_id",
        (generations.index_generation,),
    ).fetchall()
    return {str(row[0]): int(row[1]) for row in rows}


def _load_embedded_counts(
    conn: sqlite3.Connection,
    scope_clause: str,
    generations: _GenerationState,
) -> dict[str, int]:
    if (
        generations.embedding_generation <= 0
        or generations.index_generation <= 0
    ):
        return {}
    rows = conn.execute(
        "SELECT c.item_id, COUNT(DISTINCT c.id) AS embedded "
        "FROM chunk_embeddings e "
        "JOIN chunks c ON c.id = e.chunk_id "
        "JOIN documents d ON d.id = c.document_id "
        "JOIN items i ON i.id = c.item_id "
        "WHERE e.generation = ? AND c.generation = ? "
        "AND d.revision = i.current_revision AND "
        + scope_clause.format(alias="i") + " "
        "GROUP BY c.item_id",
        (
            generations.embedding_generation,
            generations.index_generation,
        ),
    ).fetchall()
    return {str(row[0]): int(row[1]) for row in rows}


def _load_item_data(
    conn: sqlite3.Connection,
    items: Sequence[_Item],
    scope_clause: str,
    generations: _GenerationState,
) -> dict[str, _ItemData]:
    if not items:
        return {}
    documents = _load_documents(conn, scope_clause)
    fts_items = _load_fts_items(conn, scope_clause)
    assets = _load_assets(conn, scope_clause)
    sources = _load_sources(conn, scope_clause)
    chunks = _load_chunk_counts(conn, scope_clause, generations)
    embedded = _load_embedded_counts(conn, scope_clause, generations)
    jobs = _load_jobs(conn, scope_clause, items, generations)
    checked_items = [
        item.id
        for item in items
        if assets.get(item.id, _AssetSummary()).external > 0
    ]
    checks = latest_checks(conn, checked_items) if checked_items else {}

    data: dict[str, _ItemData] = {}
    for item in items:
        document = documents.get(item.id)
        data[item.id] = _ItemData(
            document_exists=document is not None,
            document_has_text=bool(document is not None and document[0]),
            document_chars=0 if document is None else int(document[1]),
            fts_present=item.id in fts_items,
            assets=assets.get(item.id, _AssetSummary()),
            has_source=item.id in sources,
            chunks_total=chunks.get(item.id, 0),
            chunks_embedded=embedded.get(item.id, 0),
            check=checks.get(item.id),
            parse_job=jobs.get((item.id, _PARSE_JOB)),
            embed_job=jobs.get((item.id, _EMBED_JOB)),
        )
    return data


def _load_jobs(
    conn: sqlite3.Connection,
    scope_clause: str,
    items: Sequence[_Item],
    generations: _GenerationState,
) -> dict[tuple[str, str], _JobEvidence]:
    """Load the newest parse/embed job per item and capability.

    Jobs are read defensively: the ``jobs`` table is created by the jobs layer
    (not by the core schema), and jobs v2 adds the optional capability-version
    columns.  A job is bound to the current revision through ``item_revision``
    when present, otherwise through the default ``...:r<revision>``
    idempotency key; a job targeting another generation is ignored.
    """

    if not _table_exists(conn, "jobs"):
        return {}
    columns = _table_columns(conn, "jobs")
    if "item_id" not in columns or "type" not in columns:
        return {}
    extra = [
        name
        for name in ("item_revision", "index_generation", "embedding_generation")
        if name in columns
    ]
    selected = [
        "j.id",
        "j.item_id",
        "j.type",
        "j.status",
        "j.error_code",
        "j.idempotency_key",
        "j.created_at",
        "j.updated_at",
    ] + [f"j.{name}" for name in extra]
    cursor = conn.execute(
        "SELECT " + ", ".join(selected) + " "
        "FROM jobs j JOIN items i ON i.id = j.item_id "
        "WHERE j.type IN ('parse_document', 'embed_document') AND "
        + scope_clause.format(alias="i")
    )
    names = [description[0] for description in cursor.description]
    revisions = {item.id: item.current_revision for item in items}
    best: dict[tuple[str, str], tuple[tuple[str, str, str], _JobEvidence]] = {}
    for raw in cursor.fetchall():
        row = dict(zip(names, raw))
        item_id = row.get("item_id")
        if not isinstance(item_id, str):
            continue
        current_revision = revisions.get(item_id)
        if current_revision is None:
            continue
        job_type = str(row.get("type") or "")
        if job_type not in _CAPABILITY_JOB_TYPES:
            continue
        revision = _coerce_int(row.get("item_revision"))
        if revision is None:
            revision = _revision_from_key(
                job_type, item_id, row.get("idempotency_key")
            )
        if revision is not None and revision != current_revision:
            # A historical job never supplies evidence for the current revision.
            continue
        index_generation = _coerce_int(row.get("index_generation"))
        embedding_generation = _coerce_int(row.get("embedding_generation"))
        if index_generation is not None and (
            generations.index_generation <= 0
            or index_generation != generations.index_generation
        ):
            continue
        if job_type == _EMBED_JOB and embedding_generation is not None and (
            generations.embedding_generation <= 0
            or embedding_generation != generations.embedding_generation
        ):
            continue
        evidence = _JobEvidence(
            job_id=str(row.get("id") or ""),
            status=str(row.get("status") or ""),
            error_code=(
                str(row["error_code"]) if row.get("error_code") else None
            ),
            revision=revision,
            created_at=str(row.get("created_at") or ""),
            updated_at=str(row.get("updated_at") or ""),
        )
        order = (evidence.created_at, evidence.updated_at, evidence.job_id)
        key = (item_id, job_type)
        previous = best.get(key)
        if previous is None or order > previous[0]:
            best[key] = (order, evidence)
    return {key: value[1] for key, value in best.items()}


def _load_generations(conn: sqlite3.Connection) -> _GenerationState:
    index_generation = _metadata_int(conn, ACTIVE_GENERATION_KEY)
    index_status: str | None = None
    if index_generation > 0:
        row = conn.execute(
            "SELECT status FROM index_generations WHERE generation = ?",
            (index_generation,),
        ).fetchone()
        index_status = None if row is None else str(row[0])
    shadow_index = _row_exists(
        conn, "SELECT 1 FROM index_generations WHERE status = 'building' LIMIT 1"
    )
    embedding_generation = _metadata_int(conn, EMBEDDING_ACTIVE_KEY)
    embedding_status: str | None = None
    embedding_index_generation = 0
    if embedding_generation > 0:
        row = conn.execute(
            "SELECT status, index_generation FROM embedding_generations "
            "WHERE generation = ?",
            (embedding_generation,),
        ).fetchone()
        if row is not None:
            embedding_status = str(row[0])
            embedding_index_generation = int(row[1])
    shadow_embedding = _row_exists(
        conn,
        "SELECT 1 FROM embedding_generations WHERE status = 'building' LIMIT 1",
    )
    return _GenerationState(
        index_generation=index_generation,
        index_status=index_status,
        shadow_index_building=shadow_index,
        embedding_generation=embedding_generation,
        embedding_status=embedding_status,
        embedding_index_generation=embedding_index_generation,
        shadow_embedding_building=shadow_embedding,
        embedding_available=_embedding_available(conn),
    )


def _embedding_available(conn: sqlite3.Connection) -> bool:
    """Whether the configured embedding provider can run right now.

    There is no ``embedding.enabled`` flag in ``EmbeddingSettings``; the
    provider's own ``available()`` is the authoritative answer.  Any error
    (corrupt settings, unknown provider, missing dependency) means unavailable
    instead of raising into the dashboard.
    """

    try:
        provider = build_embedding_provider(load_rag_settings(conn).embedding)
        return bool(provider.available())
    except Exception:  # noqa: BLE001 - a broken provider is simply unavailable
        return False


def _metadata_int(conn: sqlite3.Connection, key: str) -> int:
    row = conn.execute(
        "SELECT value FROM app_metadata WHERE key = ?", (key,)
    ).fetchone()
    if row is None:
        return 0
    try:
        return max(0, int(str(row[0])))
    except (TypeError, ValueError):
        return 0


def _table_exists(conn: sqlite3.Connection, name: str) -> bool:
    return (
        conn.execute(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
            (name,),
        ).fetchone()
        is not None
    )


def _table_columns(conn: sqlite3.Connection, name: str) -> set[str]:
    return {str(row[1]) for row in conn.execute(f"PRAGMA table_info({name})")}


def _row_exists(conn: sqlite3.Connection, sql: str) -> bool:
    return conn.execute(sql).fetchone() is not None


def _coerce_int(value: Any) -> int | None:
    if value is None or isinstance(value, bool):
        return None
    try:
        converted = int(value)
    except (TypeError, ValueError):
        return None
    return converted if converted >= 1 else None


def _revision_from_key(
    job_type: str, item_id: str, value: Any
) -> int | None:
    """Recover the item revision from the documented default idempotency key.

    Jobs v2 stores ``item_revision`` explicitly; the default key form
    ``<type>:<item_id>:r<revision>`` is the only other provable source.  A
    custom key stays unbound and is reported as ``unknown`` instead of guessed.
    """

    if not isinstance(value, str):
        return None
    prefix = f"{job_type}:{item_id}:r"
    if not value.startswith(prefix):
        return None
    suffix = value[len(prefix) :]
    if not (suffix.isascii() and suffix.isdigit()):
        return None
    revision = int(suffix)
    return revision if revision >= 1 else None


# ---------------------------------------------------------------------------
# Argument validation helpers
# ---------------------------------------------------------------------------
def _item_limit(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError("limit must be an integer", field="limit")
    if not 0 <= value <= MAX_ITEM_LIMIT:
        raise ValidationError(
            f"limit must be between 0 and {MAX_ITEM_LIMIT}", field="limit"
        )
    return value


def _expectation_overrides(
    value: Mapping[str, str] | None,
) -> dict[str, str]:
    if value is None:
        return {}
    if not isinstance(value, Mapping):
        raise ValidationError(
            "expectations must be an object keyed by item id",
            field="expectations",
        )
    overrides: dict[str, str] = {}
    for key, raw in value.items():
        item_id = coerce_uuid(key, field="expectations")
        overrides[item_id] = MemoryExpectation.parse(
            raw, field="expectations"
        ).value
    return overrides


def _reason_code(value: Any) -> str:
    if isinstance(value, str) and _REASON_CODE.match(value):
        return value
    return "unresolved_unknown"
