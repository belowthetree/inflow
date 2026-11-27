"""SQL fragments shared by the full-text and vector retrieval channels.

Keeping visibility and filter SQL in one place guarantees that a new retrieval
channel cannot accidentally forget the ``secret`` exclusion or interpret a tag
filter differently.  All values are bound parameters; only fixed aliases are
interpolated.
"""

from __future__ import annotations

from typing import Any

from ..domain.retrieval import SearchFilters
from ..domain.validation import format_timestamp

__all__ = [
    "item_filter_clauses",
    "visibility_clauses",
]


def visibility_clauses(*, item_alias: str = "i") -> list[str]:
    """Clauses every retrieval channel must apply.

    Deleted items and secret items never enter retrieval, RAG context, or model
    prompts.  (Secret content is designed to live in a separate vault and must
    not be reachable through search.)
    """

    return [
        f"{item_alias}.deleted_at IS NULL",
        f"{item_alias}.security_level <> 'secret'",
    ]


def item_filter_clauses(
    filters: SearchFilters | None, *, item_alias: str = "i"
) -> tuple[list[str], list[Any]]:
    """Translate :class:`SearchFilters` into bound SQL clauses."""

    if filters is None or filters.is_empty():
        return [], []
    clauses: list[str] = []
    params: list[Any] = []
    if filters.item_type is not None:
        clauses.append(f"{item_alias}.primary_type = ?")
        params.append(filters.item_type.value)
    if filters.category is not None:
        clauses.append(f"{item_alias}.category = ?")
        params.append(filters.category)
    for tag in filters.tags:
        clauses.append(
            "EXISTS (SELECT 1 FROM json_each("
            f"{item_alias}.tags_json) AS jf WHERE jf.value = ?)"
        )
        params.append(tag)
    if filters.updated_after is not None:
        clauses.append(f"{item_alias}.updated_at >= ?")
        params.append(format_timestamp(filters.updated_after))
    if filters.updated_before is not None:
        clauses.append(f"{item_alias}.updated_at <= ?")
        params.append(format_timestamp(filters.updated_before))
    if filters.security_level is not None:
        clauses.append(f"{item_alias}.security_level = ?")
        params.append(filters.security_level.value)
    return clauses, params
