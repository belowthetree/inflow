"""Canonical-text size guard shared by document parsers."""

from __future__ import annotations

from .registry import DEFAULT_MAX_TEXT_CHARS


def clamp_text(text: str, warnings: tuple[str, ...]) -> tuple[str, tuple[str, ...]]:
    """Truncate oversized canonical text and record an explicit warning."""

    if len(text) <= DEFAULT_MAX_TEXT_CHARS:
        return text, warnings
    return text[:DEFAULT_MAX_TEXT_CHARS], (
        *warnings,
        f"canonical text truncated to {DEFAULT_MAX_TEXT_CHARS} characters",
    )
