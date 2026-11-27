"""Enumerated domain values shared by every InfoWorld entry point."""

from __future__ import annotations

from enum import StrEnum
from typing import Any, TypeVar

from .errors import ValidationError

_E = TypeVar("_E", bound="InfoEnum")


class InfoEnum(StrEnum):
    """Base class for string enums with a strict, structured parser."""

    @classmethod
    def parse(cls: type[_E], value: Any, *, field: str | None = None) -> _E:
        """Coerce ``value`` to this enum or raise :class:`ValidationError`.

        Case and surrounding whitespace are normalised so CLI/JSON inputs can
        be forgiving without weakening persisted values.
        """

        if isinstance(value, cls):
            return value
        if isinstance(value, str):
            candidate = value.strip().lower()
            try:
                return cls(candidate)
            except ValueError:
                pass
        choices = ", ".join(member.value for member in cls)
        raise ValidationError(
            f"{field or 'value'} must be one of: {choices}",
            field=field,
            details={"allowed": [member.value for member in cls]},
        )


class StorageMode(InfoEnum):
    """How the original bytes of an item are retained."""

    INLINE = "inline"
    MANAGED = "managed"
    REFERENCE = "reference"


class ItemType(InfoEnum):
    """Primary semantic type; other views may still present the same item."""

    NOTE = "note"
    DOCUMENT = "document"
    WEBPAGE = "webpage"
    IMAGE = "image"
    AUDIO = "audio"
    VIDEO = "video"
    FILE = "file"
    OTHER = "other"


class ItemFormat(InfoEnum):
    """Intrinsic content format of an item, independent of keyword tags."""

    PDF = "pdf"
    WORD = "word"
    EXCEL = "excel"
    PPT = "ppt"
    HTML = "html"
    MARKDOWN = "markdown"
    JSON = "json"
    TEXT = "text"
    IMAGE = "image"
    AUDIO = "audio"
    VIDEO = "video"


class SecurityLevel(InfoEnum):
    """Data classification used by search and model-routing policy."""

    NORMAL = "normal"
    PRIVATE = "private"
    SECRET = "secret"


class CloudPolicy(InfoEnum):
    """Whether item content may leave the machine for model processing."""

    LOCAL_ONLY = "local_only"
    CLOUD_ALLOWED = "cloud_allowed"


class SourceKind(InfoEnum):
    """Describes where captured information came from."""

    TEXT = "text"
    FILE = "file"
    URL = "url"


class ActorKind(InfoEnum):
    """Who created a revision."""

    USER = "user"
    RULE = "rule"
    PARSER = "parser"
    MODEL = "model"
    AGENT = "agent"
    SYSTEM = "system"
