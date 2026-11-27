"""Tool bindings that expose the :class:`InfoService` to the agent engine.

Every handler is deliberately thin: it validates/clamps the model-provided
arguments, calls one synchronous service method, and returns a JSON-safe dict
with ``"ok": True``.  Domain errors are *not* caught here; the
:class:`~infoworld.agent.registry.ToolRegistry` converts
:class:`~infoworld.domain.errors.InfoWorldError` into a structured
``{"ok": False, "error": {...}}`` envelope and audits the attempt.

The service is duck-typed (no import of ``InfoService``) so this module can be
imported from the service layer without creating an import cycle.  Write tools
(``info_capture`` / ``info_update``) are registered only when
``allow_writes=True``; an agent that did not ask for write access cannot even
see them.
"""

from __future__ import annotations

import functools
from typing import TYPE_CHECKING, Any, Mapping, Sequence

from ..api.serialization import detail_payload, item_payload
from ..domain.errors import InfoWorldError, ValidationError
from ..domain.retrieval import SearchFilters
from .registry import ToolRegistry
from .types import ToolContext, ToolSpec

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..services.info_service import InfoService

__all__ = ["build_info_tools"]

READ_SCOPE = "info:read"
WRITE_SCOPE = "info:write"
#: Persistent-memory read scope; never implied by ``info:read``.
MEMORY_READ_SCOPE = "memory:read"

_MAX_SNIPPET_CHARS = 400
_MAX_ANSWER_CHARS = 4_000
_MAX_CITATIONS = 12
_MAX_DOCUMENT_TEXT = 8_000
_DEFAULT_DOCUMENT_TEXT = 4_000

#: Memory tool bounds mirror the facade (§5): find ≤ 100, read ≤ 8000.
MAX_MEMORY_FIND_LIMIT = 100
MAX_MEMORY_READ_LIMIT = 8_000
MAX_MEMORY_READ_OFFSET = 1_000_000
_DEFAULT_MEMORY_FIND_LIMIT = 10
_DEFAULT_MEMORY_READ_LIMIT = 2_000

_SEARCH_MODES = ("hybrid", "fts", "vector")
_ASK_MODES = ("auto", "extractive", "llm")

_ITEM_KEYS = (
    "id",
    "title",
    "primary_type",
    "category",
    "format",
    "tags",
    "summary",
    "current_revision",
    "security_level",
    "cloud_policy",
    "created_at",
    "updated_at",
    "deleted_at",
)

_HIT_KEYS = (
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "primary_type",
    "category",
    "tags",
    "snippet",
    "score",
    "source_locator",
    "fts_rank",
    "vector_rank",
    "vector_similarity",
)

_CITATION_KEYS = (
    "index",
    "item_id",
    "document_id",
    "chunk_id",
    "title",
    "source_locator",
    "snippet",
)

_JOB_KEYS = (
    "id",
    "type",
    "status",
    "progress",
    "attempts",
    "error_code",
    "error_message",
    "item_id",
    "updated_at",
)

#: Memory entry fields exposed to the model (no content in ``memory_find``).
_MEMORY_ENTRY_KEYS = (
    "entry_id",
    "kind",
    "status",
    "origin",
    "is_derived",
    "title",
    "intent",
    "pinned",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "revision",
    "last_activity_at",
    "updated_at",
    "ref",
)

#: Memory read returns the revision content plus a small entry summary.
_MEMORY_READ_ENTRY_KEYS = (
    "entry_id",
    "kind",
    "status",
    "title",
    "revision",
    "security_level",
    "cloud_policy",
    "evidence_state",
    "pinned",
    "content_length",
)

#: Audit whitelist for memory tools: numeric budgets only.  Query text, titles,
#: content, enum-ish filters (which may arrive as arbitrary model text before
#: validation), refs and cursors never reach the audit log even though the model
#: supplied them (design §12.2).  The operation itself is the ``tool`` column.
_MEMORY_AUDIT_ARGUMENTS = frozenset({"limit", "offset"})

#: Error-detail whitelist for memory tools: flat, non-content metadata only.
_MEMORY_AUDIT_DETAILS = frozenset(
    {
        "audience",
        "entry_id",
        "expected",
        "field",
        "intent",
        "kind",
        "limit",
        "max",
        "offset",
        "operation",
        "reason",
        "revision",
        "status",
    }
)


# ----------------------------------------------------------------------
# Public builder
# ----------------------------------------------------------------------
def build_info_tools(
    service: "InfoService",
    *,
    allow_writes: bool = False,
    allow_memory: bool = False,
) -> ToolRegistry:
    """Create a read-only (by default) registry of information tools.

    ``allow_memory=True`` additionally registers the read-only persistent-memory
    tools ``memory_find``/``memory_read``.  They are scope-gated by
    ``memory:read``: a policy without that scope (the default, which only has
    ``info:read``) is denied, and the memory scope is never implied by
    ``info:read``.
    """

    if service is None:
        raise ValidationError("service is required", field="service")
    if not isinstance(allow_writes, bool):
        raise ValidationError(
            "allow_writes must be a boolean", field="allow_writes"
        )
    if not isinstance(allow_memory, bool):
        raise ValidationError(
            "allow_memory must be a boolean", field="allow_memory"
        )
    for method_name in (
        "search_hybrid",
        "get_item",
        "ask",
        "list_jobs",
        "get_job",
        "items_by_ids",
    ):
        if not callable(getattr(service, method_name, None)):
            raise ValidationError(
                f"service.{method_name} must be callable", field="service"
            )

    registry = ToolRegistry()
    registry.register(
        ToolSpec(
            name="info_search",
            description=(
                "Search the user's local information library (notes, files, "
                "web pages) by keywords. Returns ranked hits with item ids, "
                "snippets, and citation metadata; use info_get for full text."
            ),
            risk="read",
            scopes=frozenset({READ_SCOPE}),
            parameters=_search_parameters(),
            handler=functools.partial(_handle_search, service),
        )
    )
    registry.register(
        ToolSpec(
            name="info_get",
            description=(
                "Read one item from the local information library: metadata, "
                "sources, and (unless disabled) the latest canonical text."
            ),
            risk="read",
            scopes=frozenset({READ_SCOPE}),
            parameters=_get_parameters(),
            handler=functools.partial(_handle_get, service),
        )
    )
    registry.register(
        ToolSpec(
            name="info_ask",
            description=(
                "Ask a question and answer it only from retrieved local "
                "evidence. Returns status, answer, and numbered citations. "
                "The default extractive mode is fully offline."
            ),
            risk="read",
            scopes=frozenset({READ_SCOPE}),
            parameters=_ask_parameters(),
            handler=functools.partial(_handle_ask, service),
        )
    )
    registry.register(
        ToolSpec(
            name="info_job_status",
            description=(
                "Check background parsing/embedding job status, by job id or "
                "for all jobs of one item."
            ),
            risk="read",
            scopes=frozenset({READ_SCOPE}),
            parameters=_job_status_parameters(),
            handler=functools.partial(_handle_job_status, service),
        )
    )

    if allow_memory:
        memory = getattr(service, "memory", None)
        for method_name in ("find", "read"):
            if not callable(getattr(memory, method_name, None)):
                raise ValidationError(
                    f"service.memory.{method_name} must be callable",
                    field="service",
                )
        registry.register(
            ToolSpec(
                name="memory_find",
                description=(
                    "Find semantic memories the user has stored (notes, "
                    "preferences, learned demand summaries). Returns entry "
                    "ids, titles, status and opaque refs; use memory_read for "
                    "content. Requires the memory:read scope."
                ),
                risk="read",
                scopes=frozenset({MEMORY_READ_SCOPE}),
                parameters=_memory_find_parameters(),
                audit_arguments=_MEMORY_AUDIT_ARGUMENTS,
                audit_error_details=_MEMORY_AUDIT_DETAILS,
                handler=functools.partial(_handle_memory_find, service),
            )
        )
        registry.register(
            ToolSpec(
                name="memory_read",
                description=(
                    "Read one bounded page of a stored semantic memory by its "
                    "opaque ref (from memory_find). Returns the revision text "
                    "and an explicit next_offset for paging. Requires the "
                    "memory:read scope."
                ),
                risk="read",
                scopes=frozenset({MEMORY_READ_SCOPE}),
                parameters=_memory_read_parameters(),
                audit_arguments=_MEMORY_AUDIT_ARGUMENTS,
                audit_error_details=_MEMORY_AUDIT_DETAILS,
                handler=functools.partial(_handle_memory_read, service),
            )
        )

    if allow_writes:
        for method_name in ("capture_text", "capture_url", "update_item"):
            if not callable(getattr(service, method_name, None)):
                raise ValidationError(
                    f"service.{method_name} must be callable", field="service"
                )
        registry.register(
            ToolSpec(
                name="info_capture",
                description=(
                    "Save new text or a URL into the local information "
                    "library. Requires write permission."
                ),
                risk="low_write",
                scopes=frozenset({WRITE_SCOPE}),
                parameters=_capture_parameters(),
                handler=functools.partial(_handle_capture, service),
            )
        )
        registry.register(
            ToolSpec(
                name="info_update",
                description=(
                    "Update an item's title/summary/category/tags using its "
                    "current revision for optimistic concurrency. Requires "
                    "write permission and explicit confirmation."
                ),
                risk="high_write",
                scopes=frozenset({WRITE_SCOPE}),
                parameters=_update_parameters(),
                handler=functools.partial(_handle_update, service),
            )
        )
    return registry


# ----------------------------------------------------------------------
# JSON schemas (the subset validated by the registry, plus annotations)
# ----------------------------------------------------------------------
def _search_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": "Keyword query treated as literal words.",
                "maxLength": 2_000,
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": 20,
                "description": "Maximum number of hits (default 10).",
            },
            "mode": {
                "type": "string",
                "enum": list(_SEARCH_MODES),
                "description": "hybrid (default), fts, or vector only.",
            },
            "item_type": {
                "type": "string",
                "description": "Optional item type filter, e.g. note or webpage.",
            },
            "category": {
                "type": "string",
                "description": "Optional category filter.",
            },
            "tags": {
                "type": "array",
                "items": {"type": "string"},
                "maxItems": 8,
                "description": "Optional tag filter (all tags must match).",
            },
        },
        "required": ["query"],
    }


def _get_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "item_id": {
                "type": "string",
                "description": "Item id returned by info_search or info_capture.",
            },
            "include_text": {
                "type": "boolean",
                "description": "Include canonical text (default true).",
            },
            "max_text_chars": {
                "type": "integer",
                "minimum": 1,
                "maximum": _MAX_DOCUMENT_TEXT,
                "description": (
                    "Text budget in characters (default 4000, capped at 8000)."
                ),
            },
        },
        "required": ["item_id"],
    }


def _ask_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "question": {
                "type": "string",
                "description": "Natural-language question.",
                "maxLength": 2_000,
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": 20,
                "description": "Maximum retrieved chunks (default 8).",
            },
            "mode": {
                "type": "string",
                "enum": list(_ASK_MODES),
                "description": (
                    "extractive (default, offline) or auto/llm when a model "
                    "was explicitly configured."
                ),
            },
        },
        "required": ["question"],
    }


def _job_status_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "job_id": {"type": "string", "description": "One job id."},
            "item_id": {
                "type": "string",
                "description": "All jobs of one item id.",
            },
            "limit": {
                "type": "integer",
                "minimum": 1,
                "maximum": 50,
                "description": "Maximum jobs (default 20).",
            },
        },
    }


def _memory_find_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "query": {
                "type": "string",
                "description": "Literal words to look for in memory entries.",
                "maxLength": 2_000,
            },
            "kind": {
                "type": "string",
                "description": "Optional memory kind (note, preference, demand).",
            },
            "status": {
                "type": "string",
                "description": (
                    "Optional status filter (candidate, active, rejected, "
                    "archived)."
                ),
            },
            "intent": {
                "type": "string",
                "description": "Optional intent filter.",
            },
            "limit": {
                "type": "integer",
                "description": "Maximum entries (default 10, max 100).",
            },
            "cursor": {
                "type": "string",
                "maxLength": 4_000,
                "description": "Opaque paging cursor from a previous call.",
            },
        },
    }


def _memory_read_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "ref": {
                "type": "string",
                "maxLength": 4_000,
                "description": "Opaque ref returned by memory_find.",
            },
            "offset": {
                "type": "integer",
                "description": "Code-point offset into the revision (default 0).",
            },
            "limit": {
                "type": "integer",
                "description": "Maximum code points (default 2000, max 8000).",
            },
        },
        "required": ["ref"],
    }


def _capture_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "text": {
                "type": "string",
                "maxLength": 200_000,
                "description": "Inline text to save (provide text or url).",
            },
            "url": {
                "type": "string",
                "maxLength": 4_096,
                "description": "HTTP(S) URL to save (provide text or url).",
            },
            "title": {
                "type": "string",
                "maxLength": 500,
                "description": "Optional explicit title.",
            },
        },
    }


def _update_parameters() -> dict[str, Any]:
    return {
        "type": "object",
        "properties": {
            "item_id": {"type": "string"},
            "expected_revision": {
                "type": "integer",
                "minimum": 1,
                "description": "The revision the model believes is current.",
            },
            "title": {"type": "string", "maxLength": 500},
            "summary": {"type": "string", "maxLength": 4_000},
            "category": {"type": "string", "maxLength": 120},
            "tags": {
                "type": "array",
                "items": {"type": "string"},
                "maxItems": 12,
            },
        },
        "required": ["item_id", "expected_revision"],
    }


# ----------------------------------------------------------------------
# Read-only handlers
# ----------------------------------------------------------------------
def _handle_search(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    query = _required_text(arguments, "query")
    limit = _bounded_int(arguments, "limit", default=10, minimum=1, maximum=20)
    mode = _enum_value(arguments, "mode", _SEARCH_MODES, default="hybrid")
    item_type = _optional_text(arguments, "item_type")
    category = _optional_text(arguments, "category")
    raw_tags = arguments.get("tags")
    tags: tuple[str, ...] = ()
    if raw_tags is not None:
        if not isinstance(raw_tags, (list, tuple)):
            raise ValidationError("tags must be a list of strings", field="tags")
        tags = tuple(raw_tags)
    filters: SearchFilters | None = None
    if item_type is not None or category is not None or tags:
        filters = SearchFilters(
            item_type=item_type, category=category, tags=tags
        )

    payload = service.search_hybrid(
        query, limit=limit, mode=mode, filters=filters
    )
    hits = [
        _compact_hit(hit)
        for hit in payload.get("hits", [])
        if isinstance(hit, Mapping)
    ]
    return {
        "ok": True,
        "query": payload.get("query", query),
        "count": len(hits),
        "hits": hits,
        "degraded": bool(payload.get("degraded")),
        "degraded_reason": payload.get("degraded_reason"),
    }


def _handle_get(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    item_id = _required_text(arguments, "item_id")
    include_text = arguments.get("include_text", True)
    if not isinstance(include_text, bool):
        raise ValidationError(
            "include_text must be a boolean", field="include_text"
        )
    max_text_chars = _max_document_chars(arguments)

    detail = service.get_item(item_id)
    payload = detail_payload(detail)
    return {
        "ok": True,
        "item_id": payload.get("id", item_id),
        "item": _item_subset(payload),
        "sources": [
            _source_subset(source)
            for source in payload.get("sources", [])
            if isinstance(source, Mapping)
        ],
        "document": _latest_document(
            payload,
            include_text=include_text,
            max_text_chars=max_text_chars,
        ),
    }


def _handle_ask(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    question = _required_text(arguments, "question")
    limit = _bounded_int(arguments, "limit", default=8, minimum=1, maximum=20)
    mode = _enum_value(
        arguments, "mode", _ASK_MODES, default="extractive"
    )

    payload = service.ask(question, limit=limit, mode=mode)
    answer = payload.get("answer")
    if isinstance(answer, str) and len(answer) > _MAX_ANSWER_CHARS:
        answer = answer[:_MAX_ANSWER_CHARS]
    citations = [
        {key: citation.get(key) for key in _CITATION_KEYS}
        for citation in payload.get("citations", [])[:_MAX_CITATIONS]
        if isinstance(citation, Mapping)
    ]
    return {
        "ok": True,
        "status": payload.get("status"),
        "answer": answer,
        "citations": citations,
        "grounded": bool(payload.get("grounded")),
        "mode": payload.get("mode", mode),
        "degraded": bool(payload.get("degraded")),
        "degraded_reason": payload.get("degraded_reason"),
    }


def _handle_job_status(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    job_id = _optional_text(arguments, "job_id")
    item_id = _optional_text(arguments, "item_id")
    limit = _bounded_int(
        arguments, "limit", default=20, minimum=1, maximum=50
    )
    if job_id is not None and item_id is not None:
        raise ValidationError(
            "provide either job_id or item_id, not both", field="job_id"
        )

    if job_id is not None:
        jobs = [service.get_job(job_id)]
    else:
        jobs = list(service.list_jobs(item_id=item_id, limit=limit))

    titles: dict[str, str] = {}
    item_ids = sorted({job.item_id for job in jobs})
    if item_ids:
        try:
            items = service.items_by_ids(item_ids)
        except InfoWorldError:
            items = {}
        titles = {
            item_id_value: item.title
            for item_id_value, item in items.items()
        }

    trimmed = []
    for job in jobs:
        data = job.to_dict()
        entry = {key: data.get(key) for key in _JOB_KEYS}
        entry["item_title"] = titles.get(job.item_id)
        trimmed.append(entry)
    return {"ok": True, "jobs": trimmed}


# ----------------------------------------------------------------------
# Persistent-memory handlers (registered only with allow_memory=True)
# ----------------------------------------------------------------------
def _handle_memory_find(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    limit = _strict_int(
        arguments,
        "limit",
        default=_DEFAULT_MEMORY_FIND_LIMIT,
        minimum=1,
        maximum=MAX_MEMORY_FIND_LIMIT,
    )
    payload = service.memory.find(
        kind=_optional_text(arguments, "kind"),
        status=_optional_text(arguments, "status"),
        intent=_optional_text(arguments, "intent"),
        query=_optional_text(arguments, "query"),
        limit=limit,
        cursor=_optional_text(arguments, "cursor"),
    )
    entries = [
        {key: entry.get(key) for key in _MEMORY_ENTRY_KEYS}
        for entry in payload.get("entries", [])
        if isinstance(entry, Mapping)
    ]
    return {
        "ok": True,
        "count": payload.get("count", len(entries)),
        "entries": entries,
        "cursor": payload.get("cursor"),
        "audience": payload.get("audience", "local"),
        "coverage": payload.get("coverage"),
    }


def _handle_memory_read(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    ref = _required_text(arguments, "ref")
    offset = _strict_int(
        arguments,
        "offset",
        default=0,
        minimum=0,
        maximum=MAX_MEMORY_READ_OFFSET,
    )
    limit = _strict_int(
        arguments,
        "limit",
        default=_DEFAULT_MEMORY_READ_LIMIT,
        minimum=1,
        maximum=MAX_MEMORY_READ_LIMIT,
    )
    payload = service.memory.read(ref, offset=offset, limit=limit)
    entry = payload.get("entry")
    entry_payload = entry if isinstance(entry, Mapping) else {}
    content = payload.get("content")
    return {
        "ok": True,
        "ref": payload.get("ref", ref),
        "current": bool(payload.get("current")),
        "revision": payload.get("revision"),
        "offset": payload.get("offset", offset),
        "next_offset": payload.get("next_offset"),
        "content": content if isinstance(content, str) else "",
        "entry": {
            key: entry_payload.get(key) for key in _MEMORY_READ_ENTRY_KEYS
        },
        "audience": payload.get("audience", "local"),
        "coverage": payload.get("coverage"),
    }


# ----------------------------------------------------------------------
# Write handlers (registered only with allow_writes=True)
# ----------------------------------------------------------------------
def _handle_capture(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    text = arguments.get("text")
    url = arguments.get("url")
    title = _optional_text(arguments, "title")
    has_text = isinstance(text, str) and bool(text.strip())
    has_url = isinstance(url, str) and bool(url.strip())
    if has_text and has_url:
        raise ValidationError(
            "provide either text or url, not both", field="url"
        )
    if not has_text and not has_url:
        raise ValidationError(
            "provide text or url to capture", field="text"
        )
    extra: dict[str, Any] = {}
    if title is not None:
        extra["title"] = title
    if has_text:
        item = service.capture_text(str(text), **extra)
        captured = "text"
    else:
        item = service.capture_url(str(url), **extra)
        captured = "url"
    return {
        "ok": True,
        "item_id": item.id,
        "captured": captured,
        "item": _item_subset(item_payload(item)),
    }


def _handle_update(
    service: "InfoService",
    arguments: Mapping[str, Any],
    context: ToolContext,
) -> dict[str, Any]:
    item_id = _required_text(arguments, "item_id")
    expected_revision = arguments.get("expected_revision")
    if (
        isinstance(expected_revision, bool)
        or not isinstance(expected_revision, int)
        or expected_revision < 1
    ):
        raise ValidationError(
            "expected_revision must be a positive integer",
            field="expected_revision",
        )

    fields: dict[str, Any] = {}
    for key in ("title", "summary", "category"):
        value = arguments.get(key)
        if value is not None:
            if not isinstance(value, str):
                raise ValidationError(
                    f"{key} must be text", field=key
                )
            fields[key] = value
    tags = arguments.get("tags")
    if tags is not None:
        if not isinstance(tags, (list, tuple)):
            raise ValidationError(
                "tags must be a list of strings", field="tags"
            )
        fields["tags"] = list(tags)

    updated = service.update_item(
        item_id, expected_revision=expected_revision, **fields
    )
    return {
        "ok": True,
        "item_id": updated.id,
        "revision": updated.current_revision,
        "item": _item_subset(item_payload(updated)),
    }


# ----------------------------------------------------------------------
# Compact payload helpers
# ----------------------------------------------------------------------
def _compact_hit(hit: Mapping[str, Any]) -> dict[str, Any]:
    compact = {key: hit.get(key) for key in _HIT_KEYS}
    snippet = compact.get("snippet")
    if isinstance(snippet, str) and len(snippet) > _MAX_SNIPPET_CHARS:
        compact["snippet"] = snippet[:_MAX_SNIPPET_CHARS]
    return compact


def _item_subset(payload: Mapping[str, Any]) -> dict[str, Any]:
    return {key: payload.get(key) for key in _ITEM_KEYS}


def _source_subset(source: Mapping[str, Any]) -> dict[str, Any]:
    return {
        "id": source.get("id"),
        "kind": source.get("kind"),
        "uri": source.get("uri"),
        "captured_at": source.get("captured_at"),
        "source_app": source.get("source_app"),
    }


def _latest_document(
    payload: Mapping[str, Any],
    *,
    include_text: bool,
    max_text_chars: int,
) -> dict[str, Any] | None:
    documents = [
        document
        for document in payload.get("documents", [])
        if isinstance(document, Mapping)
    ]
    if not documents:
        return None
    latest_id = payload.get("latest_document_id")
    document = next(
        (item for item in documents if item.get("id") == latest_id),
        max(documents, key=lambda item: int(item.get("revision") or 0)),
    )
    raw_text = document.get("canonical_text")
    text = raw_text if isinstance(raw_text, str) else ""
    if not include_text:
        text_value: str | None = None
        truncated = False
    else:
        truncated = len(text) > max_text_chars
        text_value = text[:max_text_chars]
    return {
        "document_id": document.get("id"),
        "revision": document.get("revision"),
        "text": text_value,
        "text_truncated": truncated,
        "source_locator": document.get("source_locator"),
    }


# ----------------------------------------------------------------------
# Argument helpers
# ----------------------------------------------------------------------
def _required_text(arguments: Mapping[str, Any], key: str) -> str:
    value = arguments.get(key)
    if not isinstance(value, str):
        raise ValidationError(f"{key} must be text", field=key)
    cleaned = value.strip()
    if not cleaned:
        raise ValidationError(f"{key} must not be empty", field=key)
    return cleaned


def _optional_text(arguments: Mapping[str, Any], key: str) -> str | None:
    value = arguments.get(key)
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValidationError(f"{key} must be text", field=key)
    cleaned = value.strip()
    return cleaned or None


def _bounded_int(
    arguments: Mapping[str, Any],
    key: str,
    *,
    default: int,
    minimum: int,
    maximum: int,
) -> int:
    value = arguments.get(key)
    if value is None:
        return default
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{key} must be an integer", field=key)
    if value < minimum:
        raise ValidationError(
            f"{key} must be at least {minimum}", field=key
        )
    return min(value, maximum)


def _strict_int(
    arguments: Mapping[str, Any],
    key: str,
    *,
    default: int,
    minimum: int,
    maximum: int,
) -> int:
    """Like :func:`_bounded_int` but out-of-range values are rejected.

    Persistent-memory budgets must never be silently clamped: a model asking
    for more than the facade allows gets ``validation_error`` instead of a
    quietly different result.
    """

    value = arguments.get(key)
    if value is None:
        return default
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{key} must be an integer", field=key)
    if value < minimum or value > maximum:
        raise ValidationError(
            f"{key} must be between {minimum} and {maximum}",
            field=key,
            details={"min": minimum, "max": maximum},
        )
    return value


def _enum_value(
    arguments: Mapping[str, Any],
    key: str,
    allowed: Sequence[str],
    *,
    default: str,
) -> str:
    value = arguments.get(key)
    if value is None:
        return default
    if not isinstance(value, str):
        raise ValidationError(f"{key} must be text", field=key)
    cleaned = value.strip().lower()
    if cleaned not in allowed:
        raise ValidationError(
            f"{key} must be one of: " + ", ".join(allowed),
            field=key,
        )
    return cleaned


def _max_document_chars(arguments: Mapping[str, Any]) -> int:
    value = arguments.get("max_text_chars")
    if value is None:
        return _DEFAULT_DOCUMENT_TEXT
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(
            "max_text_chars must be an integer", field="max_text_chars"
        )
    if value < 1:
        raise ValidationError(
            "max_text_chars must be at least 1", field="max_text_chars"
        )
    return min(value, _MAX_DOCUMENT_TEXT)
