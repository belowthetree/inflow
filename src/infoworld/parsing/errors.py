"""Structured errors raised by parsers and the parser registry.

Every error derives from :class:`~infoworld.domain.errors.InfoWorldError`, so
callers receive a stable machine-readable ``code``.  The ``retryable`` flag is
advisory: the job layer uses it to decide whether a failed parse should be
retried or recorded as a permanent failure.  Parsing input is treated as
untrusted data and is never executed.
"""

from __future__ import annotations

from typing import Any, Mapping

from ..domain.errors import InfoWorldError


class ParsingError(InfoWorldError):
    """Base class for deterministic parsing failures."""

    default_code = "parse_failed"
    retryable = False

    def __init__(
        self,
        message: str,
        *,
        code: str | None = None,
        details: Mapping[str, Any] | None = None,
    ) -> None:
        super().__init__(message, code=code, details=details)


class UnsupportedFormatError(ParsingError):
    """No registered parser advertises support for the input."""

    default_code = "unsupported_format"


class ParserInputError(ParsingError):
    """The input is supported in principle but cannot be decoded or parsed."""

    default_code = "invalid_input"


class ParserInputTooLargeError(ParsingError):
    """The original bytes exceed the configured parser input limit."""

    default_code = "input_too_large"


class ParserOutputTooLargeError(ParsingError):
    """The canonical text exceeds the configured output limit."""

    default_code = "text_too_large"


class ParserContractError(ParsingError):
    """A plugin violated the parser contract."""

    default_code = "parser_contract_error"


class ParserExecutionError(ParsingError):
    """A parser raised an unexpected error and may succeed on a retry."""

    default_code = "parse_failed"
    retryable = True


class ParserDependencyError(ParsingError):
    """An optional format dependency is not installed in this environment.

    Retrying cannot fix a missing package, so jobs fail permanently with a
    stable code instead of looping through retries.
    """

    default_code = "parser_dependency_missing"
    retryable = False


class ParserRegistrationError(ParsingError):
    """A parser could not be registered (duplicate id or bad metadata)."""

    default_code = "parser_registration_error"
