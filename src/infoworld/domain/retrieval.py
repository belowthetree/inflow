"""Value objects shared by the retrieval channels.

Both the full-text channel and the vector channel return *chunk-level* hits:
answers need ``chunk_id`` and a source locator, which the document-level
:class:`~infoworld.domain.models.SearchResult` cannot provide.  Filters are
expressed once here so every channel applies exactly the same visibility and
metadata constraints.
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from typing import Any

from .enums import ItemType, SecurityLevel
from .errors import ValidationError
from .validation import ensure_utc

__all__ = [
    "MAX_FILTER_TAGS",
    "MAX_FILTER_TAG_LENGTH",
    "ChunkSearchHit",
    "SearchFilters",
    "VectorHit",
]

MAX_FILTER_TAGS = 8
MAX_FILTER_TAG_LENGTH = 64


def _clean_category(value: str | None) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError("category must be text", field="category")
    cleaned = value.strip()
    if not cleaned:
        return None
    if len(cleaned) > 120:
        raise ValidationError(
            "category must be at most 120 characters", field="category"
        )
    return cleaned


def _clean_tags(value: tuple[str, ...] | list[str] | None) -> tuple[str, ...]:
    if value is None:
        return ()
    if isinstance(value, str):
        raise ValidationError("tags must be a list of strings", field="tags")
    cleaned: list[str] = []
    seen: set[str] = set()
    for tag in value:
        if not isinstance(tag, str):
            raise ValidationError("tags must contain text", field="tags")
        label = tag.strip()
        if not label:
            continue
        if len(label) > MAX_FILTER_TAG_LENGTH:
            raise ValidationError(
                f"each tag must be at most {MAX_FILTER_TAG_LENGTH} characters",
                field="tags",
            )
        key = label.casefold()
        if key in seen:
            continue
        seen.add(key)
        cleaned.append(label)
    if len(cleaned) > MAX_FILTER_TAGS:
        raise ValidationError(
            f"at most {MAX_FILTER_TAGS} tags may be filtered",
            field="tags",
        )
    return tuple(cleaned)


@dataclass(frozen=True, slots=True)
class SearchFilters:
    """Metadata and visibility constraints applied before scoring.

    ``security_level=SECRET`` is rejected: secret items never enter retrieval
    or model context, and a caller must not be able to opt them in.
    """

    item_type: ItemType | None = None
    category: str | None = None
    tags: tuple[str, ...] = ()
    updated_after: datetime | None = None
    updated_before: datetime | None = None
    security_level: SecurityLevel | None = None

    def __post_init__(self) -> None:
        item_type = self.item_type
        if item_type is not None:
            object.__setattr__(
                self,
                "item_type",
                ItemType.parse(item_type, field="item_type"),
            )
        object.__setattr__(self, "category", _clean_category(self.category))
        object.__setattr__(self, "tags", _clean_tags(list(self.tags)))
        for name in ("updated_after", "updated_before"):
            value = getattr(self, name)
            if value is not None:
                object.__setattr__(
                    self, name, ensure_utc(value, field=name)
                )
        if (
            self.updated_after is not None
            and self.updated_before is not None
            and self.updated_before < self.updated_after
        ):
            raise ValidationError(
                "updated_before must not be earlier than updated_after",
                field="updated_before",
            )
        if self.security_level is not None:
            resolved = SecurityLevel.parse(
                self.security_level, field="security_level"
            )
            if resolved is SecurityLevel.SECRET:
                raise ValidationError(
                    "secret items are not available to retrieval",
                    field="security_level",
                )
            object.__setattr__(self, "security_level", resolved)

    def is_empty(self) -> bool:
        return (
            self.item_type is None
            and self.category is None
            and not self.tags
            and self.updated_after is None
            and self.updated_before is None
            and self.security_level is None
        )

    def to_dict(self) -> dict[str, Any]:
        """Return a JSON-safe representation for API/CLI/MCP payloads."""

        return {
            "item_type": (
                self.item_type.value if self.item_type is not None else None
            ),
            "category": self.category,
            "tags": list(self.tags),
            "updated_after": (
                self.updated_after.isoformat()
                if self.updated_after is not None
                else None
            ),
            "updated_before": (
                self.updated_before.isoformat()
                if self.updated_before is not None
                else None
            ),
            "security_level": (
                self.security_level.value
                if self.security_level is not None
                else None
            ),
        }


@dataclass(frozen=True, slots=True)
class ChunkSearchHit:
    """One chunk matched by the full-text channel."""

    chunk_id: str
    item_id: str
    document_id: str
    title: str
    primary_type: str
    category: str | None
    tags: tuple[str, ...]
    content: str
    snippet: str
    updated_at: datetime
    source_locator: str | None
    cloud_policy: str
    security_level: str
    bm25_rank: float

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "updated_at", ensure_utc(self.updated_at, field="updated_at")
        )


@dataclass(frozen=True, slots=True)
class VectorHit:
    """One chunk matched by the vector channel (cosine similarity)."""

    chunk_id: str
    item_id: str
    document_id: str
    title: str
    primary_type: str
    category: str | None
    tags: tuple[str, ...]
    content: str
    updated_at: datetime
    source_locator: str | None
    cloud_policy: str
    security_level: str
    similarity: float

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "updated_at", ensure_utc(self.updated_at, field="updated_at")
        )
