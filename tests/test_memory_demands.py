"""High-frequency demands: rolling windows, thresholds, and state machine."""

from __future__ import annotations

from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import ValidationError
from infoworld.domain.memory import (
    DEMAND_ALGORITHM_VERSION,
    derive_subject,
    sha256_hex,
)
from infoworld.memory.demands import DemandProjector
from infoworld.memory.entry_store import EntryStore
from infoworld.memory.events import EventRequest, MemoryEventService
from infoworld.memory.settings import HighFrequencyThresholds, MemorySettings
from infoworld.memory.suppression_key import (
    create_suppression,
    suppression_signature,
)
from infoworld.storage import Database

UTC = timezone.utc
NOW = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
FILTERS = [{"type": "category", "value": "contract"}]
OTHER_FILTERS = [{"type": "tag", "value": "invoice"}]
PINNED_FILTERS = [{"type": "tag", "value": "pinned"}]


# ---------------------------------------------------------------------------
# Harness
# ---------------------------------------------------------------------------
def _settings(**overrides) -> MemorySettings:
    values = {"demand_collection_enabled": True, "time_zone": "UTC"}
    values.update(overrides)
    return MemorySettings(**values)


def _window(item: dict, days: int) -> dict:
    for window in item["windows"]:
        if window["window_days"] == days:
            return window
    raise AssertionError(f"window {days} is missing from the payload")


class _Harness:
    """Small helper that keeps every write inside its own transaction."""

    def __init__(self, tmp_path, settings: MemorySettings | None = None) -> None:
        self.data_dir = tmp_path
        self.database = Database(tmp_path / "db.sqlite")
        self.settings = settings or _settings()
        self.events = MemoryEventService(self.database, tmp_path)
        self.projector = DemandProjector(self.database)
        self.store = EntryStore()
        self._counter = 0

    def close(self) -> None:
        self.database.close()

    # -- writes -------------------------------------------------------
    def record(
        self,
        *,
        days_ago: float = 0,
        seconds_ago: float = 0,
        occurred_at: datetime | None = None,
        session: str | None = "s1",
        filters=FILTERS,
        event_type: str = "search",
        query: str | None = None,
        action_id: str | None = None,
        now: datetime | None = None,
    ):
        occurred = (
            occurred_at
            if occurred_at is not None
            else NOW - timedelta(days=days_ago, seconds=seconds_ago)
        )
        self._counter += 1
        identifier = action_id or f"action-{self._counter:04d}"
        with self.database.transaction() as conn:
            return self.events.record(
                conn,
                EventRequest(
                    action_id=identifier,
                    event_type=event_type,
                    session_id=session,
                    filters=filters,
                    query_text=query,
                    occurred_at=occurred,
                ),
                settings=self.settings,
                now=occurred if now is None else now,
            )

    def ensure(self, *, filters=FILTERS, intent: str = "retrieve", now=NOW):
        subject_type, subject_id, subject_json, subject_hash = derive_subject(
            "search", filters
        )
        with self.database.transaction() as conn:
            return self.projector.ensure_entry(
                conn,
                intent=intent,
                subject_type=subject_type,
                subject_id=subject_id,
                subject_json=subject_json,
                subject_hash=subject_hash,
                settings=self.settings,
                now=now,
            )

    def refresh(self, entry_id: str, *, now=NOW):
        with self.database.transaction() as conn:
            return self.projector.refresh_entry(
                conn, entry_id, settings=self.settings, now=now
            )

    def pin(self, entry_id: str, *, pinned: bool = True, now=NOW):
        with self.database.transaction() as conn:
            return self.store.set_pinned(
                conn,
                entry_id,
                pinned=pinned,
                expected_revision=None,
                actor="user",
                now=now,
            )

    def confirm(self, entry_id: str, *, now=NOW):
        with self.database.transaction() as conn:
            return self.store.confirm(
                conn, entry_id, expected_revision=None, actor="user", now=now
            )

    def reject(self, entry_id: str, *, now=NOW):
        with self.database.transaction() as conn:
            return self.store.reject(
                conn, entry_id, expected_revision=None, actor="user", now=now
            )

    def insert_demand_suppression(
        self, *, intent: str = "retrieve", filters=FILTERS
    ) -> str:
        subject_json = derive_subject("search", filters)[2]
        signature, key_id, _semantic = suppression_signature(
            self.data_dir,
            kind="demand",
            intent=intent,
            subject_json=subject_json,
            semantic_text=f"demand {intent} {subject_json}",
        )
        with self.database.transaction() as conn:
            return create_suppression(
                conn,
                signature=signature,
                key_id=key_id,
                reason_code="forget",
                now=NOW,
            )

    # -- reads --------------------------------------------------------
    def listing(self, *, now=NOW, **kwargs):
        with self.database.read() as conn:
            return self.projector.list_demands(
                conn, settings=self.settings, now=now, **kwargs
            )

    def entry(self, entry_id: str):
        with self.database.read() as conn:
            return self.store.require(conn, entry_id)

    def revisions(self, entry_id: str) -> list:
        with self.database.read() as conn:
            return conn.execute(
                "SELECT revision, status, change_reason, actor "
                "FROM memory_entry_revisions WHERE entry_id = ? "
                "ORDER BY revision",
                (entry_id,),
            ).fetchall()

    def demand_rows(self, entry_id: str) -> dict:
        with self.database.read() as conn:
            return {
                int(row["window_days"]): row
                for row in conn.execute(
                    "SELECT * FROM memory_demands WHERE entry_id = ?",
                    (entry_id,),
                )
            }

    def counts(self) -> dict:
        with self.database.read() as conn:
            return {
                table: int(
                    conn.execute(
                        f"SELECT COUNT(*) AS total FROM {table}"
                    ).fetchone()["total"]
                )
                for table in ("memory_entries", "memory_demands")
            }


def _strong_events(harness: _Harness, **overrides) -> None:
    """Five counted events over five days and three sessions (met)."""

    for index, days in enumerate((20, 15, 10, 5, 1)):
        harness.record(days_ago=days, session=f"s{index % 3}", **overrides)


# ---------------------------------------------------------------------------
# Rolling windows
# ---------------------------------------------------------------------------
def test_rolling_windows_count_and_compare_the_previous_window(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        # Oldest first so the observation watermark covers every window.
        harness.record(days_ago=45, session="s0")
        harness.record(days_ago=20, session="s1")
        harness.record(days_ago=9, session="s2")
        harness.record(days_ago=2, session="s3")
        entry = harness.ensure()
        assert entry is not None
        item = harness.refresh(entry.id)

        seven = _window(item, 7)
        thirty = _window(item, 30)
        ninety = _window(item, 90)
        assert seven["qualified_count"] == 1
        assert thirty["qualified_count"] == 3
        assert ninety["qualified_count"] == 4
        assert seven["previous_qualified_count"] == 1
        assert seven["delta"] == 0
        assert thirty["previous_qualified_count"] == 1
        assert thirty["delta"] == 2
        assert ninety["previous_qualified_count"] == 0
        assert ninety["delta"] == 4

        assert seven["active_days"] == 1
        assert thirty["active_days"] == 3
        assert thirty["distinct_sessions"] == 3
        assert thirty["raw_event_count"] == 3
        assert ninety["active_days"] == 4
        assert ninety["distinct_sessions"] == 4

        # Left-closed right-open UTC bounds (UTC has no DST).
        assert thirty["window_end"] == "2026-11-27T12:00:00.000000+00:00"
        assert thirty["window_start"] == "2026-10-28T12:00:00.000000+00:00"
        assert thirty["as_of"] == "2026-11-27T12:00:00.000000+00:00"
        assert thirty["time_zone"] == "UTC"
        assert thirty["backfill_status"] == "none"
        assert thirty["algorithm_version"] == DEMAND_ALGORITHM_VERSION
        assert thirty["event_watermark"] == 4
        assert thirty["half_life_days"] == harness.settings.half_life_days
        assert thirty["settings_hash"] == harness.settings.settings_hash
        assert thirty["retained_window_first"] == "2026-11-07T12:00:00.000000+00:00"
        assert thirty["retained_window_last"] == "2026-11-25T12:00:00.000000+00:00"

        stored = harness.demand_rows(entry.id)
        assert sorted(stored) == [7, 30, 90]
        assert stored[30]["qualified_count"] == 3
        assert stored[30]["delta"] == 2
        assert stored[30]["backfill_status"] == "none"
    finally:
        harness.close()


def test_windows_are_cut_on_the_local_calendar_across_dst(tmp_path) -> None:
    settings = _settings(time_zone="Europe/Berlin")
    harness = _Harness(tmp_path, settings=settings)
    as_of = datetime(2026, 4, 2, 12, 0, tzinfo=UTC)  # 14:00 CEST
    try:
        # Berlin switches to CEST on 2026-03-29; the 7-day window therefore
        # starts at 13:00Z (14:00 CET), not 12:00Z.
        harness.record(
            session="s0",
            action_id="boundary-inside",
            occurred_at=datetime(2026, 3, 26, 12, 59, 59, tzinfo=UTC),
            now=datetime(2026, 3, 26, 12, 59, 59, tzinfo=UTC),
        )
        harness.record(
            session="s1",
            action_id="at-start",
            occurred_at=datetime(2026, 3, 26, 13, 0, tzinfo=UTC),
            now=datetime(2026, 3, 26, 13, 0, tzinfo=UTC),
        )
        harness.record(
            session="s2",
            action_id="dst-early",
            occurred_at=datetime(2026, 3, 29, 0, 30, tzinfo=UTC),
            now=datetime(2026, 3, 29, 0, 30, tzinfo=UTC),
        )
        harness.record(
            session="s3",
            action_id="dst-late",
            occurred_at=datetime(2026, 3, 29, 22, 30, tzinfo=UTC),
            now=datetime(2026, 3, 29, 22, 30, tzinfo=UTC),
        )
        entry = harness.ensure()
        assert entry is not None
        item = harness.refresh(entry.id, now=as_of)

        seven = _window(item, 7)
        assert seven["window_start"] == "2026-03-26T13:00:00.000000+00:00"
        assert seven["window_end"] == "2026-04-02T12:00:00.000000+00:00"
        assert seven["time_zone"] == "Europe/Berlin"
        # The 12:59:59Z event sits in the previous left-closed window.
        assert seven["qualified_count"] == 3
        assert seven["previous_qualified_count"] == 1
        assert seven["window_coverage"] == "full"
        # 00:30Z and 22:30Z are the same UTC day but different Berlin days.
        assert seven["active_days"] == 3
        ninety = _window(item, 90)
        assert ninety["qualified_count"] == 4
        assert ninety["active_days"] == 3
        assert ninety["window_coverage"] == "partial"
    finally:
        harness.close()


def test_window_coverage_reflects_the_observation_watermark(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        early = NOW - timedelta(days=120)
        harness.record(days_ago=120, session="s0", now=early)
        harness.record(days_ago=1, session="s1")
        entry = harness.ensure()
        assert entry is not None
        item = harness.refresh(entry.id)
        for days in (7, 30, 90):
            assert _window(item, days)["window_coverage"] == "full"
        assert _window(item, 90)["observation_started_at"] == (
            "2026-07-30T12:00:00.000000+00:00"
        )

        # A late enablement makes every window partial even though events exist.
        late = _Harness(tmp_path / "late")
        try:
            late.record(days_ago=200, session="s0", now=NOW)
            waited = late.ensure()
            assert waited is not None
            item = late.refresh(waited.id)
            for days in (7, 30, 90):
                window = _window(item, days)
                assert window["window_coverage"] == "partial"
                assert window["observation_started_at"] == (
                    "2026-11-27T12:00:00.000000+00:00"
                )
        finally:
            late.close()
    finally:
        harness.close()


# ---------------------------------------------------------------------------
# Decay
# ---------------------------------------------------------------------------
def test_decayed_score_weights_recent_events_more_and_uses_half_life(
    tmp_path,
) -> None:
    harness = _Harness(tmp_path)
    try:
        harness.record(days_ago=10, session="s-far", filters=OTHER_FILTERS)
        harness.record(days_ago=1, session="s-near", filters=FILTERS)
        far = harness.refresh(harness.ensure(filters=OTHER_FILTERS).id)
        near = harness.refresh(harness.ensure(filters=FILTERS).id)
        assert (
            _window(near, 30)["decayed_score"]
            > _window(far, 30)["decayed_score"]
        )
        assert _window(far, 7)["qualified_count"] == 0
        assert _window(far, 7)["decayed_score"] == 0.0
        # A future event is never counted and cannot inflate the decay score.
        future = harness.ensure(filters=PINNED_FILTERS)
        harness.record(days_ago=-1, session="s-future", filters=PINNED_FILTERS)
        item = harness.refresh(future.id)
        for days in (7, 30, 90):
            assert _window(item, days)["qualified_count"] < 1
            assert _window(item, days)["decayed_score"] == 0.0

        # Exactly ten days old: weight is 0.5 ** (10 / half_life_days).
        ten_days = datetime(2026, 11, 17, 12, 0, tzinfo=UTC)
        for half_life, expected in (
            (10, 0.5),
            (20, 0.5**0.5),
            (30, 0.5 ** (10 / 30)),
        ):
            harness.settings = _settings(half_life_days=half_life)
            entry = harness.ensure(filters=OTHER_FILTERS, now=NOW)
            item = harness.refresh(entry.id, now=ten_days + timedelta(days=10))
            assert _window(item, 30)["half_life_days"] == half_life
            assert _window(item, 30)["decayed_score"] == pytest.approx(expected)
    finally:
        harness.close()


# ---------------------------------------------------------------------------
# Thresholds
# ---------------------------------------------------------------------------
def test_threshold_met_promotes_to_a_derived_active_entry(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        _strong_events(harness)
        entry = harness.ensure()
        assert entry is not None
        assert entry.status == "candidate"
        assert entry.origin == "rule"
        assert entry.is_derived is True
        assert entry.algorithm_version == DEMAND_ALGORITHM_VERSION
        assert entry.intent == "retrieve"
        assert entry.content_hash
        item = harness.refresh(entry.id)
        assert item["status"] == "active"
        assert item["activity_state"] == "active"
        assert item["emerging"] is False
        assert item["is_derived"] is True
        assert item["origin"] == "rule"
        assert _window(item, 30)["qualified_count"] == 5
        assert _window(item, 30)["active_days"] == 5
        assert _window(item, 30)["distinct_sessions"] == 3
        assert harness.entry(entry.id).current_revision == 2
        assert [row["change_reason"] for row in harness.revisions(entry.id)] == [
            "create",
            "promotion",
        ]
        assert [
            row["actor"] for row in harness.revisions(entry.id)
        ] == ["rule", "rule"]
    finally:
        harness.close()


def test_threshold_unmet_stays_a_candidate_and_is_emerging(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        for days in (3, 2, 1):
            harness.record(days_ago=days, session="only-one-session")
        entry = harness.ensure()
        assert entry is not None
        item = harness.refresh(entry.id)
        assert item["status"] == "candidate"
        assert item["emerging"] is True
        assert item["activity_state"] == "candidate"
        assert _window(item, 30)["qualified_count"] == 3
        assert _window(item, 30)["distinct_sessions"] == 1
        assert harness.entry(entry.id).current_revision == 1
    finally:
        harness.close()


def test_thresholds_met_uses_the_configured_high_frequency_settings(
    tmp_path,
) -> None:
    harness = _Harness(tmp_path)
    try:
        relaxed = _settings(
            high_frequency=HighFrequencyThresholds(
                window_days=7,
                min_count=2,
                min_active_days=2,
                min_distinct_sessions=1,
            )
        )
        assert harness.projector.thresholds_met(
            {
                "window_days": 7,
                "qualified_count": 2,
                "active_days": 2,
                "distinct_sessions": 1,
            },
            relaxed,
        )
        assert not harness.projector.thresholds_met(
            {
                "window_days": 7,
                "qualified_count": 1,
                "active_days": 2,
                "distinct_sessions": 1,
            },
            relaxed,
        )
        assert harness.projector.thresholds_met(
            {
                "window_days": 30,
                "qualified_count": 5,
                "active_days": 3,
                "distinct_sessions": 3,
            },
            harness.settings,
        )
        assert not harness.projector.thresholds_met(
            {
                "window_days": 30,
                "qualified_count": 5,
                "active_days": 3,
                "distinct_sessions": 2,
            },
            harness.settings,
        )
        with pytest.raises(TypeError):
            harness.projector.thresholds_met({}, "not-settings")
    finally:
        harness.close()


# ---------------------------------------------------------------------------
# State machine
# ---------------------------------------------------------------------------
def test_unconfirmed_active_demotes_when_the_threshold_drops(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        for index, days in enumerate((60, 55, 50, 45, 40)):
            harness.record(days_ago=days, session=f"s{index % 3}")
        entry = harness.ensure()
        assert entry is not None
        earlier = NOW - timedelta(days=30)
        item = harness.refresh(entry.id, now=earlier)
        assert item["status"] == "active"
        promoted_revision = harness.entry(entry.id).current_revision
        assert promoted_revision == 2

        item = harness.refresh(entry.id)
        assert item["status"] == "candidate"
        assert item["activity_state"] == "candidate"
        assert item["emerging"] is True
        assert _window(item, 30)["qualified_count"] == 0
        assert _window(item, 90)["qualified_count"] == 5
        assert harness.entry(entry.id).current_revision == promoted_revision + 1
        assert [row["change_reason"] for row in harness.revisions(entry.id)] == [
            "create",
            "promotion",
            "demote",
        ]
    finally:
        harness.close()


def test_valid_confirmation_keeps_active_below_threshold(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        for index, days in enumerate((60, 55, 50, 45, 40)):
            harness.record(days_ago=days, session=f"s{index % 3}")
        entry = harness.ensure()
        assert entry is not None
        earlier = NOW - timedelta(days=30)
        harness.refresh(entry.id, now=earlier)
        confirmed = harness.confirm(entry.id, now=earlier)
        assert confirmed.status == "active"
        confirmed_revision = harness.entry(entry.id).current_revision

        item = harness.refresh(entry.id)
        assert item["status"] == "active"
        assert item["confirmed_assertion"] is True
        assert item["user_confirmed"] is True
        assert item["activity_state"] == "confirmed_assertion"
        assert _window(item, 30)["qualified_count"] == 0
        assert harness.entry(entry.id).current_revision == confirmed_revision

        # A confirmed entry with no activity for 90 days stays active and is
        # reported as stale instead of being archived.
        later = NOW + timedelta(days=200)
        item = harness.refresh(entry.id, now=later)
        assert item["status"] == "active"
        assert item["activity_state"] == "stale"
        assert _window(item, 90)["qualified_count"] == 0
        assert harness.entry(entry.id).current_revision == confirmed_revision
    finally:
        harness.close()


def test_ninety_days_without_activity_archives_unpinned_demand(
    tmp_path,
) -> None:
    harness = _Harness(tmp_path)
    try:
        _strong_events(harness)
        entry = harness.ensure()
        assert entry is not None
        assert harness.refresh(entry.id)["status"] == "active"

        later = NOW + timedelta(days=200)
        item = harness.refresh(entry.id, now=later)
        assert item["status"] == "archived"
        assert item["activity_state"] == "archived"
        for days in (7, 30, 90):
            assert _window(item, days)["qualified_count"] == 0
        assert harness.entry(entry.id).status == "archived"
        assert [row["change_reason"] for row in harness.revisions(entry.id)][-1] == (
            "archive"
        )
    finally:
        harness.close()


def test_pinned_demand_is_not_archived_but_marked_stale(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        _strong_events(harness)
        entry = harness.ensure()
        assert entry is not None
        assert harness.refresh(entry.id)["status"] == "active"
        harness.pin(entry.id)

        later = NOW + timedelta(days=200)
        item = harness.refresh(entry.id, now=later)
        assert item["status"] == "active"
        assert item["activity_state"] == "stale"
        assert item["pinned"] is True
        assert _window(item, 90)["qualified_count"] == 0
        assert harness.entry(entry.id).status == "active"

        # Pin never promotes a below-threshold candidate on its own.
        weak_filters = [{"type": "tag", "value": "weak"}]
        harness.record(days_ago=2, session="weak", filters=weak_filters)
        weak = harness.ensure(filters=weak_filters)
        assert weak is not None
        harness.pin(weak.id)
        item = harness.refresh(weak.id)
        assert item["status"] == "candidate"
        assert item["pinned"] is True
        assert item["emerging"] is True
    finally:
        harness.close()


def test_archived_demand_with_new_event_returns_to_candidate(tmp_path) -> None:
    settings = _settings(
        high_frequency=HighFrequencyThresholds(
            window_days=30,
            min_count=1,
            min_active_days=1,
            min_distinct_sessions=1,
        )
    )
    harness = _Harness(tmp_path, settings=settings)
    try:
        _strong_events(harness)
        entry = harness.ensure()
        assert entry is not None
        assert harness.refresh(entry.id)["status"] == "active"
        later = NOW + timedelta(days=200)
        assert harness.refresh(entry.id, now=later)["status"] == "archived"

        harness.record(
            occurred_at=later + timedelta(hours=1),
            session="s1",
            now=later + timedelta(hours=1),
        )
        item = harness.refresh(entry.id, now=later + timedelta(hours=2))
        # A single event revives the projection to a candidate, never straight
        # back to active, even though it already clears the relaxed threshold
        # (``emerging`` is false precisely because the threshold is already met).
        assert item["status"] == "candidate"
        assert item["activity_state"] == "candidate"
        assert item["emerging"] is False
        assert [row["change_reason"] for row in harness.revisions(entry.id)][
            -1
        ] == "revive"
        # The next evaluation re-applies the thresholds.
        item = harness.refresh(entry.id, now=later + timedelta(hours=2))
        assert item["status"] == "active"
    finally:
        harness.close()


def test_manual_archive_is_not_revived_by_existing_evidence(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        _strong_events(harness)
        entry = harness.ensure()
        assert entry is not None
        assert harness.refresh(entry.id)["status"] == "active"
        with harness.database.transaction() as conn:
            harness.store.update(
                conn,
                entry.id,
                changes={"status": "archived"},
                actor="user",
                reason="archive",
                now=NOW,
            )
        archived_revision = harness.entry(entry.id).current_revision

        # The recent evidence predates the archive, so a rebuild keeps the
        # user's manual archive instead of reviving the demand.
        item = harness.refresh(entry.id, now=NOW + timedelta(minutes=5))
        assert item["status"] == "archived"
        assert item["activity_state"] == "archived"
        assert _window(item, 90)["qualified_count"] == 5
        assert harness.entry(entry.id).current_revision == archived_revision
    finally:
        harness.close()


def test_rejected_demand_is_not_revived_by_new_events(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        harness.record(days_ago=5, session="s1")
        entry = harness.ensure()
        assert entry is not None
        harness.reject(entry.id)
        rejected_revision = harness.entry(entry.id).current_revision
        harness.record(days_ago=4, session="s1")
        harness.record(days_ago=3, session="s2")
        item = harness.refresh(entry.id)
        assert item["status"] == "rejected"
        assert item["activity_state"] == "rejected"
        assert harness.entry(entry.id).current_revision == rejected_revision
        assert _window(item, 30)["qualified_count"] == 3
    finally:
        harness.close()


def test_statistics_refresh_never_creates_a_semantic_revision(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        _strong_events(harness)
        entry = harness.ensure()
        assert entry is not None
        first = harness.refresh(entry.id)
        row = harness.entry(entry.id)
        baseline = (row.current_revision, row.updated_at)
        assert baseline[0] == 2

        second = harness.refresh(entry.id, now=NOW + timedelta(minutes=5))
        row = harness.entry(entry.id)
        assert (row.current_revision, row.updated_at) == baseline
        assert second["revision"] == first["revision"]
        assert len(harness.revisions(entry.id)) == 2
        stored = harness.demand_rows(entry.id)
        assert stored[30]["updated_at"] == "2026-11-27T12:05:00.000000+00:00"
    finally:
        harness.close()


# ---------------------------------------------------------------------------
# Evidence shape / suppression
# ---------------------------------------------------------------------------
def test_raw_event_count_includes_folded_duplicates_but_not_open(
    tmp_path,
) -> None:
    harness = _Harness(tmp_path)
    try:
        harness.record(seconds_ago=5, session="s1", query="contract renewals")
        duplicate = harness.record(
            seconds_ago=1, session="s1", query="contract renewals"
        )
        opened = harness.record(
            seconds_ago=1, session="s1", event_type="open"
        )
        assert duplicate is not None and duplicate["is_counted"] is False
        assert opened is not None and opened["promotion_eligible"] is False
        entry = harness.ensure()
        assert entry is not None
        item = harness.refresh(entry.id)
        thirty = _window(item, 30)
        assert thirty["raw_event_count"] == 2
        assert thirty["qualified_count"] == 1
        assert thirty["active_days"] == 1
        assert thirty["distinct_sessions"] == 1
    finally:
        harness.close()


def test_ensure_entry_validates_the_canonical_subject(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        subject_type, subject_id, subject_json, subject_hash = derive_subject(
            "search", FILTERS
        )
        non_canonical = '[{"type": "category", "value": "contract"}]'
        with harness.database.transaction() as conn:
            with pytest.raises(ValidationError):
                harness.projector.ensure_entry(
                    conn,
                    intent="retrieve",
                    subject_type=subject_type,
                    subject_id=subject_id,
                    subject_json=subject_json,
                    subject_hash="0" * 64,
                    settings=harness.settings,
                    now=NOW,
                )
            # A hash over the raw, non-canonical text never aggregates: the
            # stored identity is always the canonical filter list.
            with pytest.raises(ValidationError):
                harness.projector.ensure_entry(
                    conn,
                    intent="retrieve",
                    subject_type=subject_type,
                    subject_id=subject_id,
                    subject_json=non_canonical,
                    subject_hash=sha256_hex(non_canonical),
                    settings=harness.settings,
                    now=NOW,
                )
            # Non-canonical text plus the canonical hash is normalised, not
            # rejected, so callers may pass their own JSON formatting.
            entry = harness.projector.ensure_entry(
                conn,
                intent="retrieve",
                subject_type=subject_type,
                subject_id=subject_id,
                subject_json=non_canonical,
                subject_hash=subject_hash,
                settings=harness.settings,
                now=NOW,
            )
        assert entry is not None
        assert entry.subject_json == subject_json
    finally:
        harness.close()


def test_ensure_entry_prefers_the_newest_non_rejected_row(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        first = harness.ensure()
        assert first is not None
        subject_type, subject_id, subject_json, subject_hash = derive_subject(
            "search", FILTERS
        )
        with harness.database.transaction() as conn:
            newer = harness.store.create(
                conn,
                kind="demand",
                title="Duplicate demand",
                content="Same intent and subject",
                status="candidate",
                origin="rule",
                is_derived=True,
                intent="retrieve",
                subject=FILTERS,
                algorithm_version=DEMAND_ALGORITHM_VERSION,
                actor="rule",
                reason="create",
                now=NOW + timedelta(minutes=1),
            )
        assert harness.ensure().id == newer.id
        # A rejected newest row must not shadow a usable one.
        harness.reject(newer.id, now=NOW + timedelta(minutes=2))
        picked = harness.ensure()
        assert picked is not None
        assert picked.id == first.id
        assert picked.status == "candidate"
    finally:
        harness.close()


def test_suppressed_identity_is_never_created(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        suppression_id = harness.insert_demand_suppression()
        assert suppression_id
        entry = harness.ensure()
        assert entry is None
        assert harness.counts()["memory_entries"] == 0
        # A different identity is still allowed and stays idempotent.
        allowed = harness.ensure(filters=OTHER_FILTERS)
        assert allowed is not None
        repeated = harness.ensure(filters=OTHER_FILTERS)
        assert repeated is not None
        assert repeated.id == allowed.id
        assert harness.counts()["memory_entries"] == 1
    finally:
        harness.close()


# ---------------------------------------------------------------------------
# Listing
# ---------------------------------------------------------------------------
def test_list_demands_ordering_windows_and_limits(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        _strong_events(harness)
        strong = harness.ensure()
        assert strong is not None
        harness.refresh(strong.id)

        for days in (2, 1):
            harness.record(days_ago=days, session="weak", filters=OTHER_FILTERS)
        weak = harness.ensure(filters=OTHER_FILTERS)
        assert weak is not None
        harness.refresh(weak.id)

        harness.record(days_ago=1, session="pinned", filters=PINNED_FILTERS)
        pinned = harness.ensure(filters=PINNED_FILTERS)
        assert pinned is not None
        harness.refresh(pinned.id)
        harness.pin(pinned.id)

        listing = harness.listing()
        assert listing["count"] == 3
        assert listing["windows"] == [7, 30, 90]
        assert listing["backfill_status"] == "none"
        assert listing["algorithm_version"] == DEMAND_ALGORITHM_VERSION
        assert listing["settings_hash"] == harness.settings.settings_hash
        order = [item["entry_id"] for item in listing["demands"]]
        assert order == [pinned.id, strong.id, weak.id]
        assert len(listing["demands"][0]["windows"]) == 3
        assert _window(listing["demands"][0], 30)["window_days"] == 30

        limited = harness.listing(limit=1)
        assert limited["count"] == 1
        assert limited["demands"][0]["entry_id"] == pinned.id
        active_only = harness.listing(status="active")
        assert [item["entry_id"] for item in active_only["demands"]] == [
            strong.id
        ]
        subset = harness.listing(windows=[30])
        assert [
            window["window_days"] for window in subset["demands"][0]["windows"]
        ] == [30]

        with pytest.raises(ValidationError):
            harness.listing(limit=0)
        with pytest.raises(ValidationError):
            harness.listing(limit=201)
        with pytest.raises(ValidationError):
            harness.listing(windows=[14])
        with pytest.raises(ValidationError):
            harness.listing(status="unknown")
    finally:
        harness.close()


def test_session_less_events_never_contribute_distinct_sessions(
    tmp_path,
) -> None:
    harness = _Harness(tmp_path)
    try:
        for days in (10, 8, 6, 4, 1):
            harness.record(days_ago=days, session=None)
        entry = harness.ensure()
        assert entry is not None
        item = harness.refresh(entry.id)
        thirty = _window(item, 30)
        # Session-less actions are real evidence, but they can never fake the
        # session diversity the promotion threshold requires.
        assert thirty["qualified_count"] == 5
        assert thirty["active_days"] == 5
        assert thirty["distinct_sessions"] == 0
        assert item["status"] == "candidate"
        assert item["emerging"] is True
    finally:
        harness.close()


def test_refresh_all_updates_every_demand_entry(tmp_path) -> None:
    harness = _Harness(tmp_path)
    try:
        _strong_events(harness)
        strong = harness.ensure()
        assert strong is not None
        harness.record(days_ago=2, session="weak", filters=OTHER_FILTERS)
        weak = harness.ensure(filters=OTHER_FILTERS)
        assert weak is not None
        with harness.database.transaction() as conn:
            note = harness.store.create(
                conn,
                kind="note",
                title="Not a demand",
                content="Plain note entries have no rolling windows",
                status="active",
                origin="user",
                is_derived=False,
                actor="user",
                reason="create",
                now=NOW,
            )
            with pytest.raises(ValidationError):
                harness.projector.refresh_entry(
                    conn, note.id, settings=harness.settings, now=NOW
                )
        with harness.database.transaction() as conn:
            result = harness.projector.refresh_all(
                conn, settings=harness.settings, now=NOW
            )
        assert result["refreshed"] == 2
        assert result["failed"] == 0
        assert set(result["entry_ids"]) == {strong.id, weak.id}
        assert result["algorithm_version"] == DEMAND_ALGORITHM_VERSION
        assert result["backfill_status"] == "none"
        assert harness.counts()["memory_demands"] == 6
        assert harness.entry(strong.id).status == "active"
        assert harness.entry(weak.id).status == "candidate"
    finally:
        harness.close()


def test_list_demands_reports_a_never_projected_window_as_partial(
    tmp_path,
) -> None:
    harness = _Harness(tmp_path)
    try:
        entry = harness.ensure()
        assert entry is not None
        listing = harness.listing()
        item = listing["demands"][0]
        assert item["entry_id"] == entry.id
        assert item["status"] == "candidate"
        assert item["emerging"] is True
        for days in (7, 30, 90):
            window = _window(item, days)
            assert window["qualified_count"] == 0
            assert window["window_coverage"] == "partial"
        assert harness.counts()["memory_demands"] == 0
    finally:
        harness.close()
