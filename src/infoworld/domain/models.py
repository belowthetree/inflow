"""Immutable domain entities for the InfoWorld M1 core.

IDs are canonical UUID strings, timestamps are timezone-aware UTC datetimes,
and all persisted text fields are plain Python strings.  Constructors validate
and normalise their arguments so repositories and connectors cannot persist
structurally invalid rows by accident.
"""

from __future__ import annotations

import math
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, Mapping

from .enums import (
    ActorKind,
    CloudPolicy,
    ItemType,
    SecurityLevel,
    SourceKind,
    StorageMode,
)
from .errors import ValidationError
from .validation import (
    coerce_mapping,
    coerce_object_key,
    coerce_sha256,
    coerce_uuid,
    ensure_utc,
    normalize_category,
    normalize_format,
    normalize_mime_type,
    normalize_tags,
    normalize_title,
    utc_now,
)


def _coerce_enum(enum_type: type, value: Any, field_name: str) -> Any:
    return enum_type.parse(value, field=field_name)


def _validate_revision(value: int, *, field_name: str = "revision") -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 1:
        raise ValidationError(
            f"{field_name} must be a positive integer", field=field_name
        )
    return value


def _optional_text(value: str | None, *, field_name: str) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError(f"{field_name} must be text", field=field_name)
    stripped = value.strip()
    return stripped or None


@dataclass(frozen=True, slots=True)
class Item:
    """An information item: the stable identity shared by all views."""

    id: str
    title: str
    primary_type: ItemType = ItemType.NOTE
    security_level: SecurityLevel = SecurityLevel.NORMAL
    cloud_policy: CloudPolicy = CloudPolicy.LOCAL_ONLY
    current_revision: int = 1
    created_at: datetime = field(default_factory=utc_now)
    updated_at: datetime = field(default_factory=utc_now)
    summary: str | None = None
    deleted_at: datetime | None = None
    category: str | None = None
    tags: tuple[str, ...] = ()
    format: str | None = None

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", coerce_uuid(self.id, field="id"))
        object.__setattr__(
            self, "title", normalize_title(self.title, field="title")
        )
        object.__setattr__(
            self,
            "primary_type",
            _coerce_enum(ItemType, self.primary_type, "primary_type"),
        )
        object.__setattr__(
            self,
            "security_level",
            _coerce_enum(SecurityLevel, self.security_level, "security_level"),
        )
        object.__setattr__(
            self,
            "cloud_policy",
            _coerce_enum(CloudPolicy, self.cloud_policy, "cloud_policy"),
        )
        object.__setattr__(
            self,
            "current_revision",
            _validate_revision(self.current_revision, field_name="current_revision"),
        )
        created = ensure_utc(self.created_at, field="created_at")
        updated = ensure_utc(self.updated_at, field="updated_at")
        if updated < created:
            raise ValidationError(
                "updated_at must not be earlier than created_at",
                field="updated_at",
            )
        object.__setattr__(self, "created_at", created)
        object.__setattr__(self, "updated_at", updated)
        object.__setattr__(self, "summary", _optional_text(self.summary, field_name="summary"))
        object.__setattr__(
            self,
            "category",
            normalize_category(self.category, field="category"),
        )
        object.__setattr__(
            self,
            "tags",
            normalize_tags(self.tags, field="tags"),
        )
        object.__setattr__(
            self,
            "format",
            normalize_format(self.format),
        )
        if self.deleted_at is not None:
            object.__setattr__(
                self,
                "deleted_at",
                ensure_utc(self.deleted_at, field="deleted_at"),
            )


@dataclass(frozen=True, slots=True)
class Source:
    """Where an item came from (inline text, a file path, or a URL)."""

    id: str
    item_id: str
    kind: SourceKind
    uri: str
    captured_at: datetime = field(default_factory=utc_now)
    source_app: str | None = None
    metadata: Mapping[str, Any] = field(default_factory=dict)

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", coerce_uuid(self.id, field="id"))
        object.__setattr__(
            self, "item_id", coerce_uuid(self.item_id, field="item_id")
        )
        object.__setattr__(
            self, "kind", _coerce_enum(SourceKind, self.kind, "kind")
        )
        if not isinstance(self.uri, str) or not self.uri.strip():
            raise ValidationError("uri must be non-empty text", field="uri")
        object.__setattr__(self, "uri", self.uri.strip())
        object.__setattr__(
            self, "captured_at", ensure_utc(self.captured_at, field="captured_at")
        )
        object.__setattr__(
            self,
            "source_app",
            _optional_text(self.source_app, field_name="source_app"),
        )
        object.__setattr__(
            self,
            "metadata",
            coerce_mapping(self.metadata, field="metadata"),
        )


@dataclass(frozen=True, slots=True)
class Asset:
    """The original bytes of an item, managed in the object store or referenced.

    ``managed`` assets have an ``object_key`` and content-addressed bytes in the
    object store.  ``reference`` assets have no object key and keep only the
    hash/metadata; the live path lives on the associated :class:`Source`.
    """

    id: str
    item_id: str
    storage_mode: StorageMode
    original_name: str
    mime_type: str
    size_bytes: int
    sha256: str
    created_at: datetime = field(default_factory=utc_now)
    object_key: str | None = None

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", coerce_uuid(self.id, field="id"))
        object.__setattr__(
            self, "item_id", coerce_uuid(self.item_id, field="item_id")
        )
        object.__setattr__(
            self,
            "storage_mode",
            _coerce_enum(StorageMode, self.storage_mode, "storage_mode"),
        )
        if not isinstance(self.original_name, str) or not self.original_name.strip():
            raise ValidationError(
                "original_name must be non-empty text", field="original_name"
            )
        object.__setattr__(self, "original_name", self.original_name.strip())
        if not isinstance(self.mime_type, str) or not self.mime_type.strip():
            raise ValidationError("mime_type must be non-empty text", field="mime_type")
        object.__setattr__(
            self,
            "mime_type",
            normalize_mime_type(self.mime_type, default=self.mime_type),
        )
        if (
            isinstance(self.size_bytes, bool)
            or not isinstance(self.size_bytes, int)
            or self.size_bytes < 0
        ):
            raise ValidationError(
                "size_bytes must be a non-negative integer", field="size_bytes"
            )
        object.__setattr__(
            self, "sha256", coerce_sha256(self.sha256, field="sha256")
        )
        object.__setattr__(
            self, "created_at", ensure_utc(self.created_at, field="created_at")
        )
        if self.object_key is not None:
            object.__setattr__(
                self,
                "object_key",
                coerce_object_key(self.object_key, field="object_key"),
            )
        if self.storage_mode is StorageMode.MANAGED and self.object_key is None:
            raise ValidationError(
                "managed assets require an object_key", field="object_key"
            )
        if self.storage_mode is StorageMode.REFERENCE and self.object_key is not None:
            raise ValidationError(
                "reference assets must not have an object_key", field="object_key"
            )
        if (
            self.object_key is not None
            and self.object_key.rsplit("/", 1)[-1] != self.sha256
        ):
            raise ValidationError(
                "object_key must end with the asset sha256", field="object_key"
            )


@dataclass(frozen=True, slots=True)
class Document:
    """A revision of canonical, searchable text derived from an item."""

    id: str
    item_id: str
    revision: int
    canonical_text: str
    parser_id: str
    parser_version: str
    content_hash: str
    created_at: datetime = field(default_factory=utc_now)
    source_locator: str | None = None

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", coerce_uuid(self.id, field="id"))
        object.__setattr__(
            self, "item_id", coerce_uuid(self.item_id, field="item_id")
        )
        object.__setattr__(
            self,
            "revision",
            _validate_revision(self.revision, field_name="revision"),
        )
        if not isinstance(self.canonical_text, str):
            raise ValidationError(
                "canonical_text must be text", field="canonical_text"
            )
        if not isinstance(self.parser_id, str) or not self.parser_id.strip():
            raise ValidationError(
                "parser_id must be non-empty text", field="parser_id"
            )
        object.__setattr__(self, "parser_id", self.parser_id.strip())
        if (
            not isinstance(self.parser_version, str)
            or not self.parser_version.strip()
        ):
            raise ValidationError(
                "parser_version must be non-empty text", field="parser_version"
            )
        object.__setattr__(self, "parser_version", self.parser_version.strip())
        object.__setattr__(
            self,
            "content_hash",
            coerce_sha256(self.content_hash, field="content_hash"),
        )
        object.__setattr__(
            self, "created_at", ensure_utc(self.created_at, field="created_at")
        )
        object.__setattr__(
            self,
            "source_locator",
            _optional_text(self.source_locator, field_name="source_locator"),
        )


@dataclass(frozen=True, slots=True)
class Revision:
    """An immutable revision marker recording who changed an item and how."""

    id: str
    item_id: str
    revision: int
    patch: Mapping[str, Any]
    actor: ActorKind = ActorKind.USER
    created_at: datetime = field(default_factory=utc_now)

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", coerce_uuid(self.id, field="id"))
        object.__setattr__(
            self, "item_id", coerce_uuid(self.item_id, field="item_id")
        )
        object.__setattr__(
            self,
            "revision",
            _validate_revision(self.revision, field_name="revision"),
        )
        object.__setattr__(
            self, "patch", coerce_mapping(self.patch, field="patch")
        )
        object.__setattr__(
            self, "actor", _coerce_enum(ActorKind, self.actor, "actor")
        )
        object.__setattr__(
            self, "created_at", ensure_utc(self.created_at, field="created_at")
        )


@dataclass(frozen=True, slots=True)
class DocumentChunk:
    """A searchable span of one document revision in an index generation."""

    id: str
    document_id: str
    item_id: str
    revision: int
    generation: int
    ordinal: int
    content: str
    content_hash: str
    char_start: int
    char_end: int
    chunker_version: str
    created_at: datetime = field(default_factory=utc_now)
    heading: str | None = None

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", coerce_uuid(self.id, field="id"))
        object.__setattr__(
            self, "document_id", coerce_uuid(self.document_id, field="document_id")
        )
        object.__setattr__(
            self, "item_id", coerce_uuid(self.item_id, field="item_id")
        )
        object.__setattr__(
            self, "revision", _validate_revision(self.revision, field_name="revision")
        )
        if (
            isinstance(self.generation, bool)
            or not isinstance(self.generation, int)
            or self.generation < 1
        ):
            raise ValidationError(
                "generation must be a positive integer", field="generation"
            )
        if (
            isinstance(self.ordinal, bool)
            or not isinstance(self.ordinal, int)
            or self.ordinal < 0
        ):
            raise ValidationError(
                "ordinal must be a non-negative integer", field="ordinal"
            )
        if not isinstance(self.content, str) or not self.content.strip():
            raise ValidationError(
                "content must be non-empty text", field="content"
            )
        object.__setattr__(
            self, "content_hash", coerce_sha256(self.content_hash, field="content_hash")
        )
        for name in ("char_start", "char_end"):
            value = getattr(self, name)
            if isinstance(value, bool) or not isinstance(value, int) or value < 0:
                raise ValidationError(
                    f"{name} must be a non-negative integer", field=name
                )
        if self.char_end < self.char_start:
            raise ValidationError(
                "char_end must not be earlier than char_start", field="char_end"
            )
        if not isinstance(self.chunker_version, str) or not self.chunker_version.strip():
            raise ValidationError(
                "chunker_version must be non-empty text", field="chunker_version"
            )
        object.__setattr__(
            self, "chunker_version", self.chunker_version.strip()
        )
        object.__setattr__(
            self, "created_at", ensure_utc(self.created_at, field="created_at")
        )
        object.__setattr__(
            self, "heading", _optional_text(self.heading, field_name="heading")
        )


@dataclass(frozen=True, slots=True)
class ItemDetail:
    """An item plus all of its M1 related records.

    Common item fields (``id``, ``title``, ``primary_type``, ...) are also
    readable directly from the detail object for convenience.
    """

    item: Item
    sources: tuple[Source, ...] = ()
    assets: tuple[Asset, ...] = ()
    documents: tuple[Document, ...] = ()
    revisions: tuple[Revision, ...] = ()

    def __post_init__(self) -> None:
        if not isinstance(self.item, Item):
            raise ValidationError("item must be an Item", field="item")
        for name in ("sources", "assets", "documents", "revisions"):
            value = getattr(self, name)
            if not isinstance(value, tuple):
                object.__setattr__(self, name, tuple(value))

    def __getattr__(self, name: str) -> Any:
        item = object.__getattribute__(self, "item")
        try:
            return getattr(item, name)
        except AttributeError as exc:
            raise AttributeError(
                f"{type(self).__name__!s} has no attribute {name!r}"
            ) from exc

    @property
    def latest_document(self) -> Document | None:
        """Return the highest-revision document, if any."""

        if not self.documents:
            return None
        return max(self.documents, key=lambda document: document.revision)


@dataclass(frozen=True, slots=True)
class SearchResult:
    """A single full-text hit, ranked with higher scores first."""

    item_id: str
    document_id: str
    title: str
    snippet: str
    score: float
    primary_type: ItemType = ItemType.NOTE
    updated_at: datetime = field(default_factory=utc_now)

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "item_id", coerce_uuid(self.item_id, field="item_id")
        )
        object.__setattr__(
            self,
            "document_id",
            coerce_uuid(self.document_id, field="document_id"),
        )
        if not isinstance(self.title, str) or not self.title.strip():
            raise ValidationError("title must be non-empty text", field="title")
        if not isinstance(self.snippet, str):
            raise ValidationError("snippet must be text", field="snippet")
        if not isinstance(self.score, (int, float)) or isinstance(self.score, bool):
            raise ValidationError("score must be numeric", field="score")
        score = float(self.score)
        if not math.isfinite(score):
            raise ValidationError("score must be finite", field="score")
        object.__setattr__(self, "score", score)
        object.__setattr__(
            self,
            "primary_type",
            _coerce_enum(ItemType, self.primary_type, "primary_type"),
        )
        object.__setattr__(
            self, "updated_at", ensure_utc(self.updated_at, field="updated_at")
        )
