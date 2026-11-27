"""InfoWorld command-line interface.

The CLI is a thin adapter over :class:`infoworld.api.ApplicationAPI`; it never
opens SQLite or the object store directly.  It supports stable machine-readable
JSON via ``--json``, writes errors to stderr, and returns documented exit codes
so scripts can distinguish usage, missing-item, policy, and storage failures.

Exit codes::

    0  success
    1  unexpected/storage/filesystem failure
    2  command-line usage error
    3  item not found
    4  invalid input (validation/query/URL)
    5  policy refusal (secret content, unsupported operation)

JSON success output is ``{"ok": true, "data": ...}``; JSON errors are
``{"ok": false, "error": {"code", "message", "details"}}`` on stderr.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from collections.abc import Mapping
from typing import Any, Callable, Sequence

from .api import ApplicationAPI, default_data_dir
from .domain.errors import (
    InfoWorldError,
    ItemNotFoundError,
    SecurityViolationError,
    StorageError,
    UnsupportedOperationError,
    ValidationError,
)
from .ipc.errors import CoreIPCError
from .jobs.errors import JobNotFoundError, JobStateError

__all__ = [
    "EXIT_ERROR",
    "EXIT_INPUT",
    "EXIT_NOT_FOUND",
    "EXIT_OK",
    "EXIT_POLICY",
    "EXIT_USAGE",
    "build_parser",
    "main",
]

EXIT_OK = 0
EXIT_ERROR = 1
EXIT_USAGE = 2
EXIT_NOT_FOUND = 3
EXIT_INPUT = 4
EXIT_POLICY = 5

_TRUTHY = {"1", "true", "yes", "on"}


class CLIUsageError(Exception):
    """Raised for argument errors so JSON mode can report them cleanly."""


class _ArgumentParser(argparse.ArgumentParser):
    def error(self, message: str) -> None:  # type: ignore[override]
        raise CLIUsageError(message)


def _add_common_arguments(
    parser: argparse.ArgumentParser, *, suppress_defaults: bool
) -> None:
    if suppress_defaults:
        data_default: Any = argparse.SUPPRESS
        json_default: Any = argparse.SUPPRESS
    else:
        data_default = str(default_data_dir())
        json_default = False
    parser.add_argument(
        "--data-dir",
        default=data_default,
        metavar="DIR",
        help=(
            "data directory (default: $INFOWORLD_DATA_DIR or the per-user "
            "InfoWorld data directory)"
        ),
    )
    parser.add_argument(
        "--json",
        action="store_true",
        default=json_default,
        help="emit a stable JSON envelope instead of human-readable text",
    )


def build_parser() -> argparse.ArgumentParser:
    parser = _ArgumentParser(
        prog="infoworld",
        description="Local-first information butler (capture, search, RAG, agent, MCP).",
    )
    _add_common_arguments(parser, suppress_defaults=False)
    subparsers = parser.add_subparsers(dest="command", required=True)

    add_file = subparsers.add_parser(
        "add", help="capture a local file (managed copy or reference)"
    )
    _add_common_arguments(add_file, suppress_defaults=True)
    add_file.add_argument("path", help="file to capture")
    add_file.add_argument(
        "--mode",
        choices=["managed", "reference"],
        default="managed",
        help="managed copies bytes into the object store; reference keeps the path",
    )
    add_file.add_argument("--title")
    add_file.add_argument("--type", dest="item_type")
    add_file.add_argument("--security-level")
    add_file.add_argument("--source-app")
    add_file.set_defaults(handler=_handle_add_file)

    add_text = subparsers.add_parser("add-text", help="capture inline text")
    _add_common_arguments(add_text, suppress_defaults=True)
    add_text.add_argument("text", help="text to store (use '-' to read stdin)")
    add_text.add_argument("--title")
    add_text.add_argument("--type", dest="item_type")
    add_text.add_argument("--security-level")
    add_text.add_argument("--source-app")
    add_text.set_defaults(handler=_handle_add_text)

    add_url = subparsers.add_parser(
        "add-url", help="capture an HTTP(S) URL (metadata only, no fetch)"
    )
    _add_common_arguments(add_url, suppress_defaults=True)
    add_url.add_argument("url")
    add_url.add_argument("--title")
    add_url.add_argument("--security-level")
    add_url.add_argument("--source-app")
    add_url.set_defaults(handler=_handle_add_url)

    search = subparsers.add_parser(
        "search", help="hybrid retrieval (full-text + vector, RRF fused)"
    )
    _add_common_arguments(search, suppress_defaults=True)
    search.add_argument("query")
    search.add_argument("--limit", type=int, default=20)
    search.add_argument(
        "--mode",
        choices=["hybrid", "fts", "vector"],
        default="hybrid",
        help="retrieval channel (default: hybrid)",
    )
    search.add_argument("--type", dest="item_type")
    search.add_argument("--category")
    search.add_argument(
        "--tag",
        action="append",
        dest="tags",
        default=None,
        help="require this tag (repeatable)",
    )
    search.add_argument("--updated-after")
    search.add_argument("--updated-before")
    search.add_argument("--security-level")
    search.set_defaults(handler=_handle_search)

    ask = subparsers.add_parser(
        "ask", help="answer a question from local evidence with citations"
    )
    _add_common_arguments(ask, suppress_defaults=True)
    ask.add_argument("question")
    ask.add_argument("--limit", type=int, default=8)
    ask.add_argument(
        "--mode",
        choices=["auto", "extractive", "llm"],
        default="auto",
        help="auto uses the configured chat model, otherwise extracts quotes",
    )
    ask.add_argument("--type", dest="item_type")
    ask.add_argument("--category")
    ask.add_argument("--tag", action="append", dest="tags", default=None)
    ask.add_argument("--updated-after")
    ask.add_argument("--updated-before")
    ask.add_argument("--security-level")
    ask.set_defaults(handler=_handle_ask)

    show = subparsers.add_parser("show", help="show one item by ID")
    _add_common_arguments(show, suppress_defaults=True)
    show.add_argument("item_id")
    show.add_argument("--include-deleted", action="store_true")
    show.set_defaults(handler=_handle_show)

    list_parser = subparsers.add_parser("list", help="list items newest first")
    _add_common_arguments(list_parser, suppress_defaults=True)
    list_parser.add_argument("--limit", type=int, default=50)
    list_parser.add_argument("--offset", type=int, default=0)
    list_parser.add_argument("--type", dest="item_type")
    list_parser.add_argument("--security-level")
    list_parser.add_argument("--include-deleted", action="store_true")
    list_parser.set_defaults(handler=_handle_list)

    jobs_parser = subparsers.add_parser("jobs", help="list durable background jobs")
    _add_common_arguments(jobs_parser, suppress_defaults=True)
    jobs_parser.add_argument("--status")
    jobs_parser.add_argument("--item-id")
    jobs_parser.add_argument("--limit", type=int, default=100)
    jobs_parser.add_argument("--offset", type=int, default=0)
    jobs_parser.set_defaults(handler=_handle_jobs)

    retry = subparsers.add_parser("retry", help="retry a failed or cancelled job")
    _add_common_arguments(retry, suppress_defaults=True)
    retry.add_argument("job_id")
    retry.set_defaults(handler=_handle_retry)

    cancel = subparsers.add_parser("cancel", help="cancel a queued or running job")
    _add_common_arguments(cancel, suppress_defaults=True)
    cancel.add_argument("job_id")
    cancel.set_defaults(handler=_handle_cancel)

    process = subparsers.add_parser(
        "process", help="run ready jobs in one explicit foreground worker pass"
    )
    _add_common_arguments(process, suppress_defaults=True)
    process.add_argument("--max-jobs", type=int)
    process.set_defaults(handler=_handle_process)

    index_parser = subparsers.add_parser(
        "index", help="inspect or rebuild the structured chunk index"
    )
    _add_common_arguments(index_parser, suppress_defaults=True)
    index_subparsers = index_parser.add_subparsers(
        dest="index_command", required=True
    )
    index_status_parser = index_subparsers.add_parser(
        "status", help="show the active index generation and counts"
    )
    _add_common_arguments(index_status_parser, suppress_defaults=True)
    index_status_parser.set_defaults(handler=_handle_index_status)
    index_rebuild_parser = index_subparsers.add_parser(
        "rebuild", help="rebuild chunks from every canonical document"
    )
    _add_common_arguments(index_rebuild_parser, suppress_defaults=True)
    index_rebuild_parser.set_defaults(handler=_handle_index_rebuild)
    index_vectors_parser = index_subparsers.add_parser(
        "vectors", help="rebuild the embedding/vector index"
    )
    _add_common_arguments(index_vectors_parser, suppress_defaults=True)
    index_vectors_parser.set_defaults(handler=_handle_index_vectors)
    index_pending_parser = index_subparsers.add_parser(
        "pending", help="embed items whose chunks have no vector yet"
    )
    _add_common_arguments(index_pending_parser, suppress_defaults=True)
    index_pending_parser.add_argument("--limit", type=int, default=100)
    index_pending_parser.set_defaults(handler=_handle_index_pending)

    rag = subparsers.add_parser(
        "rag", help="retrieval/model settings and vector index status"
    )
    rag_subparsers = rag.add_subparsers(dest="rag_command", required=True)
    rag_status = rag_subparsers.add_parser(
        "status", help="show providers, vector generation and index state"
    )
    _add_common_arguments(rag_status, suppress_defaults=True)
    rag_status.set_defaults(handler=_handle_rag_status)
    rag_settings = rag_subparsers.add_parser(
        "settings", help="print persisted RAG settings"
    )
    _add_common_arguments(rag_settings, suppress_defaults=True)
    rag_settings.set_defaults(handler=_handle_rag_settings)
    rag_configure = rag_subparsers.add_parser(
        "configure", help="update embedding/LLM provider settings"
    )
    _add_common_arguments(rag_configure, suppress_defaults=True)
    rag_configure.add_argument(
        "--embedding-provider",
        choices=["local_hashing", "openai_compatible", "ollama"],
    )
    rag_configure.add_argument("--embedding-model")
    rag_configure.add_argument("--embedding-dimensions", type=int)
    rag_configure.add_argument("--embedding-base-url")
    rag_configure.add_argument(
        "--embedding-api-key-env",
        help="name of an environment variable holding the API key",
    )
    rag_configure.add_argument(
        "--llm-provider",
        choices=["none", "opencode_go", "openai_compatible", "ollama"],
    )
    rag_configure.add_argument("--llm-model")
    rag_configure.add_argument("--llm-base-url")
    rag_configure.add_argument("--llm-api-key-env")
    rag_configure.add_argument("--llm-temperature", type=float)
    rag_configure.add_argument("--llm-max-tokens", type=int)
    rag_configure.set_defaults(handler=_handle_rag_configure)

    agent_parser = subparsers.add_parser(
        "agent", help="tool-orchestrated agent (read-only tools by default)"
    )
    agent_subparsers = agent_parser.add_subparsers(
        dest="agent_command", required=True
    )
    agent_ask = agent_subparsers.add_parser(
        "ask", help="orchestrate tools to answer a question"
    )
    _add_common_arguments(agent_ask, suppress_defaults=True)
    agent_ask.add_argument("question")
    agent_ask.add_argument("--limit", type=int, default=8)
    agent_ask.add_argument(
        "--mode",
        choices=["auto", "llm", "deterministic"],
        default="auto",
        help="auto uses the chat model when configured, otherwise a fixed plan",
    )
    agent_ask.add_argument("--session-id")
    agent_ask.set_defaults(handler=_handle_agent_ask)
    agent_audit_parser = agent_subparsers.add_parser(
        "audit", help="show recent agent tool invocations"
    )
    _add_common_arguments(agent_audit_parser, suppress_defaults=True)
    agent_audit_parser.add_argument("--session-id")
    agent_audit_parser.add_argument("--limit", type=int, default=50)
    agent_audit_parser.set_defaults(handler=_handle_agent_audit)

    memory = subparsers.add_parser(
        "memory", help="persistent memory: status, composition, entries, settings"
    )
    memory_subparsers = memory.add_subparsers(
        dest="memory_command", required=True
    )
    memory_status = memory_subparsers.add_parser(
        "status", help="show collection, outbox, snapshot and count status"
    )
    _add_common_arguments(memory_status, suppress_defaults=True)
    memory_status.set_defaults(handler=_handle_memory_status)
    memory_overview = memory_subparsers.add_parser(
        "overview", help="composition, completeness and demand summary"
    )
    _add_common_arguments(memory_overview, suppress_defaults=True)
    memory_overview.add_argument(
        "--live",
        action="store_true",
        help=(
            "compute from the authoritative tables instead of a stored "
            "snapshot (never switches mode implicitly)"
        ),
    )
    memory_overview.set_defaults(handler=_handle_memory_overview)
    memory_composition = memory_subparsers.add_parser(
        "composition", help="item/asset/byte composition by dimension"
    )
    _add_common_arguments(memory_composition, suppress_defaults=True)
    memory_composition.add_argument(
        "--dimension",
        default="primary_type",
        help="aggregation dimension (default: primary_type)",
    )
    memory_composition.set_defaults(handler=_handle_memory_composition)
    memory_completeness = memory_subparsers.add_parser(
        "completeness", help="capability completeness and coverage"
    )
    _add_common_arguments(memory_completeness, suppress_defaults=True)
    memory_completeness.add_argument("--limit", type=int, default=200)
    memory_completeness.set_defaults(handler=_handle_memory_completeness)
    memory_demands = memory_subparsers.add_parser(
        "demands", help="7/30/90-day demand windows"
    )
    _add_common_arguments(memory_demands, suppress_defaults=True)
    memory_demands.add_argument("--limit", type=int, default=50)
    memory_demands.set_defaults(handler=_handle_memory_demands)
    memory_find = memory_subparsers.add_parser(
        "find", help="literal search over semantic memory entries"
    )
    _add_common_arguments(memory_find, suppress_defaults=True)
    memory_find.add_argument("query")
    memory_find.add_argument("--kind")
    memory_find.add_argument("--status")
    memory_find.add_argument("--limit", type=int, default=20)
    memory_find.set_defaults(handler=_handle_memory_find)
    memory_read = memory_subparsers.add_parser(
        "read", help="read one entry revision by its opaque ref"
    )
    _add_common_arguments(memory_read, suppress_defaults=True)
    memory_read.add_argument("ref")
    memory_read.add_argument("--offset", type=int, default=0)
    memory_read.add_argument("--limit", type=int, default=2000)
    memory_read.set_defaults(handler=_handle_memory_read)
    memory_settings = memory_subparsers.add_parser(
        "settings", help="print persisted memory settings"
    )
    _add_common_arguments(memory_settings, suppress_defaults=True)
    memory_settings.set_defaults(handler=_handle_memory_settings)
    memory_update = memory_subparsers.add_parser(
        "update-settings",
        help="merge memory settings (collection, query text, half life)",
    )
    _add_common_arguments(memory_update, suppress_defaults=True)
    collection_group = memory_update.add_mutually_exclusive_group()
    collection_group.add_argument(
        "--enable-collection",
        action="store_true",
        help="start collecting behaviour evidence for demand learning",
    )
    collection_group.add_argument(
        "--disable-collection",
        action="store_true",
        help="stop collecting behaviour evidence",
    )
    query_text_group = memory_update.add_mutually_exclusive_group()
    query_text_group.add_argument(
        "--store-query-text",
        action="store_true",
        help="also persist raw query text (private, local only)",
    )
    query_text_group.add_argument(
        "--no-store-query-text",
        action="store_true",
        help="drop raw query text from behaviour evidence",
    )
    memory_update.add_argument(
        "--half-life-days",
        type=int,
        help="decay half life in days for demand scoring",
    )
    memory_update.set_defaults(handler=_handle_memory_update_settings)
    memory_audit = memory_subparsers.add_parser(
        "audit", help="show recent memory lifecycle audit rows"
    )
    _add_common_arguments(memory_audit, suppress_defaults=True)
    memory_audit.add_argument("--limit", type=int, default=50)
    memory_audit.set_defaults(handler=_handle_memory_audit)

    mcp = subparsers.add_parser("mcp", help="MCP server integration")
    mcp_subparsers = mcp.add_subparsers(dest="mcp_command", required=True)
    mcp_serve = mcp_subparsers.add_parser(
        "serve", help="serve info tools over MCP stdio"
    )
    _add_common_arguments(mcp_serve, suppress_defaults=True)
    mcp_serve.add_argument(
        "--stdio",
        action="store_true",
        required=True,
        help="use the stdio transport (required in M1)",
    )
    mcp_serve.add_argument(
        "--allow-write",
        action="store_true",
        help="allow info_capture and info_update; writes are denied by default",
    )
    mcp_serve.add_argument(
        "--allow-ask",
        action="store_true",
        help="allow info_ask (retrieval + grounded answer); denied by default",
    )
    mcp_serve.add_argument(
        "--allow-llm",
        action="store_true",
        help="allow info_ask to use the configured chat model (otherwise "
        "extractive answers only)",
    )
    mcp_serve.add_argument(
        "--no-read",
        action="store_true",
        help="disable read tools (read access is allowed by default)",
    )
    mcp_serve.add_argument(
        "--allow-memory-read",
        action="store_true",
        help=(
            "grant the memory:read scope and register memory_status, "
            "memory_overview, memory_find and memory_read (denied by default)"
        ),
    )
    mcp_serve.add_argument(
        "--allow-memory-write",
        action="store_true",
        help=(
            "grant the memory:write scope (no memory write tool is registered "
            "in this release; writes stay denied)"
        ),
    )
    mcp_serve.add_argument(
        "--max-output-chars",
        type=int,
        default=16000,
        help="maximum serialized tool response size in characters",
    )
    mcp_serve.set_defaults(handler=_handle_mcp_serve)

    core = subparsers.add_parser(
        "core", help="resident local core (named-pipe JSON-RPC)"
    )
    core_subparsers = core.add_subparsers(dest="core_command", required=True)

    core_serve = core_subparsers.add_parser(
        "serve", help="run the resident core in the foreground"
    )
    _add_common_arguments(core_serve, suppress_defaults=True)
    core_serve.set_defaults(handler=_handle_core_serve)

    core_status = core_subparsers.add_parser(
        "status", help="query a running core (never starts one implicitly)"
    )
    _add_common_arguments(core_status, suppress_defaults=True)
    core_status.set_defaults(handler=_handle_core_status)

    core_stop = core_subparsers.add_parser(
        "stop", help="ask a running core to shut down"
    )
    _add_common_arguments(core_stop, suppress_defaults=True)
    core_stop.add_argument(
        "--yes",
        action="store_true",
        help="confirm that the resident core should stop",
    )
    core_stop.set_defaults(handler=_handle_core_stop)

    return parser


# ----------------------------------------------------------------------
# Handlers
# ----------------------------------------------------------------------
def _handle_add_file(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.capture_file(
        args.path,
        storage_mode=args.mode,
        title=args.title,
        item_type=args.item_type,
        security_level=args.security_level,
        source_app=args.source_app,
    )
    _print_capture(payload, args)
    return EXIT_OK


def _handle_add_text(api: ApplicationAPI, args: argparse.Namespace) -> int:
    text = sys.stdin.read() if args.text == "-" else args.text
    payload = api.capture_text(
        text,
        title=args.title,
        item_type=args.item_type,
        security_level=args.security_level,
        source_app=args.source_app,
    )
    _print_capture(payload, args)
    return EXIT_OK


def _handle_add_url(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.capture_url(
        args.url,
        title=args.title,
        security_level=args.security_level,
        source_app=args.source_app,
    )
    _print_capture(payload, args)
    return EXIT_OK


def _filter_kwargs(args: argparse.Namespace) -> dict[str, Any]:
    return {
        "item_type": getattr(args, "item_type", None),
        "category": getattr(args, "category", None),
        "tags": getattr(args, "tags", None),
        "updated_after": getattr(args, "updated_after", None),
        "updated_before": getattr(args, "updated_before", None),
        "security_level": getattr(args, "security_level", None),
    }


def _handle_search(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.search_hybrid(
        args.query,
        limit=args.limit,
        mode=args.mode,
        **_filter_kwargs(args),
    )
    if args.json:
        # Keep the historical document-level ``results`` key for scripts while
        # exposing the fused hits and channel diagnostics.
        payload["results"] = payload.get("hits", [])
        _print_json(payload)
        return EXIT_OK
    if not payload["hits"]:
        print("No results.")
        if payload.get("degraded"):
            print(f"  note: {payload.get('degraded_reason')}")
        return EXIT_OK
    if payload.get("degraded"):
        print(f"note: vector channel degraded ({payload.get('degraded_reason')})")
    for index, result in enumerate(payload["hits"], start=1):
        channels = []
        if result.get("fts_rank") is not None:
            channels.append("fts")
        if result.get("vector_rank") is not None:
            channels.append("vector")
        print(
            f"{index}. {result['score']:.6f}  "
            f"{result['title']}  [{result['primary_type']}]  "
            f"({'/'.join(channels) or 'n/a'})"
        )
        print(f"   {result['item_id']}")
        if result.get("source_locator"):
            print(f"   locator: {result['source_locator']}")
        snippet = result.get("snippet") or ""
        if snippet:
            print(f"   {snippet}")
    return EXIT_OK


def _handle_ask(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.ask(
        args.question,
        limit=args.limit,
        mode=args.mode,
        **_filter_kwargs(args),
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    if payload.get("answer"):
        print(payload["answer"])
    for citation in payload.get("citations", []):
        locator = f"  locator={citation['source_locator']}" if citation.get(
            "source_locator"
        ) else ""
        print(
            f"[{citation['index']}] {citation['title']} "
            f"({citation['item_id']}){locator}"
        )
    print(f"\nmode={payload['mode']} status={payload['status']} "
          f"grounded={payload['grounded']}")
    if payload.get("degraded"):
        print(f"degraded: {payload.get('degraded_reason')}")
    if payload.get("excluded_cloud_items"):
        print(
            f"excluded from remote model: "
            f"{payload['excluded_cloud_items']} local-only item(s)"
        )
    return EXIT_OK


def _handle_show(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.get(
        args.item_id, include_deleted=args.include_deleted
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_item(payload)
    return EXIT_OK


def _handle_list(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.list(
        limit=args.limit,
        offset=args.offset,
        item_type=args.item_type,
        security_level=args.security_level,
        include_deleted=args.include_deleted,
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    if not payload["items"]:
        print("No items.")
        return EXIT_OK
    print("ID                                    TYPE       UPDATED                   TITLE")
    for item in payload["items"]:
        print(
            f"{item['id']}  {item['primary_type']:<9}  "
            f"{item['updated_at']:<24}  {item['title']}"
        )
    print(
        f"\n{payload['count']} item(s); limit={payload['limit']} "
        f"offset={payload['offset']}"
    )
    return EXIT_OK


def _handle_jobs(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.list_jobs(
        status=args.status,
        item_id=args.item_id,
        limit=args.limit,
        offset=args.offset,
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    if not payload["jobs"]:
        print("No jobs.")
        return EXIT_OK
    for job in payload["jobs"]:
        print(
            f"{job['id']}  {job['status']:<10}  {job['type']:<16}  "
            f"progress={job['progress']:>3}%  "
            f"attempts={job['attempts']}/{job['max_attempts']}  "
            f"item={job.get('item_title') or job['item_id']}"
        )
        if job.get("error_code"):
            print(f"  error: {job['error_code']}: {job.get('error_message') or ''}")
    return EXIT_OK


def _handle_cancel(api: ApplicationAPI, args: argparse.Namespace) -> int:
    job = api.cancel_job(args.job_id)
    if args.json:
        _print_json(job)
    else:
        print(f"Cancelled {job['id']} (status={job['status']})")
    return EXIT_OK


def _handle_retry(api: ApplicationAPI, args: argparse.Namespace) -> int:
    job = api.retry_job(args.job_id)
    if args.json:
        _print_json(job)
    else:
        print(f"Queued {job['id']} (status={job['status']})")
    return EXIT_OK


def _handle_process(api: ApplicationAPI, args: argparse.Namespace) -> int:
    if getattr(api, "managed_by_core", False):
        payload = {"jobs": [], "count": 0, "managed_by_core": True}
    else:
        payload = api.process_jobs(max_jobs=args.max_jobs)
    if args.json:
        _print_json(payload)
        return EXIT_OK
    if payload.get("managed_by_core"):
        print("Resident core manages ready jobs automatically.")
        return EXIT_OK
    if not payload["jobs"]:
        print("No ready jobs.")
        return EXIT_OK
    for job in payload["jobs"]:
        print(
            f"{job['id']}  {job['status']}  item={job['item_id']}  "
            f"progress={job['progress']}"
        )
        if job.get("error_code"):
            print(f"  error: {job['error_code']}: {job.get('error_message') or ''}")
    return EXIT_OK


def _handle_index_status(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.index_status()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    print(f"Generation: {payload['active_generation']}")
    print(f"Chunker:    {payload['chunker_version']}")
    print(f"Status:     {payload['status']}")
    print(f"Documents:  {payload['document_count']}")
    print(f"Chunks:     {payload['chunk_count']}")
    return EXIT_OK


def _handle_index_rebuild(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.rebuild_index()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    print(
        f"Built generation {payload['active_generation']} "
        f"({payload['document_count']} documents, "
        f"{payload['chunk_count']} chunks)"
    )
    return EXIT_OK


def _handle_index_vectors(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.rebuild_vector_index()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    print(
        f"Built embedding generation {payload['generation']} "
        f"({payload['chunk_count']} chunks, "
        f"{payload['provider_id']}/{payload['model']}, "
        f"dims={payload['dimensions']})"
    )
    return EXIT_OK


def _handle_index_pending(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.index_pending_vectors(limit=args.limit)
    if args.json:
        _print_json(payload)
        return EXIT_OK
    print(f"Embedded {payload['embedded_chunks']} chunk(s).")
    if payload["pending_items"]:
        print(f"Still pending: {', '.join(payload['pending_items'])}")
    return EXIT_OK


def _print_rag_status(payload: dict[str, Any]) -> None:
    embedding = payload["embedding"]
    print(
        f"Embedding: {embedding['provider']} / {embedding['model']} "
        f"(dims={embedding['dimensions']}, "
        f"{'available' if embedding['available'] else 'unavailable'})"
    )
    vector = payload["vector_index"]
    print(
        f"Vector index: generation={vector['generation']} "
        f"status={vector['status']} chunks={vector['chunk_count']}"
        f"/{vector['expected_chunk_count']} pending={vector['pending_chunks']} "
        f"usable={vector['usable']}"
    )
    if vector.get("last_error"):
        print(f"  last error: {vector['last_error']}")
    chat = payload["chat"]
    print(
        f"Chat: {chat['provider']} / {chat.get('model') or '-'} "
        f"({'available' if chat['available'] else 'unavailable'})"
    )
    index = payload["index"]
    print(
        f"Chunk index: generation={index['active_generation']} "
        f"chunks={index['chunk_count']}"
    )


def _handle_rag_status(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.rag_status()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_rag_status(payload)
    return EXIT_OK


def _handle_rag_settings(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.get_rag_settings()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    print(json.dumps(payload, ensure_ascii=False, indent=2))
    return EXIT_OK


def _handle_rag_configure(api: ApplicationAPI, args: argparse.Namespace) -> int:
    embedding: dict[str, Any] = {}
    for flag, key in (
        ("embedding_provider", "provider"),
        ("embedding_model", "model"),
        ("embedding_dimensions", "dimensions"),
        ("embedding_base_url", "base_url"),
        ("embedding_api_key_env", "api_key_env"),
    ):
        value = getattr(args, flag)
        if value is not None:
            embedding[key] = value
    llm: dict[str, Any] = {}
    for flag, key in (
        ("llm_provider", "provider"),
        ("llm_model", "model"),
        ("llm_base_url", "base_url"),
        ("llm_api_key_env", "api_key_env"),
        ("llm_temperature", "temperature"),
        ("llm_max_tokens", "max_tokens"),
    ):
        value = getattr(args, flag)
        if value is not None:
            llm[key] = value
    if not embedding and not llm:
        raise ValidationError(
            "provide at least one RAG setting to update", field="settings"
        )
    patch: dict[str, Any] = {}
    if embedding:
        patch["embedding"] = embedding
    if llm:
        patch["llm"] = llm
    payload = api.update_rag_settings(patch)
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_rag_status(payload)
    return EXIT_OK


def _handle_agent_ask(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.agent_ask(
        args.question,
        limit=args.limit,
        mode=args.mode,
        session_id=args.session_id,
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    if payload.get("answer"):
        print(payload["answer"])
    else:
        print("(no answer)")
    for citation in payload.get("citations", []):
        print(
            f"[{citation['index']}] {citation['title']} "
            f"({citation['item_id']})"
        )
    print(
        f"\nmode={payload.get('mode')} status={payload.get('status')} "
        f"steps={payload.get('steps')}"
    )
    for record in payload.get("tool_trace", []):
        line = f"- {record.get('name')} ok={record.get('ok')}"
        if record.get("error_code"):
            line += f" error={record['error_code']}"
        print(line)
    return EXIT_OK


def _handle_agent_audit(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.agent_audit(
        session_id=args.session_id, limit=args.limit
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    if not payload["entries"]:
        print("No agent audit entries.")
        return EXIT_OK
    for entry in payload["entries"]:
        print(
            f"{entry.get('created_at')}  {entry.get('tool'):<16} "
            f"{entry.get('outcome'):<18} risk={entry.get('risk')} "
            f"session={entry.get('session_id')}"
        )
        if entry.get("error_code"):
            print(f"  error: {entry['error_code']}")
    return EXIT_OK


# ----------------------------------------------------------------------
# Persistent-memory handlers
# ----------------------------------------------------------------------
def _handle_memory_status(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.memory_status()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_memory_status(payload)
    return EXIT_OK


def _handle_memory_overview(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.memory_get_overview(
        read_mode="live" if args.live else "snapshot",
        audience="local",
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_memory_overview(payload)
    return EXIT_OK


def _handle_memory_composition(
    api: ApplicationAPI, args: argparse.Namespace
) -> int:
    payload = api.memory_get_composition(
        dimension=args.dimension, audience="local"
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_memory_composition(payload)
    return EXIT_OK


def _handle_memory_completeness(
    api: ApplicationAPI, args: argparse.Namespace
) -> int:
    payload = api.memory_get_completeness(
        include_items=False, limit=args.limit, audience="local"
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_memory_completeness(payload)
    return EXIT_OK


def _handle_memory_demands(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.memory_list_demands(limit=args.limit, audience="local")
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_memory_demands(payload)
    return EXIT_OK


def _handle_memory_find(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.memory_find(
        query=args.query,
        kind=args.kind,
        status=args.status,
        limit=args.limit,
        audience="local",
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_memory_find(payload)
    return EXIT_OK


def _handle_memory_read(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.memory_read(
        ref=args.ref,
        offset=args.offset,
        limit=args.limit,
        audience="local",
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    _print_memory_read(payload)
    return EXIT_OK


def _handle_memory_settings(
    api: ApplicationAPI, args: argparse.Namespace
) -> int:
    payload = api.get_memory_settings()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    print(json.dumps(_memory_settings_view(payload), ensure_ascii=False, indent=2))
    return EXIT_OK


def _handle_memory_update_settings(
    api: ApplicationAPI, args: argparse.Namespace
) -> int:
    patch: dict[str, Any] = {}
    if args.enable_collection:
        patch["demand_collection_enabled"] = True
    elif args.disable_collection:
        patch["demand_collection_enabled"] = False
    if args.store_query_text:
        patch["store_query_text"] = True
    elif args.no_store_query_text:
        patch["store_query_text"] = False
    if args.half_life_days is not None:
        patch["half_life_days"] = args.half_life_days
    if not patch:
        raise ValidationError(
            "provide at least one memory setting to update", field="settings"
        )
    payload = api.update_memory_settings(settings=patch)
    if args.json:
        _print_json(payload)
        return EXIT_OK
    settings = _memory_settings_view(payload)
    print(
        "Memory settings updated "
        f"(revision={settings.get('settings_revision')}): "
        f"collection={'on' if settings.get('demand_collection_enabled') else 'off'} "
        f"store_query_text={'on' if settings.get('store_query_text') else 'off'} "
        f"half_life_days={settings.get('half_life_days')}"
    )
    return EXIT_OK


def _handle_memory_audit(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.memory_list_audit(limit=args.limit)
    if args.json:
        _print_json(payload)
        return EXIT_OK
    entries = payload.get("entries") or []
    if not entries:
        print("No memory audit entries.")
        return EXIT_OK
    for entry in entries:
        target = entry.get("target_kind") or "-"
        if entry.get("target_id"):
            target = f"{target}:{entry['target_id']}"
        print(
            f"{entry.get('created_at')}  {entry.get('operation')}  "
            f"actor={entry.get('actor')}  outcome={entry.get('outcome')}  "
            f"target={target}"
        )
    return EXIT_OK


def _handle_mcp_serve(api: ApplicationAPI, args: argparse.Namespace) -> int:
    from .mcp_server import MEMORY_READ_SCOPE, MEMORY_WRITE_SCOPE, McpPolicy, run_stdio

    allow_write = bool(args.allow_write) or (
        os.environ.get("INFOWORLD_MCP_ALLOW_WRITE", "").strip().lower()
        in _TRUTHY
    )
    allow_ask = bool(args.allow_ask) or (
        os.environ.get("INFOWORLD_MCP_ALLOW_ASK", "").strip().lower()
        in _TRUTHY
    )
    allow_llm = bool(args.allow_llm) or (
        os.environ.get("INFOWORLD_MCP_ALLOW_LLM", "").strip().lower()
        in _TRUTHY
    )
    memory_scopes: set[str] = set()
    if bool(args.allow_memory_read) or (
        os.environ.get("INFOWORLD_MCP_ALLOW_MEMORY_READ", "").strip().lower()
        in _TRUTHY
    ):
        memory_scopes.add(MEMORY_READ_SCOPE)
    if bool(args.allow_memory_write) or (
        os.environ.get("INFOWORLD_MCP_ALLOW_MEMORY_WRITE", "").strip().lower()
        in _TRUTHY
    ):
        memory_scopes.add(MEMORY_WRITE_SCOPE)
    policy = McpPolicy(
        allow_read=not args.no_read,
        allow_write=allow_write,
        allow_ask=allow_ask,
        allow_llm=allow_llm,
        max_output_chars=args.max_output_chars,
        memory_scopes=frozenset(memory_scopes),
    )
    run_stdio(api, policy)
    return EXIT_OK


def _handle_core_serve(api: ApplicationAPI | None, args: argparse.Namespace) -> int:
    # ``api`` is not used: the resident core owns the single ApplicationAPI
    # instance and schedules work itself.  This handler never opens a second
    # database connection.
    from .runtime.core import CoreService

    service = CoreService(args.data_dir)
    try:
        service.serve_forever()
    except KeyboardInterrupt:
        service.stop()
    return EXIT_OK


def _handle_core_status(api: ApplicationAPI | None, args: argparse.Namespace) -> int:
    from .ipc.client import CoreClient

    client = CoreClient.from_data_dir(args.data_dir, timeout=3.0)
    payload = client.status()
    if args.json:
        _print_json(payload)
        return EXIT_OK
    scheduler = payload.get("scheduler") or {}
    print(f"Protocol:  {payload.get('protocol_version')}")
    print(f"PID:       {payload.get('pid')}")
    print(f"Uptime:    {payload.get('uptime_seconds')}s")
    print(
        "Scheduler: "
        f"{'running' if scheduler.get('running') else 'stopped'} "
        f"(interval={scheduler.get('interval_seconds')}s, "
        f"passes={scheduler.get('passes')})"
    )
    jobs = payload.get("jobs") or {}
    if jobs.get("available", True):
        print(
            "Jobs:      "
            f"queued={jobs.get('queued', 0)} "
            f"running={jobs.get('running', 0)} "
            f"retry_wait={jobs.get('retry_wait', 0)} "
            f"failed={jobs.get('failed', 0)} "
            f"succeeded={jobs.get('succeeded', 0)}"
        )
    else:
        print("Jobs:      unavailable")
    index = payload.get("index") or {}
    if index.get("available", True):
        print(
            "Index:     "
            f"generation={index.get('active_generation', 0)} "
            f"chunks={index.get('chunk_count', 0)} "
            f"status={index.get('status', 'unknown')}"
        )
    else:
        print("Index:     unavailable")
    return EXIT_OK


def _handle_core_stop(api: ApplicationAPI | None, args: argparse.Namespace) -> int:
    from .ipc.client import CoreClient

    if not args.yes:
        _emit_generic_error(
            "confirmation_required",
            "core stop requires --yes",
            json_mode=bool(args.json),
        )
        return EXIT_USAGE
    client = CoreClient.from_data_dir(args.data_dir, timeout=3.0)
    payload = client.shutdown()
    if args.json:
        _print_json(payload)
    else:
        print("Stopping InfoWorld core.")
    return EXIT_OK


# ----------------------------------------------------------------------
# Output helpers
# ----------------------------------------------------------------------
def _print_json(payload: Any) -> None:
    envelope = {"ok": True, "data": payload}
    json.dump(envelope, sys.stdout, ensure_ascii=False, indent=2)
    sys.stdout.write("\n")


def _print_capture(payload: dict[str, Any], args: argparse.Namespace) -> None:
    if args.json:
        _print_json(payload)
        return
    item = payload["item"]
    print(f"Captured {payload['item_id']}: {item['title']}")
    print(f"  type: {item['primary_type']}")
    print(f"  created: {item['created_at']}")
    if payload.get("job_id"):
        print(f"  parse job: {payload['job_id']}")


def _print_item(payload: dict[str, Any]) -> None:
    print(f"ID:       {payload['id']}")
    print(f"Title:    {payload['title']}")
    print(f"Type:     {payload['primary_type']}")
    print(f"Security: {payload['security_level']}")
    print(f"Created:  {payload['created_at']}")
    print(f"Updated:  {payload['updated_at']}")
    if payload.get("summary"):
        print(f"Summary:  {payload['summary']}")
    if payload.get("deleted_at"):
        print(f"Deleted:  {payload['deleted_at']}")
    if payload["sources"]:
        print("Sources:")
        for source in payload["sources"]:
            print(f"  - {source['kind']}: {source['uri']}")
    if payload["assets"]:
        print("Assets:")
        for asset in payload["assets"]:
            print(
                f"  - {asset['original_name']} "
                f"({asset['mime_type']}, {asset['size_bytes']} bytes, "
                f"{asset['storage_mode']})"
            )
    latest = max(
        payload["documents"],
        key=lambda document: document["revision"],
        default=None,
    )
    if latest is not None:
        print("Text:")
        print(latest["canonical_text"])


# ----------------------------------------------------------------------
# Persistent-memory output helpers
# ----------------------------------------------------------------------
def _format_optional(value: Any) -> str:
    return "-" if value is None else str(value)


def _memory_settings_view(payload: Any) -> Any:
    """Accept either the settings payload itself or ``{"settings": ...}``."""

    if isinstance(payload, Mapping):
        nested = payload.get("settings")
        if isinstance(nested, Mapping):
            return nested
    return payload


def _print_memory_totals(totals: Any) -> None:
    values = totals if isinstance(totals, Mapping) else {}
    print(
        "Totals:      "
        f"items={values.get('item_count', 0)} "
        f"assets={values.get('asset_count', 0)} "
        f"logical_bytes={_format_optional(values.get('logical_bytes'))} "
        f"managed_logical_bytes="
        f"{_format_optional(values.get('managed_logical_bytes'))} "
        f"referenced_bytes={_format_optional(values.get('referenced_bytes'))} "
        f"managed_unique_bytes="
        f"{_format_optional(values.get('managed_unique_bytes'))}"
    )


def _print_memory_status(payload: Mapping[str, Any]) -> None:
    collection = payload.get("collection") or {}
    if not isinstance(collection, Mapping):
        collection = {}
    outbox = payload.get("outbox") or {}
    if not isinstance(outbox, Mapping):
        outbox = {}
    outbox_counts = outbox.get("counts") or {}
    if not isinstance(outbox_counts, Mapping):
        outbox_counts = {}
    snapshots = payload.get("snapshots") or {}
    if not isinstance(snapshots, Mapping):
        snapshots = {}
    counts = payload.get("counts") or {}
    if not isinstance(counts, Mapping):
        counts = {}
    coverage = payload.get("coverage") or {}
    if not isinstance(coverage, Mapping):
        coverage = {}

    print(f"Schema:      {_format_optional(payload.get('schema_version'))}")
    print(
        "Collection:  "
        f"{'enabled' if collection.get('enabled') else 'disabled'} "
        f"store_query_text="
        f"{'on' if collection.get('store_query_text') else 'off'} "
        f"backfill={_format_optional(collection.get('backfill_status'))}"
    )
    print(
        "Observing:   "
        f"{_format_optional(collection.get('observation_started_at'))}"
    )
    print(
        "Outbox:      "
        f"head={outbox.get('head_sequence', 0)} "
        f"pending={outbox_counts.get('pending', 0)} "
        f"processing={outbox_counts.get('processing', 0)} "
        f"done={outbox_counts.get('done', 0)} "
        f"failed={outbox_counts.get('failed', 0)}"
    )
    print(
        "Snapshots:   "
        f"ready={snapshots.get('ready_count', 0)} "
        f"stale={snapshots.get('stale_count', 0)} "
        f"failed={snapshots.get('failed_count', 0)} "
        f"building={snapshots.get('building_count', 0)}"
    )
    print(
        "Counts:      "
        f"entries={counts.get('entries', 0)} "
        f"events={counts.get('events', 0)} "
        f"demands={counts.get('demands', 0)} "
        f"suppressions={counts.get('suppressions', 0)}"
    )
    print(f"Coverage:    {_format_optional(coverage.get('state'))}")


def _print_memory_overview(payload: Mapping[str, Any]) -> None:
    composition = payload.get("composition")
    completeness = payload.get("completeness")
    demands = payload.get("demands")
    counts = payload.get("counts") or {}
    if not isinstance(counts, Mapping):
        counts = {}
    coverage = payload.get("coverage") or {}
    if not isinstance(coverage, Mapping):
        coverage = {}

    print(f"Mode:        {_format_optional(payload.get('read_mode'))}")
    print(f"State:       {_format_optional(payload.get('state'))}")
    print(f"As of:       {_format_optional(payload.get('as_of'))}")
    print(f"Snapshot:    {_format_optional(payload.get('snapshot_id'))}")
    if isinstance(composition, Mapping):
        _print_memory_totals(composition.get("totals"))
    else:
        print("Totals:      - (no ready snapshot; use --live)")
    if isinstance(completeness, Mapping):
        units = completeness.get("units")
        units = units if isinstance(units, Mapping) else {}
        print(
            "Complete:    "
            f"succeeded={units.get('succeeded', 0)} "
            f"pending={units.get('pending', 0)} "
            f"failed={units.get('failed', 0)} "
            f"unknown={units.get('unknown', 0)} "
            f"complete={bool(completeness.get('complete'))} "
            f"state={_format_optional(completeness.get('completion_state'))}"
        )
    else:
        print("Complete:    - (no ready snapshot; use --live)")
    if isinstance(demands, Mapping):
        print(f"Demands:     count={demands.get('count', 0)}")
    else:
        print("Demands:     - (no ready snapshot; use --live)")
    print(
        "Counts:      "
        f"entries={counts.get('entries', 0)} "
        f"events={counts.get('events', 0)}"
    )
    print(f"Coverage:    {_format_optional(coverage.get('state'))}")


def _print_memory_composition(payload: Mapping[str, Any]) -> None:
    print(f"Dimension:   {_format_optional(payload.get('dimension'))}")
    buckets = payload.get("buckets") or []
    if not buckets:
        print("No buckets.")
    for bucket in buckets:
        if not isinstance(bucket, Mapping):
            continue
        print(
            f"  {bucket.get('key')}: "
            f"items={bucket.get('item_count', 0)} "
            f"assets={bucket.get('asset_count', 0)} "
            f"logical_bytes={_format_optional(bucket.get('logical_bytes'))} "
            f"managed_logical_bytes="
            f"{_format_optional(bucket.get('managed_logical_bytes'))}"
        )
    _print_memory_totals(payload.get("totals"))
    coverage = payload.get("coverage") or {}
    if isinstance(coverage, Mapping):
        print(f"Coverage:    {_format_optional(coverage.get('state'))}")


def _print_memory_completeness(payload: Mapping[str, Any]) -> None:
    units = payload.get("units") or {}
    if not isinstance(units, Mapping):
        units = {}
    print(
        "Units:       "
        + " ".join(
            f"{key}={units.get(key, 0)}"
            for key in (
                "succeeded",
                "pending",
                "failed",
                "unsupported",
                "unknown",
                "not_applicable",
            )
        )
    )
    print(
        "Complete:    "
        f"{bool(payload.get('complete'))} "
        f"state={_format_optional(payload.get('completion_state'))} "
        f"known_success_rate={_format_optional(payload.get('known_success_rate'))}"
    )
    print(
        "Items:       "
        f"complete={payload.get('complete_item_count', 0)} "
        f"eligible={payload.get('eligible_item_count', 0)} "
        f"applicable={payload.get('applicable_count', 0)}"
    )
    coverage = payload.get("coverage") or {}
    if isinstance(coverage, Mapping):
        print(
            "Coverage:    "
            f"{_format_optional(coverage.get('state'))} "
            f"unknown={coverage.get('unknown_count', 0)}"
        )


def _print_memory_demands(payload: Mapping[str, Any]) -> None:
    windows = payload.get("windows") or []
    print(f"Windows:     {', '.join(str(window) for window in windows) or '-'}")
    demands = payload.get("demands") or []
    if not demands:
        print("No demands.")
        return
    for item in demands:
        if not isinstance(item, Mapping):
            continue
        item_windows = item.get("windows") or []
        summary = " ".join(
            f"{window.get('window_days')}d="
            f"{window.get('qualified_count', 0)}"
            for window in item_windows
            if isinstance(window, Mapping)
        )
        print(
            f"{item.get('entry_id')}  {item.get('status')}  "
            f"pinned={bool(item.get('pinned'))}  "
            f"emerging={bool(item.get('emerging'))}  "
            f"{summary}  {item.get('title')}"
        )
    print(f"\n{payload.get('count', len(demands))} demand(s)")


def _print_memory_find(payload: Mapping[str, Any]) -> None:
    entries = payload.get("entries") or []
    if not entries:
        print("No memory entries.")
        return
    for entry in entries:
        if not isinstance(entry, Mapping):
            continue
        print(
            f"{entry.get('entry_id')}  {entry.get('ref')}  "
            f"{entry.get('status')}  {entry.get('kind')}  {entry.get('title')}"
        )
    print(
        f"\n{payload.get('count', len(entries))} memory entry(ies); "
        f"limit={payload.get('limit')} "
        f"cursor={_format_optional(payload.get('cursor'))}"
    )


def _print_memory_read(payload: Mapping[str, Any]) -> None:
    entry = payload.get("entry") or {}
    if not isinstance(entry, Mapping):
        entry = {}
    content = payload.get("content")
    content_text = content if isinstance(content, str) else ""
    print(f"Entry:       {_format_optional(entry.get('entry_id'))}")
    print(f"Ref:         {_format_optional(payload.get('ref'))}")
    print(
        f"Revision:    {_format_optional(payload.get('revision'))} "
        f"({'current' if payload.get('current') else 'old revision'})  "
        f"status={_format_optional(entry.get('status'))}  "
        f"kind={_format_optional(entry.get('kind'))}"
    )
    print(f"Title:       {_format_optional(entry.get('title'))}")
    print(
        "Content:     "
        f"length={entry.get('content_length', len(content_text))} "
        f"offset={payload.get('offset')} "
        f"shown={len(content_text)} "
        f"next_offset={_format_optional(payload.get('next_offset'))}"
    )
    print(f"Audience:    {_format_optional(payload.get('audience'))}")
    coverage = payload.get("coverage") or {}
    if isinstance(coverage, Mapping):
        print(f"Coverage:    {_format_optional(coverage.get('state'))}")
    print("")
    print(content_text)


# ----------------------------------------------------------------------
# Error handling
# ----------------------------------------------------------------------
def _exit_code_for(error: Exception) -> int:
    if isinstance(error, (ItemNotFoundError, JobNotFoundError)):
        return EXIT_NOT_FOUND
    if isinstance(error, (ValidationError, JobStateError)):
        return EXIT_INPUT
    if isinstance(error, (SecurityViolationError, UnsupportedOperationError)):
        return EXIT_POLICY
    if isinstance(error, StorageError):
        return EXIT_ERROR
    if isinstance(error, InfoWorldError):
        if error.code in {"item_not_found", "job_not_found"}:
            return EXIT_NOT_FOUND
        if error.code in {
            "validation_error",
            "invalid_query",
            "invalid_url",
            "invalid_params",
            "job_state_error",
        }:
            return EXIT_INPUT
        if error.code in {"security_violation", "secret_not_supported"}:
            return EXIT_POLICY
        if error.code in {"memory_not_found", "memory_snapshot_not_found"}:
            return EXIT_NOT_FOUND
        if error.code in {
            "memory_invalid_query",
            "memory_invalid_ref",
            "memory_cursor_expired",
            "memory_scope_changed",
            "memory_revision_conflict",
            "memory_source_changed",
            "memory_action_conflict",
        }:
            return EXIT_INPUT
        if error.code in {
            "memory_confirmation_required",
            "memory_disabled",
            "memory_suppressed",
            "memory_suppression_key_missing",
            "memory_cloud_denied",
        }:
            return EXIT_POLICY
    return EXIT_ERROR


def _emit_error(
    error: Exception, *, json_mode: bool, operation: str | None = None
) -> int:
    envelope = ApplicationAPI.error_response(error, operation=operation)
    if json_mode:
        json.dump(envelope, sys.stderr, ensure_ascii=False, indent=2)
        sys.stderr.write("\n")
    else:
        detail = envelope["error"]
        print(
            f"error: {detail['code']}: {detail['message']}",
            file=sys.stderr,
        )
    return _exit_code_for(error)


def _emit_generic_error(code: str, message: str, *, json_mode: bool) -> int:
    # Never include an exception repr or traceback at the CLI boundary.
    return _emit_error(InfoWorldError(message, code=code), json_mode=json_mode)


def _open_application(data_dir: str):
    """Use the resident core when advertised; otherwise use the local adapter."""

    from .ipc.application import RemoteApplicationAPI
    from .ipc.client import CoreClient
    from .ipc.errors import CoreConnectionFileError
    from .runtime.connection import read_connection_file

    try:
        connection = read_connection_file(data_dir)
    except CoreConnectionFileError as exc:
        if exc.code == "core_not_running":
            return ApplicationAPI(data_dir)
        raise

    # A published but unreachable core is an explicit error, not permission to
    # bypass its single-writer boundary and open SQLite independently.
    client = CoreClient(connection, timeout=30.0)
    client.ping(timeout=3.0)
    return RemoteApplicationAPI(client, data_dir)


def main(argv: Sequence[str] | None = None) -> int:
    """Run the CLI and return a stable process exit code."""

    raw_argv = list(sys.argv[1:] if argv is None else argv)
    json_mode_requested = "--json" in raw_argv
    parser = build_parser()
    try:
        args = parser.parse_args(raw_argv)
    except CLIUsageError as exc:
        _emit_generic_error(
            "usage_error", str(exc), json_mode=json_mode_requested
        )
        return EXIT_USAGE
    except SystemExit as exc:  # pragma: no cover - argparse --help/--version
        code = exc.code
        return int(code) if isinstance(code, int) else EXIT_USAGE

    handler: Callable[[ApplicationAPI, argparse.Namespace], int] = args.handler
    operation = (
        f"core {args.core_command}"
        if args.command == "core"
        else args.command
    )
    try:
        if args.command == "core":
            # The resident core and its client manage their own lifecycle;
            # opening a second ApplicationAPI here would bypass the instance
            # lock and could create a competing database connection.
            return handler(None, args)  # type: ignore[arg-type]
        with _open_application(args.data_dir) as api:
            return handler(api, args)
    except CoreIPCError as exc:
        return _emit_error(
            InfoWorldError(
                exc.message, code=exc.code, details=exc.details
            ),
            json_mode=bool(args.json),
            operation=operation,
        )
    except InfoWorldError as exc:
        return _emit_error(
            exc, json_mode=bool(args.json), operation=args.command
        )
    except OSError as exc:
        return _emit_error(
            InfoWorldError(
                f"filesystem error: {exc.strerror or 'I/O failure'}",
                code="filesystem_error",
            ),
            json_mode=bool(args.json),
            operation=args.command,
        )
    except Exception:
        return _emit_generic_error(
            "internal_error", "internal error", json_mode=bool(args.json)
        )


if __name__ == "__main__":  # pragma: no cover
    raise SystemExit(main())
