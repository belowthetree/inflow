"""Entry store, confirmation tokens, and permission/observation watermarks."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import (
    MemoryConfirmationRequiredError,
    MemoryNotFoundError,
    MemoryRevisionConflictError,
    ValidationError,
)
from infoworld.memory.confirmations import ConfirmationService
from infoworld.memory.entry_store import (
    EntryStore,
    confirmation_is_valid,
)
from infoworld.memory.permissions import (
    bump_permission_epoch,
    mark_observation_started,
    observation_started_at,
    permission_epoch,
)
from infoworld.storage import Database

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)


def _store() -> EntryStore:
    return EntryStore()


def _create(db: Database, **overrides):
    store = _store()
    values = dict(
        kind="note",
        title="Project alpha",
        content="Ship the migration",
        status="active",
        origin="user",
        is_derived=False,
        security_level="normal",
        cloud_policy="local_only",
        actor="user",
        reason="create",
        now=NOW,
    )
    values.update(overrides)
    with db.transaction() as conn:
        return store.create(conn, **values)


def test_create_writes_projection_and_first_revision(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        entry = _create(db)
        assert entry.current_revision == 1
        assert entry.content_hash
        assert entry.status == "active"
        with db.read() as conn:
            assert _store().get(conn, entry.id) == entry
            revision = _store().get_revision(conn, entry.id, 1)
            assert revision is not None
            assert revision.title == entry.title
            rows = conn.execute(
                "SELECT actor, change_reason FROM memory_entry_revisions "
                "WHERE entry_id = ?",
                (entry.id,),
            ).fetchall()
            assert [tuple(row) for row in rows] == [("user", "create")]
    finally:
        db.close()


def test_semantic_update_bumps_revision_but_statistics_do_not(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        entry = _create(db)
        with db.transaction() as conn:
            updated = _store().update(
                conn,
                entry.id,
                changes={"content": "Ship the migration next week"},
                actor="user",
                reason="correction",
                now=NOW + timedelta(minutes=1),
                expected_revision=1,
            )
        assert updated.current_revision == 2
        assert updated.content_hash != entry.content_hash
        assert updated.updated_at > entry.updated_at

        with db.transaction() as conn:
            _store().touch_statistics(
                conn,
                entry.id,
                last_activity_at=NOW + timedelta(minutes=5),
            )
            after_stats = _store().require(conn, entry.id)
        assert after_stats.current_revision == 2
        assert after_stats.updated_at == updated.updated_at
        assert after_stats.last_activity_at == NOW + timedelta(minutes=5)
        with db.read() as conn:
            assert _store().get_revision(conn, entry.id, 1).content == (
                entry.content
            )
    finally:
        db.close()


def test_revision_conflict_writes_nothing(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        entry = _create(db)
        with pytest.raises(MemoryRevisionConflictError):
            with db.transaction() as conn:
                _store().update(
                    conn,
                    entry.id,
                    changes={"title": "Changed"},
                    actor="user",
                    reason="correction",
                    now=NOW,
                    expected_revision=5,
                )
        with db.read() as conn:
            current = _store().require(conn, entry.id)
        assert current.title == entry.title
        assert current.current_revision == 1
    finally:
        db.close()


def test_confirmation_binds_revision_hash_and_evidence_epoch(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        entry = _create(db, kind="preference", status="candidate")
        with db.transaction() as conn:
            confirmed = _store().confirm(
                conn,
                entry.id,
                expected_revision=1,
                actor="user",
                now=NOW + timedelta(seconds=1),
            )
        assert confirmed.status == "active"
        assert confirmed.current_revision == 2
        assert confirmation_is_valid(confirmed)
        assert confirmed.confirmed_revision == confirmed.current_revision
        assert confirmed.confirmed_content_hash == confirmed.content_hash

        # A semantic edit invalidates the confirmation without dropping it.
        with db.transaction() as conn:
            edited = _store().update(
                conn,
                entry.id,
                changes={"content": "Different preference"},
                actor="user",
                reason="correction",
                now=NOW + timedelta(seconds=2),
            )
        assert not confirmation_is_valid(edited)

        # Bumping the evidence epoch invalidates it as well.
        with db.transaction() as conn:
            re_confirmed = _store().confirm(
                conn,
                entry.id,
                expected_revision=None,
                actor="user",
                now=NOW + timedelta(seconds=3),
            )
            assert confirmation_is_valid(re_confirmed)
            bumped = _store().update(
                conn,
                entry.id,
                changes={"evidence_epoch": re_confirmed.evidence_epoch + 1},
                actor="system",
                reason="evidence_recheck",
                now=NOW + timedelta(seconds=4),
            )
        assert not confirmation_is_valid(bumped)
    finally:
        db.close()


def test_reject_clears_confirmation_and_blocks_confirm(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        entry = _create(db, kind="preference", status="candidate")
        with db.transaction() as conn:
            confirmed = _store().confirm(
                conn, entry.id, expected_revision=1, actor="user", now=NOW
            )
            rejected = _store().reject(
                conn,
                entry.id,
                expected_revision=confirmed.current_revision,
                actor="user",
                now=NOW + timedelta(seconds=1),
            )
        assert rejected.status == "rejected"
        assert rejected.user_confirmed_at is None
        assert not confirmation_is_valid(rejected)
        with pytest.raises(ValidationError):
            with db.transaction() as conn:
                _store().confirm(
                    conn,
                    entry.id,
                    expected_revision=None,
                    actor="user",
                    now=NOW,
                )
    finally:
        db.close()


def test_pin_creates_a_revision_but_does_not_confirm(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        entry = _create(db)
        with db.transaction() as conn:
            pinned = _store().set_pinned(
                conn,
                entry.id,
                pinned=True,
                expected_revision=1,
                actor="user",
                now=NOW + timedelta(seconds=1),
            )
        assert pinned.pinned is True
        assert pinned.current_revision == 2
        assert not confirmation_is_valid(pinned)
    finally:
        db.close()


def test_secret_and_invalid_entries_are_rejected(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with pytest.raises(ValidationError):
            _create(db, security_level="secret")
        with pytest.raises(ValidationError):
            _create(db, title="   ")
        with pytest.raises(ValidationError):
            _create(db, content="x" * 4001)
        with pytest.raises(ValidationError):
            _create(db, kind="fact")
    finally:
        db.close()


def test_missing_entry_raises_stable_error(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.read() as conn:
            with pytest.raises(MemoryNotFoundError):
                _store().require(
                    conn, "123e4567-e89b-42d3-a456-426614174000"
                )
    finally:
        db.close()


def test_delete_cascades_revisions(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        entry = _create(db)
        with db.transaction() as conn:
            _store().delete(conn, entry.id)
        with db.read() as conn:
            assert _store().get(conn, entry.id) is None
            assert conn.execute(
                "SELECT COUNT(*) FROM memory_entry_revisions WHERE entry_id = ?",
                (entry.id,),
            ).fetchone()[0] == 0
    finally:
        db.close()


def test_confirmation_tokens_are_one_time_and_target_bound(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    service = ConfirmationService()
    entry_id = "123e4567-e89b-42d3-a456-426614174000"
    other_id = "123e4567-e89b-42d3-a456-426614174001"
    try:
        with db.transaction() as conn:
            issued = service.issue(
                conn,
                operation="memory_forget",
                target_kind="memory_entry",
                target_id=entry_id,
                expected_revision=3,
                audience="local",
                now=NOW,
            )
        token = issued["confirmation_token"]

        with db.transaction() as conn:
            with pytest.raises(MemoryConfirmationRequiredError):
                service.consume(
                    conn,
                    token,
                    operation="memory_forget",
                    target_kind="memory_entry",
                    target_id=other_id,
                    expected_revision=3,
                    now=NOW,
                )
            with pytest.raises(MemoryConfirmationRequiredError):
                service.consume(
                    conn,
                    token,
                    operation="memory_forget",
                    target_kind="memory_entry",
                    target_id=entry_id,
                    expected_revision=4,
                    now=NOW,
                )
            with pytest.raises(MemoryConfirmationRequiredError):
                service.consume(
                    conn,
                    token,
                    operation="memory_forget",
                    target_kind="memory_entry",
                    target_id=entry_id,
                    expected_revision=3,
                    audience="cloud",
                    now=NOW,
                )
            consumed = service.consume(
                conn,
                token,
                operation="memory_forget",
                target_kind="memory_entry",
                target_id=entry_id,
                expected_revision=3,
                now=NOW,
            )
        assert consumed["target_id"] == entry_id

        with db.transaction() as conn:
            with pytest.raises(MemoryConfirmationRequiredError):
                service.consume(
                    conn,
                    token,
                    operation="memory_forget",
                    target_kind="memory_entry",
                    target_id=entry_id,
                    expected_revision=3,
                    now=NOW,
                )
    finally:
        db.close()


def test_expired_confirmation_is_rejected(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    service = ConfirmationService()
    try:
        with db.transaction() as conn:
            issued = service.issue(
                conn,
                operation="memory_rebuild",
                target_kind="memory_scope",
                target_id="global",
                now=NOW,
                ttl_seconds=60,
            )
        with db.transaction() as conn:
            with pytest.raises(MemoryConfirmationRequiredError):
                service.consume(
                    conn,
                    issued["confirmation_token"],
                    operation="memory_rebuild",
                    target_kind="memory_scope",
                    target_id="global",
                    now=NOW + timedelta(seconds=61),
                )
            pruned = service.prune_expired(
                conn, now=NOW + timedelta(seconds=61)
            )
        assert pruned == 1
    finally:
        db.close()


def test_permission_epoch_and_observation_watermark(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            assert permission_epoch(conn) == 0
            assert observation_started_at(conn) is None
            assert bump_permission_epoch(conn, now=NOW) == 1
            assert bump_permission_epoch(conn, now=NOW) == 2
            assert mark_observation_started(conn, now=NOW) == NOW
            assert mark_observation_started(
                conn, now=NOW + timedelta(minutes=5)
            ) == NOW
        with db.read() as conn:
            assert permission_epoch(conn) == 2
            assert observation_started_at(conn) == NOW
    finally:
        db.close()
