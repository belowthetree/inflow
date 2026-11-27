"""Automatic Agent context: six eligibility rules, budgets, and suppression."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.memory import CONTEXT_ALGORITHM_VERSION
from infoworld.memory.confirmations import ConfirmationService
from infoworld.memory.context import MAX_EXCERPT_CHARS, ContextBuilder
from infoworld.memory.entries import EntryService
from infoworld.memory.entry_store import EntryStore
from infoworld.memory.settings import MemorySettings
from infoworld.storage import Database

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
SETTINGS = MemorySettings()


@pytest.fixture()
def env(tmp_path):
    db = Database(tmp_path / "db.sqlite")
    service = EntryService(db, tmp_path)
    try:
        yield db, service, tmp_path
    finally:
        db.close()


def _create(service, db, *, now=NOW, **overrides):
    values = {
        "kind": "note",
        "title": "User note",
        "content": "a trusted assertion",
        "status": "active",
        "now": now,
    }
    values.update(overrides)
    with db.transaction() as conn:
        return service.create(conn, **values)


def _feedback(service, db, entry, action, *, revision, now=NOW):
    with db.transaction() as conn:
        return service.feedback(
            conn,
            entry_id=entry["entry_id"],
            action=action,
            expected_revision=revision,
            now=now,
        )


def _derived(
    db,
    *,
    now=NOW,
    status="active",
    evidence_state="supported",
    intent="retrieve",
    subject=(),
    title="Derived demand",
):
    with db.transaction() as conn:
        return EntryStore().create(
            conn,
            kind="demand",
            title=title,
            content="deterministically promoted demand",
            status=status,
            origin="rule",
            is_derived=True,
            intent=intent,
            subject=list(subject),
            evidence_state=evidence_state,
            actor="rule",
            reason="promote",
            now=now,
        )


def _forget_note(service, db, entry, *, revision=1, now=NOW):
    with db.transaction() as conn:
        issued = ConfirmationService().issue(
            conn,
            operation="memory_forget",
            target_kind="memory_entry",
            target_id=entry["entry_id"],
            expected_revision=revision,
            audience="local",
            now=now,
        )
    with db.transaction() as conn:
        return service.forget(
            conn,
            entry_id=entry["entry_id"],
            expected_revision=revision,
            now=now + timedelta(seconds=1),
            confirmation={"token": issued["confirmation_token"]},
        )


def _build(db, *, builder=None, now=NOW, **params):
    values = {"settings": SETTINGS, "now": now}
    values.update(params)
    with db.read() as conn:
        return (builder or ContextBuilder()).build(conn, **values)


def _ids(payload):
    return [entry["entry_id"] for entry in payload["entries"]]


# ----------------------------------------------------------------------
# Six eligibility conditions
# ----------------------------------------------------------------------
def test_context_injects_only_eligible_entries(env) -> None:
    db, service, _ = env
    trusted_note = _create(service, db, title="User note", now=NOW)
    candidate = _create(
        service, db, status="candidate", title="Candidate note", now=NOW
    )
    preference = _create(
        service,
        db,
        kind="preference",
        status="candidate",
        title="Preference",
        now=NOW,
    )
    confirmed = _feedback(service, db, preference, "confirm", revision=1)
    stale_preference = _create(
        service,
        db,
        kind="preference",
        status="candidate",
        title="Edited preference",
        now=NOW,
    )
    _feedback(service, db, stale_preference, "confirm", revision=1)
    with db.transaction() as conn:
        unconfirmed = service.update(
            conn,
            entry_id=stale_preference["entry_id"],
            expected_revision=2,
            content="edited after confirmation",
            now=NOW + timedelta(seconds=1),
        )
    assert unconfirmed["status"] == "active"
    assert unconfirmed["user_confirmed_at"] is None
    rejected = _create(service, db, title="Rejected note", now=NOW)
    _feedback(service, db, rejected, "reject", revision=1)
    derived_supported = _derived(
        db, now=NOW, subject=[{"type": "tag", "value": "work"}]
    )
    derived_missing = _derived(
        db, now=NOW, status="active", evidence_state="missing", title="Unbacked demand"
    )
    derived_stale = _derived(db, now=NOW, evidence_state="stale", title="Stale demand")
    private_note = _create(
        service, db, title="Private note", security_level="private", now=NOW
    )
    cloud_note = _create(
        service,
        db,
        title="Cloud note",
        cloud_policy="cloud_allowed",
        now=NOW,
    )

    local = _build(db)
    included = set(_ids(local))
    assert trusted_note["entry_id"] in included
    assert confirmed["entry_id"] in included
    assert derived_supported.id in included
    assert private_note["entry_id"] in included
    assert cloud_note["entry_id"] in included
    assert candidate["entry_id"] not in included
    assert stale_preference["entry_id"] not in included
    assert rejected["entry_id"] not in included
    assert derived_missing.id not in included
    assert derived_stale.id not in included
    assert local["audience"] == "local"
    assert local["algorithm_version"] == CONTEXT_ALGORITHM_VERSION

    cloud = _build(db, audience="cloud")
    cloud_ids = set(_ids(cloud))
    assert cloud_note["entry_id"] in cloud_ids
    assert private_note["entry_id"] not in cloud_ids
    assert trusted_note["entry_id"] not in cloud_ids
    assert cloud["audience"] == "cloud"

    # Structural relevance: an intent-scoped build drops non-matching derived
    # entries, and a subject-scoped build drops unrelated concrete subjects.
    narrowed = _build(db, intent="summarize")
    assert derived_supported.id not in set(_ids(narrowed))
    subject_scoped = _build(db, subject=[{"type": "tag", "value": "home"}])
    assert derived_supported.id not in set(_ids(subject_scoped))

    # The emitted ref is a real, readable ref.
    ref = next(
        entry["ref"]
        for entry in local["entries"]
        if entry["entry_id"] == trusted_note["entry_id"]
    )
    with db.read() as conn:
        read = service.read(
            conn, ref=ref, settings=SETTINGS, now=NOW
        )
    assert read["current"] is True
    assert read["entry"]["title"] == "User note"
    assert read["content"] == "a trusted assertion"


def test_context_orders_pinned_and_confirmed_first(env) -> None:
    db, service, _ = env
    plain = _create(service, db, title="Plain note", now=NOW)
    preference = _create(
        service,
        db,
        kind="preference",
        status="candidate",
        title="Confirmed preference",
        now=NOW + timedelta(seconds=1),
    )
    confirmed = _feedback(
        service, db, preference, "confirm", revision=1, now=NOW + timedelta(seconds=2)
    )
    pinned = _create(
        service, db, title="Pinned note", now=NOW + timedelta(seconds=3)
    )
    _feedback(
        service, db, pinned, "pin", revision=1, now=NOW + timedelta(seconds=4)
    )
    payload = _build(db, now=NOW + timedelta(seconds=5))
    assert _ids(payload) == [
        pinned["entry_id"],
        confirmed["entry_id"],
        plain["entry_id"],
    ]
    assert payload["entries"][0]["pinned"] is True
    assert payload["entries"][1]["user_confirmed"] is True
    assert payload["entries"][2]["user_confirmed"] is False
    assert payload["truncated"] is False


# ----------------------------------------------------------------------
# Budgets
# ----------------------------------------------------------------------
def test_context_budget_defaults_and_tightening(env) -> None:
    db, service, _ = env
    created = []
    for index in range(8):
        created.append(
            _create(
                service,
                db,
                title=f"Note {index}",
                content="x" * 300,
                now=NOW + timedelta(seconds=index),
            )
        )
    default = _build(db, now=NOW + timedelta(seconds=30))
    assert default["max_entries"] == 6
    assert default["max_chars"] == 2000
    assert len(default["entries"]) == 6
    assert default["truncated"] is True
    assert default["total_chars"] <= 2000
    assert all(
        len(entry["excerpt"]) <= MAX_EXCERPT_CHARS for entry in default["entries"]
    )
    assert default["total_chars"] == sum(
        len(entry["excerpt"]) for entry in default["entries"]
    )

    two = _build(db, now=NOW + timedelta(seconds=30), max_entries=2)
    assert len(two["entries"]) == 2
    assert two["truncated"] is True

    squeezed = _build(db, now=NOW + timedelta(seconds=30), max_chars=100)
    assert squeezed["total_chars"] <= 100
    assert len(squeezed["entries"]) == 1
    assert squeezed["truncated"] is True

    # Call parameters may only tighten the configured budgets.
    wide = _build(db, now=NOW + timedelta(seconds=30), max_entries=30, max_chars=10_000)
    assert wide["max_entries"] == 6
    assert wide["max_chars"] == 2000


# ----------------------------------------------------------------------
# Suppression / fail closed
# ----------------------------------------------------------------------
def test_context_excludes_suppressed_semantics_and_fails_closed(env, tmp_path) -> None:
    db, service, data_dir = env
    forgotten = _create(service, db, title="Shared memory", content="same semantics", now=NOW)
    same = _create(service, db, title="Shared memory", content="same semantics", now=NOW)
    other = _create(service, db, title="Other note", content="other semantics", now=NOW)
    _forget_note(service, db, forgotten, revision=1)

    with_data_dir = _build(
        db, builder=ContextBuilder(data_dir=data_dir), now=NOW + timedelta(seconds=2)
    )
    ids = set(_ids(with_data_dir))
    assert same["entry_id"] not in ids
    assert other["entry_id"] in ids

    unchecked = _build(db, now=NOW + timedelta(seconds=2))
    assert unchecked["entries"] == []
    assert unchecked["coverage"]["state"] == "partial"
    assert unchecked["coverage"]["reasons"] == [
        {"code": "suppression_unchecked", "count": 1}
    ]
