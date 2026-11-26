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
        description="Local-first information butler (M1 core).",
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

    search = subparsers.add_parser("search", help="full-text search")
    _add_common_arguments(search, suppress_defaults=True)
    search.add_argument("query")
    search.add_argument("--limit", type=int, default=20)
    search.add_argument("--type", dest="item_type")
    search.add_argument("--security-level")
    search.set_defaults(handler=_handle_search)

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
        help="allow info_capture; writes are denied by default",
    )
    mcp_serve.add_argument(
        "--no-read",
        action="store_true",
        help="disable read tools (read access is allowed by default)",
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


def _handle_search(api: ApplicationAPI, args: argparse.Namespace) -> int:
    payload = api.search(
        args.query,
        limit=args.limit,
        item_type=args.item_type,
        security_level=args.security_level,
    )
    if args.json:
        _print_json(payload)
        return EXIT_OK
    if not payload["results"]:
        print("No results.")
        return EXIT_OK
    for index, result in enumerate(payload["results"], start=1):
        print(
            f"{index}. {result['score']:.4f}  "
            f"{result['title']}  [{result['primary_type']}]"
        )
        print(f"   {result['item_id']}")
        snippet = result.get("snippet") or ""
        if snippet:
            print(f"   {snippet}")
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


def _handle_mcp_serve(api: ApplicationAPI, args: argparse.Namespace) -> int:
    from .mcp_server import McpPolicy, run_stdio

    allow_write = bool(args.allow_write) or (
        os.environ.get("INFOWORLD_MCP_ALLOW_WRITE", "").strip().lower()
        in _TRUTHY
    )
    policy = McpPolicy(
        allow_read=not args.no_read,
        allow_write=allow_write,
        max_output_chars=args.max_output_chars,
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
