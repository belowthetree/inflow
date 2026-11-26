"""Deterministic structure-aware chunking of canonical text.

Chunks are a derived index, not a second copy of the document: every chunk
references its parent document and records the character span it came from.
Headings are recognised from Markdown ATX headings and common Chinese/English
numbered section headings so later retrieval can show where a hit came from.

The algorithm is deliberately pure and dependency-free.  It never truncates
content: oversized paragraphs are split near sentence boundaries, and all text
is represented in at least one chunk.
"""

from __future__ import annotations

import hashlib
import re
from dataclasses import dataclass

__all__ = [
    "CHUNKER_VERSION",
    "DEFAULT_MAX_CHARS",
    "MAX_CHUNKS",
    "TextChunk",
    "chunk_text",
]

CHUNKER_VERSION = "1"
DEFAULT_MAX_CHARS = 1200
MIN_MAX_CHARS = 100
MAX_CHUNKS = 10_000
_MAX_HEADING_CHARS = 120

_MD_HEADING_RE = re.compile(r"^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$")
_NUMBERED_HEADING_RE = re.compile(
    r"^\s*(?:"
    r"第[0-9一二三四五六七八九十百千]+[章节篇部]"
    r"|[一二三四五六七八九十]+、"
    r"|[0-9]+(?:\.[0-9]+){0,3}[、.．]\s*\S"
    r")\s*"
)
_SENTENCE_CHARS = "。！？!?；;.\n "


@dataclass(frozen=True, slots=True)
class TextChunk:
    """One searchable span of canonical text."""

    ordinal: int
    text: str
    char_start: int
    char_end: int
    heading: str | None = None

    def __post_init__(self) -> None:
        if isinstance(self.ordinal, bool) or not isinstance(self.ordinal, int):
            raise TypeError("ordinal must be an integer")
        if self.ordinal < 0:
            raise ValueError("ordinal must be non-negative")
        if not isinstance(self.text, str):
            raise TypeError("text must be a string")
        if self.char_start < 0 or self.char_end < self.char_start:
            raise ValueError("chunk offsets are invalid")
        if self.heading is not None and not isinstance(self.heading, str):
            raise TypeError("heading must be text or None")

    @property
    def content_hash(self) -> str:
        return hashlib.sha256(self.text.encode("utf-8")).hexdigest()


@dataclass(frozen=True, slots=True)
class _Block:
    text: str
    start: int
    end: int


def chunk_text(
    text: str, *, max_chars: int = DEFAULT_MAX_CHARS
) -> tuple[TextChunk, ...]:
    """Split ``text`` into ordered chunks of at most ``max_chars`` characters.

    Headings start a new chunk so a section stays retrievable on its own.
    Paragraph boundaries are preferred; a paragraph longer than ``max_chars``
    is split near a sentence/punctuation boundary.  A single block that is
    shorter than the limit may be merged with neighbours, which keeps tiny
    headings and one-line notes useful rather than producing one-word chunks.
    """

    if not isinstance(text, str):
        raise TypeError("text must be a string")
    if isinstance(max_chars, bool) or not isinstance(max_chars, int):
        raise TypeError("max_chars must be an integer")
    if max_chars < MIN_MAX_CHARS:
        raise ValueError(f"max_chars must be at least {MIN_MAX_CHARS}")
    if not text.strip():
        return ()

    chunks: list[TextChunk] = []
    current_parts: list[str] = []
    current_start: int | None = None
    current_end: int | None = None
    current_heading: str | None = None
    heading: str | None = None

    def flush() -> None:
        nonlocal current_parts, current_start, current_end, current_heading
        if current_parts and current_start is not None and current_end is not None:
            content = "\n\n".join(part.strip() for part in current_parts).strip()
            if content:
                chunks.append(
                    _make_chunk(
                        len(chunks),
                        content,
                        current_start,
                        current_end,
                        current_heading,
                    )
                )
        current_parts = []
        current_start = None
        current_end = None
        current_heading = heading

    for block in _iter_blocks(text):
        block_heading = _heading_of(block.text)
        if block_heading is not None:
            flush()
            heading = block_heading
            current_heading = heading
            continue

        if len(block.text) > max_chars:
            flush()
            for piece_start, piece_end, piece in _split_long(block.text, max_chars):
                chunks.append(
                    _make_chunk(
                        len(chunks),
                        piece,
                        block.start + piece_start,
                        block.start + piece_end,
                        heading,
                    )
                )
            current_heading = heading
            continue

        added = len(block.text) + (2 if current_parts else 0)
        if current_parts and (current_end is None or _span_len(current_parts) + added > max_chars):
            flush()
        if current_start is None:
            current_start = block.start
        current_parts.append(block.text)
        current_end = block.end
        current_heading = heading

    flush()
    return _cap_chunks(text, chunks)


def _span_len(parts: list[str]) -> int:
    return sum(len(part.strip()) for part in parts) + 2 * max(0, len(parts) - 1)


def _make_chunk(
    ordinal: int,
    content: str,
    start: int,
    end: int,
    heading: str | None,
) -> TextChunk:
    return TextChunk(
        ordinal=ordinal,
        text=content,
        char_start=start,
        char_end=end,
        heading=heading,
    )


def _iter_blocks(text: str):
    """Yield non-empty paragraph blocks with their offsets in ``text``."""

    offset = 0
    block_start: int | None = None
    lines: list[str] = []
    for line in text.splitlines(keepends=True):
        if line.strip():
            if block_start is None:
                block_start = offset
            lines.append(line)
        elif block_start is not None:
            yield _Block("".join(lines).strip(), block_start, offset)
            block_start = None
            lines = []
        offset += len(line)
    if block_start is not None and lines:
        yield _Block("".join(lines).strip(), block_start, offset)


def _heading_of(block_text: str) -> str | None:
    if "\n" in block_text:
        return None
    line = block_text.strip()
    if not line or len(line) > _MAX_HEADING_CHARS:
        return None
    match = _MD_HEADING_RE.match(line)
    if match is not None:
        heading = match.group(1).strip()
        return heading or None
    if _NUMBERED_HEADING_RE.match(line):
        return line
    return None


def _split_long(text: str, max_chars: int):
    """Yield ``(start, end, piece)`` pieces no longer than ``max_chars``."""

    start = 0
    length = len(text)
    while start < length:
        end = min(start + max_chars, length)
        if end < length:
            floor = start + max_chars // 2
            cut = max(text.rfind(char, floor, end) for char in _SENTENCE_CHARS)
            if cut >= floor:
                end = cut + 1
        raw = text[start:end]
        left = len(raw) - len(raw.lstrip())
        right = len(raw.rstrip())
        piece = raw.strip()
        if piece:
            yield start + left, start + right, piece
        start = end


def _cap_chunks(text: str, chunks: list[TextChunk]) -> tuple[TextChunk, ...]:
    if len(chunks) <= MAX_CHUNKS:
        return tuple(chunks)
    kept = chunks[:MAX_CHUNKS]
    last = kept[-1]
    remainder = text[last.char_end :].strip()
    if remainder:
        kept[-1] = TextChunk(
            ordinal=last.ordinal,
            text=f"{last.text}\n\n{remainder}",
            char_start=last.char_start,
            char_end=len(text),
            heading=last.heading,
        )
    return tuple(kept)
