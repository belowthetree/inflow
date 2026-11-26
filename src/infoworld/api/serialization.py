"""JSON-safe conversion helpers for the application API boundary.

Domain objects are immutable dataclasses that contain enums, timezone-aware
``datetime`` values and read-only mappings.  Entry points (CLI, MCP, future
IPC/desktop bridge) must never serialize those objects directly; this module is
the single place that knows how to turn them into plain JSON structures.
"""

from __future__ import annotations

from dataclasses import fields, is_dataclass
from datetime import datetime, timezone
from enum import Enum
from pathlib import Path
from typing import Any, Mapping

__all__ = [
    "detail_payload",
    "item_payload",
    "search_result_payload",
    "to_jsonable",
]


def _datetime_to_text(value: datetime) -> str:
    """Return an ISO-8601 UTC string, rejecting naive datetimes."""

    if value.tzinfo is None or value.utcoffset() is None:
        # Domain models already reject naive values; this is a defensive
        # boundary check so malformed data can never leak out silently.
        raise ValueError("datetime values must be timezone-aware")
    return value.astimezone(timezone.utc).isoformat(timespec="microseconds")


def to_jsonable(value: Any) -> Any:
    """Recursively convert a domain object into JSON-serialisable values.

    ``Enum`` values become their string value, datetimes become ISO-8601 UTC
    text, dataclasses become dictionaries, mappings/sequences are converted
    recursively, and paths become strings.  Primitive values pass through
    unchanged.
    """

    if isinstance(value, Enum):
        return value.value
    if isinstance(value, datetime):
        return _datetime_to_text(value)
    if isinstance(value, Path):
        return str(value)
    if value is None or isinstance(value, (str, int, float, bool)):
        return value
    if is_dataclass(value) and not isinstance(value, type):
        return {
            field.name: to_jsonable(getattr(value, field.name))
            for field in fields(value)
        }
    if isinstance(value, Mapping):
        return {str(key): to_jsonable(item) for key, item in value.items()}
    if isinstance(value, (list, tuple, set, frozenset)):
        return [to_jsonable(item) for item in value]
    raise TypeError(
        f"value of type {type(value).__name__} is not JSON-serialisable"
    )


def item_payload(item: Any) -> dict[str, Any]:
    """Serialize an :class:`~infoworld.domain.models.Item`."""

    payload = to_jsonable(item)
    if not isinstance(payload, dict):  # pragma: no cover - defensive guard
        raise TypeError("item did not serialize to an object")
    return payload


def detail_payload(detail: Any) -> dict[str, Any]:
    """Serialize an item plus its sources, assets, documents, and revisions.

    The common item fields are flattened at the top level (``id``, ``title``,
    ...) so callers do not need to know about the internal :class:`ItemDetail`
    wrapper.  Related records are grouped under their collection names.
    """

    payload = item_payload(detail.item)
    payload["sources"] = [to_jsonable(source) for source in detail.sources]
    payload["assets"] = [to_jsonable(asset) for asset in detail.assets]
    payload["documents"] = [
        to_jsonable(document) for document in detail.documents
    ]
    payload["revisions"] = [
        to_jsonable(revision) for revision in detail.revisions
    ]
    latest = detail.latest_document
    payload["latest_document_id"] = latest.id if latest is not None else None
    return payload


def search_result_payload(result: Any) -> dict[str, Any]:
    """Serialize a single full-text hit without exposing storage internals."""

    payload = to_jsonable(result)
    if not isinstance(payload, dict):  # pragma: no cover - defensive guard
        raise TypeError("search result did not serialize to an object")
    return payload
