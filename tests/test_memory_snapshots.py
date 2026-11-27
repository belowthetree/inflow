"""Snapshot-store tests: the ready switch, failure handling, retention, builds.

Every test runs against a real temporary SQLite database (schema v5) and asserts
the SQL state directly where the invariant is about persisted rows -- in
particular "the same key never exposes two readable snapshots" and "a failed
build never overwrites the previous payload".
"""

from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import MemorySnapshotNotFoundError, ValidationError
from infoworld.domain.memory import (
    SNAPSHOT_ALGORITHM_VERSION,
    canonical_json,
    sha256_hex,
)
from infoworld.domain.validation import format_timestamp
from infoworld.memory.outbox import MemoryOutbox
from infoworld.memory.settings import MemorySettings
from infoworld.memory.snapshots import (
    MAX_SNAPSHOT_PAYLOAD_BYTES,
    SNAPSHOT_BUILD_FAILED,
    SUPERSEDED_REASON,
    SnapshotStore,
)
from infoworld.memory.timezones import resolve_time_zone
from infoworld.storage import Database

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
SETTINGS = MemorySettings()
TZ = resolve_time_zone("Asia/Shanghai")
SCOPE = {"dimension": "overview"}
PERIOD_START = datetime(2026, 11, 26, 16, 0, tzinfo=UTC)
PERIOD_END = datetime(2026, 11, 27, 16, 0, tzinfo=UTC)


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
def store(db):
    return SnapshotStore(db)


def _kwargs(**overrides):
    values = {
        "kind": "overview",
        "granularity": "day",
        "period_start": PERIOD_START,
        "period_end": PERIOD_END,
        "as_of": NOW,
        "time_zone": TZ,
        "scope": SCOPE,
        "settings": SETTINGS,
        "algorithm_version": SNAPSHOT_ALGORITHM_VERSION,
        "now": NOW,
    }
    values.update(overrides)
    return values


def _ready_key(scope_hash: str | None = None, **overrides) -> dict:
    values = {
        "kind": "overview",
        "granularity": "day",
        "scope_hash": scope_hash
        if scope_hash is not None
        else sha256_hex(canonical_json(SCOPE)),
        "audience": "local",
        "settings_hash": SETTINGS.settings_hash,
        "algorithm_version": SNAPSHOT_ALGORITHM_VERSION,
        "permission_epoch": 0,
    }
    values.update(overrides)
    return values


def _publish(db, store, *, payload=None, **overrides) -> dict:
    """begin + mark_ready one snapshot and return its ready DTO."""

    with db.transaction() as conn:
        snapshot_id = store.begin(
            conn,
            payload={"total": 1} if payload is None else payload,
            **_kwargs(**overrides),
        )
        return store.mark_ready(conn, snapshot_id, now=overrides.get("now", NOW))


def _begin_window(store, conn, *, start, end, granularity="day", settings=SETTINGS):
    """Insert one building row for an explicit ``[start, end)`` window."""

    return store.begin(
        conn,
        **_kwargs(
            granularity=granularity,
            settings=settings,
            period_start=start,
            period_end=end,
        ),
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


def _insert_suppression(conn, suppression_id: str, seed: str, now: datetime = NOW):
    stamp = format_timestamp(now)
    conn.execute(
        "INSERT INTO memory_suppressions(id, signature, key_id, "
        "algorithm_version, reason_code, forgotten_at, created_at) "
        "VALUES (?, ?, 'key-0001', 'suppression-v1', 'user_forget', ?, ?)",
        (suppression_id, sha256_hex(seed), stamp, stamp),
    )


# ---------------------------------------------------------------------------
# begin / mark_ready
# ---------------------------------------------------------------------------


def test_begin_writes_one_building_row(store, db) -> None:
    with db.transaction() as conn:
        snapshot_id = store.begin(
            conn, payload={"total": 3}, coverage=None, **_kwargs()
        )
        row = conn.execute(
            "SELECT * FROM memory_snapshots WHERE id = ?", (snapshot_id,)
        ).fetchone()

    assert len(snapshot_id) == 36
    assert row["snapshot_kind"] == "overview"
    assert row["granularity"] == "day"
    assert row["state"] == "building"
    assert row["scope_json"] == canonical_json(SCOPE)
    assert row["scope_hash"] == sha256_hex(canonical_json(SCOPE))
    assert row["settings_hash"] == SETTINGS.settings_hash
    assert row["algorithm_version"] == SNAPSHOT_ALGORITHM_VERSION
    assert row["permission_epoch"] == 0
    assert row["audience"] == "local"
    assert row["time_zone"] == "Asia/Shanghai"
    assert row["period_start"] == format_timestamp(PERIOD_START)
    assert row["period_end"] == format_timestamp(PERIOD_END)
    assert row["as_of"] == format_timestamp(NOW)
    assert row["created_at"] == format_timestamp(NOW)
    assert row["completed_at"] is None
    assert row["stale_at"] is None
    assert json.loads(row["payload_json"]) == {"total": 3}
    assert json.loads(row["coverage_json"]) == {
        "state": "full",
        "unknown_count": 0,
        "stale": False,
        "reasons": [],
    }
    assert json.loads(row["source_watermark"]) == {}


def test_begin_rejects_invalid_arguments(store, db) -> None:
    with db.transaction() as conn:
        for overrides in (
            {"kind": "bogus"},
            {"granularity": "week"},
            {"audience": "public"},
            {"period_start": PERIOD_END, "period_end": PERIOD_START},
            {"as_of": datetime(2026, 11, 27, 12, 0)},  # naive
            {"now": datetime(2026, 11, 27, 12, 0)},
            {"permission_epoch": -1},
            {"algorithm_version": ""},
            {"algorithm_version": "has space"},
            {"scope": "not-an-object"},
            {"payload": {"blob": object()}},
            {"payload": {"blob": "x" * (MAX_SNAPSHOT_PAYLOAD_BYTES + 1)}},
        ):
            with pytest.raises(ValidationError):
                store.begin(conn, **_kwargs(**overrides))
        assert conn.execute(
            "SELECT COUNT(*) FROM memory_snapshots"
        ).fetchone()[0] == 0


def test_mark_ready_publishes_the_row_and_is_idempotent(store, db) -> None:
    with db.transaction() as conn:
        snapshot_id = store.begin(conn, **_kwargs())
        first = store.mark_ready(
            conn,
            snapshot_id,
            payload={"total": 7},
            coverage={
                "state": "partial",
                "unknown_count": 1,
                "stale": False,
                "reasons": [{"code": "unknown_source", "count": 1}],
            },
            now=NOW,
        )
        second = store.mark_ready(conn, snapshot_id, now=NOW)

    assert set(first) == {
        "snapshot_id",
        "snapshot_kind",
        "granularity",
        "state",
        "read_mode",
        "scope",
        "scope_hash",
        "period_start",
        "period_end",
        "as_of",
        "time_zone",
        "audience",
        "algorithm_version",
        "settings_hash",
        "permission_epoch",
        "source_watermark",
        "coverage",
        "payload",
        "created_at",
        "completed_at",
        "stale_at",
    }
    assert first["snapshot_id"] == snapshot_id
    assert first["state"] == "ready"
    assert first["read_mode"] == "snapshot"
    assert first["payload"] == {"total": 7}
    assert first["coverage"]["state"] == "partial"
    assert first["coverage"]["reasons"] == [{"code": "unknown_source", "count": 1}]
    assert first["completed_at"] == format_timestamp(NOW)
    assert first["stale_at"] is None
    assert second["state"] == "ready"
    assert second["payload"] == {"total": 7}


def test_find_ready_requires_the_whole_key_to_match(store, db) -> None:
    dto = _publish(db, store, payload={"total": 2})
    with db.read() as conn:
        found = store.find_ready(conn, **_ready_key())
        assert found is not None
        assert found["snapshot_id"] == dto["snapshot_id"]
        assert found["state"] == "ready"
        assert found["payload"] == {"total": 2}
        assert found["scope"] == SCOPE
        assert isinstance(found["coverage"], dict)
        assert isinstance(found["source_watermark"], dict)

        base = _ready_key()
        mismatches = (
            {"settings_hash": "sha256:" + "f" * 64},
            {"permission_epoch": 1},
            {"audience": "cloud"},
            {"algorithm_version": "memory-snapshot-v2"},
            {"scope_hash": "b" * 64},
            {"granularity": "month"},
            {"kind": "composition"},
            {"period_start": format_timestamp(PERIOD_START - timedelta(days=1))},
            {"as_of": format_timestamp(NOW - timedelta(hours=1))},
        )
        for override in mismatches:
            assert store.find_ready(conn, **{**base, **override}) is None, override

        # The full key including the stored period/as_of still matches.
        assert store.find_ready(
            conn,
            **base,
            period_start=PERIOD_START,
            as_of=NOW,
        ) is not None


def test_find_ready_returns_none_on_an_empty_database(store, db) -> None:
    with db.read() as conn:
        assert store.find_ready(conn, **_ready_key()) is None
        assert store.find_latest(
            conn,
            kind="overview",
            granularity="day",
            scope_hash=sha256_hex(canonical_json(SCOPE)),
            audience="local",
        ) == []
        assert store.latest(conn) == []


def test_find_ready_never_returns_a_stale_row(store, db) -> None:
    dto = _publish(db, store)
    with db.transaction() as conn:
        demoted = store.mark_stale(
            conn, scope_hash=dto["scope_hash"], now=NOW
        )
    assert demoted == 1
    with db.read() as conn:
        assert store.find_ready(conn, **_ready_key()) is None
        latest = store.find_latest(
            conn,
            kind="overview",
            granularity="day",
            scope_hash=dto["scope_hash"],
            audience="local",
        )
        assert [row["state"] for row in latest] == ["stale"]
        assert latest[0]["coverage"]["state"] == "partial"
        assert latest[0]["coverage"]["stale"] is True
        assert latest[0]["coverage"]["reasons"] == [
            {"code": "invalidated", "count": 1}
        ]
        # Payload survives invalidation: the UI may still show it as stale.
        assert latest[0]["payload"] == {"total": 1}


def test_latest_supports_ordering_and_kind_filters(store, db) -> None:
    older = _publish(db, store, as_of=NOW - timedelta(days=2), payload={"total": 1})
    newer = _publish(db, store, payload={"total": 2})
    composition = _publish(
        db,
        store,
        kind="composition",
        granularity="month",
        payload={"totals": {"item_count": 1}},
    )

    with db.read() as conn:
        all_rows = store.latest(conn)
        overview_rows = store.latest(conn, kind="overview")
        limited = store.latest(conn, limit=1)

    assert [row["snapshot_id"] for row in all_rows] == [
        composition["snapshot_id"],
        newer["snapshot_id"],
        older["snapshot_id"],
    ]
    assert [row["snapshot_id"] for row in overview_rows] == [
        newer["snapshot_id"],
        older["snapshot_id"],
    ]
    assert [row["snapshot_id"] for row in limited] == [composition["snapshot_id"]]
    # Different keys (as_of, kind, granularity) coexist as readable rows.
    assert {row["state"] for row in all_rows} == {"ready"}
    assert composition["snapshot_kind"] == "composition"
    with db.read() as conn:
        with pytest.raises(ValidationError):
            store.latest(conn, limit=0)
        with pytest.raises(ValidationError):
            store.latest(conn, kind="bogus")


def test_second_ready_for_the_same_key_supersedes_the_first(store, db) -> None:
    first = _publish(db, store, payload={"total": 1})
    second = _publish(db, store, payload={"total": 2})

    with db.read() as conn:
        rows = conn.execute(
            "SELECT id, state, payload_json, coverage_json, completed_at, "
            "stale_at FROM memory_snapshots ORDER BY rowid"
        ).fetchall()
        ready_ids = [
            str(row["id"])
            for row in conn.execute(
                "SELECT id FROM memory_snapshots WHERE state = 'ready'"
            )
        ]
        index = conn.execute(
            "SELECT sql FROM sqlite_master WHERE type = 'index' "
            "AND name = 'uq_memory_snapshots_ready'"
        ).fetchone()

    assert [row["state"] for row in rows] == ["stale", "ready"]
    assert ready_ids == [second["snapshot_id"]]
    assert rows[0]["id"] == first["snapshot_id"]
    assert rows[0]["stale_at"] == format_timestamp(NOW)
    assert json.loads(rows[0]["payload_json"]) == {"total": 1}
    old_coverage = json.loads(rows[0]["coverage_json"])
    assert old_coverage["state"] == "partial"
    assert old_coverage["stale"] is True
    assert {"code": SUPERSEDED_REASON, "count": 1} in old_coverage["reasons"]
    assert json.loads(rows[1]["payload_json"]) == {"total": 2}
    assert rows[1]["completed_at"] == format_timestamp(NOW)
    assert index is not None and "WHERE state = 'ready'" in index["sql"]


def test_mark_failed_keeps_the_previous_payload_readable_as_stale(store, db) -> None:
    previous = _publish(db, store, payload={"total": 1})
    with db.transaction() as conn:
        failed_id = store.begin(conn, payload={"total": 2}, **_kwargs())
        failed = store.mark_failed(
            conn, failed_id, error_code="snapshot_build_failed", now=NOW
        )

    assert failed["snapshot_id"] == failed_id
    assert failed["state"] == "failed"
    assert failed["coverage"] == {
        "state": "partial",
        "unknown_count": 0,
        "stale": False,
        "reasons": [{"code": "snapshot_build_failed", "count": 1}],
    }
    assert failed["completed_at"] is None

    with db.read() as conn:
        rows = {
            str(row["id"]): row
            for row in conn.execute(
                "SELECT * FROM memory_snapshots ORDER BY rowid"
            ).fetchall()
        }
        assert rows[previous["snapshot_id"]]["state"] == "stale"
        assert (
            rows[previous["snapshot_id"]]["stale_at"] == format_timestamp(NOW)
        )
        # The readable payload is not overwritten by the failed attempt.
        assert json.loads(rows[previous["snapshot_id"]]["payload_json"]) == {
            "total": 1
        }
        demoted = json.loads(rows[previous["snapshot_id"]]["coverage_json"])
        assert demoted["state"] == "partial" and demoted["stale"] is True
        assert {"code": "snapshot_build_failed", "count": 1} in demoted["reasons"]

        assert store.find_ready(conn, **_ready_key()) is None
        latest = store.find_latest(
            conn,
            kind="overview",
            granularity="day",
            scope_hash=previous["scope_hash"],
            audience="local",
            limit=2,
        )
        assert latest[0]["snapshot_id"] == failed_id
        assert latest[0]["state"] == "failed"
        assert latest[1]["snapshot_id"] == previous["snapshot_id"]
        assert latest[1]["state"] == "stale"


def test_mark_failed_requires_an_existing_building_row(store, db) -> None:
    with db.transaction() as conn:
        with pytest.raises(MemorySnapshotNotFoundError) as caught:
            store.mark_failed(
                conn,
                "8f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e5f",
                error_code="snapshot_build_failed",
                now=NOW,
            )
        assert caught.value.code == "memory_snapshot_not_found"

        ready = _publish(db, store)
        with pytest.raises(ValidationError):
            store.mark_failed(
                conn,
                ready["snapshot_id"],
                error_code="snapshot_build_failed",
                now=NOW,
            )
        with pytest.raises(ValidationError):
            store.mark_failed(
                conn, ready["snapshot_id"], error_code="bad code", now=NOW
            )


def test_mark_stale_filters_by_scope_and_kind(store, db) -> None:
    first = _publish(db, store, scope={"dimension": "tag"})
    second = _publish(
        db,
        store,
        kind="composition",
        scope={"dimension": "tag"},
        granularity="month",
        payload={"totals": {"item_count": 1}},
    )
    third = _publish(db, store, scope={"dimension": "category"})

    with db.transaction() as conn:
        assert store.mark_stale(
            conn, scope_hash=first["scope_hash"], kind="overview", now=NOW
        ) == 1
        assert store.mark_stale(
            conn, scope_hash=second["scope_hash"], kind="composition", now=NOW
        ) == 1
        # Already stale rows are not reported twice.
        assert store.mark_stale(conn, scope_hash=first["scope_hash"], now=NOW) == 0
    with db.read() as conn:
        states = {
            str(row["id"]): str(row["state"])
            for row in conn.execute("SELECT id, state FROM memory_snapshots")
        }
    assert states[third["snapshot_id"]] == "ready"
    assert states[first["snapshot_id"]] == "stale"
    assert states[second["snapshot_id"]] == "stale"

    with db.transaction() as conn:
        assert store.mark_stale(conn, now=NOW, reason_code="security_changed") == 1
    with db.read() as conn:
        row = conn.execute(
            "SELECT coverage_json FROM memory_snapshots WHERE id = ?",
            (third["snapshot_id"],),
        ).fetchone()
    assert {"code": "security_changed", "count": 1} in json.loads(
        row["coverage_json"]
    )["reasons"]


def test_snapshot_writes_roll_back_with_the_caller_transaction(store, db) -> None:
    with pytest.raises(RuntimeError):
        with db.transaction() as conn:
            snapshot_id = store.begin(conn, **_kwargs())
            store.mark_ready(conn, snapshot_id, now=NOW)
            raise RuntimeError("abort")
    with db.read() as conn:
        assert conn.execute(
            "SELECT COUNT(*) FROM memory_snapshots"
        ).fetchone()[0] == 0


# ---------------------------------------------------------------------------
# cleanup
# ---------------------------------------------------------------------------


def test_cleanup_deletes_expired_snapshots_only(store, db) -> None:
    settings = MemorySettings(
        daily_snapshot_retention_days=30,
        monthly_snapshot_retention_months=3,
        time_zone="Asia/Shanghai",
    )
    # NOW is 2026-11-27T20:00 in Asia/Shanghai, so the retention boundaries are
    # 2026-10-28T12:00Z (30 local days) and 2026-07-31T16:00Z (local 2026-08-01).
    with db.transaction() as conn:
        expired_ready = _begin_window(
            store,
            conn,
            start=datetime(2026, 9, 1, tzinfo=UTC),
            end=datetime(2026, 9, 2, tzinfo=UTC),
            settings=settings,
        )
        store.mark_ready(conn, expired_ready, now=NOW)

        expired_stale = _begin_window(
            store,
            conn,
            start=datetime(2026, 9, 3, tzinfo=UTC),
            end=datetime(2026, 9, 4, tzinfo=UTC),
            settings=settings,
        )
        store.mark_ready(conn, expired_stale, now=NOW)
        store.mark_stale(conn, scope_hash=sha256_hex(canonical_json(SCOPE)), now=NOW)

        expired_failed = _begin_window(
            store,
            conn,
            start=datetime(2026, 9, 5, tzinfo=UTC),
            end=datetime(2026, 9, 6, tzinfo=UTC),
            settings=settings,
        )
        store.mark_failed(
            conn, expired_failed, error_code="snapshot_build_failed", now=NOW
        )

        # A live build is never deleted, even when its window is old.
        expired_building = _begin_window(
            store,
            conn,
            start=datetime(2026, 9, 7, tzinfo=UTC),
            end=datetime(2026, 9, 8, tzinfo=UTC),
            settings=settings,
        )
        assert expired_building

        expired_month = _begin_window(
            store,
            conn,
            start=datetime(2026, 5, 1, tzinfo=UTC),
            end=datetime(2026, 6, 1, tzinfo=UTC),
            granularity="month",
            settings=settings,
        )
        store.mark_ready(conn, expired_month, now=NOW)

        kept_day = _begin_window(
            store,
            conn,
            start=datetime(2026, 11, 1, tzinfo=UTC),
            end=datetime(2026, 11, 2, tzinfo=UTC),
            settings=settings,
        )
        store.mark_ready(conn, kept_day, now=NOW)

        kept_today = _begin_window(
            store,
            conn,
            start=datetime(2026, 11, 27, 16, tzinfo=UTC),
            end=datetime(2026, 11, 28, 16, tzinfo=UTC),
            settings=settings,
        )
        store.mark_ready(conn, kept_today, now=NOW)

        kept_month = _begin_window(
            store,
            conn,
            start=datetime(2026, 7, 31, 16, tzinfo=UTC),
            end=datetime(2026, 8, 31, 16, tzinfo=UTC),
            granularity="month",
            settings=settings,
        )
        store.mark_ready(conn, kept_month, now=NOW)

        _insert_entry(conn, "0f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e5f")
        _insert_suppression(conn, "1f36b2b1-1a2b-4c3d-8e4f-0a1b2c3d4e5f", "seed")
        MemoryOutbox().append(
            conn,
            aggregate_type="memory_settings",
            aggregate_id="memory_settings",
            operation="update",
            now=NOW,
        )

    with db.transaction() as conn:
        removed = store.cleanup(conn, settings=settings, now=NOW)
    assert removed == 4

    with db.read() as conn:
        remaining = conn.execute(
            "SELECT state, granularity FROM memory_snapshots ORDER BY rowid"
        ).fetchall()
        assert [str(row["state"]) for row in remaining] == [
            "building",
            "ready",
            "ready",
            "ready",
        ]
        assert str(remaining[0]["granularity"]) == "day"
        assert str(remaining[1]["granularity"]) == "day"
        assert str(remaining[3]["granularity"]) == "month"
        # Unrelated tables are untouched.
        assert conn.execute("SELECT COUNT(*) FROM memory_entries").fetchone()[0] == 1
        assert conn.execute(
            "SELECT COUNT(*) FROM memory_suppressions"
        ).fetchone()[0] == 1
        assert conn.execute(
            "SELECT COUNT(*) FROM memory_outbox"
        ).fetchone()[0] == 1

    with db.transaction() as conn:
        assert store.cleanup(conn, settings=settings, now=NOW) == 0


# ---------------------------------------------------------------------------
# build_overview_snapshot
# ---------------------------------------------------------------------------

COMPOSITION = {
    "dimension": "overview",
    "totals": {"item_count": 2},
    "coverage": {
        "state": "full",
        "unknown_count": 0,
        "stale": False,
        "reasons": [],
    },
    "algorithm_version": "composition-v1",
    "settings_hash": SETTINGS.settings_hash,
}
COMPLETENESS = {
    "known_success_rate": 0.5,
    "coverage": {
        "state": "partial",
        "unknown_count": 2,
        "stale": False,
        "reasons": [{"code": "stale_check", "count": 2}],
    },
}
DEMANDS = {"demands": [], "windows": [7, 30, 90]}


def _build(store, db, **overrides):
    with db.transaction() as conn:
        return store.build_overview_snapshot(
            conn,
            composition_overview=COMPOSITION,
            completeness_payload=COMPLETENESS,
            demands_payload=DEMANDS,
            settings=SETTINGS,
            now=overrides.pop("now", NOW),
            **overrides,
        )


def test_build_overview_snapshot_uses_the_local_day_window(store, db) -> None:
    as_of = datetime(2026, 11, 27, 20, 30, tzinfo=UTC)  # 2026-11-28 04:30 Shanghai
    with db.transaction() as conn:
        outbox = MemoryOutbox()
        outbox.append(
            conn, aggregate_type="item", aggregate_id="item-1", operation="capture"
        )
        outbox.append(
            conn, aggregate_type="item", aggregate_id="item-2", operation="capture"
        )
        conn.execute(
            "INSERT INTO app_metadata(key, value) VALUES "
            "('active_index_generation', '3'), "
            "('active_embedding_generation', '4')"
        )
        dto = store.build_overview_snapshot(
            conn,
            composition_overview=COMPOSITION,
            completeness_payload=COMPLETENESS,
            demands_payload=DEMANDS,
            settings=SETTINGS,
            now=as_of,
            granularity="day",
            time_zone="Asia/Shanghai",
            scope=SCOPE,
        )

    assert dto["state"] == "ready"
    assert dto["snapshot_kind"] == "overview"
    assert dto["granularity"] == "day"
    assert dto["read_mode"] == "snapshot"
    assert dto["time_zone"] == "Asia/Shanghai"
    assert dto["as_of"] == format_timestamp(as_of)
    assert dto["period_start"] == format_timestamp(
        datetime(2026, 11, 27, 16, 0, tzinfo=UTC)
    )
    assert dto["period_end"] == format_timestamp(
        datetime(2026, 11, 28, 16, 0, tzinfo=UTC)
    )
    assert dto["source_watermark"] == {
        "outbox_sequence": 2,
        "index_generation": 3,
        "embedding_generation": 4,
    }
    assert dto["scope"] == SCOPE
    assert dto["settings_hash"] == SETTINGS.settings_hash
    assert dto["algorithm_version"] == SNAPSHOT_ALGORITHM_VERSION
    assert dto["audience"] == "local"
    assert dto["permission_epoch"] == 0
    assert set(dto["payload"]) == {"composition", "completeness", "demands", "counts"}
    assert dto["payload"]["composition"] == COMPOSITION
    assert dto["payload"]["completeness"] == COMPLETENESS
    assert dto["payload"]["demands"] == DEMANDS
    assert dto["payload"]["counts"] == {
        "entries": 0,
        "events": 0,
        "suppressions": 0,
        "demands": 0,
    }
    # Partial inputs make the combined snapshot partial, keeping stable codes.
    assert dto["coverage"]["state"] == "partial"
    assert dto["coverage"]["unknown_count"] == 2
    assert dto["coverage"]["reasons"] == [{"code": "stale_check", "count": 2}]

    with db.read() as conn:
        found = store.find_ready(
            conn,
            kind="overview",
            granularity="day",
            scope_hash=dto["scope_hash"],
            audience="local",
            settings_hash=SETTINGS.settings_hash,
            algorithm_version=SNAPSHOT_ALGORITHM_VERSION,
            permission_epoch=0,
        )
    assert found is not None and found["snapshot_id"] == dto["snapshot_id"]


def test_build_overview_snapshot_uses_the_local_month_window(store, db) -> None:
    dto = _build(store, db, granularity="month", time_zone="Asia/Shanghai")
    assert dto["granularity"] == "month"
    assert dto["period_start"] == format_timestamp(
        datetime(2026, 10, 31, 16, 0, tzinfo=UTC)
    )
    assert dto["period_end"] == format_timestamp(
        datetime(2026, 11, 30, 16, 0, tzinfo=UTC)
    )
    # No generations recorded yet -> explicit null, never a guessed number.
    assert dto["source_watermark"] == {
        "outbox_sequence": 0,
        "index_generation": None,
        "embedding_generation": None,
    }


def test_build_overview_accepts_the_contract_spellings(store, db) -> None:
    with db.transaction() as conn:
        dto = store.build_overview_snapshot(
            conn,
            composition=COMPOSITION,
            completeness=COMPLETENESS,
            demands=DEMANDS,
            settings=SETTINGS,
            now=NOW,
        )
    assert dto["state"] == "ready"
    assert dto["payload"]["composition"] == COMPOSITION


def test_build_overview_accepts_caller_supplied_counts(store, db) -> None:
    with db.transaction() as conn:
        dto = store.build_overview_snapshot(
            conn,
            composition_overview=COMPOSITION,
            completeness_payload=COMPLETENESS,
            demands_payload=DEMANDS,
            settings=SETTINGS,
            now=NOW,
            counts={"entries": 4, "events": 9},
        )
    assert dto["payload"]["counts"] == {
        "entries": 4,
        "events": 9,
        "suppressions": 0,
        "demands": 0,
    }
    with db.transaction() as conn:
        with pytest.raises(ValidationError):
            store.build_overview_snapshot(
                conn,
                composition_overview=COMPOSITION,
                completeness_payload=COMPLETENESS,
                demands_payload=DEMANDS,
                settings=SETTINGS,
                now=NOW,
                counts={"entries": -1},
            )


def test_build_overview_payload_carries_no_sensitive_fields(
    store, db, tmp_path
) -> None:
    dto = _build(store, db, time_zone="Asia/Shanghai")
    encoded = canonical_json(dto["payload"])
    for forbidden in ("query_text", "content", "path", "C:\\", str(tmp_path)):
        assert forbidden not in encoded
    assert dto["payload"]["counts"]["entries"] == 0
    # DTO JSON columns are decoded objects, not JSON text.
    for key in ("payload", "coverage", "scope", "source_watermark"):
        assert isinstance(dto[key], dict), key


def test_build_overview_marks_failed_and_reraises(store, db, monkeypatch) -> None:
    def boom(conn, snapshot_id, **kwargs):
        raise RuntimeError("boom")

    monkeypatch.setattr(store, "mark_ready", boom)
    with db.transaction() as conn:
        with pytest.raises(Exception) as caught:
            store.build_overview_snapshot(
                conn,
                composition_overview=COMPOSITION,
                completeness_payload=COMPLETENESS,
                demands_payload=DEMANDS,
                settings=SETTINGS,
                now=NOW,
            )
        assert getattr(caught.value, "code", None) == SNAPSHOT_BUILD_FAILED
        rows = conn.execute(
            "SELECT state, payload_json, coverage_json FROM memory_snapshots"
        ).fetchall()
        assert len(rows) == 1
        assert rows[0]["state"] == "failed"
        coverage = json.loads(rows[0]["coverage_json"])
        assert coverage["state"] == "partial"
        assert coverage["reasons"] == [{"code": "snapshot_build_failed", "count": 1}]
        # The computed payload is retained on the failed row; it is not readable
        # because its state is not ``ready``.
        assert json.loads(rows[0]["payload_json"])["counts"]["entries"] == 0

    with db.read() as conn:
        assert store.find_ready(
            conn,
            kind="overview",
            granularity="day",
            scope_hash=sha256_hex(canonical_json({})),
            audience="local",
            settings_hash=SETTINGS.settings_hash,
            algorithm_version=SNAPSHOT_ALGORITHM_VERSION,
            permission_epoch=0,
        ) is None


def test_build_overview_requires_all_three_payloads(store, db) -> None:
    with db.transaction() as conn:
        for missing in (
            "composition_overview",
            "completeness_payload",
            "demands_payload",
        ):
            payloads = {
                "composition_overview": COMPOSITION,
                "completeness_payload": COMPLETENESS,
                "demands_payload": DEMANDS,
            }
            payloads[missing] = None
            with pytest.raises(ValidationError):
                store.build_overview_snapshot(
                    conn, settings=SETTINGS, now=NOW, **payloads
                )
