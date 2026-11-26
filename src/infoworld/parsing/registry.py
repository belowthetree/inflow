"""Parser registry with capability matching and resource limits.

The registry is the single entry point used by the background worker.  It
chooses a parser from declarative capabilities, enforces the input byte limit
before calling the plugin, and validates the returned result (type, provenance,
and canonical-text length) before anything reaches the database.
"""

from __future__ import annotations

from dataclasses import dataclass

from ..domain.errors import ValidationError
from .contracts import (
    ParserCapabilities,
    ParserInput,
    ParserPlugin,
    ParserResult,
)
from .errors import (
    ParserContractError,
    ParserExecutionError,
    ParserInputTooLargeError,
    ParserOutputTooLargeError,
    ParserRegistrationError,
    ParsingError,
    UnsupportedFormatError,
)

DEFAULT_MAX_INPUT_BYTES = 5 * 1024 * 1024
DEFAULT_MAX_TEXT_CHARS = 1_000_000


@dataclass(frozen=True, slots=True)
class _RegisteredParser:
    order: int
    plugin: ParserPlugin


class ParserRegistry:
    """Ordered collection of parser plugins with deterministic selection."""

    def __init__(
        self,
        *,
        max_input_bytes: int = DEFAULT_MAX_INPUT_BYTES,
        max_text_chars: int = DEFAULT_MAX_TEXT_CHARS,
    ) -> None:
        self._max_input_bytes = _positive_int(
            max_input_bytes, field="max_input_bytes"
        )
        self._max_text_chars = _positive_int(
            max_text_chars, field="max_text_chars"
        )
        self._by_id: dict[str, _RegisteredParser] = {}
        self._next_order = 0

    @property
    def max_input_bytes(self) -> int:
        return self._max_input_bytes

    @property
    def max_text_chars(self) -> int:
        return self._max_text_chars

    @property
    def parser_ids(self) -> tuple[str, ...]:
        return tuple(
            entry.plugin.id
            for entry in sorted(
                self._by_id.values(), key=lambda entry: entry.order
            )
        )

    @property
    def parsers(self) -> tuple[ParserPlugin, ...]:
        return tuple(
            entry.plugin
            for entry in sorted(
                self._by_id.values(), key=lambda entry: entry.order
            )
        )

    def register(self, parser: ParserPlugin, *, replace: bool = False) -> None:
        """Register ``parser``; duplicate ids fail unless ``replace`` is true."""

        if not isinstance(parser, ParserPlugin):
            raise ParserRegistrationError(
                "parser must derive from ParserPlugin",
                details={"type": type(parser).__name__},
            )
        parser_id = getattr(parser, "id", None)
        version = getattr(parser, "version", None)
        capabilities = getattr(parser, "capabilities", None)
        if not isinstance(parser_id, str) or not parser_id.strip():
            raise ParserRegistrationError("parser id must be non-empty text")
        if not isinstance(version, str) or not version.strip():
            raise ParserRegistrationError(
                "parser version must be non-empty text",
                details={"parser_id": parser_id},
            )
        if not isinstance(capabilities, ParserCapabilities):
            raise ParserRegistrationError(
                "parser capabilities must be ParserCapabilities",
                details={"parser_id": parser_id},
            )
        normalized_id = parser_id.strip()
        if normalized_id in self._by_id and not replace:
            raise ParserRegistrationError(
                f"parser already registered: {normalized_id}",
                details={"parser_id": normalized_id},
            )
        if normalized_id in self._by_id:
            order = self._by_id[normalized_id].order
        else:
            order = self._next_order
            self._next_order += 1
        self._by_id[normalized_id] = _RegisteredParser(order=order, plugin=parser)

    def unregister(self, parser_id: str) -> bool:
        return self._by_id.pop(parser_id, None) is not None

    def get(self, parser_id: str) -> ParserPlugin | None:
        entry = self._by_id.get(parser_id)
        return entry.plugin if entry is not None else None

    def select(self, parser_input: ParserInput) -> ParserPlugin:
        """Return the highest-priority matching parser.

        Ties are resolved by registration order, making built-in selection
        deterministic.  Unknown input raises :class:`UnsupportedFormatError`
        with the MIME type, extension, and registered parser ids so the job
        error is diagnosable without discarding the original bytes.
        """

        if not isinstance(parser_input, ParserInput):
            raise ParserContractError("parser_input must be a ParserInput")
        candidates = [
            entry
            for entry in self._by_id.values()
            if entry.plugin.capabilities.matches(parser_input)
        ]
        if not candidates:
            raise UnsupportedFormatError(
                "no parser supports this input format",
                details={
                    "mime_type": parser_input.mime_type,
                    "extension": parser_input.extension,
                    "original_name": parser_input.original_name,
                    "registered_parsers": list(self.parser_ids),
                },
            )
        chosen = min(
            candidates,
            key=lambda entry: (
                -entry.plugin.capabilities.priority,
                entry.order,
            ),
        )
        return chosen.plugin

    def parse(self, parser_input: ParserInput) -> ParserResult:
        """Select a parser, enforce limits, and validate the result."""

        if not isinstance(parser_input, ParserInput):
            raise ParserContractError("parser_input must be a ParserInput")
        if parser_input.size_bytes > self._max_input_bytes:
            raise ParserInputTooLargeError(
                "input exceeds the parser size limit",
                details={
                    "size_bytes": parser_input.size_bytes,
                    "max_input_bytes": self._max_input_bytes,
                    "item_id": parser_input.item_id,
                },
            )
        parser = self.select(parser_input)
        try:
            result = parser.parse(parser_input)
        except ParsingError:
            raise
        except Exception as exc:  # noqa: BLE001 - plugin boundary must isolate
            raise ParserExecutionError(
                "parser raised an unexpected error",
                details={
                    "parser_id": parser.id,
                    "parser_version": parser.version,
                    "exception_type": type(exc).__name__,
                },
            ) from exc
        self._validate_result(parser, result)
        if len(result.text) > self._max_text_chars:
            raise ParserOutputTooLargeError(
                "canonical text exceeds the parser output limit",
                details={
                    "text_length": len(result.text),
                    "max_text_chars": self._max_text_chars,
                    "parser_id": parser.id,
                },
            )
        return result

    @staticmethod
    def _validate_result(
        parser: ParserPlugin, result: ParserResult
    ) -> None:
        if not isinstance(result, ParserResult):
            raise ParserContractError(
                "parser must return a ParserResult",
                details={
                    "parser_id": parser.id,
                    "result_type": type(result).__name__,
                },
            )
        if result.parser_id != parser.id:
            raise ParserContractError(
                "parser result id does not match the selected parser",
                details={
                    "parser_id": parser.id,
                    "result_parser_id": result.parser_id,
                },
            )
        if result.parser_version != parser.version:
            raise ParserContractError(
                "parser result version does not match the selected parser",
                details={
                    "parser_id": parser.id,
                    "parser_version": parser.version,
                    "result_parser_version": result.parser_version,
                },
            )


def _positive_int(value: int, *, field: str) -> int:
    if isinstance(value, bool) or not isinstance(value, int) or value < 1:
        raise ValidationError(f"{field} must be a positive integer", field=field)
    return value
