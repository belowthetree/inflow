"""Parser plugin contract: input, result, capabilities, and base class.

A parser is a pure function over bytes.  It receives an immutable
:class:`ParserInput` (already limited in size by the registry) and returns a
:class:`ParserResult` containing canonical text plus diagnostic metadata.  It
must not execute the input, perform network access, or write to the database.
"""

from __future__ import annotations

import json
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from pathlib import PurePath
from types import MappingProxyType
from typing import Any, ClassVar, Mapping

from ..domain.errors import ValidationError
from ..domain.validation import coerce_uuid, normalize_mime_type
from .errors import ParserContractError


def _coerce_metadata(
    value: Mapping[str, Any] | None, *, field_name: str
) -> Mapping[str, Any]:
    if value is None:
        return MappingProxyType({})
    if not isinstance(value, Mapping):
        raise ParserContractError(f"{field_name} must be a mapping", code="parser_contract_error")
    copied: dict[str, Any] = {}
    for key, item in value.items():
        if not isinstance(key, str):
            raise ParserContractError(
                f"{field_name} keys must be strings", code="parser_contract_error"
            )
        copied[key] = item
    try:
        json.dumps(copied, ensure_ascii=False, allow_nan=False)
    except (TypeError, ValueError) as exc:
        raise ParserContractError(
            f"{field_name} must contain JSON-serialisable values",
            code="parser_contract_error",
        ) from exc
    return MappingProxyType(copied)


@dataclass(frozen=True, slots=True)
class ParserInput:
    """Read-only bytes plus the provenance needed for capability matching."""

    item_id: str
    data: bytes
    mime_type: str
    original_name: str
    source_locator: str | None = None
    asset_id: str | None = None
    metadata: Mapping[str, Any] = field(default_factory=dict)

    def __post_init__(self) -> None:
        object.__setattr__(self, "item_id", coerce_uuid(self.item_id, field="item_id"))
        if isinstance(self.data, (bytearray, memoryview)):
            object.__setattr__(self, "data", bytes(self.data))
        if not isinstance(self.data, bytes):
            raise ValidationError("data must be bytes", field="data")
        if not isinstance(self.original_name, str) or not self.original_name.strip():
            raise ValidationError(
                "original_name must be non-empty text", field="original_name"
            )
        object.__setattr__(self, "original_name", self.original_name.strip())
        object.__setattr__(
            self,
            "mime_type",
            normalize_mime_type(self.mime_type),
        )
        if self.source_locator is not None:
            if not isinstance(self.source_locator, str):
                raise ValidationError(
                    "source_locator must be text", field="source_locator"
                )
            cleaned = self.source_locator.strip()
            object.__setattr__(self, "source_locator", cleaned or None)
        if self.asset_id is not None:
            object.__setattr__(
                self, "asset_id", coerce_uuid(self.asset_id, field="asset_id")
            )
        object.__setattr__(
            self,
            "metadata",
            _coerce_metadata(self.metadata, field_name="metadata"),
        )

    @property
    def size_bytes(self) -> int:
        return len(self.data)

    @property
    def extension(self) -> str:
        """Lower-case file extension including the leading dot (or ``""``)."""

        return PurePath(self.original_name).suffix.lower()


@dataclass(frozen=True, slots=True)
class ParserResult:
    """Canonical text and diagnostics produced by one parser."""

    text: str
    parser_id: str
    parser_version: str
    title: str | None = None
    language: str | None = None
    metadata: Mapping[str, Any] = field(default_factory=dict)
    warnings: tuple[str, ...] = ()
    source_locator: str | None = None

    def __post_init__(self) -> None:
        if not isinstance(self.text, str):
            raise ParserContractError("text must be a string")
        for name, value in (
            ("parser_id", self.parser_id),
            ("parser_version", self.parser_version),
        ):
            if not isinstance(value, str) or not value.strip():
                raise ParserContractError(f"{name} must be non-empty text")
            object.__setattr__(self, name, value.strip())
        for name, value in (("title", self.title), ("language", self.language)):
            if value is not None:
                if not isinstance(value, str):
                    raise ParserContractError(f"{name} must be text")
                cleaned = value.strip()
                object.__setattr__(self, name, cleaned or None)
        if self.source_locator is not None:
            if not isinstance(self.source_locator, str):
                raise ParserContractError("source_locator must be text")
            cleaned = self.source_locator.strip()
            object.__setattr__(self, "source_locator", cleaned or None)
        object.__setattr__(
            self,
            "metadata",
            _coerce_metadata(self.metadata, field_name="metadata"),
        )
        warnings = self.warnings
        if isinstance(warnings, str) or not isinstance(warnings, (tuple, list)):
            raise ParserContractError("warnings must be a sequence of strings")
        normalized: list[str] = []
        for warning in warnings:
            if not isinstance(warning, str):
                raise ParserContractError("warnings must contain text")
            cleaned = warning.strip()
            if cleaned:
                normalized.append(cleaned)
        object.__setattr__(self, "warnings", tuple(normalized))

    @property
    def text_length(self) -> int:
        return len(self.text)


@dataclass(frozen=True, slots=True)
class ParserCapabilities:
    """Declarative matching rules a registry uses to select a parser.

    A parser matches when any of its declared MIME types, MIME prefixes, MIME
    suffixes, or file extensions match the input.  Higher ``priority`` values
    win when multiple parsers match, so a Markdown parser can override the
    generic text parser for ``text/markdown``.
    """

    mime_types: frozenset[str] = frozenset()
    mime_prefixes: tuple[str, ...] = ()
    mime_suffixes: tuple[str, ...] = ()
    extensions: frozenset[str] = frozenset()
    priority: int = 0

    def __post_init__(self) -> None:
        if isinstance(self.priority, bool) or not isinstance(self.priority, int):
            raise ValidationError("priority must be an integer", field="priority")
        normalized_types = frozenset(
            normalize_mime_type(value) for value in self.mime_types
        )
        normalized_extensions: set[str] = set()
        for extension in self.extensions:
            if not isinstance(extension, str):
                raise ValidationError(
                    "extensions must be strings", field="extensions"
                )
            normalized = extension.strip().lower()
            if normalized and not normalized.startswith("."):
                normalized = f".{normalized}"
            if not normalized or "/" in normalized or "\\" in normalized:
                raise ValidationError(
                    "extensions must look like '.txt'", field="extensions"
                )
            normalized_extensions.add(normalized)
        prefixes = tuple(
            value.strip().lower() for value in self.mime_prefixes
        )
        suffixes = tuple(
            value.strip().lower() for value in self.mime_suffixes
        )
        for field_name, values in (
            ("mime_prefixes", self.mime_prefixes),
            ("mime_suffixes", self.mime_suffixes),
        ):
            if not all(isinstance(value, str) and value.strip() for value in values):
                raise ValidationError(
                    f"{field_name} must contain non-empty strings",
                    field=field_name,
                )
        object.__setattr__(self, "mime_types", normalized_types)
        object.__setattr__(self, "extensions", frozenset(normalized_extensions))
        object.__setattr__(self, "mime_prefixes", prefixes)
        object.__setattr__(self, "mime_suffixes", suffixes)

    def matches(self, parser_input: ParserInput) -> bool:
        extension = parser_input.extension
        mime_type = parser_input.mime_type
        if extension and extension in self.extensions:
            return True
        if mime_type in self.mime_types:
            return True
        if any(mime_type.startswith(prefix) for prefix in self.mime_prefixes):
            return True
        return any(mime_type.endswith(suffix) for suffix in self.mime_suffixes)


class ParserPlugin(ABC):
    """Base class for built-in and future external parsers.

    Subclasses declare a stable ``id``/``version`` pair and capabilities, and
    implement :meth:`parse`.  The registry stamps nothing: results must carry
    the plugin's own id and version so persisted documents record provenance.
    """

    id: ClassVar[str]
    version: ClassVar[str]
    capabilities: ParserCapabilities

    @property
    def display_name(self) -> str:
        return self.id

    @abstractmethod
    def parse(self, parser_input: ParserInput) -> ParserResult:
        """Return canonical text for ``parser_input`` or raise ``ParsingError``."""
