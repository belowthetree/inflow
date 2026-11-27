"""Facade-level tests for ``MemoryService`` (integration across memory modules).

These run against a real temporary database and assert the public DTO contract,
audience guards, configuration gates, and cross-module transactions.
"""

from __future__ import annotations

from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import (
    MemoryConfirmationRequiredError,
    MemoryNotFoundError,
    MemorySuppressedError,
    SecurityViolationError,
    ValidationError,
)
from infoworld.memory.service import MemoryService
from infoworld.storage import Database, SCHEMA_VERSION

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)


@pytest.fixture()
def service(tmp_path):
    db = Database(tmp_path / "db.sqlite")
    memory = MemoryService(db, tmp_path, clock=lambda: NOW)
    try:
        yield memory
    finally:
        db.close()


def test_settings_defaults_and_update(service) -> None:
    payload = service.settings()
    assert payload["demand_collection_enabled"] is False
    assert payload["store_query_text"] is False
    assert payload["settings_revision"] == 1
    assert payload["settings_hash"].startswith("sha256:")
    assert payload["defaults"] is True
    assert payload["permission_epoch"] == 0

    updated = service.update_settings({"demand_collection_enabled": True})
    assert updated["demand_collection_enabled"] is True
    assert updated["settings_revision"] == 2
    assert updated["defaults"] is False

    with service.database.read() as conn:
        outbox = conn.execute(
            "SELECT COUNT(*) FROM memory_outbox WHERE aggregate_type = "
            "'memory_settings'"
        ).fetchone()[0]
        audits = [
            str(row["operation"])
            for row in conn.execute(
                "SELECT operation FROM memory_audit ORDER BY created_at"
            )
        ]
    assert outbox == 1
    assert "collection_enabled" in audits
    assert "settings_update" in audits


def test_record_event_is_gated_by_settings(service) -> None:
    assert (
        service.record_event(action_id="a1", event_type="search") is None
    )
    with service.database.read() as conn:
        assert conn.execute("SELECT COUNT(*) FROM memory_events").fetchone()[0] == 0

    service.update_settings({"demand_collection_enabled": True})
    event = service.record_event(
        action_id="a1",
        event_type="search",
        intent="retrieve",
        filters=[{"type": "tag", "value": "work"}],
        query_text="secret query",
    )
    assert event is not None
    assert event["action_id"] == "a1"
    assert event["subject_type"] == "tag"
    assert "query_text" not in event
    # store_query_text is still off, so the text never reaches the database.
    with service.database.read() as conn:
        assert (
            conn.execute(
                "SELECT query_text FROM memory_events WHERE action_id = 'a1'"
            ).fetchone()[0]
            is None
        )

    # A replay with the same normalised payload is idempotent.
    again = service.record_event(
        action_id="a1",
        event_type="search",
        intent="retrieve",
        filters=[{"type": "tag", "value": "work"}],
        query_text="secret query",
    )
    assert again is not None
    assert again["event_id"] == event["event_id"]


def test_upsert_feedback_find_read_roundtrip(service) -> None:
    created = service.upsert(
        kind="note",
        title="Project alpha",
        content="Ship the migration next week",
        subject=[{"type": "tag", "value": "work"}],
    )
    assert created["status"] == "active"
    assert created["revision"] == 1

    found = service.find(query="Project alpha")
    assert found["count"] == 1
    entry = found["entries"][0]
    assert entry["entry_id"] == created["entry_id"]

    read = service.read(found["entries"][0]["ref"])
    assert read["current"] is True
    assert "Ship the migration" in read["content"]

    updated = service.upsert(
        kind="note",
        title="Project alpha",
        content="Ship the migration today",
        entry_id=created["entry_id"],
        expected_revision=1,
    )
    assert updated["revision"] == 2
    old = service.read(read["ref"])
    assert old["current"] is False
    assert "next week" in old["content"]

    with pytest.raises(ValidationError):
        service.upsert(
            kind="note",
            title="Project alpha",
            content="no revision",
            entry_id=created["entry_id"],
        )


def test_preference_requires_confirmation(service) -> None:
    created = service.upsert(
        kind="preference", title="Short answers", content="Prefer bullets"
    )
    assert created["status"] == "candidate"
    context = service.context(question="how do you answer?")
    assert context["entries"] == []

    confirmed = service.feedback(
        entry_id=created["entry_id"],
        action="confirm",
        expected_revision=1,
    )
    assert confirmed["status"] == "active"
    assert confirmed["user_confirmed_at"] is not None

    context = service.context(question="how do you answer?")
    assert len(context["entries"]) == 1
    assert context["entries"][0]["entry_id"] == created["entry_id"]


def test_audience_cloud_requires_trusted_grant(service) -> None:
    with pytest.raises(SecurityViolationError) as caught:
        service.find(audience="cloud")
    assert caught.value.code == "memory_cloud_denied"


def test_overview_snapshot_never_silently_switches_to_live(service) -> None:
    bootstrap = service.overview(read_mode="snapshot")
    assert bootstrap["state"] == "bootstrap"
    assert bootstrap["snapshot_id"] is None
    assert bootstrap["coverage"]["state"] == "partial"
    assert {reason["code"] for reason in bootstrap["coverage"]["reasons"]} >= {
        "no_ready_snapshot"
    }

    live = service.overview(read_mode="live")
    assert live["read_mode"] == "live"
    assert live["composition"] is not None
    assert live["completeness"] is not None

    rebuilt = service.rebuild(mode="bootstrap")
    assert rebuilt["snapshot"] is not None
    ready = service.overview(read_mode="snapshot")
    assert ready["state"] == "ready"
    assert ready["snapshot_id"] == rebuilt["snapshot"]["snapshot_id"]
    assert ready["read_mode"] == "snapshot"


def test_composition_completeness_demands_payloads(service) -> None:
    composition = service.composition(dimension="primary_type")
    assert composition["dimension"] == "primary_type"
    assert "totals" in composition
    assert composition["coverage"]["state"] in {"full", "partial"}

    completeness = service.completeness(include_items=True)
    for key in (
        "units",
        "applicable_count",
        "known_success_rate",
        "complete",
        "complete_item_count",
        "eligible_item_count",
        "coverage",
    ):
        assert key in completeness

    demands = service.demands()
    assert "demands" in demands
    assert demands["windows"] == [7, 30, 90]


def test_forget_requires_token_and_writes_suppression(service) -> None:
    created = service.upsert(
        kind="note", title="Trip plan", content="Fly to Berlin in May"
    )
    with pytest.raises(MemoryConfirmationRequiredError):
        service.forget(
            entry_id=created["entry_id"],
            expected_revision=1,
            confirmation_token="not-a-real-token",
        )

    issued = service.request_confirmation(
        operation="memory_forget",
        target_id=created["entry_id"],
        expected_revision=1,
    )
    result = service.forget(
        entry_id=created["entry_id"],
        expected_revision=1,
        confirmation_token=issued["confirmation_token"],
    )
    assert result["suppression_id"]
    # A forgotten entry is no longer found and its ref is gone; a zero-hit
    # search is still a normal (non-error) result.
    assert service.find(query="Trip plan")["count"] == 0
    with service.database.read() as conn:
        row = conn.execute(
            "SELECT COUNT(*) FROM memory_entries WHERE id = ?",
            (created["entry_id"],),
        ).fetchone()
    assert row[0] == 0

    with pytest.raises(MemorySuppressedError):
        service.upsert(
            kind="note", title="Trip plan", content="Fly to Berlin in May"
        )


def test_status_and_audit_payloads(service) -> None:
    status = service.status()
    for key in (
        "schema_version",
        "settings",
        "collection",
        "outbox",
        "projections",
        "snapshots",
        "counts",
        "coverage",
        "algorithm_versions",
    ):
        assert key in status
    assert status["schema_version"] == SCHEMA_VERSION

    service.update_settings({"half_life_days": 14})
    audit = service.audit(limit=10)
    assert audit["count"] >= 1
    for entry in audit["entries"]:
        assert "query_text" not in entry["details"]
        assert "content" not in entry["details"]


def test_read_rejects_tampered_ref(service) -> None:
    created = service.upsert(kind="note", title="A", content="B")
    found = service.find(query="A")
    ref = found["entries"][0]["ref"]
    with pytest.raises(Exception):
        service.read(ref[:-3] + "AAA")
