"""Entry service: revisions, feedback, evidence, forget, find/read.

Every test uses a temporary database and a temporary data directory; the
suppression signing key is created under ``tmp_path`` only.
"""

from __future__ import annotations

import json
import uuid
from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import (
    MemoryConfirmationRequiredError,
    MemoryCursorExpiredError,
    MemoryInvalidRefError,
    MemoryNotFoundError,
    MemoryRevisionConflictError,
    MemoryScopeChangedError,
    MemorySourceChangedError,
    MemorySuppressedError,
    MemorySuppressionKeyError,
    ValidationError,
)
from infoworld.domain.memory import (
    ENTRY_ALGORITHM_VERSION,
    encode_ref,
)
from infoworld.domain.validation import format_timestamp
from infoworld.memory.confirmations import ConfirmationService
from infoworld.memory.entries import EntryService
from infoworld.memory.entry_store import EntryStore
from infoworld.memory.evidence import (
    strictest_cloud_policy,
    strictest_security_level,
)
from infoworld.memory.permissions import bump_permission_epoch
from infoworld.memory.settings import MemorySettings
from infoworld.memory.suppression_key import (
    SUPPRESSION_KEY_FILENAME,
    delete_suppression,
)
from infoworld.storage import Database

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
SETTINGS = MemorySettings()
AUDIT_DETAIL_KEYS = frozenset(
    {
        "action_id",
        "algorithm_version",
        "audience",
        "confirmation_id",
        "count",
        "entry_revision",
        "event_id",
        "item_count",
        "key_id",
        "limit",
        "operation",
        "read_mode",
        "reason_code",
        "settings_revision",
        "suppression_id",
        "unknown_count",
        "window_days",
    }
)


@pytest.fixture()
def env(tmp_path):
    db = Database(tmp_path / "db.sqlite")
    service = EntryService(db, tmp_path)
    try:
        yield db, service, tmp_path
    finally:
        db.close()


# ----------------------------------------------------------------------
# Helpers
# ----------------------------------------------------------------------
def _create(service, db, *, now=NOW, **overrides):
    values = {
        "kind": "note",
        "title": "Alpha",
        "content": "alpha content",
        "status": "active",
        "now": now,
    }
    values.update(overrides)
    with db.transaction() as conn:
        return service.create(conn, **values)


def _update(service, db, entry, *, revision, now=NOW, **changes):
    with db.transaction() as conn:
        return service.update(
            conn,
            entry_id=entry["entry_id"],
            expected_revision=revision,
            now=now,
            **changes,
        )


def _feedback(service, db, entry, action, *, revision, now=NOW):
    with db.transaction() as conn:
        return service.feedback(
            conn,
            entry_id=entry["entry_id"],
            action=action,
            expected_revision=revision,
            now=now,
        )


def _find(db, service, *, now=NOW, **params):
    values = {"limit": 20, "settings": SETTINGS, "now": now}
    values.update(params)
    with db.transaction() as conn:
        return service.find(conn, **values)


def _read(db, service, ref, *, offset=0, limit=2000, audience="local", now=NOW):
    with db.transaction() as conn:
        return service.read(
            conn,
            ref=ref,
            offset=offset,
            limit=limit,
            audience=audience,
            settings=SETTINGS,
            now=now,
        )


def _issue_token(db, entry_id, revision, *, audience="local"):
    with db.transaction() as conn:
        issued = ConfirmationService().issue(
            conn,
            operation="memory_forget",
            target_kind="memory_entry",
            target_id=entry_id,
            expected_revision=revision,
            audience=audience,
            now=NOW,
        )
    return issued["confirmation_token"]


def _forget(service, db, entry, *, revision, token=None, now=NOW):
    if token is None:
        token = _issue_token(db, entry["entry_id"], revision)
    with db.transaction() as conn:
        return service.forget(
            conn,
            entry_id=entry["entry_id"],
            expected_revision=revision,
            now=now,
            confirmation={"token": token},
        )


def _insert_item(
    db,
    *,
    security="normal",
    cloud="local_only",
    revision=1,
    title="alpha",
    now=NOW,
):
    item_id = str(uuid.uuid4())
    stamp = format_timestamp(now)
    with db.transaction() as conn:
        conn.execute(
            "INSERT INTO items(id, title, primary_type, security_level, "
            "cloud_policy, current_revision, created_at, updated_at) "
            "VALUES (?, ?, 'note', ?, ?, ?, ?, ?)",
            (item_id, title, security, cloud, revision, stamp, stamp),
        )
    return item_id


def _insert_document(db, item_id, *, revision=1, content_hash="c" * 64, now=NOW):
    with db.transaction() as conn:
        conn.execute(
            "INSERT INTO documents(id, item_id, revision, canonical_text, "
            "parser_id, parser_version, content_hash, created_at) "
            "VALUES (?, ?, ?, 'canonical text', 'parser-v1', '1', ?, ?)",
            (
                str(uuid.uuid4()),
                item_id,
                revision,
                content_hash,
                format_timestamp(now),
            ),
        )


def _create_derived_entry(db, *, now=NOW, evidence_state="supported"):
    with db.transaction() as conn:
        return EntryStore().create(
            conn,
            kind="preference",
            title="Derived preference",
            content="The user consistently chooses concise summaries",
            status="candidate",
            origin="rule",
            is_derived=True,
            intent="retrieve",
            subject=[{"type": "tag", "value": "work"}],
            evidence_state=evidence_state,
            actor="rule",
            reason="promote",
            now=now,
        )


# ----------------------------------------------------------------------
# Create / update / conflict
# ----------------------------------------------------------------------
def test_create_update_conflict_outbox_and_audit(env) -> None:
    db, service, _ = env
    created = _create(
        service, db, title="Project alpha", content="Ship the migration"
    )
    assert created["revision"] == 1
    assert created["origin"] == "user"
    assert created["is_derived"] is False
    assert created["status"] == "active"
    assert created["evidence_state"] == "missing"
    assert created["pinned"] is False

    with db.read() as conn:
        outbox = conn.execute(
            "SELECT operation, aggregate_type, watermark_json "
            "FROM memory_outbox ORDER BY sequence"
        ).fetchall()
        audit = conn.execute(
            "SELECT operation, details_json FROM memory_audit ORDER BY created_at"
        ).fetchall()
    assert [row["operation"] for row in outbox] == ["upsert"]
    assert outbox[0]["aggregate_type"] == "memory_entry"
    watermark = json.loads(outbox[0]["watermark_json"])
    assert watermark == {"entry_id": created["entry_id"], "revision": 1}
    assert [row["operation"] for row in audit] == ["entry_create"]
    assert "Project alpha" not in audit[0]["details_json"]
    assert "Ship the migration" not in audit[0]["details_json"]

    updated = _update(
        service,
        db,
        created,
        revision=1,
        now=NOW + timedelta(minutes=1),
        content="Ship the migration next week",
    )
    assert updated["revision"] == 2
    assert updated["content"] == "Ship the migration next week"

    with pytest.raises(MemoryRevisionConflictError) as exc:
        _update(
            service,
            db,
            created,
            revision=1,
            now=NOW + timedelta(minutes=2),
            title="Overwritten",
        )
    assert exc.value.code == "memory_revision_conflict"
    with db.read() as conn:
        row = conn.execute(
            "SELECT current_revision, title FROM memory_entries WHERE id = ?",
            (created["entry_id"],),
        ).fetchone()
    assert tuple(row) == (2, "Project alpha")


# ----------------------------------------------------------------------
# Preference confirmation / reject
# ----------------------------------------------------------------------
def test_preference_requires_confirm_and_reject_blocks_confirm(env) -> None:
    db, service, _ = env
    with pytest.raises(ValidationError) as exc:
        _create(service, db, kind="preference", status="active")
    assert exc.value.code == "memory_invalid_query"

    preference = _create(
        service, db, kind="preference", status="candidate", title="Tone"
    )
    assert preference["status"] == "candidate"
    assert preference["user_confirmed_at"] is None

    confirmed = _feedback(service, db, preference, "confirm", revision=1)
    assert confirmed["status"] == "active"
    assert confirmed["user_confirmed_at"] is not None
    assert confirmed["confirmed_revision"] == confirmed["revision"] == 2

    rejected = _feedback(service, db, preference, "reject", revision=2)
    assert rejected["status"] == "rejected"
    assert rejected["user_confirmed_at"] is None
    assert rejected["confirmed_revision"] is None

    with pytest.raises(ValidationError) as exc:
        _feedback(service, db, preference, "confirm", revision=3)
    assert exc.value.code == "memory_invalid_query"

    with db.read() as conn:
        audit = conn.execute(
            "SELECT operation FROM memory_audit"
        ).fetchall()
    assert sorted(row["operation"] for row in audit) == [
        "entry_confirm",
        "entry_create",
        "entry_reject",
    ]


def test_pin_never_confirms_reactivates_or_bypasses_suppression(env) -> None:
    db, service, _ = env
    preference = _create(
        service, db, kind="preference", status="candidate", title="Tone"
    )
    pinned = _feedback(service, db, preference, "pin", revision=1)
    assert pinned["pinned"] is True
    assert pinned["status"] == "candidate"
    assert pinned["user_confirmed_at"] is None

    confirmed = _feedback(service, db, preference, "confirm", revision=2)
    assert confirmed["status"] == "active"
    confirmed_at = confirmed["user_confirmed_at"]
    assert confirmed_at is not None

    unpinned = _feedback(service, db, preference, "unpin", revision=3)
    # Pinning is not a semantic edit: the confirmation stays bound to the pin's
    # new revision instead of being silently dropped.
    assert unpinned["pinned"] is False
    assert unpinned["user_confirmed_at"] == confirmed_at
    assert unpinned["confirmed_revision"] == unpinned["revision"] == 4

    rejected = _feedback(service, db, preference, "reject", revision=4)
    assert rejected["status"] == "rejected"
    repinned = _feedback(service, db, preference, "pin", revision=5)
    assert repinned["status"] == "rejected"
    assert repinned["pinned"] is True

    first = _create(service, db, title="Shared memory", content="same semantics")
    second = _create(service, db, title="Shared memory", content="same semantics")
    forgotten = _forget(service, db, first, revision=1)
    with pytest.raises(MemorySuppressedError) as exc:
        _feedback(service, db, second, "pin", revision=1)
    assert exc.value.code == "memory_suppressed"
    assert exc.value.details["suppression_id"] == forgotten["suppression_id"]

    with db.read() as conn:
        row = conn.execute(
            "SELECT status, pinned FROM memory_entries WHERE id = ?",
            (second["entry_id"],),
        ).fetchone()
    assert tuple(row) == ("active", 0)


# ----------------------------------------------------------------------
# Read / refs
# ----------------------------------------------------------------------
def test_read_current_old_revision_and_ref_validation(env) -> None:
    db, service, _ = env
    created = _create(service, db, title="Revisioned", content="A\U0001F600B")
    updated = _update(
        service,
        db,
        created,
        revision=1,
        now=NOW + timedelta(minutes=1),
        content="C\U0001F600D\U0001F600E",
    )
    old_ref = encode_ref(
        entry_id=created["entry_id"],
        revision=1,
        content_hash=created["content_hash"],
        algorithm_version=ENTRY_ALGORITHM_VERSION,
    )
    current_ref = encode_ref(
        entry_id=updated["entry_id"],
        revision=2,
        content_hash=updated["content_hash"],
        algorithm_version=ENTRY_ALGORITHM_VERSION,
    )

    old = _read(db, service, old_ref, offset=0, limit=1)
    assert old["current"] is False
    assert old["revision"] == 1
    assert old["content"] == "A"
    assert old["next_offset"] == 1
    assert old["entry"]["content_length"] == 3
    assert "content" not in old["entry"]

    tail = _read(db, service, old_ref, offset=1, limit=2)
    # Python slicing is Unicode code points, not UTF-16 units.
    assert tail["content"] == "\U0001F600B"
    assert tail["next_offset"] is None

    current = _read(db, service, current_ref)
    assert current["current"] is True
    assert current["revision"] == 2
    assert current["content"] == "C\U0001F600D\U0001F600E"

    with pytest.raises(MemoryInvalidRefError):
        _read(db, service, "iwmem1.not-a-valid-ref")
    with pytest.raises(MemoryInvalidRefError):
        _read(
            db,
            service,
            encode_ref(
                entry_id=created["entry_id"],
                revision=99,
                content_hash=created["content_hash"],
                algorithm_version=ENTRY_ALGORITHM_VERSION,
            ),
        )
    with pytest.raises(MemorySourceChangedError) as exc:
        _read(
            db,
            service,
            encode_ref(
                entry_id=created["entry_id"],
                revision=1,
                content_hash="0" * 64,
                algorithm_version=ENTRY_ALGORITHM_VERSION,
            ),
        )
    assert exc.value.code == "memory_source_changed"

    _forget(service, db, created, revision=2)
    with pytest.raises(MemoryNotFoundError) as exc:
        _read(db, service, old_ref)
    assert exc.value.code == "memory_not_found"


def test_find_returns_refs_that_read_current_content(env) -> None:
    db, service, _ = env
    created = _create(service, db, title="Readable", content="original text")
    updated = _update(
        service,
        db,
        created,
        revision=1,
        now=NOW + timedelta(seconds=1),
        content="revised text",
    )
    found = _find(db, service, query="revised", now=NOW + timedelta(seconds=2))
    assert found["count"] == 1
    entry = found["entries"][0]
    assert entry["entry_id"] == updated["entry_id"]
    assert entry["revision"] == 2
    assert entry["ref"]
    read = _read(db, service, entry["ref"])
    assert read["current"] is True
    assert read["revision"] == 2
    assert read["content"] == "revised text"

    old_ref = encode_ref(
        entry_id=created["entry_id"],
        revision=1,
        content_hash=created["content_hash"],
        algorithm_version=ENTRY_ALGORITHM_VERSION,
    )
    old = _read(db, service, old_ref)
    assert old["current"] is False
    assert old["revision"] == 1
    assert old["content"] == "original text"


def test_read_fails_closed_for_cloud_audience(env) -> None:
    db, service, _ = env
    entry = _create(service, db, title="Local note", content="private-ish")
    ref = encode_ref(
        entry_id=entry["entry_id"],
        revision=1,
        content_hash=entry["content_hash"],
        algorithm_version=ENTRY_ALGORITHM_VERSION,
    )
    assert _read(db, service, ref, audience="local")["content"] == "private-ish"
    with pytest.raises(MemoryNotFoundError):
        _read(db, service, ref, audience="cloud")


def test_cloud_find_and_read_require_normal_cloud_allowed(env) -> None:
    db, service, _ = env
    cloud_entry = _create(
        service,
        db,
        title="Cloud note",
        content="cloud content",
        cloud_policy="cloud_allowed",
    )
    private_entry = _create(
        service,
        db,
        title="Private note",
        content="private content",
        security_level="private",
        cloud_policy="cloud_allowed",
        now=NOW + timedelta(seconds=1),
    )
    local_entry = _create(
        service,
        db,
        title="Local only",
        content="local content",
        now=NOW + timedelta(seconds=2),
    )
    cloud = _find(db, service, audience="cloud", now=NOW + timedelta(seconds=3))
    assert [entry["title"] for entry in cloud["entries"]] == ["Cloud note"]
    local = _find(db, service, now=NOW + timedelta(seconds=3))
    assert {entry["title"] for entry in local["entries"]} == {
        "Cloud note",
        "Private note",
        "Local only",
    }
    for entry in (private_entry, local_entry):
        ref = encode_ref(
            entry_id=entry["entry_id"],
            revision=entry["revision"],
            content_hash=entry["content_hash"],
            algorithm_version=ENTRY_ALGORITHM_VERSION,
        )
        with pytest.raises(MemoryNotFoundError):
            _read(db, service, ref, audience="cloud")


# ----------------------------------------------------------------------
# Find / cursors
# ----------------------------------------------------------------------
def test_find_is_case_sensitive_literal_and_pinned_first(env) -> None:
    db, service, _ = env
    oldest = _create(
        service, db, title="Alpha", content="Cards", now=NOW
    )
    _create(service, db, title="Beta", content="alpha", now=NOW + timedelta(seconds=1))
    _create(service, db, title="Gamma", content="alphabet", now=NOW + timedelta(seconds=2))
    pinned = _feedback(service, db, oldest, "pin", revision=1)
    assert pinned["pinned"] is True

    everything = _find(db, service, now=NOW + timedelta(seconds=3))
    assert [entry["title"] for entry in everything["entries"]][0] == "Alpha"
    assert everything["count"] == 3

    assert _find(db, service, query="alpha", now=NOW + timedelta(seconds=3))[
        "count"
    ] == 2
    assert _find(db, service, query="ALPHA", now=NOW + timedelta(seconds=3))[
        "count"
    ] == 0
    zero = _find(db, service, query="nothing", now=NOW + timedelta(seconds=3))
    assert zero["count"] == 0
    assert zero["coverage"]["state"] == "full"

    cloud = _find(db, service, audience="cloud", now=NOW + timedelta(seconds=3))
    assert cloud["count"] == 0
    assert cloud["audience"] == "cloud"


def test_find_pages_stably_and_rejects_changed_scope(env) -> None:
    db, service, _ = env
    _create(service, db, title="A", content="one", now=NOW)
    _create(service, db, title="B", content="two", now=NOW + timedelta(seconds=1))
    _create(service, db, title="C", content="three", now=NOW + timedelta(seconds=2))

    first = _find(db, service, limit=2, now=NOW + timedelta(seconds=3))
    assert [entry["title"] for entry in first["entries"]] == ["C", "B"]
    assert first["count"] == 2
    assert first["coverage"]["state"] == "partial"
    assert first["cursor"]

    # A later addition must not disturb the page that was already opened.
    _create(service, db, title="D", content="four", now=NOW + timedelta(seconds=4))
    second = _find(
        db,
        service,
        limit=2,
        cursor=first["cursor"],
        now=NOW + timedelta(seconds=5),
    )
    assert [entry["title"] for entry in second["entries"]] == ["A"]
    assert second["cursor"] is None

    # A fresh cursor for the scope-invalidation checks (the page above consumed
    # the previous one, and a consumed cursor must not be replayable).
    scoped = _find(db, service, limit=2, now=NOW + timedelta(seconds=6))
    assert scoped["cursor"]

    other_settings = SETTINGS.with_patch({"max_context_entries": 5})
    with pytest.raises(MemoryScopeChangedError) as exc:
        _find(db, service, limit=2, cursor=scoped["cursor"], settings=other_settings)
    assert exc.value.code == "memory_scope_changed"

    with pytest.raises(MemoryScopeChangedError):
        _find(
            db,
            service,
            limit=2,
            cursor=scoped["cursor"],
            audience="cloud",
        )

    with db.transaction() as conn:
        bump_permission_epoch(conn, now=NOW + timedelta(seconds=7))
    with pytest.raises(MemoryScopeChangedError):
        _find(db, service, limit=2, cursor=scoped["cursor"])

    with db.transaction() as conn:
        conn.execute(
            "UPDATE memory_cursors SET expires_at = ?",
            (format_timestamp(NOW - timedelta(seconds=1)),),
        )
    with pytest.raises(MemoryCursorExpiredError):
        _find(db, service, limit=2, cursor=scoped["cursor"])
    with pytest.raises(MemoryCursorExpiredError):
        _find(db, service, limit=2, cursor=str(uuid.uuid4()))


# ----------------------------------------------------------------------
# Forget
# ----------------------------------------------------------------------
def test_forget_cascades_preserves_sources_and_blocks_resurrection(env) -> None:
    db, service, _ = env
    item_id = _insert_item(db)
    _insert_document(db, item_id)
    with db.transaction() as conn:
        conn.execute(
            "INSERT INTO agent_sessions(session_id, title, created_at, "
            "updated_at) VALUES ('session-1', 'chat', ?, ?)",
            (format_timestamp(NOW), format_timestamp(NOW)),
        )
        conn.execute(
            "INSERT INTO agent_messages(id, session_id, sequence, role, "
            "content, created_at) VALUES (?, 'session-1', 0, 'user', "
            "'remember this', ?)",
            (str(uuid.uuid4()), format_timestamp(NOW)),
        )
    entry = _create(
        service,
        db,
        title="Forget me",
        content="semantic to forget",
        now=NOW,
    )
    with db.transaction() as conn:
        linked = service.link_evidence(
            conn,
            entry_id=entry["entry_id"],
            evidence_type="item",
            item_id=item_id,
            source_revision=1,
            source_hash="c" * 64,
            now=NOW + timedelta(seconds=1),
        )
        linked = service.link_evidence(
            conn,
            entry_id=entry["entry_id"],
            evidence_type="message",
            message_session_id="session-1",
            message_sequence=0,
            now=NOW + timedelta(seconds=2),
        )
        conn.execute(
            "INSERT INTO memory_snapshots(id, snapshot_kind, granularity, "
            "scope_json, scope_hash, period_start, period_end, as_of, "
            "time_zone, state, payload_json, algorithm_version, "
            "source_watermark, settings_hash, permission_epoch, audience, "
            "coverage_json, created_at, completed_at, stale_at) "
            "VALUES (?, 'overview', 'day', '{}', ?, ?, ?, ?, 'Asia/Shanghai', "
            "'ready', '{}', 'memory-snapshot-v1', '{}', ?, 0, 'local', '{}', "
            "?, ?, NULL)",
            (
                str(uuid.uuid4()),
                "e" * 64,
                format_timestamp(NOW),
                format_timestamp(NOW),
                format_timestamp(NOW),
                SETTINGS.settings_hash,
                format_timestamp(NOW),
                format_timestamp(NOW),
            ),
        )
    # A second entry so a find page produces a real cursor.
    _create(service, db, title="Other", content="other memory", now=NOW)
    page = _find(db, service, limit=1, now=NOW + timedelta(seconds=3))
    assert page["cursor"]
    revision = linked["entry_revision"]

    forgotten = _forget(
        service, db, entry, revision=revision, now=NOW + timedelta(seconds=4)
    )
    assert forgotten["entry_id"] == entry["entry_id"]
    assert forgotten["suppression_id"]
    deleted = forgotten["deleted"]
    assert deleted["revisions"] >= 1
    assert deleted["evidence"] == 2
    assert deleted["events"] == 0
    assert deleted["demands"] == 0
    assert deleted["cursors"] >= 1
    assert deleted["snapshots"] == 1
    assert deleted["outbox"] >= 0

    with db.read() as conn:
        store = EntryStore()
        assert store.get(conn, entry["entry_id"]) is None
        assert store.get_revision(conn, entry["entry_id"], 1) is None
        for table in (
            "memory_entry_revisions",
            "memory_evidence",
            "memory_demands",
        ):
            total = conn.execute(
                f"SELECT COUNT(*) AS total FROM {table} WHERE entry_id = ?",
                (entry["entry_id"],),
            ).fetchone()["total"]
            assert total == 0
        # Authoritative sources are never deleted by forget.
        assert conn.execute("SELECT COUNT(*) FROM items").fetchone()[0] == 1
        assert conn.execute("SELECT COUNT(*) FROM documents").fetchone()[0] == 1
        assert conn.execute("SELECT COUNT(*) FROM agent_sessions").fetchone()[0] == 1
        assert conn.execute("SELECT COUNT(*) FROM agent_messages").fetchone()[0] == 1
        suppression = conn.execute(
            "SELECT id, signature, key_id FROM memory_suppressions"
        ).fetchone()
        assert suppression["id"] == forgotten["suppression_id"]
        assert len(suppression["signature"]) == 64
        assert conn.execute("SELECT COUNT(*) FROM memory_cursors").fetchone()[0] == 0
        snapshot = conn.execute("SELECT state, coverage_json FROM memory_snapshots").fetchone()
        assert snapshot["state"] == "stale"
        assert "entry_forgotten" in snapshot["coverage_json"]
        outbox = conn.execute(
            "SELECT operation, status FROM memory_outbox "
            "WHERE operation = 'forget'"
        ).fetchone()
        assert outbox["operation"] == "forget"
        audit = conn.execute(
            "SELECT details_json FROM memory_audit WHERE operation = 'entry_forget'"
        ).fetchone()
        assert forgotten["suppression_id"] in audit["details_json"]
        assert "Forget me" not in audit["details_json"]
        assert "semantic to forget" not in audit["details_json"]

    with pytest.raises(MemorySuppressedError) as exc:
        _create(
            service,
            db,
            title="Forget me",
            content="semantic to forget",
            now=NOW + timedelta(seconds=5),
        )
    assert exc.value.details["suppression_id"] == forgotten["suppression_id"]
    with db.read() as conn:
        assert conn.execute("SELECT COUNT(*) FROM memory_entries").fetchone()[0] == 1

    with db.transaction() as conn:
        released = delete_suppression(conn, forgotten["suppression_id"])
    assert released is not None
    recreated = _create(
        service,
        db,
        title="Forget me",
        content="semantic to forget",
        now=NOW + timedelta(seconds=6),
    )
    assert recreated["status"] == "active"


def test_forget_requires_a_consumable_token_and_rolls_back(env) -> None:
    db, service, _ = env
    first = _create(service, db, title="First", content="first memory")
    second = _create(service, db, title="Second", content="second memory")

    with pytest.raises(MemoryConfirmationRequiredError):
        with db.transaction() as conn:
            service.forget(
                conn,
                entry_id=first["entry_id"],
                expected_revision=1,
                now=NOW,
                confirmation={"token": ""},
            )
    with db.read() as conn:
        assert EntryStore().get(conn, first["entry_id"]) is not None

    token = _issue_token(db, first["entry_id"], 1)
    with pytest.raises(MemoryRevisionConflictError):
        with db.transaction() as conn:
            service.forget(
                conn,
                entry_id=first["entry_id"],
                expected_revision=2,
                now=NOW,
                confirmation={"token": token},
            )
    with db.read() as conn:
        assert EntryStore().get(conn, first["entry_id"]) is not None
        assert conn.execute(
            "SELECT COUNT(*) FROM memory_suppressions"
        ).fetchone()[0] == 0

    _forget(service, db, first, revision=1, token=token)
    # The token is single-use: it cannot authorise another entry's forget.
    with pytest.raises(MemoryConfirmationRequiredError):
        with db.transaction() as conn:
            service.forget(
                conn,
                entry_id=second["entry_id"],
                expected_revision=1,
                now=NOW + timedelta(seconds=1),
                confirmation={"token": token},
            )
    with db.read() as conn:
        assert EntryStore().get(conn, second["entry_id"]) is not None


def test_missing_suppression_key_fails_closed(env, tmp_path) -> None:
    db, service, data_dir = env
    entry = _create(service, db, title="Forget me", content="secret semantics")
    _forget(service, db, entry, revision=1)
    key_file = data_dir / SUPPRESSION_KEY_FILENAME
    assert key_file.exists()
    key_file.unlink()
    with pytest.raises(MemorySuppressionKeyError) as exc:
        _create(
            service,
            db,
            title="Unrelated",
            content="unrelated semantics",
            now=NOW + timedelta(seconds=2),
        )
    assert exc.value.code == "memory_suppression_key_missing"


# ----------------------------------------------------------------------
# Evidence
# ----------------------------------------------------------------------
def test_evidence_requires_item_revision_and_hash(env) -> None:
    db, service, _ = env
    item_id = _insert_item(db)
    entry = _create(service, db, title="Backed", content="backed by item")
    with pytest.raises(ValidationError) as exc:
        with db.transaction() as conn:
            service.link_evidence(
                conn,
                entry_id=entry["entry_id"],
                evidence_type="item",
                item_id=item_id,
                source_hash="a" * 64,
                now=NOW,
            )
    assert exc.value.code == "memory_invalid_query"
    assert exc.value.details["field"] == "source_revision"
    with pytest.raises(ValidationError):
        with db.transaction() as conn:
            service.link_evidence(
                conn,
                entry_id=entry["entry_id"],
                evidence_type="item",
                item_id=item_id,
                source_revision=1,
                now=NOW,
            )


def test_evidence_strictest_policy_source_change_and_archive(env) -> None:
    db, service, _ = env
    assert strictest_security_level(["normal", None]) == "private"
    assert strictest_cloud_policy(["cloud_allowed", "mystery"]) == "local_only"

    item_normal = _insert_item(db, security="normal", cloud="local_only")
    item_private = _insert_item(db, security="private", cloud="cloud_allowed")
    entry = _create_derived_entry(db)

    with db.transaction() as conn:
        first = service.link_evidence(
            conn,
            entry_id=entry.id,
            evidence_type="item",
            item_id=item_normal,
            source_revision=1,
            source_hash="a" * 64,
            now=NOW + timedelta(seconds=1),
        )
    assert first["evidence_state"] == "supported"
    assert first["security_level"] == "normal"
    assert first["cloud_policy"] == "local_only"

    with db.transaction() as conn:
        second = service.link_evidence(
            conn,
            entry_id=entry.id,
            evidence_type="item",
            item_id=item_private,
            source_revision=1,
            source_hash="b" * 64,
            now=NOW + timedelta(seconds=2),
        )
    assert second["security_level"] == "private"
    assert second["cloud_policy"] == "local_only"

    with db.transaction() as conn:
        payload = service.evidence_payload(conn, entry.id)
    assert payload["evidence_count"] == 2
    assert payload["by_type"] == {"item": 2}
    assert payload["valid_count"] == 2

    with db.read() as conn:
        before_revision = EntryStore().get(conn, entry.id).current_revision
    with db.transaction() as conn:
        conn.execute(
            "UPDATE items SET current_revision = 2 WHERE id = ?", (item_normal,)
        )
        changed = service.recompute_evidence(
            conn, entry_id=entry.id, settings=SETTINGS, now=NOW + timedelta(seconds=3)
        )
    assert changed["evidence_state"] == "stale"
    assert changed["source_changes"] >= 1
    assert changed["changed"] is True
    assert changed["entry_revision"] == before_revision + 1

    with db.transaction() as conn:
        conn.execute(
            "DELETE FROM memory_evidence WHERE entry_id = ?", (entry.id,)
        )
        missing = service.recompute_evidence(
            conn, entry_id=entry.id, settings=SETTINGS, now=NOW + timedelta(seconds=4)
        )
    assert missing["evidence_state"] == "missing"
    assert missing["status"] == "archived"
    assert missing["archived"] is True

    # A secret escalation quarantines the entry instead of leaking it.
    secret_entry = _create_derived_entry(db, now=NOW + timedelta(seconds=5))
    secret_item = _insert_item(db, now=NOW + timedelta(seconds=5))
    with db.transaction() as conn:
        service.link_evidence(
            conn,
            entry_id=secret_entry.id,
            evidence_type="item",
            item_id=secret_item,
            source_revision=1,
            source_hash="d" * 64,
            now=NOW + timedelta(seconds=6),
        )
    with db.transaction() as conn:
        conn.execute(
            "UPDATE items SET security_level = 'secret' WHERE id = ?",
            (secret_item,),
        )
        quarantined = service.recompute_evidence(
            conn, entry_id=secret_entry.id, settings=SETTINGS, now=NOW + timedelta(seconds=7)
        )
    assert quarantined["evidence_state"] == "quarantined"
    assert quarantined["status"] == "archived"

    # A trusted user-authored note survives missing evidence but reports it.
    note = _create(service, db, title="User note", content="trusted assertion")
    with db.transaction() as conn:
        result = service.recompute_evidence(
            conn, entry_id=note["entry_id"], settings=SETTINGS, now=NOW + timedelta(seconds=8)
        )
    assert result["evidence_state"] == "missing"
    assert result["status"] == "active"
    assert result["archived"] is False


def test_recompute_skips_derived_demand_evidence(env) -> None:
    db, service, _ = env
    with db.transaction() as conn:
        demand = EntryStore().create(
            conn,
            kind="demand",
            title="Promoted demand",
            content="The user repeatedly searches work items",
            status="active",
            origin="rule",
            is_derived=True,
            intent="retrieve",
            subject=[{"type": "tag", "value": "work"}],
            evidence_state="supported",
            algorithm_version="demand-v1",
            actor="rule",
            reason="promote",
            now=NOW,
        )
        conn.execute(
            "INSERT INTO memory_demands(entry_id, window_days, half_life_days, "
            "window_start, window_end, time_zone, as_of, algorithm_version, "
            "settings_hash, updated_at) VALUES (?, 7, 30, ?, ?, "
            "'Asia/Shanghai', ?, 'demand-v1', ?, ?)",
            (
                demand.id,
                format_timestamp(NOW - timedelta(days=7)),
                format_timestamp(NOW),
                format_timestamp(NOW),
                SETTINGS.settings_hash,
                format_timestamp(NOW),
            ),
        )
    with db.transaction() as conn:
        result = service.recompute_evidence(
            conn,
            entry_id=demand.id,
            settings=SETTINGS,
            now=NOW + timedelta(seconds=1),
        )
    assert result["skipped"] is True
    assert result["reason"] == "derived_demand_evidence"
    assert result["status"] == "active"
    assert result["evidence_state"] == "supported"
    assert result["entry_revision"] == 1
    with db.read() as conn:
        current = EntryStore().get(conn, demand.id)
        assert current is not None
        assert current.status == "active"
        assert current.evidence_state == "supported"
        assert current.current_revision == 1
        assert current.evidence_epoch == 0
        assert (
            conn.execute(
                "SELECT COUNT(*) FROM memory_entry_revisions WHERE entry_id = ?",
                (demand.id,),
            ).fetchone()[0]
            == 1
        )
        assert (
            conn.execute(
                "SELECT COUNT(*) FROM memory_evidence WHERE entry_id = ?",
                (demand.id,),
            ).fetchone()[0]
            == 0
        )

    # A manual (non-derived) demand still uses the normal evidence path.
    manual = _create(
        service,
        db,
        kind="demand",
        status="candidate",
        intent="retrieve",
        title="Manual demand",
        now=NOW + timedelta(seconds=1),
    )
    with db.transaction() as conn:
        manual_result = service.recompute_evidence(
            conn,
            entry_id=manual["entry_id"],
            settings=SETTINGS,
            now=NOW + timedelta(seconds=2),
        )
    assert manual_result.get("skipped") is None
    assert manual_result["evidence_state"] == "missing"
    assert manual_result["status"] == "candidate"


def test_audit_rows_contain_only_allowlisted_metadata(env) -> None:
    db, service, _ = env
    entry = _create(service, db, title="Secret title", content="secret content")
    _update(service, db, entry, revision=1, title="Next title")
    _feedback(service, db, entry, "pin", revision=2)
    _forget(service, db, entry, revision=3)
    with db.read() as conn:
        rows = conn.execute(
            "SELECT operation, details_json FROM memory_audit"
        ).fetchall()
    assert rows
    for row in rows:
        details = json.loads(row["details_json"])
        assert set(details) <= AUDIT_DETAIL_KEYS
        assert "Next title" not in row["details_json"]
        assert "secret content" not in row["details_json"]
