"""HTML parsing to readable text.

Only the standard library is used.  Scripts, styles, templates, and embedded
SVG markup are ignored; no link is followed, no script is executed, and no
remote resource is loaded.  The charset is taken from a UTF-8 BOM or a
``<meta charset>`` declaration, with UTF-8 and GB18030 fallbacks for local
Chinese documents.
"""

from __future__ import annotations

import codecs
import re
from html.parser import HTMLParser
from typing import Any

from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserInputError
from .limits import clamp_text

_WHITESPACE_RE = re.compile(r"\s+")
_CHARSET_RE = re.compile(
    rb"""<meta[^>]+charset\s*=\s*["']?\s*([A-Za-z0-9._-]+)""",
    re.IGNORECASE,
)
_TITLE_MAX_CHARS = 500
_SKIP_TAGS = frozenset({"script", "style", "noscript", "template", "svg"})
_BLOCK_TAGS = frozenset(
    {
        "address",
        "article",
        "aside",
        "blockquote",
        "dd",
        "div",
        "dl",
        "dt",
        "fieldset",
        "figcaption",
        "figure",
        "footer",
        "form",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "hr",
        "li",
        "main",
        "nav",
        "ol",
        "p",
        "pre",
        "section",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "tr",
        "ul",
    }
)


def _decode_html(data: bytes) -> tuple[str, str, bool]:
    if data.startswith(codecs.BOM_UTF8):
        return data[len(codecs.BOM_UTF8) :].decode("utf-8", "replace"), "utf-8", False

    candidates: list[str] = []
    match = _CHARSET_RE.search(data[:8192])
    if match is not None:
        declared = match.group(1).decode("ascii", "ignore").strip().lower()
        if declared:
            candidates.append(declared)
    candidates.extend(("utf-8", "gb18030"))
    for encoding in candidates:
        try:
            return data.decode(encoding), encoding, False
        except (LookupError, UnicodeDecodeError):
            continue
    return data.decode("utf-8", errors="replace"), "utf-8", True


def _normalize(parts: list[str]) -> str:
    lines: list[str] = []
    for raw_line in "".join(parts).splitlines():
        line = _WHITESPACE_RE.sub(" ", raw_line).strip()
        if line:
            lines.append(line)
    return "\n".join(lines)


class _HtmlTextExtractor(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.parts: list[str] = []
        self.title_parts: list[str] = []
        self.link_count = 0
        self._skip_depth = 0
        self._in_title = False

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        tag = tag.lower()
        if tag in _SKIP_TAGS:
            self._skip_depth += 1
            return
        if self._skip_depth:
            return
        if tag == "title":
            self._in_title = True
            return
        if tag == "a":
            self.link_count += 1
        if tag in _BLOCK_TAGS:
            self.parts.append("\n")
        elif tag == "br":
            self.parts.append("\n")

    def handle_startendtag(
        self, tag: str, attrs: list[tuple[str, str | None]]
    ) -> None:
        # ``<br/>`` and friends have no closing tag; the base implementation
        # would call the end handler as well, which is harmless but redundant.
        self.handle_starttag(tag, attrs)

    def handle_endtag(self, tag: str) -> None:
        tag = tag.lower()
        if tag in _SKIP_TAGS:
            if self._skip_depth:
                self._skip_depth -= 1
            return
        if self._skip_depth:
            return
        if tag == "title":
            self._in_title = False
            return
        if tag in _BLOCK_TAGS:
            self.parts.append("\n")

    def handle_data(self, data: str) -> None:
        if self._in_title:
            self.title_parts.append(data)
            return
        if self._skip_depth:
            return
        self.parts.append(data)


class HtmlParser(ParserPlugin):
    """Readable text and a title from an HTML document."""

    id = "builtin.html"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset({"text/html", "application/xhtml+xml"}),
        extensions=frozenset({".html", ".htm", ".xhtml"}),
        priority=25,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        text, encoding, replaced = _decode_html(parser_input.data)
        extractor = _HtmlTextExtractor()
        try:
            extractor.feed(text)
            extractor.close()
        except Exception as exc:  # noqa: BLE001 - stdlib parser boundary
            raise ParserInputError(
                "HTML cannot be parsed",
                code="invalid_html",
                details={"exception_type": type(exc).__name__},
            ) from exc

        canonical = _normalize(extractor.parts)
        if not canonical.strip():
            raise ParserInputError(
                "HTML contains no readable text",
                code="html_no_text",
            )

        title = _WHITESPACE_RE.sub(" ", "".join(extractor.title_parts)).strip()
        if title:
            title = title[:_TITLE_MAX_CHARS]
        else:
            title = None

        warnings: list[str] = []
        if replaced:
            warnings.append("invalid bytes replaced while decoding HTML")
        elif encoding != "utf-8":
            warnings.append(f"decoded HTML as {encoding}")
        canonical, warnings_tuple = clamp_text(canonical, tuple(warnings))

        metadata: dict[str, Any] = {
            "encoding": encoding,
            "size_bytes": parser_input.size_bytes,
            "link_count": extractor.link_count,
        }
        return ParserResult(
            text=canonical,
            parser_id=self.id,
            parser_version=self.version,
            title=title,
            metadata=metadata,
            warnings=warnings_tuple,
            source_locator=parser_input.source_locator,
        )
