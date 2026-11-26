"""Extensible parsing: contracts, registry, and built-in text parsers.

Parsers are pure functions over already-registered bytes.  They never execute
content, follow links, or perform network access, and the registry enforces
input/output limits before canonical text can reach storage.
"""

from .builtin import build_default_registry
from .contracts import (
    ParserCapabilities,
    ParserInput,
    ParserPlugin,
    ParserResult,
)
from .errors import (
    ParserContractError,
    ParserExecutionError,
    ParserInputError,
    ParserInputTooLargeError,
    ParserOutputTooLargeError,
    ParserRegistrationError,
    ParsingError,
    UnsupportedFormatError,
)
from .json_parser import JsonParser
from .markdown import MarkdownParser
from .registry import (
    DEFAULT_MAX_INPUT_BYTES,
    DEFAULT_MAX_TEXT_CHARS,
    ParserRegistry,
)
from .text import TextParser, decode_utf8_text

__all__ = [
    "DEFAULT_MAX_INPUT_BYTES",
    "DEFAULT_MAX_TEXT_CHARS",
    "JsonParser",
    "MarkdownParser",
    "ParserCapabilities",
    "ParserContractError",
    "ParserExecutionError",
    "ParserInput",
    "ParserInputError",
    "ParserInputTooLargeError",
    "ParserOutputTooLargeError",
    "ParserPlugin",
    "ParserRegistrationError",
    "ParserRegistry",
    "ParserResult",
    "ParsingError",
    "TextParser",
    "UnsupportedFormatError",
    "build_default_registry",
    "decode_utf8_text",
]
