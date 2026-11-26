"""Assemble the default set of built-in parsers."""

from __future__ import annotations

from .json_parser import JsonParser
from .markdown import MarkdownParser
from .registry import (
    DEFAULT_MAX_INPUT_BYTES,
    DEFAULT_MAX_TEXT_CHARS,
    ParserRegistry,
)
from .text import TextParser


def build_default_registry(
    *,
    max_input_bytes: int = DEFAULT_MAX_INPUT_BYTES,
    max_text_chars: int = DEFAULT_MAX_TEXT_CHARS,
) -> ParserRegistry:
    """Return a registry with the text, Markdown, and JSON parsers enabled."""

    registry = ParserRegistry(
        max_input_bytes=max_input_bytes,
        max_text_chars=max_text_chars,
    )
    # Registration order is the deterministic tie-breaker; priorities make
    # Markdown/JSON win over the generic text parser.
    registry.register(TextParser())
    registry.register(MarkdownParser())
    registry.register(JsonParser())
    return registry
