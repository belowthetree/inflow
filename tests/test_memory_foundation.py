"""Foundation tests for the persistent-memory layer (schema v5, settings,
canonical refs, time zones, outbox, audit, suppressions).

These tests cover the shared contracts every memory module builds on; behaviour
projections and entry semantics have their own test modules.
"""

from __future__ import annotations

import sqlite3
from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import (
    MemoryInvalidRefError,
    MemorySuppressionKeyError,
    ValidationError,
)
from infoworld.domain.memory import (
    MemoryEventType,
    MemoryIntent,
    canonical_json,
    classify_intent,
    coverage,
    decode_ref,
    derive_subject,
    encode_ref,
    entry_content_hash,
    normalize_subject_filters,
    subject_hash,
    subject_json,
)
from infoworld.memory import (
    MEMORY_PROJECTIONS,
    MemoryOutbox,
    MemorySettings,
    load_memory_settings,
    load_or_create_suppression_key,
    local_to_utc,
    merge_memory_settings,
    read_suppression_key,
    record_audit,
    resolve_time_zone,
    save_memory_settings,
    semantic_key_hash,
    suppression_signature,
    window_bounds,
)
from infoworld.memory.audit import list_memory_audit
from infoworld.memory.outbox import PROJECTION_DEMANDS
from infoworld.memory.suppression_key import (
    create_suppression,
    delete_suppression,
    suppression_exists,
)
from infoworld.storage import Database, SCHEMA_VERSION

UTC = timezone.utc
MEMORY_TABLES = {
    "memory_events",
    "memory_entries",
    "memory_entry_revisions",
    "memory_evidence",
    "memory_demands",
    "memory_snapshots",
    "memory_outbox",
    "memory_suppressions",
    "memory_checkpoints",
    "memory_cursors",
    "memory_audit",
    "memory_integrity_checks",
}


def _tables(conn: sqlite3.Connection) -> set[str]:
    return {
        str(row[0])
        for row in conn.execute(
            "SELECT name FROM sqlite_master WHERE type = 'table'"
        )
    }


# ---------------------------------------------------------------------------
# Schema
# ---------------------------------------------------------------------------


def test_fresh_database_creates_memory_schema_at_current_version(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        assert SCHEMA_VERSION == 6
        assert db.schema_version == SCHEMA_VERSION
        with db.read() as conn:
            assert MEMORY_TABLES.issubset(_tables(conn))
            assert (
                conn.execute("PRAGMA user_version").fetchone()[0]
                == SCHEMA_VERSION
            )
            migration = conn.execute(
                "SELECT MAX(version) FROM schema_migrations"
            ).fetchone()[0]
            assert migration == SCHEMA_VERSION
    finally:
        db.close()


def test_v4_database_is_upgraded_to_current_version(tmp_path) -> None:
    path = tmp_path / "db.sqlite"
    db = Database(path)
    # Children before parents: SQLite re-parses the schema after every DDL
    # statement and would otherwise see a foreign key to a dropped table.
    drop_order = (
        "memory_evidence",
        "memory_entry_revisions",
        "memory_demands",
        "memory_cursors",
        "memory_confirmations",
        "memory_audit",
        "memory_integrity_checks",
        "memory_snapshots",
        "memory_outbox",
        "memory_checkpoints",
        "memory_suppressions",
        "memory_events",
        "memory_entries",
    )
    with db.transaction() as conn:
        for table in drop_order:
            conn.execute(f"DROP TABLE {table}")
        # A real v4 database predates the v6 items.format column as well.
        conn.execute("ALTER TABLE items DROP COLUMN format")
        conn.execute("DELETE FROM schema_migrations")
        conn.execute("PRAGMA user_version = 4")
    db.close()

    upgraded = Database(path)
    try:
        assert upgraded.schema_version == SCHEMA_VERSION
        with upgraded.read() as conn:
            assert MEMORY_TABLES.issubset(_tables(conn))
            assert (
                conn.execute("PRAGMA user_version").fetchone()[0]
                == SCHEMA_VERSION
            )
    finally:
        upgraded.close()


def test_memory_events_reject_unsafe_rows(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    now = "2026-11-27T00:00:00.000000+00:00"
    base = (
        "INSERT INTO memory_events(id, action_id, event_type, intent, "
        "subject_type, subject_json, subject_hash, occurred_at, captured_at, "
        "security_level, cloud_policy, query_text, algorithm_version, "
        "created_at) VALUES (?, ?, ?, ?, ?, '[]', ?, ?, ?, ?, ?, ?, 'event-v1', ?)"
    )
    try:
        with pytest.raises(Exception):
            # secret subjects are never allowed into behaviour evidence.
            with db.transaction() as conn:
                conn.execute(
                    base,
                    (
                        "123e4567-e89b-42d3-a456-426614174000",
                        "action-1",
                        "search",
                        "retrieve",
                        "unknown",
                        "a" * 64,
                        now,
                        now,
                        "secret",
                        "local_only",
                        None,
                        now,
                    ),
                )
        with pytest.raises(Exception):
            # query_text forces private + local_only.
            with db.transaction() as conn:
                conn.execute(
                    base,
                    (
                        "123e4567-e89b-42d3-a456-426614174000",
                        "action-2",
                        "search",
                        "retrieve",
                        "unknown",
                        "a" * 64,
                        now,
                        now,
                        "normal",
                        "cloud_allowed",
                        "secret query",
                        now,
                    ),
                )
        with pytest.raises(Exception):
            # an unfolded duplicate must not claim is_counted=0.
            with db.transaction() as conn:
                conn.execute(
                    "INSERT INTO memory_events(id, action_id, event_type, "
                    "intent, subject_type, subject_json, subject_hash, "
                    "occurred_at, captured_at, is_counted, security_level, "
                    "cloud_policy, algorithm_version, created_at) VALUES "
                    "(?, ?, 'search', 'retrieve', 'unknown', '[]', ?, ?, ?, 0, "
                    "'normal', 'local_only', 'event-v1', ?)",
                    (
                        "123e4567-e89b-42d3-a456-426614174001",
                        "action-3",
                        "b" * 64,
                        now,
                        now,
                        now,
                    ),
                )
    finally:
        db.close()


def test_snapshot_read_is_a_consistent_snapshot(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            conn.execute(
                "INSERT INTO app_metadata(key, value) VALUES ('a', '1')"
            )
        with db.snapshot_read() as snapshot:
            before = snapshot.execute(
                "SELECT COUNT(*) FROM app_metadata"
            ).fetchone()[0]
            with db.transaction() as conn:
                conn.execute(
                    "INSERT INTO app_metadata(key, value) VALUES ('b', '2')"
                )
            after = snapshot.execute(
                "SELECT COUNT(*) FROM app_metadata"
            ).fetchone()[0]
            assert after == before
        with db.read() as conn:
            assert conn.execute(
                "SELECT COUNT(*) FROM app_metadata"
            ).fetchone()[0] == before + 1
    finally:
        db.close()


def test_snapshot_read_is_read_only(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with pytest.raises(Exception):
            with db.snapshot_read() as snapshot:
                snapshot.execute(
                    "INSERT INTO app_metadata(key, value) VALUES ('x', '1')"
                )
    finally:
        db.close()


# ---------------------------------------------------------------------------
# Settings
# ---------------------------------------------------------------------------


def test_default_memory_settings_are_safe(tmp_path) -> None:
    settings = MemorySettings()
    assert settings.demand_collection_enabled is False
    assert settings.store_query_text is False
    assert settings.event_retention_days == 180
    assert settings.high_frequency.window_days == 30
    assert settings.max_context_entries == 6
    assert settings.max_context_chars == 2000
    assert settings.time_zone == "system"
    assert settings.settings_hash.startswith("sha256:")

    db = Database(tmp_path / "db.sqlite")
    try:
        with db.read() as conn:
            assert load_memory_settings(conn) == MemorySettings()
    finally:
        db.close()


def test_settings_roundtrip_and_revision_bump(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            save_memory_settings(conn, MemorySettings())
            loaded = load_memory_settings(conn)
            assert loaded == MemorySettings()

            updated = merge_memory_settings(
                loaded, {"demand_collection_enabled": True}
            )
            assert updated.demand_collection_enabled is True
            assert updated.settings_revision == 2
            assert updated.settings_hash != loaded.settings_hash
            save_memory_settings(conn, updated)

            again = load_memory_settings(conn)
            assert again == updated
    finally:
        db.close()


def test_settings_validation_rejects_unknown_and_invalid() -> None:
    with pytest.raises(ValidationError):
        MemorySettings().with_patch({"nope": 1})
    with pytest.raises(ValidationError):
        MemorySettings().with_patch({})
    with pytest.raises(ValidationError):
        MemorySettings().with_patch({"burst_seconds": 0})
    with pytest.raises(ValidationError):
        MemorySettings().with_patch({"high_frequency": {"window_days": 14}})
    with pytest.raises(ValidationError):
        MemorySettings().with_patch({"time_zone": "Mars/Olympus"})
    # an unknown key inside the nested object is rejected too
    with pytest.raises(ValidationError):
        MemorySettings().with_patch({"high_frequency": {"min_count": 2, "x": 1}})


def test_settings_hash_is_stable_and_semantic() -> None:
    first = MemorySettings()
    second = MemorySettings()
    assert first.settings_hash == second.settings_hash
    changed = merge_memory_settings(first, {"half_life_days": 14})
    assert changed.settings_hash != first.settings_hash


# ---------------------------------------------------------------------------
# Canonical subjects and refs
# ---------------------------------------------------------------------------


def test_subject_normalisation_is_order_insensitive() -> None:
    one = normalize_subject_filters(
        [
            {"type": "category", "value": "contract"},
            {"type": "tag", "value": "work"},
        ]
    )
    two = normalize_subject_filters(
        [
            {"type": "tag", "value": "work"},
            {"type": "category", "value": "contract"},
            {"type": "tag", "value": "work"},
        ]
    )
    assert one == two
    assert subject_json(one) == subject_json(two)
    assert subject_hash(one) == subject_hash(two)
    assert subject_json(one) == (
        '[{"type":"category","value":"contract"},{"type":"tag","value":"work"}]'
    )


def test_subject_filters_reject_free_text_and_inferred_types() -> None:
    with pytest.raises(ValidationError):
        normalize_subject_filters([{"type": "unknown", "value": "x"}])
    with pytest.raises(ValidationError):
        normalize_subject_filters([{"type": "tag", "value": "  "}])
    with pytest.raises(ValidationError):
        normalize_subject_filters([{"type": "tag"}])
    with pytest.raises(ValidationError):
        normalize_subject_filters([{"type": "tag", "value": "x"}] * 9)


def test_derive_subject_rules() -> None:
    assert derive_subject("search")[0] == "unknown"
    assert derive_subject("ask")[0] == "unknown"
    assert derive_subject("capture")[0] == "global"
    subject_type, subject_id, encoded, digest = derive_subject(
        "search",
        [
            {"type": "tag", "value": "work"},
            {"type": "category", "value": "contract"},
        ],
    )
    assert subject_type == "category"
    assert subject_id == "contract"
    assert encoded == (
        '[{"type":"category","value":"contract"},{"type":"tag","value":"work"}]'
    )
    assert len(digest) == 64


def test_intent_classification_is_deterministic() -> None:
    assert classify_intent("search") is MemoryIntent.RETRIEVE
    assert classify_intent("update") is MemoryIntent.ORGANIZE
    assert classify_intent("export") is MemoryIntent.EXPORT
    assert classify_intent("ask", explicit="summarize") is MemoryIntent.SUMMARIZE
    with pytest.raises(ValidationError):
        classify_intent(MemoryEventType.OPEN, explicit="guess")


def test_entry_content_hash_is_semantic() -> None:
    base = dict(
        kind="note",
        title="Project alpha",
        content="Ship the migration",
        intent=None,
        subject="[]",
    )
    assert entry_content_hash(**base) == entry_content_hash(**base)
    assert entry_content_hash(**base) != entry_content_hash(
        **{**base, "content": "Ship the migration next week"}
    )


def test_memory_ref_roundtrip_and_rejection() -> None:
    ref = encode_ref(
        entry_id="123e4567-e89b-42d3-a456-426614174000",
        revision=3,
        content_hash="a" * 64,
        algorithm_version="entry-v1",
    )
    assert ref.startswith("iwmem1.")
    decoded = decode_ref(ref)
    assert decoded.entry_id == "123e4567-e89b-42d3-a456-426614174000"
    assert decoded.revision == 3
    assert decoded.content_hash == "a" * 64
    assert decoded.algorithm_version == "entry-v1"
    with pytest.raises(MemoryInvalidRefError):
        decode_ref("iwmem2.abc")
    with pytest.raises(MemoryInvalidRefError):
        decode_ref("iwmem1.not-base64!!")
    tampered = ref[:-2] + ("AA" if not ref.endswith("AA") else "BB")
    with pytest.raises(MemoryInvalidRefError):
        decode_ref(tampered)


def test_coverage_block_is_stable() -> None:
    payload = coverage(
        state="partial",
        unknown_count=2,
        stale=True,
        reasons=[{"code": "stale_check", "count": 2}],
    )
    assert payload == {
        "state": "partial",
        "unknown_count": 2,
        "stale": True,
        "reasons": [{"code": "stale_check", "count": 2}],
    }
    with pytest.raises(ValidationError):
        coverage(reasons=[{"code": "not a code", "count": 1}])


# ---------------------------------------------------------------------------
# Time zones and windows
# ---------------------------------------------------------------------------


def test_window_uses_local_calendar_days() -> None:
    zone = resolve_time_zone("Asia/Shanghai")
    as_of = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
    start, end = window_bounds(as_of, 30, zone)
    assert end == as_of
    assert start == datetime(2026, 10, 28, 12, 0, tzinfo=UTC)
    assert end - start == timedelta(days=30)


def test_window_across_dst_end_is_twenty_five_hours() -> None:
    zone = resolve_time_zone("America/New_York")
    # 2026-11-01T12:00Z is 07:00 EST after the transition; one local day
    # earlier is 07:00 EDT, so the window holds 25 real hours.
    as_of = datetime(2026, 11, 1, 12, 0, tzinfo=UTC)
    start, end = window_bounds(as_of, 1, zone)
    assert end - start == timedelta(hours=25)
    assert start == datetime(2026, 10, 31, 11, 0, tzinfo=UTC)


def test_nonexistent_and_ambiguous_local_times() -> None:
    zone = resolve_time_zone("Europe/Berlin")
    # 02:30 local does not exist on 2026-03-29 (DST start); it shifts forward
    # to the first existing local time.
    gap = local_to_utc(datetime(2026, 3, 29, 2, 30), zone)
    assert gap == datetime(2026, 3, 29, 1, 0, tzinfo=UTC)
    # 02:30 local is ambiguous on 2026-10-25 (DST end); the earlier instant wins.
    overlap = local_to_utc(datetime(2026, 10, 25, 2, 30), zone)
    assert overlap == datetime(2026, 10, 25, 0, 30, tzinfo=UTC)


def test_builtin_rule_zones_mirror_iana_when_tzdata_is_absent(monkeypatch) -> None:
    from infoworld.memory import timezones as tz_module

    monkeypatch.setattr(tz_module, "_try_zoneinfo", lambda name: None)
    zone = resolve_time_zone("Europe/Berlin")
    # DST start: gap resolves forward.
    assert local_to_utc(datetime(2026, 3, 29, 2, 30), zone) == datetime(
        2026, 3, 29, 1, 0, tzinfo=UTC
    )
    # DST end: overlap resolves to the earlier instant.
    assert local_to_utc(datetime(2026, 10, 25, 2, 30), zone) == datetime(
        2026, 10, 25, 0, 30, tzinfo=UTC
    )
    # The US rule keeps a 25-hour local day across the fall transition.
    us = resolve_time_zone("America/New_York")
    start, end = window_bounds(datetime(2026, 11, 1, 12, tzinfo=UTC), 1, us)
    assert end - start == timedelta(hours=25)
    assert start == datetime(2026, 10, 31, 11, tzinfo=UTC)


def test_unknown_time_zone_is_a_stable_error() -> None:
    with pytest.raises(ValidationError) as caught:
        resolve_time_zone("Nowhere/Special")
    assert caught.value.code == "memory_invalid_query"


def test_system_time_zone_resolves_to_a_named_zone(monkeypatch) -> None:
    monkeypatch.setenv("INFOWORLD_TIME_ZONE", "Asia/Shanghai")
    zone = resolve_time_zone("system")
    assert zone.name == "Asia/Shanghai"
    monkeypatch.delenv("INFOWORLD_TIME_ZONE", raising=False)
    monkeypatch.delenv("TZ", raising=False)
    fallback = resolve_time_zone("system")
    assert fallback.name.startswith("UTC")


# ---------------------------------------------------------------------------
# Outbox and checkpoints
# ---------------------------------------------------------------------------


def test_outbox_append_is_idempotent_and_ordered(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    outbox = MemoryOutbox()
    try:
        with db.transaction() as conn:
            first = outbox.append(
                conn,
                aggregate_type="item",
                aggregate_id="item-1",
                operation="upsert",
                payload={"revision": 1},
                watermark={"item_revision": 1},
            )
            duplicate = outbox.append(
                conn,
                aggregate_type="item",
                aggregate_id="item-1",
                operation="upsert",
                payload={"revision": 1},
                watermark={"item_revision": 1},
            )
            second = outbox.append(
                conn,
                aggregate_type="item",
                aggregate_id="item-1",
                operation="upsert",
                payload={"revision": 2},
                watermark={"item_revision": 2},
            )
        assert first == 1
        assert duplicate is None
        assert second == 2

        with db.read() as conn:
            pending = outbox.pending(conn)
            assert [row.sequence for row in pending] == [1, 2]
            assert outbox.stats(conn)["head_sequence"] == 2
            assert outbox.lag(conn, PROJECTION_DEMANDS) == 2

        with db.transaction() as conn:
            outbox.mark_done(
                conn, 1, projections=(PROJECTION_DEMANDS,), now=None
            )
        with db.read() as conn:
            assert outbox.checkpoint(conn, PROJECTION_DEMANDS) == 1
            assert outbox.lag(conn, PROJECTION_DEMANDS) == 1
            assert [row.sequence for row in outbox.pending(conn)] == [2]
    finally:
        db.close()


def test_outbox_failure_paths(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    outbox = MemoryOutbox()
    try:
        with db.transaction() as conn:
            outbox.ensure_checkpoints(conn)
            assert outbox.checkpoint(conn, PROJECTION_DEMANDS) == 0
            sequence = outbox.append(
                conn,
                aggregate_type="memory_settings",
                aggregate_id="memory_settings",
                operation="update",
                payload={"settings_revision": 2},
            )
            assert sequence == 1
            outbox.mark_failed(
                conn,
                sequence,
                error_code="projection_failed",
                retry_after_seconds=30,
                now=datetime(2026, 11, 27, tzinfo=UTC),
            )
            row = outbox.get(conn, sequence)
            assert row is not None
            assert row.status == "pending"
            assert row.last_error_code == "projection_failed"
            outbox.mark_failed(
                conn, sequence, error_code="projection_failed"
            )
            assert outbox.get(conn, sequence).status == "failed"
    finally:
        db.close()


# ---------------------------------------------------------------------------
# Audit and suppressions
# ---------------------------------------------------------------------------


def test_audit_drops_sensitive_detail_keys(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            record_audit(
                conn,
                operation="entry_forget",
                actor="desktop",
                target_kind="memory_entry",
                target_id="123e4567-e89b-42d3-a456-426614174000",
                details={
                    "action_id": "action-1",
                    "entry_revision": 3,
                    "query_text": "secret search",
                    "content": "forgotten content",
                    "path": "C:/private/file.txt",
                    "ref": "iwmem1.xxx",
                },
            )
        with db.read() as conn:
            entries = list_memory_audit(conn)
        assert len(entries) == 1
        details = entries[0]["details"]
        assert details == {"action_id": "action-1", "entry_revision": 3}
    finally:
        db.close()


def test_audit_rejects_unknown_operation(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with pytest.raises(ValidationError):
            with db.transaction() as conn:
                record_audit(conn, operation="not_a_real_operation")
    finally:
        db.close()


def test_suppression_key_is_created_once_and_stable(tmp_path) -> None:
    first_key, first_id = load_or_create_suppression_key(tmp_path)
    second_key, second_id = load_or_create_suppression_key(tmp_path)
    assert first_key == second_key
    assert first_id == second_id
    assert len(first_key) == 32
    assert read_suppression_key(tmp_path) == (first_key, first_id)


def test_missing_suppression_key_fails_closed(tmp_path) -> None:
    with pytest.raises(MemorySuppressionKeyError):
        read_suppression_key(tmp_path)
    (tmp_path / "memory_suppression.key").write_text("not-hex", encoding="ascii")
    with pytest.raises(MemorySuppressionKeyError):
        load_or_create_suppression_key(tmp_path)


def test_suppression_signature_is_semantic_and_stored(tmp_path) -> None:
    signature, key_id, semantic_key = suppression_signature(
        tmp_path,
        kind="note",
        intent=None,
        subject_json="[]",
        semantic_text="Plan  the   trip",
    )
    again, _key_id, _semantic = suppression_signature(
        tmp_path,
        kind="note",
        intent=None,
        subject_json="[]",
        semantic_text="plan the trip",
    )
    assert signature == again
    assert semantic_key == semantic_key_hash(
        kind="note", intent=None, subject_json="[]", semantic_text="plan the trip"
    )
    different, _id, _semantic = suppression_signature(
        tmp_path,
        kind="note",
        intent=None,
        subject_json="[]",
        semantic_text="something else",
    )
    assert different != signature

    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            suppression_id = create_suppression(
                conn,
                signature=signature,
                key_id=key_id,
                reason_code="user_request",
                now=datetime(2026, 11, 27, tzinfo=UTC),
            )
            assert create_suppression(
                conn,
                signature=signature,
                key_id=key_id,
                reason_code="user_request",
                now=datetime(2026, 11, 27, tzinfo=UTC),
            ) == suppression_id
            assert suppression_exists(conn, signature) == (suppression_id, key_id)
        with db.transaction() as conn:
            released = delete_suppression(conn, suppression_id)
            assert released is not None
            assert released["suppression_id"] == suppression_id
            assert suppression_exists(conn, signature) is None
            assert delete_suppression(conn, suppression_id) is None
    finally:
        db.close()


def test_canonical_json_is_deterministic() -> None:
    assert canonical_json({"b": 1, "a": [2, 3]}) == '{"a":[2,3],"b":1}'
    assert canonical_json({"a": 1}) == canonical_json({"a": 1})
