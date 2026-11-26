"""Markdown parsing.

This is intentionally a small, dependency-free structural parser: the canonical
text remains the original Markdown source (fully searchable), while headings,
fence balance, and a plain-text title are extracted as metadata.  Rendering and
HTML execution are out of scope.
"""

from __future__ import annotations

import re
from typing import Any

from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .text import decode_utf8_text

_HEADING_RE = re.compile(r"^(#{1,6})[ \t]+(.+?)[ \t]*#*[ \t]*$")
_INLINE_IMAGE_RE = re.compile(r"!\[([^\]]*)\]\([^)]*\)")
_INLINE_LINK_RE = re.compile(r"\[([^\]]+)\]\([^)]*\)")
_INLINE_CODE_RE = re.compile(r"`+([^`]*)`+")
_INLINE_EMPHASIS_RE = re.compile(r"(\*\*|__|\*|_|~~)")
_WHITESPACE_RE = re.compile(r"\s+")
_MAX_HEADINGS = 200
_MAX_TITLE_CHARS = 500


def _plain_inline(value: str) -> str:
    text = _INLINE_IMAGE_RE.sub(r"\1", value)
    text = _INLINE_LINK_RE.sub(r"\1", text)
    text = _INLINE_CODE_RE.sub(r"\1", text)
    text = _INLINE_EMPHASIS_RE.sub("", text)
    return _WHITESPACE_RE.sub(" ", text).strip()


def _scan(text: str) -> tuple[list[dict[str, Any]], bool, int]:
    headings: list[dict[str, Any]] = []
    fence_open = False
    fence_markers = 0
    for raw_line in text.splitlines():
        stripped = raw_line.lstrip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            fence_open = not fence_open
            fence_markers += 1
            continue
        if fence_open:
            continue
        match = _HEADING_RE.match(raw_line)
        if match is None:
            continue
        level = len(match.group(1))
        heading_text = _plain_inline(match.group(2))
        if heading_text and len(headings) < _MAX_HEADINGS:
            headings.append({"level": level, "text": heading_text})
    return headings, fence_open, fence_markers


class MarkdownParser(ParserPlugin):
    """Markdown source plus a lightweight heading outline."""

    id = "builtin.markdown"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset({"text/markdown", "text/x-markdown"}),
        extensions=frozenset({".md", ".markdown", ".mdown", ".mkd"}),
        priority=20,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        text, had_bom = decode_utf8_text(parser_input.data)
        headings, fence_open, fence_markers = _scan(text)
        title = headings[0]["text"] if headings else None
        if title is not None and len(title) > _MAX_TITLE_CHARS:
            title = title[: _MAX_TITLE_CHARS - 1].rstrip() + "…"
        warnings = []
        if had_bom:
            warnings.append("stripped UTF-8 byte-order mark")
        if fence_open:
            warnings.append("unbalanced Markdown code fence")
        metadata: dict[str, Any] = {
            "encoding": "utf-8",
            "size_bytes": parser_input.size_bytes,
            "heading_count": len(headings),
            "headings": headings,
            "code_fence_markers": fence_markers,
        }
        return ParserResult(
            text=text,
            parser_id=self.id,
            parser_version=self.version,
            title=title,
            metadata=metadata,
            warnings=tuple(warnings),
            source_locator=parser_input.source_locator,
        )
