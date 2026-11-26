"""Assemble the default set of built-in parsers."""

from __future__ import annotations

from .docx_parser import DocxParser
from .html_parser import HtmlParser
from .image_parser import ImageOcrParser
from .json_parser import JsonParser
from .markdown import MarkdownParser
from .media_parser import MediaTranscriberParser
from .pdf_parser import PdfParser
from .pptx_parser import PptxParser
from .registry import (
    DEFAULT_MAX_INPUT_BYTES,
    DEFAULT_MAX_TEXT_CHARS,
    ParserRegistry,
)
from .text import TextParser
from .xlsx_parser import XlsxParser


def build_default_registry(
    *,
    max_input_bytes: int = DEFAULT_MAX_INPUT_BYTES,
    max_text_chars: int = DEFAULT_MAX_TEXT_CHARS,
) -> ParserRegistry:
    """Return a registry with text and common document formats enabled."""

    registry = ParserRegistry(
        max_input_bytes=max_input_bytes,
        max_text_chars=max_text_chars,
    )
    # Registration order is the deterministic tie-breaker; priorities make the
    # format-specific parsers win over the generic text parser.
    registry.register(TextParser())
    registry.register(MarkdownParser())
    registry.register(JsonParser())
    registry.register(HtmlParser())
    registry.register(PdfParser())
    registry.register(DocxParser())
    registry.register(XlsxParser())
    registry.register(PptxParser())
    registry.register(ImageOcrParser())
    registry.register(MediaTranscriberParser())
    return registry
