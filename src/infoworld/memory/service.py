"""The single memory facade every entry point uses.

This module is the only memory import allowed outside the package: the
application service, Agent tools, IPC, MCP, and the CLI call :class:`MemoryService`
and never touch SQL or the individual projectors.  The facade owns:

* audience resolution (local by default; cloud reads need a trusted grant that
  the public API never supplies);
* ``read_mode`` semantics (``snapshot`` never silently falls back to ``live``);
* transaction boundaries for writes (events, entries, feedback, forget,
  rebuild, settings);
* delegation to the composition, completeness, demand, entry, snapshot, status,
  and context modules.
"""

from __future__ import annotations

from datetime import datetime
from pathlib import Path
from typing import Any, Callable, Mapping, Sequence

from ..domain.errors import (
    MemoryDisabledError,
    MemoryNotFoundError,
    SecurityViolationError,
    ValidationError,
)
from ..domain.memory import (
    SNAPSHOT_ALGORITHM_VERSION,
    MemoryAudience,
    MemoryFeedbackAction,
    MemoryReadMode,
    canonical_json,
    sha256_hex,
)
from ..domain.validation import coerce_uuid, ensure_utc, utc_now
from ..storage.database import Database
from .audit import list_memory_audit, record_audit
from .composition import CompositionService
from .completeness import CompletenessService
from .confirmations import ConfirmationService
from .context import ContextBuilder
from .demands import DemandProjector
from .entries import EntryService
from .entry_store import EntryStore
from .events import EventRequest, MemoryEventService
from .outbox import PROJECTION_COMPLETENESS, PROJECTION_COMPOSITION, PROJECTION_DEMANDS
from .outbox import MemoryOutbox
from .permissions import permission_epoch
from .settings import (
    MemorySettings,
    load_memory_settings,
    memory_settings_payload,
    merge_memory_settings,
    save_memory_settings,
)
from .snapshots import SnapshotStore
from .status import MemoryStatusService
from .suppression_key import delete_suppression
from .timezones import MemoryTimeZone, resolve_time_zone

__all__ = ["MemoryService"]

_OVERVIEW_SCOPE: dict[str, Any] = {}
_WRITE_MODES = frozenset({"bootstrap", "current", "snapshots"})
_MAX_DEMAND_REFRESH = 500


class MemoryService:
    """Facade over every persistent-memory capability."""

    def __init__(
        self,
        database: Database,
        data_dir: str | Path,
        *,
        object_store: Any | None = None,
        job_queue: Any | None = None,
        clock: Callable[[], datetime] | None = None,
    ) -> None:
        if not isinstance(database, Database):
            raise ValidationError("database must be a Database", field="database")
        self._db = database
        self._data_dir = Path(data_dir).expanduser().resolve()
        self._object_store = object_store
        self._job_queue = job_queue
        self._clock = clock or utc_now
        self._store = EntryStore()
        self._outbox = MemoryOutbox()
        self._confirmations = ConfirmationService()
        self._events = MemoryEventService(
            database, self._data_dir, outbox=self._outbox
        )
        self._demands = DemandProjector(
            database, outbox=self._outbox, data_dir=self._data_dir
        )
        self._entries = EntryService(database, self._data_dir, store=self._store)
        self._composition = CompositionService(database)
        self._completeness = CompletenessService(database)
        self._context = ContextBuilder(data_dir=self._data_dir)
        self._snapshots = SnapshotStore(database, outbox=self._outbox)
        self._status = MemoryStatusService(
            database, outbox=self._outbox, snapshots=self._snapshots
        )
        with self._db.transaction() as conn:
            self._outbox.ensure_checkpoints(conn)

    # ------------------------------------------------------------------
    # Wiring
    # ------------------------------------------------------------------
    @property
    def database(self) -> Database:
        return self._db

    @property
    def data_directory(self) -> Path:
        return self._data_dir

    def bind_job_queue(self, queue: Any) -> None:
        """Attach the durable queue so rebuilds can enqueue background work."""

        self._job_queue = queue

    def bind_object_store(self, objects: Any) -> None:
        self._object_store = objects

    def _now(self, value: datetime | None = None) -> datetime:
        if value is not None:
            return ensure_utc(value, field="now")
        return ensure_utc(self._clock(), field="now")

    @staticmethod
    def _audience(value: str | None, *, cloud_granted: bool = False) -> str:
        resolved = MemoryAudience.parse(value or "local", field="audience")
        if resolved is MemoryAudience.CLOUD and not cloud_granted:
            raise SecurityViolationError(
                "cloud audience requires a trusted model-routing grant",
                code="memory_cloud_denied",
                details={"reason": "cloud_audience_requires_trusted_grant"},
            )
        return resolved.value

    def _settings(self, conn: Any) -> MemorySettings:
        return load_memory_settings(conn)

    def _time_zone(self, settings: MemorySettings, now: datetime) -> MemoryTimeZone:
        return resolve_time_zone(settings.time_zone, now=now)

    # ------------------------------------------------------------------
    # Settings
    # ------------------------------------------------------------------
    def settings(self) -> dict[str, Any]:
        with self._db.read() as conn:
            row = conn.execute(
                "SELECT value FROM app_metadata WHERE key = ?",
                ("memory_settings",),
            ).fetchone()
            settings = self._settings(conn)
            epoch = permission_epoch(conn)
        payload = memory_settings_payload(settings)
        payload["defaults"] = row is None
        payload["permission_epoch"] = epoch
        return payload

    def update_settings(
        self, patch: Mapping[str, Any], *, actor: str = "user"
    ) -> dict[str, Any]:
        now = self._now()
        with self._db.transaction() as conn:
            current = self._settings(conn)
            updated = merge_memory_settings(current, patch)
            save_memory_settings(conn, updated)
            if updated.demand_collection_enabled and not current.demand_collection_enabled:
                record_audit(
                    conn,
                    operation="collection_enabled",
                    actor=actor,
                    now=now,
                )
            elif current.demand_collection_enabled and not updated.demand_collection_enabled:
                record_audit(
                    conn,
                    operation="collection_disabled",
                    actor=actor,
                    now=now,
                )
            if updated.store_query_text and not current.store_query_text:
                record_audit(
                    conn,
                    operation="query_text_enabled",
                    actor=actor,
                    now=now,
                )
            record_audit(
                conn,
                operation="settings_update",
                actor=actor,
                target_kind="memory_settings",
                target_id="memory_settings",
                details={
                    "settings_revision": updated.settings_revision,
                    "operation": "update_memory_settings",
                },
                now=now,
            )
            self._snapshots.mark_stale(
                conn,
                kind=None,
                reason_code="settings_changed",
                now=now,
            )
            # Cursors are bound to the previous settings hash.
            conn.execute("DELETE FROM memory_cursors")
            self._outbox.append(
                conn,
                aggregate_type="memory_settings",
                aggregate_id="memory_settings",
                operation="update",
                payload={"settings_revision": updated.settings_revision},
                watermark={
                    "settings_revision": updated.settings_revision,
                    "settings_hash": updated.settings_hash,
                },
                now=now,
            )
        return self.settings()

    # ------------------------------------------------------------------
    # Behaviour capture
    # ------------------------------------------------------------------
    def record_event(
        self,
        *,
        action_id: str,
        event_type: str,
        intent: str | None = None,
        session_id: str | None = None,
        filters: Sequence[Mapping[str, str]] | None = None,
        query_text: str | None = None,
        occurred_at: datetime | None = None,
        promotion_eligible: bool | None = None,
        security_level: str = "normal",
        cloud_policy: str = "local_only",
    ) -> dict[str, Any] | None:
        now = self._now()
        with self._db.transaction() as conn:
            settings = self._settings(conn)
            if not settings.demand_collection_enabled:
                return None
            request = EventRequest(
                action_id=action_id,
                event_type=event_type,
                session_id=session_id,
                intent=intent,
                filters=tuple(filters or ()),
                query_text=query_text,
                occurred_at=occurred_at,
                promotion_eligible=promotion_eligible,
                security_level=security_level,
                cloud_policy=cloud_policy,
            )
            return self._events.record(
                conn, request, settings=settings, now=now
            )

    # ------------------------------------------------------------------
    # Reads
    # ------------------------------------------------------------------
    def overview(
        self,
        *,
        read_mode: str = "snapshot",
        audience: str = "local",
        as_of: datetime | None = None,
        cloud_granted: bool = False,
    ) -> dict[str, Any]:
        resolved_audience = self._audience(audience, cloud_granted=cloud_granted)
        resolved_mode = MemoryReadMode.parse(read_mode, field="read_mode")
        now = self._now(as_of)
        with self._db.snapshot_read() as conn:
            settings = self._settings(conn)
            zone = self._time_zone(settings, now)
            epoch = permission_epoch(conn)
            if resolved_mode is MemoryReadMode.SNAPSHOT:
                scope_hash = sha256_hex(canonical_json(_OVERVIEW_SCOPE))
                row = self._snapshots.find_ready(
                    conn,
                    kind="overview",
                    granularity="day",
                    scope_hash=scope_hash,
                    audience=resolved_audience,
                    settings_hash=settings.settings_hash,
                    algorithm_version=SNAPSHOT_ALGORITHM_VERSION,
                    permission_epoch=epoch,
                )
                if row is None:
                    return self._bootstrap_overview(settings, zone, now, resolved_audience)
                return {
                    "read_mode": "snapshot",
                    "state": row["state"],
                    "snapshot_id": row["snapshot_id"],
                    "as_of": row["as_of"],
                    "period_start": row["period_start"],
                    "period_end": row["period_end"],
                    "granularity": row["granularity"],
                    "time_zone": row["time_zone"],
                    "audience": resolved_audience,
                    "algorithm_version": row["algorithm_version"],
                    "settings_hash": row["settings_hash"],
                    "permission_epoch": row["permission_epoch"],
                    "source_watermark": row["source_watermark"],
                    "composition": row["payload"].get("composition"),
                    "completeness": row["payload"].get("completeness"),
                    "demands": row["payload"].get("demands"),
                    "counts": row["payload"].get("counts", {}),
                    "coverage": row["coverage"],
                }
            return self._live_overview(conn, settings, zone, now, resolved_audience, epoch)

    def _live_overview(
        self,
        conn: Any,
        settings: MemorySettings,
        zone: MemoryTimeZone,
        now: datetime,
        audience: str,
        epoch: int,
    ) -> dict[str, Any]:
        composition = self._composition.overview(
            conn, as_of=now, time_zone=zone, audience=audience
        )
        completeness = self._completeness.completeness(
            conn,
            as_of=now,
            time_zone=zone,
            audience=audience,
            include_items=False,
        )
        demands = self._demands.list_demands(
            conn, settings=settings, now=now, limit=10
        )
        counts = self._counts(conn)
        coverage_state = "full"
        reasons: list[dict[str, Any]] = []
        for section in (composition.get("coverage"), completeness.get("coverage")):
            if isinstance(section, Mapping) and section.get("state") == "partial":
                coverage_state = "partial"
                for reason in section.get("reasons", []):
                    reasons.append(dict(reason))
        return {
            "read_mode": "live",
            "state": "live",
            "snapshot_id": None,
            "as_of": _ts(now),
            "period_start": None,
            "period_end": None,
            "granularity": None,
            "time_zone": zone.name,
            "audience": audience,
            "algorithm_version": SNAPSHOT_ALGORITHM_VERSION,
            "settings_hash": settings.settings_hash,
            "permission_epoch": epoch,
            "source_watermark": self._watermark(conn),
            "composition": {
                "totals": composition.get("totals"),
                "by_primary_type": composition.get("by_primary_type"),
                "by_storage_mode": composition.get("by_storage_mode"),
            },
            "completeness": completeness,
            "demands": demands,
            "counts": counts,
            "coverage": {
                "state": coverage_state,
                "unknown_count": int(completeness.get("coverage", {}).get("unknown_count", 0)),
                "stale": False,
                "reasons": reasons,
            },
        }

    def _bootstrap_overview(
        self,
        settings: MemorySettings,
        zone: MemoryTimeZone,
        now: datetime,
        audience: str,
    ) -> dict[str, Any]:
        return {
            "read_mode": "snapshot",
            "state": "bootstrap",
            "snapshot_id": None,
            "as_of": _ts(now),
            "period_start": None,
            "period_end": None,
            "granularity": None,
            "time_zone": zone.name,
            "audience": audience,
            "algorithm_version": SNAPSHOT_ALGORITHM_VERSION,
            "settings_hash": settings.settings_hash,
            "permission_epoch": 0,
            "source_watermark": {},
            "composition": None,
            "completeness": None,
            "demands": None,
            "counts": {},
            "coverage": {
                "state": "partial",
                "unknown_count": 0,
                "stale": False,
                "reasons": [{"code": "no_ready_snapshot", "count": 1}],
            },
        }

    def composition(
        self,
        *,
        dimension: str = "primary_type",
        from_time: datetime | None = None,
        to_time: datetime | None = None,
        include_deleted: bool = False,
        audience: str = "local",
        as_of: datetime | None = None,
        cloud_granted: bool = False,
    ) -> dict[str, Any]:
        resolved_audience = self._audience(audience, cloud_granted=cloud_granted)
        now = self._now(as_of)
        with self._db.snapshot_read() as conn:
            settings = self._settings(conn)
            zone = self._time_zone(settings, now)
            payload = self._composition.composition(
                conn,
                dimension=dimension,
                as_of=now,
                time_zone=zone,
                from_time=from_time,
                to_time=to_time,
                audience=resolved_audience,
                include_deleted=include_deleted,
            )
            payload["permission_epoch"] = permission_epoch(conn)
            return payload

    def completeness(
        self,
        *,
        expectation: str | None = None,
        include_items: bool = True,
        limit: int = 200,
        audience: str = "local",
        as_of: datetime | None = None,
        cloud_granted: bool = False,
    ) -> dict[str, Any]:
        resolved_audience = self._audience(audience, cloud_granted=cloud_granted)
        now = self._now(as_of)
        with self._db.snapshot_read() as conn:
            settings = self._settings(conn)
            zone = self._time_zone(settings, now)
            payload = self._completeness.completeness(
                conn,
                as_of=now,
                time_zone=zone,
                audience=resolved_audience,
                expectation=expectation or "semantic",
                include_items=include_items,
                limit=limit,
            )
            payload["permission_epoch"] = permission_epoch(conn)
            return payload

    def demands(
        self,
        *,
        windows: Sequence[int] | None = None,
        limit: int = 50,
        audience: str = "local",
        as_of: datetime | None = None,
        cloud_granted: bool = False,
    ) -> dict[str, Any]:
        self._audience(audience, cloud_granted=cloud_granted)
        now = self._now(as_of)
        with self._db.snapshot_read() as conn:
            settings = self._settings(conn)
            payload = self._demands.list_demands(
                conn,
                settings=settings,
                now=now,
                windows=tuple(windows) if windows else (7, 30, 90),
                limit=limit,
            )
            payload["permission_epoch"] = permission_epoch(conn)
            return payload

    def find(
        self,
        *,
        kind: str | None = None,
        status: str | None = None,
        origin: str | None = None,
        intent: str | None = None,
        query: str | None = None,
        subject: Sequence[Mapping[str, str]] | None = None,
        pinned: bool | None = None,
        derived: bool | None = None,
        limit: int = 20,
        cursor: str | None = None,
        audience: str = "local",
        cloud_granted: bool = False,
    ) -> dict[str, Any]:
        resolved_audience = self._audience(audience, cloud_granted=cloud_granted)
        now = self._now()
        # ``find`` writes its paging cursor, so it uses the shared read
        # connection instead of the query-only snapshot connection.
        with self._db.read() as conn:
            settings = self._settings(conn)
            return self._entries.find(
                conn,
                kind=kind,
                status=status,
                origin=origin,
                intent=intent,
                query=query,
                subject=subject,
                pinned=pinned,
                derived=derived,
                limit=limit,
                cursor=cursor,
                audience=resolved_audience,
                settings=settings,
                now=now,
            )

    def read(
        self,
        ref: str,
        *,
        offset: int = 0,
        limit: int = 2000,
        audience: str = "local",
        cloud_granted: bool = False,
    ) -> dict[str, Any]:
        resolved_audience = self._audience(audience, cloud_granted=cloud_granted)
        now = self._now()
        with self._db.read() as conn:
            settings = self._settings(conn)
            return self._entries.read(
                conn,
                ref=ref,
                offset=offset,
                limit=limit,
                audience=resolved_audience,
                settings=settings,
                now=now,
            )

    def status(self) -> dict[str, Any]:
        now = self._now()
        with self._db.read() as conn:
            settings = self._settings(conn)
            payload = self._status.status(conn, settings=settings, now=now)
            payload["permission_epoch"] = permission_epoch(conn)
            return payload

    def context(
        self,
        *,
        question: str | None = None,
        intent: str | None = None,
        subject: Sequence[Mapping[str, str]] | None = None,
        audience: str = "local",
        max_entries: int | None = None,
        max_chars: int | None = None,
        cloud_granted: bool = False,
    ) -> dict[str, Any]:
        resolved_audience = self._audience(audience, cloud_granted=cloud_granted)
        now = self._now()
        with self._db.snapshot_read() as conn:
            settings = self._settings(conn)
            # Free-text questions are never turned into subjects: relevance is
            # expressed only by the explicit intent and structured filters.
            return self._context.build(
                conn,
                settings=settings,
                now=now,
                intent=intent,
                subject=subject,
                audience=resolved_audience,
                max_entries=max_entries,
                max_chars=max_chars,
            )

    def audit(
        self, *, limit: int = 50, operation: str | None = None
    ) -> dict[str, Any]:
        with self._db.read() as conn:
            entries = list_memory_audit(
                conn, operation=operation, limit=limit
            )
        return {"entries": entries, "count": len(entries)}

    # ------------------------------------------------------------------
    # Writes
    # ------------------------------------------------------------------
    def upsert(
        self,
        *,
        kind: str,
        title: str,
        content: str,
        intent: str | None = None,
        subject: Sequence[Mapping[str, str]] | None = None,
        entry_id: str | None = None,
        expected_revision: int | None = None,
        actor: str = "user",
    ) -> dict[str, Any]:
        now = self._now()
        with self._db.transaction() as conn:
            if entry_id is None:
                # A trusted user-authored note is an explicit assertion and may
                # be active immediately; preferences and demands stay candidates
                # until the user confirms them (design §9.2).
                kind_value = str(kind).strip().lower()
                initial_status = (
                    "active" if kind_value == "note" else "candidate"
                )
                created = self._entries.create(
                    conn,
                    kind=kind,
                    title=title,
                    content=content,
                    intent=intent,
                    subject=tuple(subject or ()),
                    status=initial_status,
                    actor=actor,
                    now=now,
                )
                self._request_rebuild(conn, now)
                return created
            if expected_revision is None:
                raise ValidationError(
                    "expected_revision is required when updating an entry",
                    field="expected_revision",
                    code="memory_invalid_query",
                )
            updated = self._entries.update(
                conn,
                entry_id=entry_id,
                expected_revision=expected_revision,
                title=title,
                content=content,
                intent=intent,
                subject=tuple(subject) if subject is not None else None,
                actor=actor,
                now=now,
            )
            return updated

    def feedback(
        self,
        *,
        entry_id: str,
        action: str,
        expected_revision: int,
        actor: str = "user",
    ) -> dict[str, Any]:
        now = self._now()
        with self._db.transaction() as conn:
            return self._entries.feedback(
                conn,
                entry_id=entry_id,
                action=MemoryFeedbackAction.parse(action, field="action").value,
                expected_revision=expected_revision,
                actor=actor,
                now=now,
            )

    def request_confirmation(
        self,
        *,
        operation: str,
        target_id: str | None = None,
        expected_revision: int | None = None,
        audience: str = "local",
    ) -> dict[str, Any]:
        now = self._now()
        resolved_audience = self._audience(audience)
        target_kind = {
            "memory_forget": "memory_entry",
            "memory_release_suppression": "memory_suppression",
        }.get(operation, "memory_scope")
        with self._db.transaction() as conn:
            return self._confirmations.issue(
                conn,
                operation=operation,
                target_kind=target_kind,
                target_id=target_id,
                expected_revision=expected_revision,
                audience=resolved_audience,
                now=now,
            )

    def forget(
        self,
        *,
        entry_id: str,
        expected_revision: int,
        confirmation_token: str,
        actor: str = "user",
        audience: str = "local",
    ) -> dict[str, Any]:
        now = self._now()
        resolved_audience = self._audience(audience)
        with self._db.transaction() as conn:
            # ``EntryService.forget`` consumes the target-bound token itself, so
            # the raw token is handed over inside the same transaction.
            return self._entries.forget(
                conn,
                entry_id=entry_id,
                expected_revision=expected_revision,
                confirmation={
                    "confirmation_token": confirmation_token,
                    "audience": resolved_audience,
                },
                actor=actor,
                now=now,
            )

    def rebuild(
        self,
        *,
        mode: str = "current",
        include_forgotten: bool = False,
        suppression_id: str | None = None,
        confirmation_token: str | None = None,
        actor: str = "system",
    ) -> dict[str, Any]:
        resolved_mode = (mode or "current").strip().lower()
        if resolved_mode not in _WRITE_MODES:
            raise ValidationError(
                "mode must be bootstrap, current, or snapshots",
                field="mode",
                code="memory_invalid_query",
            )
        now = self._now()
        released: dict[str, Any] | None = None
        with self._db.transaction() as conn:
            if include_forgotten:
                if not suppression_id or not confirmation_token:
                    raise ValidationError(
                        "releasing a suppression needs suppression_id and "
                        "confirmation_token",
                        field="suppression_id",
                        code="memory_invalid_query",
                    )
                self._confirmations.consume(
                    conn,
                    confirmation_token,
                    operation="memory_release_suppression",
                    target_kind="memory_suppression",
                    target_id=suppression_id,
                    now=now,
                )
                released = delete_suppression(conn, suppression_id)
                if released is None:
                    raise MemoryNotFoundError(
                        "suppression not found",
                        details={"suppression_id": suppression_id},
                    )
                record_audit(
                    conn,
                    operation="suppression_release",
                    actor=actor,
                    target_kind="memory_suppression",
                    target_id=suppression_id,
                    details={"suppression_id": suppression_id},
                    now=now,
                )
            record_audit(
                conn,
                operation="bootstrap" if resolved_mode == "bootstrap" else "rebuild",
                actor=actor,
                target_kind="memory_scope",
                target_id="global",
                details={"operation": resolved_mode},
                now=now,
            )
            self._outbox.append(
                conn,
                aggregate_type="memory_scope",
                aggregate_id="global",
                operation="rebuild",
                payload={"mode": resolved_mode},
                watermark={"outbox_sequence": self._outbox_sequence(conn)},
                now=now,
            )
        refreshed: dict[str, Any] = {}
        if resolved_mode in {"bootstrap", "current"}:
            with self._db.transaction() as conn:
                settings = self._settings(conn)
                refreshed = self._demands.refresh_all(
                    conn, settings=settings, now=now, limit=_MAX_DEMAND_REFRESH
                )
        snapshot: dict[str, Any] | None = None
        if resolved_mode in {"bootstrap", "current", "snapshots"}:
            snapshot = self._build_snapshot(now)
        return {
            "mode": resolved_mode,
            "released_suppression": released,
            "recomputed": refreshed,
            "snapshot": snapshot,
            "audience": "local",
        }

    def _request_rebuild(self, conn: Any, now: datetime) -> None:
        """Ask the durable queue for a bounded rebuild after a semantic write.

        A missing queue (unit-test service, CLI one-shot) is not an error: the
        entry write already committed and a later explicit rebuild covers it.
        """

        if self._job_queue is None:
            return
        try:
            self._job_queue.enqueue_memory(
                "memory_rebuild",
                subject_id="global",
                algorithm_version=SNAPSHOT_ALGORITHM_VERSION,
            )
        except Exception:  # noqa: BLE001 - semantic write must not fail here
            return

    # ------------------------------------------------------------------
    # Snapshot assembly
    # ------------------------------------------------------------------
    def _build_snapshot(self, now: datetime) -> dict[str, Any] | None:
        with self._db.snapshot_read() as conn:
            settings = self._settings(conn)
            zone = self._time_zone(settings, now)
            epoch = permission_epoch(conn)
            composition = self._composition.overview(
                conn, as_of=now, time_zone=zone, audience="local"
            )
            completeness = self._completeness.completeness(
                conn,
                as_of=now,
                time_zone=zone,
                audience="local",
                include_items=False,
            )
            demands = self._demands.list_demands(
                conn, settings=settings, now=now, limit=10
            )
            counts = self._counts(conn)
        with self._db.transaction() as conn:
            try:
                return self._snapshots.build_overview_snapshot(
                    conn,
                    composition_overview={
                        "totals": composition.get("totals"),
                        "by_primary_type": composition.get("by_primary_type"),
                        "by_storage_mode": composition.get("by_storage_mode"),
                        "coverage": composition.get("coverage"),
                    },
                    completeness_payload=completeness,
                    demands_payload=demands,
                    settings=self._settings(conn),
                    now=now,
                    granularity="day",
                    time_zone=zone,
                    audience="local",
                    permission_epoch=epoch,
                    scope=_OVERVIEW_SCOPE,
                    counts=counts,
                )
            except Exception:  # noqa: BLE001 - rebuild reports, never crashes core
                return None

    # ------------------------------------------------------------------
    # Background jobs
    # ------------------------------------------------------------------
    def run_job(self, job: Any, now: datetime | None = None) -> Any:
        """Execute one durable memory job (called by the processing worker)."""

        from .jobs import run_memory_job

        return run_memory_job(self, job, self._now(now))

    # ------------------------------------------------------------------
    # Internal helpers
    # ------------------------------------------------------------------
    def _counts(self, conn: Any) -> dict[str, int]:
        def count(table: str) -> int:
            row = conn.execute(f"SELECT COUNT(*) AS total FROM {table}").fetchone()
            return int(row["total"]) if row is not None else 0

        return {
            "entries": count("memory_entries"),
            "events": count("memory_events"),
            "demands": count("memory_demands"),
            "suppressions": count("memory_suppressions"),
        }

    def _watermark(self, conn: Any) -> dict[str, Any]:
        head_row = conn.execute(
            "SELECT COALESCE(MAX(sequence), 0) AS head FROM memory_outbox"
        ).fetchone()
        head = int(head_row["head"]) if head_row is not None else 0
        return {"outbox_sequence": head}

    def _outbox_sequence(self, conn: Any) -> int:
        return int(self._watermark(conn)["outbox_sequence"])


def _ts(value: datetime) -> str:
    from ..domain.validation import format_timestamp

    return format_timestamp(ensure_utc(value, field="timestamp"))
