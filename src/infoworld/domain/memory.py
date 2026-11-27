"""Persistent-memory domain values, canonicalisation, and memory refs.

The persistent-memory design keeps three layers apart: authoritative facts,
rebuildable behaviour projections, and revisable semantic entries.  This module
holds the fixed enums, algorithm-version constants, and the canonicalisation
helpers that every memory module must share.  In particular:

* ``subject_json``/``subject_hash`` are canonical and deterministic, so equal
  behavioural filters always aggregate together;
* ``content_hash`` covers the full semantic snapshot of an entry revision, so a
  ref can prove which revision it pointed at;
* ``iwmem1.`` refs are opaque encodings of
  ``(entry_id, revision, content_hash, algorithm_version)``.

Nothing here touches SQLite or reads authoritative content.
"""

from __future__ import annotations

import base64
import hashlib
import json
from dataclasses import dataclass
from datetime import datetime
from typing import Any, Mapping, Sequence

from .enums import InfoEnum, ItemType
from .errors import MemoryInvalidRefError, ValidationError

__all__ = [
    "COMPLETENESS_ALGORITHM_VERSION",
    "COMPOSITION_ALGORITHM_VERSION",
    "CONTEXT_ALGORITHM_VERSION",
    "DEMAND_ALGORITHM_VERSION",
    "DEFAULT_FIND_LIMIT",
    "DEFAULT_READ_LIMIT",
    "ENTRY_ALGORITHM_VERSION",
    "EVENT_ALGORITHM_VERSION",
    "MAX_FIND_LIMIT",
    "MAX_MEMORY_CONTENT_LENGTH",
    "MAX_MEMORY_TITLE_LENGTH",
    "MAX_READ_LIMIT",
    "MAX_SUBJECT_FILTERS",
    "MEMORY_EVENT_ORIGIN",
    "MEMORY_REF_PREFIX",
    "SNAPSHOT_ALGORITHM_VERSION",
    "SUPPRESSION_ALGORITHM_VERSION",
    "MemoryAudience",
    "MemoryBackfillStatus",
    "MemoryCapability",
    "MemoryCompositionDimension",
    "MemoryCoverageState",
    "MemoryEventType",
    "MemoryEvidenceState",
    "MemoryEvidenceType",
    "MemoryExpectation",
    "MemoryFeedbackAction",
    "MemoryGranularity",
    "MemoryIntent",
    "MemoryKind",
    "MemoryOutboxStatus",
    "MemoryReadMode",
    "MemoryRef",
    "MemorySnapshotKind",
    "MemorySnapshotState",
    "MemoryStatus",
    "MemorySubjectType",
    "MemoryUnitState",
    "MemoryWindowCoverage",
    "canonical_json",
    "classify_intent",
    "coverage",
    "decode_ref",
    "derive_subject",
    "encode_ref",
    "entry_content_hash",
    "normalize_subject_filters",
    "sha256_hex",
    "subject_hash",
    "subject_json",
]

# Algorithm versions are persisted next to every derived projection so a
# replayed or rebuilt result can never be mistaken for a result produced by a
# different formula.  Bump the version whenever the formula changes.
EVENT_ALGORITHM_VERSION = "event-v1"
DEMAND_ALGORITHM_VERSION = "demand-v1"
COMPOSITION_ALGORITHM_VERSION = "composition-v1"
COMPLETENESS_ALGORITHM_VERSION = "completeness-v1"
SNAPSHOT_ALGORITHM_VERSION = "memory-snapshot-v1"
ENTRY_ALGORITHM_VERSION = "entry-v1"
SUPPRESSION_ALGORITHM_VERSION = "suppression-v1"
CONTEXT_ALGORITHM_VERSION = "memory-context-v1"

MEMORY_REF_PREFIX = "iwmem1."
MEMORY_EVENT_ORIGIN = "user_explicit"

MAX_SUBJECT_FILTERS = 8
MAX_MEMORY_TITLE_LENGTH = 200
MAX_MEMORY_CONTENT_LENGTH = 4000
DEFAULT_FIND_LIMIT = 20
MAX_FIND_LIMIT = 100
DEFAULT_READ_LIMIT = 2000
MAX_READ_LIMIT = 8000

_SUBJECT_VALUE_MAX = 200


class MemoryEventType(InfoEnum):
    """Normalised explicit user action recorded as behavioural evidence."""

    SEARCH = "search"
    ASK = "ask"
    CAPTURE = "capture"
    OPEN = "open"
    UPDATE = "update"
    EXPORT = "export"


class MemoryIntent(InfoEnum):
    """What the user was trying to do; never inferred by a model."""

    RETRIEVE = "retrieve"
    SUMMARIZE = "summarize"
    ORGANIZE = "organize"
    TRACK_COMPLETION = "track_completion"
    CONVERT = "convert"
    CAPTURE = "capture"
    MAINTAIN = "maintain"
    EXPORT = "export"
    UNKNOWN = "unknown"


class MemorySubjectType(InfoEnum):
    """Existing metadata an explicit filter may point at."""

    ITEM = "item"
    PRIMARY_TYPE = "primary_type"
    CATEGORY = "category"
    TAG = "tag"
    SOURCE = "source"
    SOURCE_KIND = "source_kind"
    SOURCE_APP = "source_app"
    STORAGE_MODE = "storage_mode"
    MIME_TYPE = "mime_type"
    GLOBAL = "global"
    UNKNOWN = "unknown"


#: Concrete subject types allowed inside an explicit filter list.
_FILTER_SUBJECT_TYPES = frozenset(
    {
        MemorySubjectType.ITEM,
        MemorySubjectType.PRIMARY_TYPE,
        MemorySubjectType.CATEGORY,
        MemorySubjectType.TAG,
        MemorySubjectType.SOURCE,
        MemorySubjectType.SOURCE_KIND,
        MemorySubjectType.SOURCE_APP,
        MemorySubjectType.STORAGE_MODE,
        MemorySubjectType.MIME_TYPE,
    }
)

#: Most-specific first; the first present filter becomes ``subject_type/id``.
_SUBJECT_PRIORITY: tuple[MemorySubjectType, ...] = (
    MemorySubjectType.ITEM,
    MemorySubjectType.CATEGORY,
    MemorySubjectType.TAG,
    MemorySubjectType.PRIMARY_TYPE,
    MemorySubjectType.SOURCE,
    MemorySubjectType.SOURCE_KIND,
    MemorySubjectType.SOURCE_APP,
    MemorySubjectType.STORAGE_MODE,
    MemorySubjectType.MIME_TYPE,
)


class MemoryKind(InfoEnum):
    """Semantic entry kind."""

    PREFERENCE = "preference"
    DEMAND = "demand"
    NOTE = "note"


class MemoryStatus(InfoEnum):
    """Entry lifecycle; ``pinned`` is a separate boolean, not a status."""

    CANDIDATE = "candidate"
    ACTIVE = "active"
    REJECTED = "rejected"
    ARCHIVED = "archived"


class MemoryEvidenceType(InfoEnum):
    """Exactly one external source per evidence link."""

    EVENT = "event"
    MESSAGE = "message"
    ITEM = "item"
    USER_CONFIRMATION = "user_confirmation"


class MemoryEvidenceState(InfoEnum):
    """Whether the entry's evidence still supports its current semantics."""

    SUPPORTED = "supported"
    STALE = "stale"
    MISSING = "missing"
    QUARANTINED = "quarantined"


class MemorySnapshotKind(InfoEnum):
    """Which aggregate a historical snapshot stores."""

    OVERVIEW = "overview"
    COMPOSITION = "composition"
    COMPLETENESS = "completeness"


class MemoryGranularity(InfoEnum):
    """Day/month buckets only; live results are never persisted."""

    DAY = "day"
    MONTH = "month"


class MemorySnapshotState(InfoEnum):
    """A snapshot is readable as current only in ``ready``."""

    BUILDING = "building"
    READY = "ready"
    STALE = "stale"
    FAILED = "failed"


class MemoryAudience(InfoEnum):
    """Local reading never implies permission to send data to a cloud model."""

    LOCAL = "local"
    CLOUD = "cloud"


class MemoryReadMode(InfoEnum):
    """Explicit mode; the response reports the mode actually used."""

    SNAPSHOT = "snapshot"
    LIVE = "live"


class MemoryUnitState(InfoEnum):
    """Per item × capability completion state."""

    SUCCEEDED = "succeeded"
    PENDING = "pending"
    FAILED = "failed"
    UNSUPPORTED = "unsupported"
    UNKNOWN = "unknown"
    NOT_APPLICABLE = "not_applicable"


class MemoryExpectation(InfoEnum):
    """Explicit processing expectation; never inferred per item."""

    SEMANTIC = "semantic"
    ARCHIVE_ONLY = "archive_only"


class MemoryCapability(InfoEnum):
    """The five completion capabilities of the base metric."""

    SOURCE_PERSISTED = "source_persisted"
    CANONICAL_TEXT = "canonical_text"
    CLASSIFICATION = "classification"
    FTS = "fts"
    VECTOR = "vector"


class MemoryCompositionDimension(InfoEnum):
    """Supported composition dimensions (single- and multi-valued)."""

    PRIMARY_TYPE = "primary_type"
    CATEGORY = "category"
    SECURITY_LEVEL = "security_level"
    CREATED_MONTH = "created_month"
    TAG = "tag"
    SOURCE_KIND = "source_kind"
    SOURCE_APP = "source_app"
    STORAGE_MODE = "storage_mode"
    MIME_TYPE = "mime_type"


class MemoryOutboxStatus(InfoEnum):
    """Durable outbox row lifecycle."""

    PENDING = "pending"
    PROCESSING = "processing"
    DONE = "done"
    FAILED = "failed"


class MemoryBackfillStatus(InfoEnum):
    """Whether behaviour history was backfilled (default: never)."""

    NONE = "none"
    PARTIAL = "partial"
    COMPLETE = "complete"


class MemoryWindowCoverage(InfoEnum):
    """Whether the retained evidence covers the whole rolling window."""

    FULL = "full"
    PARTIAL = "partial"


class MemoryCoverageState(InfoEnum):
    """Whether an aggregate could be computed completely."""

    FULL = "full"
    PARTIAL = "partial"


class MemoryFeedbackAction(InfoEnum):
    """Trusted user feedback that always writes a semantic revision."""

    CONFIRM = "confirm"
    REJECT = "reject"
    PIN = "pin"
    UNPIN = "unpin"


#: The seven composition metrics every bucket reports (``None`` when N/A).
COMPOSITION_METRICS: tuple[str, ...] = (
    "item_count",
    "asset_count",
    "inline_bytes",
    "logical_bytes",
    "managed_logical_bytes",
    "referenced_bytes",
    "managed_unique_bytes",
)


def sha256_hex(text: str) -> str:
    """Return the lower-case SHA-256 hex digest of ``text``."""

    if not isinstance(text, str):
        raise ValidationError("value must be text", field="value")
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def canonical_json(value: Any) -> str:
    """Return canonical (sorted, compact) JSON used for every stored hash."""

    try:
        return json.dumps(
            value,
            ensure_ascii=False,
            allow_nan=False,
            sort_keys=True,
            separators=(",", ":"),
        )
    except (TypeError, ValueError) as exc:
        raise ValidationError(
            "value must be JSON-serialisable", field="value"
        ) from exc


def _clean_subject_value(value: Any, *, field: str) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = " ".join(value.split())
    if not cleaned:
        raise ValidationError(f"{field} must not be empty", field=field)
    if any(ord(char) < 0x20 for char in cleaned):
        raise ValidationError(
            f"{field} must not contain control characters", field=field
        )
    if len(cleaned) > _SUBJECT_VALUE_MAX:
        raise ValidationError(
            f"{field} must be at most {_SUBJECT_VALUE_MAX} characters",
            field=field,
        )
    return cleaned


def normalize_subject_filters(
    filters: Sequence[Mapping[str, Any]] | None,
    *,
    field: str = "subject",
) -> tuple[dict[str, str], ...]:
    """Validate, normalise, sort, and de-duplicate explicit filters.

    A filter is ``{"type": <MemorySubjectType>, "value": <existing metadata>}``.
    Free text inferred by a model is never accepted here: callers may only pass
    identifiers and enum values that already exist in the authoritative tables.
    """

    if filters is None:
        return ()
    if isinstance(filters, (str, bytes, Mapping)):
        raise ValidationError(
            f"{field} must be a list of filters", field=field
        )
    if not isinstance(filters, (list, tuple)):
        raise ValidationError(
            f"{field} must be a list of filters", field=field
        )
    if len(filters) > MAX_SUBJECT_FILTERS:
        raise ValidationError(
            f"{field} must contain at most {MAX_SUBJECT_FILTERS} filters",
            field=field,
        )
    collected: list[dict[str, str]] = []
    seen: set[tuple[str, str]] = set()
    for index, raw in enumerate(filters):
        item_field = f"{field}[{index}]"
        if not isinstance(raw, Mapping):
            raise ValidationError(
                f"{item_field} must be an object", field=item_field
            )
        unknown = set(raw) - {"type", "value"}
        if unknown:
            raise ValidationError(
                "unknown subject filter key",
                field=item_field,
                details={"unknown": sorted(str(key) for key in unknown)},
            )
        if "type" not in raw or "value" not in raw:
            raise ValidationError(
                f"{item_field} requires type and value", field=item_field
            )
        subject_type = MemorySubjectType.parse(raw["type"], field=f"{item_field}.type")
        if subject_type not in _FILTER_SUBJECT_TYPES:
            raise ValidationError(
                f"{item_field}.type must be a concrete metadata subject",
                field=f"{item_field}.type",
                details={"allowed": sorted(member.value for member in _FILTER_SUBJECT_TYPES)},
            )
        value = _clean_subject_value(raw["value"], field=f"{item_field}.value")
        key = (subject_type.value, value)
        if key in seen:
            continue
        seen.add(key)
        collected.append({"type": subject_type.value, "value": value})
    collected.sort(key=lambda entry: (entry["type"], entry["value"]))
    return tuple(collected)


def subject_json(filters: Sequence[Mapping[str, str]] | None) -> str:
    """Return the canonical JSON array stored in ``subject_json``."""

    normalized = normalize_subject_filters(filters)
    return canonical_json([dict(entry) for entry in normalized])


def subject_hash(filters: Sequence[Mapping[str, str]] | None) -> str:
    """Return the SHA-256 of the canonical subject JSON."""

    return sha256_hex(subject_json(filters))


def derive_subject(
    event_type: MemoryEventType | str,
    filters: Sequence[Mapping[str, Any]] | None = None,
) -> tuple[str, str | None, str, str]:
    """Derive ``(subject_type, subject_id, subject_json, subject_hash)``.

    Filters exist → the most specific filter names the primary subject and the
    whole canonical filter list is stored in ``subject_json``.  Without filters
    a retrieve-style action is ``unknown`` (free text is not a stable subject)
    and everything else is ``global``.
    """

    resolved_type = MemoryEventType.parse(event_type, field="event_type")
    normalized = normalize_subject_filters(filters)
    encoded = canonical_json([dict(entry) for entry in normalized])
    digest = sha256_hex(encoded)
    if not normalized:
        if resolved_type in {MemoryEventType.SEARCH, MemoryEventType.ASK}:
            return MemorySubjectType.UNKNOWN.value, None, encoded, digest
        return MemorySubjectType.GLOBAL.value, MemorySubjectType.GLOBAL.value, encoded, digest
    by_type = {entry["type"]: entry["value"] for entry in normalized}
    for candidate in _SUBJECT_PRIORITY:
        if candidate.value in by_type:
            return candidate.value, by_type[candidate.value], encoded, digest
    # pragma: no cover - _SUBJECT_PRIORITY covers every filter type
    return (
        MemorySubjectType.UNKNOWN.value,
        None,
        encoded,
        digest,
    )


_INTENT_BY_EVENT: dict[MemoryEventType, MemoryIntent] = {
    MemoryEventType.SEARCH: MemoryIntent.RETRIEVE,
    MemoryEventType.ASK: MemoryIntent.RETRIEVE,
    MemoryEventType.CAPTURE: MemoryIntent.CAPTURE,
    MemoryEventType.OPEN: MemoryIntent.RETRIEVE,
    MemoryEventType.UPDATE: MemoryIntent.ORGANIZE,
    MemoryEventType.EXPORT: MemoryIntent.EXPORT,
}


def classify_intent(
    event_type: MemoryEventType | str,
    explicit: MemoryIntent | str | None = None,
) -> MemoryIntent:
    """Return the deterministic intent for an explicit action.

    Entry points may pass an explicit intent from their fixed UI action; no
    model participates, so the mapping is stable across replays.
    """

    if explicit is not None:
        return MemoryIntent.parse(explicit, field="intent")
    resolved = MemoryEventType.parse(event_type, field="event_type")
    return _INTENT_BY_EVENT[resolved]


def entry_content_hash(
    *,
    kind: MemoryKind | str,
    title: str,
    content: str,
    intent: MemoryIntent | str | None,
    subject: str,
) -> str:
    """Hash the full semantic snapshot of one entry revision.

    ``subject`` must already be canonical ``subject_json`` text.  The hash
    deliberately excludes counts, evidence watermarks, ``pinned`` and
    confirmation metadata: refreshing those never creates a semantic revision.
    """

    resolved_kind = MemoryKind.parse(kind, field="kind")
    resolved_intent = (
        MemoryIntent.parse(intent, field="intent").value
        if intent is not None
        else None
    )
    return sha256_hex(
        canonical_json(
            {
                "kind": resolved_kind.value,
                "title": title,
                "content": content,
                "intent": resolved_intent,
                "subject": subject,
            }
        )
    )


@dataclass(frozen=True, slots=True)
class MemoryRef:
    """Decoded ``iwmem1.`` reference bound to one entry revision."""

    entry_id: str
    revision: int
    content_hash: str
    algorithm_version: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "entry_id": self.entry_id,
            "revision": self.revision,
            "content_hash": self.content_hash,
            "algorithm_version": self.algorithm_version,
        }


def encode_ref(
    *,
    entry_id: str,
    revision: int,
    content_hash: str,
    algorithm_version: str,
) -> str:
    """Encode an opaque ``iwmem1.`` ref for one entry revision."""

    from .validation import coerce_sha256, coerce_uuid

    payload = {
        "v": 1,
        "entry_id": coerce_uuid(entry_id, field="entry_id"),
        "revision": _positive_int(revision, field="revision"),
        "content_hash": coerce_sha256(content_hash, field="content_hash"),
        "algorithm_version": _algorithm_version(algorithm_version),
    }
    encoded = base64.urlsafe_b64encode(
        canonical_json(payload).encode("utf-8")
    ).decode("ascii")
    return MEMORY_REF_PREFIX + encoded.rstrip("=")


def decode_ref(ref: str) -> MemoryRef:
    """Decode and validate an ``iwmem1.`` ref; errors are stable codes."""

    from .validation import coerce_sha256, coerce_uuid, is_uuid

    if not isinstance(ref, str) or not ref.startswith(MEMORY_REF_PREFIX):
        raise MemoryInvalidRefError("memory ref is invalid")
    encoded = ref[len(MEMORY_REF_PREFIX) :]
    if not encoded or len(encoded) > 2048:
        raise MemoryInvalidRefError("memory ref is invalid")
    try:
        padding = "=" * (-len(encoded) % 4)
        decoded = base64.urlsafe_b64decode(encoded + padding)
        payload = json.loads(decoded.decode("utf-8"))
    except (ValueError, UnicodeDecodeError) as exc:
        raise MemoryInvalidRefError("memory ref is invalid") from exc
    if not isinstance(payload, dict) or set(payload) != {
        "v",
        "entry_id",
        "revision",
        "content_hash",
        "algorithm_version",
    }:
        raise MemoryInvalidRefError("memory ref is invalid")
    if payload["v"] != 1:
        raise MemoryInvalidRefError("memory ref version is unsupported")
    entry_id = payload["entry_id"]
    if not isinstance(entry_id, str) or not is_uuid(entry_id):
        raise MemoryInvalidRefError("memory ref is invalid")
    revision = payload["revision"]
    if isinstance(revision, bool) or not isinstance(revision, int) or revision < 1:
        raise MemoryInvalidRefError("memory ref is invalid")
    content_hash = payload["content_hash"]
    if not isinstance(content_hash, str):
        raise MemoryInvalidRefError("memory ref is invalid")
    algorithm_version = payload["algorithm_version"]
    if not isinstance(algorithm_version, str):
        raise MemoryInvalidRefError("memory ref is invalid")
    return MemoryRef(
        entry_id=coerce_uuid(entry_id, field="entry_id"),
        revision=revision,
        content_hash=coerce_sha256(content_hash, field="content_hash"),
        algorithm_version=_algorithm_version(algorithm_version),
    )


def coverage(
    *,
    state: MemoryCoverageState | str = MemoryCoverageState.FULL,
    unknown_count: int = 0,
    stale: bool = False,
    reasons: Sequence[Mapping[str, Any]] = (),
) -> dict[str, Any]:
    """Build the shared ``coverage`` block.

    Reasons carry only a stable code and a count: never a secret bucket, a path,
    a query, or content.
    """

    resolved_state = MemoryCoverageState.parse(state, field="coverage.state")
    if isinstance(unknown_count, bool) or not isinstance(unknown_count, int):
        raise ValidationError(
            "coverage.unknown_count must be an integer",
            field="coverage.unknown_count",
        )
    if unknown_count < 0:
        raise ValidationError(
            "coverage.unknown_count must be non-negative",
            field="coverage.unknown_count",
        )
    if not isinstance(stale, bool):
        raise ValidationError("coverage.stale must be a boolean", field="coverage.stale")
    payload_reasons: list[dict[str, Any]] = []
    for reason in reasons:
        if not isinstance(reason, Mapping):
            raise ValidationError(
                "coverage reason must be an object", field="coverage.reasons"
            )
        code = reason.get("code")
        if not isinstance(code, str) or not _coverage_code(code):
            raise ValidationError(
                "coverage reason code must be a stable identifier",
                field="coverage.reasons",
            )
        count = reason.get("count", 1)
        if isinstance(count, bool) or not isinstance(count, int) or count < 0:
            raise ValidationError(
                "coverage reason count must be a non-negative integer",
                field="coverage.reasons",
            )
        payload_reasons.append({"code": code, "count": count})
    return {
        "state": resolved_state.value,
        "unknown_count": unknown_count,
        "stale": stale,
        "reasons": payload_reasons,
    }


def _coverage_code(value: str) -> bool:
    return (
        bool(value)
        and len(value) <= 64
        and value[0].isalpha()
        and all(char.isalnum() or char == "_" for char in value)
    )


def _positive_int(value: Any, *, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 1:
        raise ValidationError(f"{field} must be a positive integer", field=field)
    return value


def _algorithm_version(value: Any) -> str:
    if not isinstance(value, str):
        raise ValidationError("algorithm_version must be text", field="algorithm_version")
    cleaned = value.strip()
    if not cleaned or len(cleaned) > 64:
        raise ValidationError(
            "algorithm_version must be 1-64 characters", field="algorithm_version"
        )
    if not all(char.isalnum() or char in "_.:-" for char in cleaned):
        raise ValidationError(
            "algorithm_version must be a stable identifier",
            field="algorithm_version",
        )
    return cleaned


def normalize_primary_type(value: Any) -> str:
    """Return a canonical item primary type or ``unknown``."""

    try:
        return ItemType.parse(value, field="primary_type").value
    except ValidationError:
        return "unknown"


def format_utc(value: datetime) -> str:
    """Format a UTC datetime for memory tables (delegates to validation)."""

    from .validation import format_timestamp

    return format_timestamp(value)
