"""Safe conversion of user text into FTS5 / LIKE search fragments.

User input is never concatenated into SQL or into FTS5 query syntax.  Word
tokens are extracted, length-limited, and quoted for FTS5 so operators such as
``OR``, ``NEAR``, ``*``, ``-``, ``^`` and ``:`` are treated literally.  Queries
that are better served by substring matching (for example two-character CJK
terms under the trigram tokenizer) use bound ``LIKE`` parameters instead.
"""

from __future__ import annotations

import re

from ..domain.errors import InvalidQueryError

MAX_QUERY_TERMS = 32
MAX_TERM_LENGTH = 128
_TOKEN_RE = re.compile(r"\w+", re.UNICODE)
_CJK_RE = re.compile(
    r"[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff"
    r"\uac00-\ud7af\U00020000-\U0002fa1f]"
)
_WHITESPACE_RE = re.compile(r"\s+")


def tokenize_search_query(query: str) -> tuple[str, ...]:
    """Extract literal search terms, rejecting empty or abusive queries."""

    if not isinstance(query, str):
        raise InvalidQueryError("query must be text", field="query")
    tokens = _TOKEN_RE.findall(query)
    if not tokens:
        raise InvalidQueryError(
            "query must contain at least one word character", field="query"
        )
    if len(tokens) > MAX_QUERY_TERMS:
        raise InvalidQueryError(
            f"query must contain at most {MAX_QUERY_TERMS} terms",
            field="query",
            details={"max_terms": MAX_QUERY_TERMS},
        )
    normalized: list[str] = []
    seen: set[str] = set()
    for token in tokens:
        if len(token) > MAX_TERM_LENGTH:
            raise InvalidQueryError(
                f"each query term must be at most {MAX_TERM_LENGTH} characters",
                field="query",
                details={"max_term_length": MAX_TERM_LENGTH},
            )
        key = token.casefold()
        if key in seen:
            continue
        seen.add(key)
        normalized.append(token)
    return tuple(normalized)


def build_fts_match(tokens: tuple[str, ...]) -> str:
    """Build a quoted, AND-joined FTS5 MATCH expression from safe tokens."""

    if not tokens:
        raise InvalidQueryError(
            "query must contain at least one search term", field="query"
        )
    quoted = []
    for token in tokens:
        if any(char in token for char in ('"', "\x00")):
            raise InvalidQueryError("query contains an invalid term", field="query")
        quoted.append(f'"{token}"')
    return " AND ".join(quoted)


def contains_cjk(token: str) -> bool:
    """Return whether a token contains scripts that lack whitespace breaks."""

    return bool(_CJK_RE.search(token))


def should_use_fts(tokenizer: str, tokens: tuple[str, ...]) -> bool:
    """Choose FTS5 where it is correct and LIKE for short/unsegmented terms."""

    if not tokens:
        return False
    if tokenizer == "trigram":
        return all(len(token) >= 3 for token in tokens)
    if tokenizer == "unicode61":
        return not any(contains_cjk(token) for token in tokens)
    return False


def escape_like(token: str) -> str:
    """Escape LIKE wildcards for use with ``ESCAPE '\\'``."""

    return (
        token.replace("\\", "\\\\")
        .replace("%", "\\%")
        .replace("_", "\\_")
    )


def like_pattern(token: str) -> str:
    """Return a bound ``%term%`` LIKE pattern."""

    return f"%{escape_like(token)}%"


def make_snippet(text: str, tokens: tuple[str, ...], *, max_chars: int = 180) -> str:
    """Create a readable plain-text snippet around the first matching term."""

    clean = _WHITESPACE_RE.sub(" ", text).strip()
    if not clean:
        return ""
    lowered = clean.casefold()
    best_position = -1
    best_token = ""
    for token in tokens:
        position = lowered.find(token.casefold())
        if position >= 0 and (best_position < 0 or position < best_position):
            best_position = position
            best_token = token
    if best_position < 0:
        if len(clean) <= max_chars:
            return clean
        return clean[:max_chars].rstrip() + "…"

    match_end = best_position + len(best_token)
    context = max(20, (max_chars - len(best_token)) // 2)
    start = max(0, best_position - context)
    end = min(len(clean), match_end + context)
    prefix = "…" if start > 0 else ""
    suffix = "…" if end < len(clean) else ""
    return (
        f"{prefix}{clean[start:best_position]}"
        f"[{clean[best_position:match_end]}]"
        f"{clean[match_end:end]}{suffix}"
    )
