"""Durable memory background jobs.

Only a bounded amount of work happens per pass: the design forbids holding the
single write connection for a long rebuild, and this delivery does not claim a
resumable/sharded rebuild.  Each job:

* runs in short transactions (or a ``snapshot_read`` + one write transaction);
* records progress through the queue so the task centre stays informative;
* reports a stable error code on failure instead of a traceback.

Job types (see ``infoworld.jobs.models.JobType``): ``memory_bootstrap``,
``memory_rebuild``, ``memory_verify`` and ``memory_cleanup``.
"""

from __future__ import annotations

from datetime import datetime, timedelta
from pathlib import Path
from typing import TYPE_CHECKING, Any

from ..domain.errors import InfoWorldError
from ..domain.enums import SecurityLevel, StorageMode
from .audit import record_audit
from .integrity import record_check
from .outbox import MEMORY_PROJECTIONS, MemoryOutbox

if TYPE_CHECKING:  # pragma: no cover - typing only
    from .service import MemoryService

__all__ = ["run_memory_job"]

BOOTSTRAP = "memory_bootstrap"
REBUILD = "memory_rebuild"
VERIFY = "memory_verify"
CLEANUP = "memory_cleanup"

MEMORY_JOB_TYPE_VALUES: tuple[str, ...] = (BOOTSTRAP, REBUILD, VERIFY, CLEANUP)
MAX_VERIFY_ITEMS = 100


def run_memory_job(
    service: "MemoryService", job: Any, now: datetime
) -> Any:
    """Execute one claimed memory job and return its durable outcome."""

    queue = service._job_queue
    if queue is None:  # pragma: no cover - worker always binds a queue
        from ..jobs.errors import JobStateError

        raise JobStateError("memory jobs require a bound job queue")
    job_id = str(job.id)
    job_type = str(getattr(job.type, "value", job.type))
    try:
        if job_type == BOOTSTRAP:
            result = service.rebuild(mode="bootstrap", actor="system")
        elif job_type == REBUILD:
            result = service.rebuild(mode="current", actor="system")
        elif job_type == VERIFY:
            result = verify_items(service, now=now)
        elif job_type == CLEANUP:
            result = cleanup_memory(service, now=now)
        else:
            return queue.fail(
                job_id,
                error_code="unsupported_job_type",
                message=f"unsupported memory job type: {job_type}",
                retryable=False,
            )
    except InfoWorldError as exc:
        return _fail(queue, job_id, exc.code, exc.message, retryable=False)
    except Exception as exc:  # noqa: BLE001 - never lose the job state
        return _fail(
            queue,
            job_id,
            "memory_job_failed",
            f"unexpected {type(exc).__name__} while running a memory job",
            retryable=True,
        )
    return queue.succeed(job_id)


def _fail(
    queue: Any, job_id: str, code: str, message: str | None, *, retryable: bool
) -> Any:
    try:
        return queue.fail(
            job_id,
            error_code=code,
            message=message,
            retryable=retryable,
        )
    except Exception:  # noqa: BLE001 - keep the worker alive
        current = queue.find(job_id)
        if current is None:  # pragma: no cover - defensive
            raise
        return current


def verify_items(
    service: "MemoryService", *, now: datetime, limit: int = MAX_VERIFY_ITEMS
) -> dict[str, Any]:
    """Record a *physical existence* observation for items lacking a fresh one.

    Only existence is checked: managed objects are probed through the object
    store and reference sources are ``stat``-ed.  Content hashing of large
    objects is deliberately out of scope for this delivery, so a stale check can
    still never claim the bytes were verified.
    """

    service_database = service.database
    objects = service._object_store
    if objects is None:
        from ..domain.errors import MemoryDisabledError

        raise MemoryDisabledError(
            "memory_verify requires an object store",
            details={"reason": "object_store_unbound"},
        )
    cutoff = now - timedelta(
        days=_settings_for_verify(service).integrity_check_max_age_days
    )
    sql = (
        "SELECT i.id, i.security_level FROM items i "
        "WHERE i.deleted_at IS NULL AND i.security_level IN ('normal', 'private') "
        "AND NOT EXISTS ("
        "  SELECT 1 FROM memory_integrity_checks c "
        "  WHERE c.item_id = i.id AND c.checked_at >= ?"
        ") ORDER BY i.updated_at DESC, i.id DESC LIMIT ?"
    )
    with service_database.read() as conn:
        rows = conn.execute(sql, (_ts(cutoff), limit)).fetchall()
    checked = 0
    failed = 0
    skipped = 0
    for row in rows:
        item_id = str(row["id"])
        if str(row["security_level"]) == SecurityLevel.SECRET.value:
            skipped += 1
            continue
        with service_database.read() as conn:
            assets = conn.execute(
                "SELECT id, storage_mode, object_key FROM assets "
                "WHERE item_id = ? ORDER BY created_at, id",
                (item_id,),
            ).fetchall()
            sources = conn.execute(
                "SELECT uri_or_path, kind FROM sources WHERE item_id = ? "
                "ORDER BY captured_at, id",
                (item_id,),
            ).fetchall()
        results: list[tuple[str, str, str | None]] = []
        parseable = [
            asset
            for asset in assets
            if str(asset["storage_mode"]) != StorageMode.INLINE.value
        ]
        if not parseable:
            results.append(("ok", item_id, None))
        for asset in parseable:
            asset_id = str(asset["id"])
            mode = str(asset["storage_mode"])
            if mode == StorageMode.MANAGED.value:
                key = asset["object_key"]
                try:
                    exists = bool(key) and objects.exists(str(key))
                except Exception:  # noqa: BLE001 - an unreadable store is an error
                    results.append(("error", item_id, asset_id))
                    continue
                results.append(("ok" if exists else "missing", item_id, asset_id))
            elif mode == StorageMode.REFERENCE.value:
                file_sources = [
                    str(source["uri_or_path"])
                    for source in sources
                    if str(source["kind"]) == "file"
                ]
                path = Path(file_sources[0]) if file_sources else None
                try:
                    exists = bool(
                        path is not None and path.is_absolute() and path.exists()
                    )
                except OSError:
                    exists = False
                results.append(("ok" if exists else "missing", item_id, asset_id))
            else:
                results.append(("ok", item_id, asset_id))
        with service_database.transaction() as conn:
            for result, target_item, asset_id in results:
                record_check(
                    conn,
                    item_id=target_item,
                    asset_id=asset_id,
                    result=result,
                    checked_at=now,
                )
        checked += 1
        if any(result != "ok" for result, _item, _asset in results):
            failed += 1
    with service_database.transaction() as conn:
        record_audit(
            conn,
            operation="verify",
            actor="system",
            details={"count": checked},
            now=now,
        )
    return {
        "checked_items": checked,
        "items_with_findings": failed,
        "skipped_secret": skipped,
        "hash_verified": False,
    }


def cleanup_memory(
    service: "MemoryService", *, now: datetime
) -> dict[str, Any]:
    """Apply retention to events, snapshots, cursors, and consumed outbox rows."""

    from .confirmations import ConfirmationService
    from .events import MemoryEventService

    database = service.database
    outbox = MemoryOutbox()
    confirmations = ConfirmationService()
    events = MemoryEventService(database, service.data_directory)
    with database.transaction() as conn:
        settings = service._settings(conn)
        deleted_events = events.cleanup(conn, settings=settings, now=now)
        deleted_snapshots = service._snapshots.cleanup(
            conn, settings=settings, now=now
        )
        pruned_confirmations = confirmations.prune_expired(conn, now=now)
        deleted_cursors = conn.execute(
            "DELETE FROM memory_cursors WHERE expires_at <= ?",
            (_ts(now),),
        ).rowcount
        if deleted_events:
            # Remaining windows can no longer claim full coverage.
            conn.execute(
                "UPDATE memory_demands SET window_coverage = 'partial' "
                "WHERE window_coverage = 'full'"
            )
        lowest_checkpoint = min(
            (outbox.checkpoint(conn, projection) for projection in MEMORY_PROJECTIONS),
            default=0,
        )
        pruned_outbox = outbox.prune_done(conn, keep_sequence=lowest_checkpoint)
        record_audit(
            conn,
            operation="cleanup",
            actor="system",
            details={"count": int(deleted_events) + int(deleted_snapshots)},
            now=now,
        )
    return {
        "deleted_events": int(deleted_events),
        "deleted_snapshots": int(deleted_snapshots),
        "deleted_cursors": int(deleted_cursors),
        "pruned_confirmations": int(pruned_confirmations),
        "pruned_outbox": int(pruned_outbox),
    }


def _ts(value: datetime) -> str:
    from ..domain.validation import format_timestamp

    return format_timestamp(value)


def _settings_for_verify(service: "MemoryService"):
    """Return settings on a short read connection (helper kept private)."""

    with service.database.read() as conn:
        return service._settings(conn)
