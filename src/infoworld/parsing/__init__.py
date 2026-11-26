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
from .docx_parser import DocxParser
from .errors import (
    ParserContractError,
    ParserDependencyError,
    ParserExecutionError,
    ParserInputError,
    ParserInputTooLargeError,
    ParserOutputTooLargeError,
    ParserRegistrationError,
    ParsingError,
    UnsupportedFormatError,
)
from .html_parser import HtmlParser
from .json_parser import JsonParser
from .markdown import MarkdownParser
from .pdf_parser import PdfParser
from .pptx_parser import PptxParser
from .registry import (
    DEFAULT_MAX_INPUT_BYTES,
    DEFAULT_MAX_TEXT_CHARS,
    ParserRegistry,
)
from .text import TextParser, decode_utf8_text
from .xlsx_parser import XlsxParser

__all__ = [
    "DEFAULT_MAX_INPUT_BYTES",
    "DEFAULT_MAX_TEXT_CHARS",
    "DocxParser",
    "HtmlParser",
    "JsonParser",
    "MarkdownParser",
    "ParserCapabilities",
    "ParserContractError",
    "ParserDependencyError",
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
    "PdfParser",
    "PptxParser",
    "TextParser",
    "UnsupportedFormatError",
    "XlsxParser",
    "build_default_registry",
    "decode_utf8_text",
]
