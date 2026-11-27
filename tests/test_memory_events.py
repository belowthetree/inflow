"""Behaviour events: opt-in, action idempotency, bursts, privacy, retention."""

from __future__ import annotations

import json
from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import MemoryActionConflictError, ValidationError
from infoworld.domain.memory import (
    EVENT_ALGORITHM_VERSION,
    derive_subject,
)
from infoworld.memory.entry_store import EntryStore
from infoworld.memory.events import EventRequest, MemoryEventService
from infoworld.memory.permissions import observation_started_at
from infoworld.memory.settings import MemorySettings
from infoworld.memory.suppression_key import (
    SUPPRESSION_KEY_FILENAME,
    create_suppression,
    suppression_signature,
)
from infoworld.storage import Database

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
ENABLED = MemorySettings(demand_collection_enabled=True, time_zone="UTC")
DISABLED = MemorySettings()
FILTERS = [{"type": "category", "value": "contract"}]

QUERY = "contract renewals for next quarter"


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------
def _open_database(tmp_path):
    database = Database(tmp_path / "db.sqlite")
    service = MemoryEventService(database, tmp_path)
    return database, service


def _event(action_id: str = "action-1", event_type: str = "search", **overrides):
    values = {"action_id": action_id, "event_type": event_type}
    values.update(overrides)
    return EventRequest(**values)


def _record(
    database: Database,
    service: MemoryEventService,
    request: EventRequest,
    *,
    settings: MemorySettings = ENABLED,
    now: datetime = NOW,
):
    with database.transaction() as conn:
        return service.record(conn, request, settings=settings, now=now)


def _count(conn, table: str) -> int:
    row = conn.execute(f"SELECT COUNT(*) AS total FROM {table}").fetchone()
    return int(row["total"])


def _rows(conn):
    return conn.execute(
        "SELECT * FROM memory_events ORDER BY occurred_at, created_at"
    ).fetchall()


# ---------------------------------------------------------------------------
# Opt-in
# ---------------------------------------------------------------------------
def test_disabled_collection_writes_nothing(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        assert (
            _record(database, service, _event(), settings=DISABLED) is None
        )
        with database.read() as conn:
            assert _count(conn, "memory_events") == 0
            assert _count(conn, "memory_outbox") == 0
            assert observation_started_at(conn) is None
        # Disabled learning must not even need the local HMAC key.
        assert not (tmp_path / SUPPRESSION_KEY_FILENAME).exists()
        with database.read() as conn:
            assert service.find_by_action(conn, "action-1") is None
    finally:
        database.close()


def test_enabling_collection_only_records_events_after_it_is_enabled(
    tmp_path,
) -> None:
    database, service = _open_database(tmp_path)
    try:
        enable_at = NOW
        assert (
            _record(
                database,
                service,
                _event("before-1", occurred_at=enable_at - timedelta(days=3)),
                settings=DISABLED,
                now=enable_at - timedelta(days=3),
            )
            is None
        )
        recorded = _record(
            database,
            service,
            _event("after-1", occurred_at=enable_at),
            now=enable_at,
        )
        assert recorded is not None
        with database.read() as conn:
            rows = _rows(conn)
            assert [row["action_id"] for row in rows] == ["after-1"]
            assert observation_started_at(conn) == enable_at
    finally:
        database.close()


# ---------------------------------------------------------------------------
# action_id idempotency
# ---------------------------------------------------------------------------
def test_action_replay_returns_original_and_never_refreshes_times(
    tmp_path,
) -> None:
    database, service = _open_database(tmp_path)
    try:
        request = _event(
            "action-1",
            session_id="session-1",
            filters=FILTERS,
            query_text=QUERY,
        )
        first = _record(database, service, request)
        assert first is not None
        with database.read() as conn:
            before = _rows(conn)[0]
            captured_before = before["captured_at"]
            occurred_before = before["occurred_at"]

        # A retry that omits occurred_at is still the same payload: the entry
        # point does not know the instant the first attempt defaulted to.
        retry = _record(
            database,
            service,
            _event(
                "action-1",
                session_id="session-1",
                filters=FILTERS,
                query_text=QUERY,
            ),
            now=NOW + timedelta(minutes=10),
        )
        assert retry == first
        with database.read() as conn:
            rows = _rows(conn)
            assert len(rows) == 1
            assert rows[0]["captured_at"] == captured_before
            assert rows[0]["occurred_at"] == occurred_before
            assert _count(conn, "memory_outbox") == 1
    finally:
        database.close()


def test_action_replay_with_different_payload_conflicts(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        first = _record(
            database,
            service,
            _event("action-1", session_id="session-1", filters=FILTERS),
        )
        assert first is not None
        for conflicting in (
            _event(
                "action-1",
                session_id="session-1",
                filters=[{"type": "tag", "value": "invoice"}],
            ),
            _event(
                "action-1",
                session_id="session-1",
                filters=FILTERS,
                occurred_at=NOW - timedelta(minutes=5),
            ),
            _event("action-1", event_type="ask", filters=FILTERS),
        ):
            with pytest.raises(MemoryActionConflictError) as captured:
                _record(database, service, conflicting)
            assert captured.value.code == "memory_action_conflict"
            assert captured.value.details["action_id"] == "action-1"
        with database.read() as conn:
            assert _count(conn, "memory_events") == 1
    finally:
        database.close()


# ---------------------------------------------------------------------------
# Burst folding
# ---------------------------------------------------------------------------
def test_burst_inside_session_is_folded_and_linked(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        first = _record(
            database,
            service,
            _event(
                "action-1",
                session_id="session-1",
                filters=FILTERS,
                query_text=QUERY,
            ),
        )
        duplicate = _record(
            database,
            service,
            _event(
                "action-2",
                session_id="session-1",
                filters=FILTERS,
                query_text=QUERY,
            ),
            now=NOW + timedelta(seconds=30),
        )
        assert first is not None and duplicate is not None
        assert duplicate["is_counted"] is False
        assert duplicate["duplicate_of_event_id"] == first["event_id"]
        # A repeat inside 60s of the previous repetition keeps folding: a burst
        # chain collapses even when the individual gaps stay below the window.
        chained = _record(
            database,
            service,
            _event(
                "action-3",
                session_id="session-1",
                filters=FILTERS,
                query_text=QUERY,
            ),
            now=NOW + timedelta(seconds=59),
        )
        assert chained is not None
        assert chained["is_counted"] is False
        # Once the cadence slows below the burst window it is new behaviour.
        later = _record(
            database,
            service,
            _event(
                "action-4",
                session_id="session-1",
                filters=FILTERS,
                query_text=QUERY,
            ),
            now=NOW + timedelta(seconds=120),
        )
        assert later is not None
        assert later["is_counted"] is True
        assert later["duplicate_of_event_id"] is None
        # Same question in a different session is genuinely new behaviour.
        other_session = _record(
            database,
            service,
            _event(
                "action-5",
                session_id="session-2",
                filters=FILTERS,
                query_text=QUERY,
            ),
            now=NOW + timedelta(seconds=130),
        )
        assert other_session is not None
        assert other_session["is_counted"] is True
    finally:
        database.close()


def test_burst_fingerprint_separates_real_queries(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        first = _record(
            database,
            service,
            _event(
                "action-1",
                session_id="session-1",
                filters=FILTERS,
                query_text=QUERY,
            ),
        )
        different = _record(
            database,
            service,
            _event(
                "action-2",
                session_id="session-1",
                filters=FILTERS,
                query_text="latest invoices awaiting approval",
            ),
            now=NOW + timedelta(seconds=20),
        )
        assert first is not None and different is not None
        assert different["is_counted"] is True
        assert different["duplicate_of_event_id"] is None

        fingerprint_a = service.burst_fingerprint(
            event_type="search",
            intent="retrieve",
            subject_json=derive_subject("search", FILTERS)[2],
            query_text=QUERY,
        )
        fingerprint_b = service.burst_fingerprint(
            event_type="search",
            intent="retrieve",
            subject_json=derive_subject("search", FILTERS)[2],
            query_text="  contract   renewals for next quarter ",
        )
        fingerprint_c = service.burst_fingerprint(
            event_type="search",
            intent="retrieve",
            subject_json=derive_subject("search", FILTERS)[2],
            query_text="latest invoices awaiting approval",
        )
        assert fingerprint_a == fingerprint_b
        assert fingerprint_a != fingerprint_c
        assert len(fingerprint_a) == 64
    finally:
        database.close()


def test_null_session_never_folds(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        first = _record(
            database, service, _event("action-1", filters=FILTERS, query_text=QUERY)
        )
        second = _record(
            database,
            service,
            _event("action-2", filters=FILTERS, query_text=QUERY),
            now=NOW + timedelta(seconds=10),
        )
        assert first is not None and second is not None
        assert first["session_id"] is None
        assert second["session_id"] is None
        assert second["is_counted"] is True
        assert second["duplicate_of_event_id"] is None
        # A session-less event has no burst fingerprint to fold with.
        with database.read() as conn:
            fingerprints = [
                row["burst_fingerprint"] for row in _rows(conn)
            ]
        assert fingerprints == [None, None]
    finally:
        database.close()


# ---------------------------------------------------------------------------
# Promotion eligibility
# ---------------------------------------------------------------------------
def test_open_is_never_promotion_eligible(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        opened = _record(
            database,
            service,
            _event("action-1", event_type="open", promotion_eligible=True),
        )
        assert opened is not None
        assert opened["promotion_eligible"] is False
        searched = _record(database, service, _event("action-2"))
        assert searched is not None
        assert searched["promotion_eligible"] is True
        opted_out = _record(
            database,
            service,
            _event("action-3", promotion_eligible=False),
        )
        assert opted_out is not None
        assert opted_out["promotion_eligible"] is False
    finally:
        database.close()


# ---------------------------------------------------------------------------
# Query text privacy
# ---------------------------------------------------------------------------
def test_query_text_is_dropped_by_default(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        dto = _record(
            database,
            service,
            _event("action-1", session_id="session-1", query_text=QUERY),
        )
        assert dto is not None
        assert "query_text" not in dto
        assert QUERY not in json.dumps(dto)
        with database.read() as conn:
            row = _rows(conn)[0]
            assert row["query_text"] is None
            assert row["security_level"] == "normal"
            assert row["cloud_policy"] == "local_only"
    finally:
        database.close()


def test_stored_query_text_is_private_and_never_returned(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    settings = MemorySettings(
        demand_collection_enabled=True,
        store_query_text=True,
        time_zone="UTC",
    )
    try:
        dto = _record(
            database,
            service,
            _event(
                "action-1",
                session_id="session-1",
                filters=FILTERS,
                query_text=QUERY,
                security_level="normal",
                cloud_policy="cloud_allowed",
            ),
            settings=settings,
        )
        assert dto is not None
        with database.read() as conn:
            row = _rows(conn)[0]
            assert row["query_text"] == QUERY
            assert row["security_level"] == "private"
            assert row["cloud_policy"] == "local_only"

        stored_dto = None
        listing: list[dict] = []
        with database.read() as conn:
            stored_dto = service.find_by_action(conn, "action-1")
            listing = service.list_events(conn)
        for payload in (dto, stored_dto, listing[0]):
            assert payload is not None
            assert "query_text" not in payload
            assert QUERY not in json.dumps(payload)
    finally:
        database.close()


def test_secret_events_are_refused(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        with pytest.raises(ValidationError) as captured:
            _record(
                database,
                service,
                _event("action-1", filters=FILTERS, security_level="secret"),
            )
        assert captured.value.code == "memory_invalid_query"
        with database.read() as conn:
            assert _count(conn, "memory_events") == 0
            assert _count(conn, "memory_outbox") == 0
    finally:
        database.close()


# ---------------------------------------------------------------------------
# Transactionality
# ---------------------------------------------------------------------------
def test_event_and_outbox_are_written_in_one_transaction(tmp_path) -> None:
    database, service = _open_database(tmp_path)

    class _Boom(RuntimeError):
        pass

    try:
        with pytest.raises(_Boom):
            with database.transaction() as conn:
                service.record(
                    conn, _event("action-1"), settings=ENABLED, now=NOW
                )
                raise _Boom()
        with database.read() as conn:
            assert _count(conn, "memory_events") == 0
            assert _count(conn, "memory_outbox") == 0
            assert observation_started_at(conn) is None

        recorded = _record(database, service, _event("action-2"))
        assert recorded is not None
        with database.read() as conn:
            outbox = conn.execute("SELECT * FROM memory_outbox").fetchall()
            assert len(outbox) == 1
            assert outbox[0]["aggregate_type"] == "memory_event"
            assert outbox[0]["operation"] == "recorded"
            watermark = json.loads(outbox[0]["watermark_json"])
            assert watermark["event_id"] == recorded["event_id"]
            assert watermark["occurred_at"] == recorded["occurred_at"]
    finally:
        database.close()


# ---------------------------------------------------------------------------
# Reads
# ---------------------------------------------------------------------------
def test_list_events_filters_and_window(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        _record(
            database,
            service,
            _event(
                "action-1",
                session_id="session-1",
                filters=FILTERS,
                occurred_at=NOW - timedelta(days=2),
            ),
            now=NOW - timedelta(days=2),
        )
        _record(
            database,
            service,
            _event(
                "action-2",
                session_id="session-2",
                filters=[{"type": "tag", "value": "invoice"}],
                occurred_at=NOW - timedelta(days=1),
            ),
            now=NOW - timedelta(days=1),
        )
        with database.read() as conn:
            subject_hash = derive_subject("search", FILTERS)[3]
            everything = service.list_events(conn)
            assert [event["action_id"] for event in everything] == [
                "action-2",
                "action-1",
            ]
            filtered = service.list_events(conn, intent="retrieve")
            assert len(filtered) == 2
            by_subject = service.list_events(conn, subject_hash=subject_hash)
            assert [event["action_id"] for event in by_subject] == ["action-1"]
            by_session = service.list_events(conn, session_id="session-2")
            assert [event["action_id"] for event in by_session] == ["action-2"]
            inside = service.list_events(
                conn,
                from_time=NOW - timedelta(days=1),
                to_time=NOW,
            )
            assert [event["action_id"] for event in inside] == ["action-2"]
            assert (
                service.list_events(
                    conn, from_time=NOW, to_time=NOW + timedelta(days=1)
                )
                == []
            )
            assert len(service.list_events(conn, limit=1)) == 1
            assert "query_text" not in everything[0]
    finally:
        database.close()


# ---------------------------------------------------------------------------
# Retention
# ---------------------------------------------------------------------------
def test_cleanup_only_removes_expired_events(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        _record(
            database,
            service,
            _event("old-1", filters=FILTERS),
            now=NOW - timedelta(days=200),
        )
        _record(
            database,
            service,
            _event("fresh-1", filters=FILTERS),
            now=NOW - timedelta(days=10),
        )
        with database.transaction() as conn:
            EntryStore().create(
                conn,
                kind="note",
                title="keep me",
                content="unrelated note",
                status="active",
                origin="user",
                is_derived=False,
                actor="user",
                reason="create",
                now=NOW,
            )
            subject_json = derive_subject("search", FILTERS)[2]
            signature, key_id, _semantic = suppression_signature(
                tmp_path,
                kind="demand",
                intent="retrieve",
                subject_json=subject_json,
                semantic_text=f"demand retrieve {subject_json}",
            )
            suppression_id = create_suppression(
                conn,
                signature=signature,
                key_id=key_id,
                reason_code="forget",
                now=NOW,
            )
        with database.transaction() as conn:
            removed = service.cleanup(
                conn,
                settings=MemorySettings(
                    demand_collection_enabled=True,
                    event_retention_days=180,
                    time_zone="UTC",
                ),
                now=NOW,
            )
        assert removed == 1
        with database.read() as conn:
            assert [row["action_id"] for row in _rows(conn)] == ["fresh-1"]
            assert _count(conn, "memory_entries") == 1
            assert _count(conn, "memory_suppressions") == 1
            assert (
                conn.execute(
                    "SELECT id FROM memory_suppressions WHERE id = ?",
                    (suppression_id,),
                ).fetchone()
                is not None
            )
    finally:
        database.close()


def test_event_algorithm_version_is_recorded(tmp_path) -> None:
    database, service = _open_database(tmp_path)
    try:
        dto = _record(database, service, _event("action-1"))
        assert dto is not None
        assert dto["algorithm_version"] == EVENT_ALGORITHM_VERSION
        assert dto["subject_type"] == "unknown"
        assert dto["subject"] == []
    finally:
        database.close()
