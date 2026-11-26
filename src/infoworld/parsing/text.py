"""UTF-8 / UTF-8-BOM text parsing.

Text input is decoded strictly.  Invalid byte sequences, UTF-16/UTF-32
encodings, and NUL bytes are rejected with diagnosable errors instead of being
silently replaced, so a failed parse never produces misleading canonical text.
"""

from __future__ import annotations

from typing import Any

from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserInputError

UTF8_BOM = b"\xef\xbb\xbf"
_UTF16_BOMS = (b"\xff\xfe", b"\xfe\xff")
_UTF32_BOMS = (b"\x00\x00\xfe\xff", b"\xff\xfe\x00\x00")


def decode_utf8_text(data: bytes) -> tuple[str, bool]:
    """Decode UTF-8 or UTF-8-with-BOM bytes, returning ``(text, had_bom)``."""

    if data.startswith(_UTF32_BOMS) or data.startswith(_UTF16_BOMS):
        raise ParserInputError(
            "only UTF-8 text is supported; UTF-16/UTF-32 input is not supported",
            code="unsupported_encoding",
        )
    had_bom = data.startswith(UTF8_BOM)
    payload = data[len(UTF8_BOM) :] if had_bom else data
    if b"\x00" in payload:
        raise ParserInputError(
            "text contains NUL bytes and looks like binary content",
            code="binary_content",
        )
    try:
        return payload.decode("utf-8"), had_bom
    except UnicodeDecodeError as exc:
        raise ParserInputError(
            "text is not valid UTF-8",
            code="text_encoding_error",
            details={"byte_offset": exc.start, "reason": exc.reason},
        ) from exc


def _line_count(text: str) -> int:
    if not text:
        return 0
    return text.count("\n") + (0 if text.endswith("\n") else 1)


class TextParser(ParserPlugin):
    """Plain UTF-8 text; the generic fallback for ``text/*`` inputs."""

    id = "builtin.text"
    version = "1"
    capabilities = ParserCapabilities(
        mime_prefixes=("text/",),
        extensions=frozenset(
            {
                ".txt",
                ".text",
                ".log",
                ".csv",
                ".tsv",
                ".rst",
                ".ini",
                ".cfg",
                ".conf",
                ".yaml",
                ".yml",
                ".toml",
            }
        ),
        priority=10,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        text, had_bom = decode_utf8_text(parser_input.data)
        metadata: dict[str, Any] = {
            "encoding": "utf-8",
            "size_bytes": parser_input.size_bytes,
            "line_count": _line_count(text),
            "byte_order_mark": had_bom,
        }
        warnings = ("stripped UTF-8 byte-order mark",) if had_bom else ()
        return ParserResult(
            text=text,
            parser_id=self.id,
            parser_version=self.version,
            metadata=metadata,
            warnings=warnings,
            source_locator=parser_input.source_locator,
        )
