"""``memory_status`` tests: every section, absent jobs table, partial coverage.

The status payload is the only diagnostic that reads all memory state at once, so
these tests assert the section keys, the counts, and the degradation rules (no
``jobs`` table, a minimal ``jobs`` table, lagging projections, stale snapshots).
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.memory import (
    COMPLETENESS_ALGORITHM_VERSION,
    COMPOSITION_ALGORITHM_VERSION,
    CONTEXT_ALGORITHM_VERSION,
    DEMAND_ALGORITHM_VERSION,
    ENTRY_ALGORITHM_VERSION,
    EVENT_ALGORITHM_VERSION,
    SNAPSHOT_ALGORITHM_VERSION,
    SUPPRESSION_ALGORITHM_VERSION,
    canonical_json,
    sha256_hex,
)
from infoworld.domain.validation import format_timestamp
from infoworld.memory.outbox import (
    MEMORY_PROJECTIONS,
    PROJECTION_DEMANDS,
    MemoryOutbox,
)
from infoworld.memory.permissions import mark_observation_started
from infoworld.memory.settings import (
    MemorySettings,
    merge_memory_settings,
    save_memory_settings,
)
from infoworld.memory.snapshots import (
    SNAPSHOT_ALGORITHM_VERSION as SNAPSHOT_VERSION,
    SnapshotStore,
)
from infoworld.memory.status import MemoryStatusService
from infoworld.storage import Database, SCHEMA_VERSION

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
SETTINGS = MemorySettings()
SCOPE_A = {"dimension": "tag"}
SCOPE_B = {"dimension": "category"}
SCOPE_C = {"dimension": "primary_type"}

STATUS_KEYS = {
    "schema_version",
    "settings",
    "collection",
    "permission_epoch",
    "outbox",
    "projections",
    "snapshots",
    "jobs",
    "integrity",
    "counts",
    "algorithm_versions",
    "coverage",
}


# ---------------------------------------------------------------------------
# Fixtures and helpers
# ---------------------------------------------------------------------------


@pytest.fixture()
def db(tmp_path):
    database = Database(tmp_path / "db.sqlite")
    try:
        yield database
    finally:
        database.close()


@pytest.fixture()
def service(db):
    return MemoryStatusService(db, outbox=MemoryOutbox())


def _status(db, service, *, settings=SETTINGS, now=NOW):
    with db.read() as conn:
        return service.status(conn, settings=settings, now=now)


def _tables(db):
    with db.read() as conn:
        return {
            str(row["name"])
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            )
        }


def _insert_item(conn, item_id: str, now: datetime = NOW) -> None:
    stamp = format_timestamp(now)
    conn.execute(
        "INSERT INTO items(id, title, primary_type, security_level, cloud_policy, "
        "current_revision, created_at, updated_at) "
        "VALUES (?, 'Item', 'note', 'normal', 'local_only', 1, ?, ?)",
        (item_id, stamp, stamp),
    )


def _insert_entry(conn, entry_id: str, now: datetime = NOW) -> None:
    stamp = format_timestamp(now)
    conn.execute(
        "INSERT INTO memory_entries(id, kind, status, origin, is_derived, title, "
        "content, subject_json, security_level, cloud_policy, pinned, "
        "current_revision, content_hash, evidence_state, evidence_epoch, "
        "created_at, updated_at) VALUES (?, 'note', 'active', 'user', 0, ?, ?, "
        "'[]', 'normal', 'local_only', 0, 1, ?, 'supported', 0, ?, ?)",
        (entry_id, "Note", "Body", "a" * 64, stamp, stamp),
    )


def _insert_event(conn, event_id: str, action_id: str, now: datetime = NOW) -> None:
    stamp = format_timestamp(now)
    conn.execute(
        "INSERT INTO memory_events(id, action_id, event_type, intent, "
        "subject_type, subject_json, subject_hash, occurred_at, captured_at, "
        "security_level, cloud_policy, algorithm_version, created_at) "
        "VALUES (?, ?, 'search', 'retrieve', 'unknown', '[]', ?, ?, ?, "
        "'normal', 'local_only', 'event-v1', ?)",
        (event_id, action_id, "b" * 64, stamp, stamp, stamp),
    )


def _insert_suppression(conn, suppression_id: str, seed: str, now=NOW) -> None:
    stamp = format_timestamp(now)
    conn.execute(
        "INSERT INTO memory_suppressions(id, signature, key_id, "
        "algorithm_version, reason_code, forgotten_at, created_at) "
        "VALUES (?, ?, 'key-0001', 'suppression-v1', 'user_forget', ?, ?)",
        (suppression_id, sha256_hex(seed), stamp, stamp),
    )


def _insert_demand(conn, entry_id: str, now: datetime = NOW) -> None:
    stamp = format_timestamp(now)
    conn.execute(
        "INSERT INTO memory_demands(entry_id, window_days, raw_event_count, "
        "qualified_count, active_days, distinct_sessions, "
        "previous_qualified_count, delta, decayed_score, half_life_days, "
        "window_start, window_end, time_zone, as_of, backfill_status, "
        "window_coverage, algorithm_version, event_watermark, settings_hash, "
        "updated_at) VALUES (?, 30, 4, 4, 2, 2, 0, 4, 3.5, 30, ?, ?, "
        "'Asia/Shanghai', ?, 'none', 'full', 'demand-v1', 0, ?, ?)",
        (
            entry_id,
            format_timestamp(now - timedelta(days=30)),
            stamp,
            stamp,
            SETTINGS.settings_hash,
            stamp,
        ),
    )


def _insert_integrity_check(
    conn,
    check_id: str,
    item_id: str,
    *,
    result: str,
    checked_at: datetime,
) -> None:
    conn.execute(
        "INSERT INTO memory_integrity_checks(id, item_id, asset_id, result, "
        "checked_at, created_at) VALUES (?, ?, NULL, ?, ?, ?)",
        (
            check_id,
            item_id,
            result,
            format_timestamp(checked_at),
            format_timestamp(checked_at),
        ),
    )


def _insert_job(
    conn,
    job_id: str,
    job_type: str,
    status: str,
    *,
    updated_at: datetime = NOW,
    progress: int = 0,
    error_code: str | None = None,
) -> None:
    stamp = format_timestamp(updated_at)
    conn.execute(
        "INSERT INTO jobs(id, item_id, subject_type, subject_id, type, status, "
        "priority, idempotency_key, attempts, max_attempts, progress, "
        "error_code, error_message, created_at, updated_at) "
        "VALUES (?, NULL, 'memory_global', 'global', ?, ?, 0, ?, 0, 3, ?, ?, "
        "NULL, ?, ?)",
        (
            job_id,
            job_type,
            status,
            f"{job_type}:memory_global:global:{job_id[-4:]}:v1",
            progress,
            error_code,
            stamp,
            stamp,
        ),
    )


def _create_jobs_table(conn) -> None:
    conn.execute(
        """
        CREATE TABLE jobs (
            id TEXT PRIMARY KEY NOT NULL,
            item_id TEXT,
            subject_type TEXT NOT NULL DEFAULT 'memory_global',
            subject_id TEXT NOT NULL DEFAULT 'global',
            type TEXT NOT NULL,
            status TEXT NOT NULL,
            priority INTEGER NOT NULL DEFAULT 0,
            idempotency_key TEXT NOT NULL UNIQUE,
            attempts INTEGER NOT NULL DEFAULT 0,
            max_attempts INTEGER NOT NULL DEFAULT 3,
            progress INTEGER NOT NULL DEFAULT 0,
            error_code TEXT,
            error_message TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        )
        """
    )


def _publish_snapshot(db, *, scope, state="ready", granularity="day"):
    store = SnapshotStore(db)
    scope_hash = sha256_hex(canonical_json(scope))
    with db.transaction() as conn:
        snapshot_id = store.begin(
            conn,
            kind="overview",
            granularity=granularity,
            period_start=datetime(2026, 11, 26, 16, tzinfo=UTC),
            period_end=datetime(2026, 11, 27, 16, tzinfo=UTC),
            as_of=NOW,
            time_zone="Asia/Shanghai",
            scope=scope,
            settings=SETTINGS,
            algorithm_version=SNAPSHOT_VERSION,
            payload={"totals": {"item_count": 1}},
            now=NOW,
        )
        if state == "ready":
            store.mark_ready(conn, snapshot_id, now=NOW)
        elif state == "stale":
            store.mark_ready(conn, snapshot_id, now=NOW)
            assert (
                store.mark_stale(
                    conn, scope_hash=scope_hash, now=NOW, reason_code="invalidated"
                )
                == 1
            )
        elif state == "failed":
            store.mark_failed(
                conn, snapshot_id, error_code="snapshot_build_failed", now=NOW
            )
        return snapshot_id


# ---------------------------------------------------------------------------
# Sections
# ---------------------------------------------------------------------------


def test_status_reports_every_section_on_an_empty_database(db, service) -> None:
    assert "jobs" not in _tables(db)
    status = _status(db, service)

    assert set(status) == STATUS_KEYS
    assert status["schema_version"] == SCHEMA_VERSION

    settings = status["settings"]
    assert settings["settings_hash"] == SETTINGS.settings_hash
    assert settings["demand_collection_enabled"] is False
    assert settings["store_query_text"] is False
    assert settings["settings_revision"] == 1

    assert status["collection"] == {
        "enabled": False,
        "store_query_text": False,
        "observation_started_at": None,
        "backfill_status": "none",
    }
    assert status["permission_epoch"] == 0

    assert status["outbox"]["head_sequence"] == 0
    assert status["outbox"]["counts"] == {}
    assert status["outbox"]["checkpoints"] == {}

    assert set(status["projections"]) == set(MEMORY_PROJECTIONS)
    for projection, entry in status["projections"].items():
        assert entry == {"checkpoint": 0, "lag": 0}, projection

    assert status["snapshots"] == {
        "latest": [],
        "ready_count": 0,
        "stale_count": 0,
        "failed_count": 0,
        "building_count": 0,
    }
    # The jobs table does not exist yet: an empty section, not an error.
    assert status["jobs"] == {}
    assert status["integrity"] == {
        "items_checked": 0,
        "items_stale": 0,
        "max_age_days": SETTINGS.integrity_check_max_age_days,
    }
    assert status["counts"] == {
        "entries": 0,
        "events": 0,
        "suppressions": 0,
        "demands": 0,
    }
    assert status["algorithm_versions"] == {
        "event": EVENT_ALGORITHM_VERSION,
        "demand": DEMAND_ALGORITHM_VERSION,
        "composition": COMPOSITION_ALGORITHM_VERSION,
        "completeness": COMPLETENESS_ALGORITHM_VERSION,
        "snapshot": SNAPSHOT_ALGORITHM_VERSION,
        "entry": ENTRY_ALGORITHM_VERSION,
        "suppression": SUPPRESSION_ALGORITHM_VERSION,
        "context": CONTEXT_ALGORITHM_VERSION,
    }
    assert status["coverage"] == {
        "state": "full",
        "unknown_count": 0,
        "stale": False,
        "reasons": [],
    }


def test_status_tracks_settings_outbox_and_projection_lag(db, service) -> None:
    updated = merge_memory_settings(
        SETTINGS, {"demand_collection_enabled": True, "half_life_days": 14}
    )
    outbox = MemoryOutbox()
    with db.transaction() as conn:
        save_memory_settings(conn, updated)
        mark_observation_started(conn, now=NOW - timedelta(days=1))
        outbox.ensure_checkpoints(conn)
        first = outbox.append(
            conn,
            aggregate_type="item",
            aggregate_id="item-1",
            operation="capture",
            now=NOW,
        )
        second = outbox.append(
            conn,
            aggregate_type="item",
            aggregate_id="item-2",
            operation="capture",
            now=NOW,
        )
        outbox.advance_checkpoint(conn, PROJECTION_DEMANDS, second, now=NOW)

    status = _status(db, service, settings=updated)

    assert status["settings"]["settings_hash"] == updated.settings_hash
    assert status["settings"]["demand_collection_enabled"] is True
    assert status["settings"]["half_life_days"] == 14
    assert status["collection"]["enabled"] is True
    assert status["collection"]["observation_started_at"] == format_timestamp(
        NOW - timedelta(days=1)
    )
    assert status["outbox"]["head_sequence"] == second
    assert status["outbox"]["counts"] == {"pending": 2}
    assert status["outbox"]["checkpoints"][PROJECTION_DEMANDS] == second
    assert status["projections"][PROJECTION_DEMANDS] == {
        "checkpoint": second,
        "lag": 0,
    }
    assert status["projections"]["composition"]["lag"] == second
    assert status["coverage"]["state"] == "partial"
    assert status["coverage"]["stale"] is True
    assert status["coverage"]["reasons"] == [
        {"code": "projection_lag", "count": len(MEMORY_PROJECTIONS) - 1}
    ]
    assert first < second


def test_status_counts_memory_rows(db, service) -> None:
    entry_a = "0f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01"
    entry_b = "0f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02"
    with db.transaction() as conn:
        _insert_entry(conn, entry_a)
        _insert_entry(conn, entry_b)
        _insert_event(conn, "1f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01", "action-1")
        _insert_event(conn, "1f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02", "action-2")
        _insert_event(conn, "1f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e03", "action-3")
        _insert_suppression(
            conn, "2f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01", "suppression-seed"
        )
        _insert_demand(conn, entry_a)

    status = _status(db, service)
    assert status["counts"] == {
        "entries": 2,
        "events": 3,
        "suppressions": 1,
        "demands": 1,
    }


# ---------------------------------------------------------------------------
# Jobs
# ---------------------------------------------------------------------------


def test_status_aggregates_memory_jobs_by_type(db, service) -> None:
    newest = "3f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e09"
    with db.transaction() as conn:
        _create_jobs_table(conn)
        _insert_job(
            conn,
            "3f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01",
            "memory_bootstrap",
            "queued",
        )
        _insert_job(
            conn,
            "3f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02",
            "memory_bootstrap",
            "queued",
            updated_at=NOW + timedelta(minutes=1),
        )
        _insert_job(
            conn,
            "3f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e03",
            "memory_bootstrap",
            "running",
            progress=40,
        )
        _insert_job(
            conn,
            newest,
            "memory_bootstrap",
            "retry_wait",
            updated_at=NOW + timedelta(minutes=5),
        )
        _insert_job(
            conn,
            "3f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e04",
            "memory_rebuild",
            "succeeded",
            progress=100,
        )
        _insert_job(
            conn,
            "3f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e05",
            "memory_verify",
            "failed",
            error_code="integrity_failed",
        )
        _insert_job(
            conn,
            "3f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e06",
            "parse_document",
            "queued",
        )

    status = _status(db, service)
    jobs = status["jobs"]
    assert set(jobs) == {"memory_bootstrap", "memory_rebuild", "memory_verify"}

    bootstrap = jobs["memory_bootstrap"]
    assert bootstrap["queued"] == 2
    assert bootstrap["running"] == 1
    assert bootstrap["retry_wait"] == 1
    assert bootstrap["failed"] == 0
    assert bootstrap["succeeded"] == 0
    assert bootstrap["total"] == 4
    assert bootstrap["latest"]["id"] == newest
    assert bootstrap["latest"]["status"] == "retry_wait"

    assert jobs["memory_rebuild"]["succeeded"] == 1
    assert jobs["memory_rebuild"]["total"] == 1
    assert jobs["memory_verify"]["failed"] == 1
    assert jobs["memory_verify"]["latest"]["error_code"] == "integrity_failed"

    assert status["coverage"]["state"] == "partial"
    assert {"code": "job_failed", "count": 1} in status["coverage"]["reasons"]


def test_status_tolerates_a_minimal_jobs_table(db, service) -> None:
    with db.transaction() as conn:
        conn.execute("CREATE TABLE jobs (type TEXT NOT NULL, status TEXT NOT NULL)")
        conn.execute(
            "INSERT INTO jobs(type, status) VALUES ('memory_cleanup', 'queued')"
        )

    jobs = _status(db, service)["jobs"]
    assert jobs["memory_cleanup"]["queued"] == 1
    assert jobs["memory_cleanup"]["total"] == 1
    assert jobs["memory_cleanup"]["latest"] == {"status": "queued"}


# ---------------------------------------------------------------------------
# Snapshots, integrity and coverage
# ---------------------------------------------------------------------------


def test_status_reports_snapshot_states_and_partial_coverage(db, service) -> None:
    ready_id = _publish_snapshot(db, scope=SCOPE_A, state="ready")
    stale_id = _publish_snapshot(db, scope=SCOPE_B, state="stale")
    failed_id = _publish_snapshot(db, scope=SCOPE_C, state="failed")

    status = _status(db, service)
    snapshots = status["snapshots"]
    assert snapshots["ready_count"] == 1
    assert snapshots["stale_count"] == 1
    assert snapshots["failed_count"] == 1
    assert snapshots["building_count"] == 0
    assert len(snapshots["latest"]) == 3
    by_id = {entry["snapshot_id"]: entry for entry in snapshots["latest"]}
    assert by_id[ready_id]["state"] == "ready"
    assert by_id[stale_id]["state"] == "stale"
    assert by_id[failed_id]["state"] == "failed"
    # The UI can read a stale result with its explicit state and partial coverage.
    assert by_id[stale_id]["coverage"]["state"] == "partial"
    assert by_id[stale_id]["payload"] == {"totals": {"item_count": 1}}

    assert status["coverage"]["state"] == "partial"
    assert status["coverage"]["stale"] is True
    assert status["coverage"]["reasons"] == [
        {"code": "stale_snapshot", "count": 1},
        {"code": "failed_snapshot", "count": 1},
    ]


def test_status_integrity_section_uses_latest_check_per_item(db, service) -> None:
    fresh = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01"
    old = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02"
    missing = "4f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e03"
    with db.transaction() as conn:
        for item_id in (fresh, old, missing):
            _insert_item(conn, item_id)
        _insert_integrity_check(
            conn,
            "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e01",
            fresh,
            result="ok",
            checked_at=NOW,
        )
        _insert_integrity_check(
            conn,
            "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e02",
            old,
            result="ok",
            checked_at=NOW - timedelta(days=30),
        )
        # A newer successful check supersedes the older failure for that item.
        _insert_integrity_check(
            conn,
            "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e03",
            missing,
            result="ok",
            checked_at=NOW - timedelta(days=30),
        )
        _insert_integrity_check(
            conn,
            "5f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e04",
            missing,
            result="missing",
            checked_at=NOW,
        )

    integrity = _status(db, service)["integrity"]
    assert integrity == {
        "items_checked": 3,
        "items_stale": 2,
        "max_age_days": SETTINGS.integrity_check_max_age_days,
    }


def test_status_coverage_is_partial_only_when_something_is_off(db, service) -> None:
    # A ready snapshot with up-tailed projections is a complete picture.
    _publish_snapshot(db, scope=SCOPE_A, state="ready")
    with db.transaction() as conn:
        MemoryOutbox().ensure_checkpoints(conn)
    status = _status(db, service)
    assert status["snapshots"]["ready_count"] == 1
    assert {entry["lag"] for entry in status["projections"].values()} == {0}
    assert status["coverage"] == {
        "state": "full",
        "unknown_count": 0,
        "stale": False,
        "reasons": [],
    }
