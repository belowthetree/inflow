"""Composition metrics (design §6 / contract §4.1).

The tests pin the exact seven measurements, the fail-closed visibility rules
(deleted/secret/unknown security removed before aggregation), the multi-valued
non-additivity rule, UTC -> request-time-zone month buckets, hash-conflict
handling and the absence of per-item queries.  All data lives in a throwaway
SQLite database under ``tmp_path``.
"""

from __future__ import annotations

import hashlib
import json
import uuid
from datetime import datetime, timedelta, timezone

import pytest

from infoworld.domain.errors import ValidationError
from infoworld.domain.memory import COMPOSITION_ALGORITHM_VERSION
from infoworld.domain.validation import format_timestamp
from infoworld.memory.composition import (
    HASH_SIZE_CONFLICT,
    SOURCE_NOT_APPLICABLE,
    UNKNOWN_BUCKET,
    CompositionService,
)
from infoworld.memory.settings import MemorySettings, save_memory_settings
from infoworld.memory.timezones import resolve_time_zone
from infoworld.storage import Database

UTC = timezone.utc
AS_OF = datetime(2026, 11, 27, 12, 0, tzinfo=UTC)
TZ_UTC = resolve_time_zone("UTC")
TZ_SHANGHAI = resolve_time_zone("Asia/Shanghai")

ZERO_TOTALS = {
    "item_count": 0,
    "asset_count": 0,
    "inline_bytes": 0,
    "logical_bytes": 0,
    "managed_logical_bytes": 0,
    "referenced_bytes": 0,
    "managed_unique_bytes": 0,
    "additive": False,
    "not_applicable": [],
}


# ---------------------------------------------------------------------------
# Fixtures and helpers
# ---------------------------------------------------------------------------


@pytest.fixture()
def db(tmp_path) -> Database:
    database = Database(tmp_path / "db.sqlite")
    try:
        yield database
    finally:
        database.close()


@pytest.fixture()
def service(db: Database) -> CompositionService:
    return CompositionService(db)


def _id(value: int) -> str:
    return str(uuid.UUID(int=value))


def _digest(seed: str) -> str:
    return hashlib.sha256(seed.encode("utf-8")).hexdigest()


def _ts(value: datetime) -> str:
    return format_timestamp(value)


def _item(
    conn,
    item_id: str,
    *,
    title: str = "Item",
    primary_type: str = "note",
    security_level: str = "normal",
    cloud_policy: str = "local_only",
    created_at: datetime = AS_OF,
    category: str | None = None,
    tags: tuple[str, ...] = (),
    tags_json: str | None = None,
    deleted_at: datetime | None = None,
) -> str:
    """Insert one item row with explicit, test-controlled columns."""

    conn.execute(
        "INSERT INTO items (id, title, primary_type, security_level, "
        "cloud_policy, current_revision, created_at, updated_at, summary, "
        "deleted_at, category, tags_json) "
        "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (
            item_id,
            title,
            primary_type,
            security_level,
            cloud_policy,
            1,
            _ts(created_at),
            _ts(created_at),
            None,
            _ts(deleted_at) if deleted_at is not None else None,
            category,
            tags_json if tags_json is not None else json.dumps(list(tags)),
        ),
    )
    return item_id


def _asset(
    conn,
    asset_id: str,
    item_id: str,
    *,
    storage_mode: str = "inline",
    size_bytes: int = 0,
    sha256: str | None = None,
    mime_type: str = "text/plain",
    created_at: datetime = AS_OF,
) -> str:
    """Insert one asset row; managed assets get the required object key."""

    digest = sha256 or _digest(asset_id)
    object_key = f"ab/cd/{digest}" if storage_mode == "managed" else None
    conn.execute(
        "INSERT INTO assets (id, item_id, storage_mode, object_key, "
        "original_name, mime_type, size_bytes, sha256, created_at) "
        "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (
            asset_id,
            item_id,
            storage_mode,
            object_key,
            "original.bin",
            mime_type,
            size_bytes,
            digest,
            _ts(created_at),
        ),
    )
    return asset_id


def _source(
    conn,
    source_id: str,
    item_id: str,
    *,
    kind: str = "text",
    source_app: str | None = None,
    captured_at: datetime = AS_OF,
) -> str:
    conn.execute(
        "INSERT INTO sources (id, item_id, kind, uri_or_path, captured_at, "
        "source_app, metadata_json) VALUES (?, ?, ?, ?, ?, ?, ?)",
        (source_id, item_id, kind, "mem://test", _ts(captured_at), source_app, "{}"),
    )
    return source_id


def _composition(
    service: CompositionService, db: Database, *, dimension: str, **kwargs
) -> dict:
    kwargs.setdefault("time_zone", TZ_UTC)
    with db.read() as conn:
        return service.composition(
            conn, dimension=dimension, as_of=AS_OF, **kwargs
        )


def _totals(service: CompositionService, db: Database, **kwargs) -> dict:
    kwargs.setdefault("time_zone", TZ_UTC)
    with db.read() as conn:
        return service.totals(
            conn, as_of=AS_OF, **kwargs
        )


def _overview(service: CompositionService, db: Database, **kwargs) -> dict:
    kwargs.setdefault("time_zone", TZ_UTC)
    with db.read() as conn:
        return service.overview(conn, as_of=AS_OF, **kwargs)


def _by_key(result: dict) -> dict[str, dict]:
    return {bucket["key"]: bucket for bucket in result["buckets"]}


def _seed_design_example(db: Database) -> tuple[str, str]:
    """Seed the design §6.3 example: 甲 (2 managed + 1 reference) / 乙 (inline)."""

    alpha, beta = _id(1), _id(2)
    shared = _digest("shared-managed")
    with db.transaction() as conn:
        _item(conn, alpha, title="Alpha", tags=("work", "personal"))
        _item(conn, beta, title="Beta", tags=("work",))
        _asset(
            conn,
            _id(101),
            alpha,
            storage_mode="managed",
            size_bytes=100,
            sha256=shared,
        )
        _asset(
            conn,
            _id(102),
            alpha,
            storage_mode="managed",
            size_bytes=100,
            sha256=shared,
        )
        _asset(
            conn,
            _id(103),
            alpha,
            storage_mode="reference",
            size_bytes=50,
            sha256=_digest("reference"),
        )
        _asset(
            conn,
            _id(104),
            beta,
            storage_mode="inline",
            size_bytes=20,
            sha256=_digest("inline"),
        )
    return alpha, beta


# ---------------------------------------------------------------------------
# Design §6.3 example
# ---------------------------------------------------------------------------


def test_design_example_reports_the_seven_measurements(
    service: CompositionService, db: Database
) -> None:
    _seed_design_example(db)
    result = _composition(service, db, dimension="tag")

    assert result["dimension"] == "tag"
    assert result["totals"] == {
        "item_count": 2,
        "asset_count": 4,
        "inline_bytes": 20,
        "logical_bytes": 270,
        "managed_logical_bytes": 200,
        "referenced_bytes": 50,
        # Two managed assets share one hash and are counted once.
        "managed_unique_bytes": 100,
        "additive": False,
        "not_applicable": [],
    }
    assert result["range"] == {"from": None, "to": None}

    buckets = _by_key(result)
    assert set(buckets) == {"work", "personal"}
    work = buckets["work"]
    assert work["item_count"] == 2
    assert work["asset_count"] == 4
    assert work["inline_bytes"] == 20
    assert work["logical_bytes"] == 270
    assert work["managed_logical_bytes"] == 200
    assert work["referenced_bytes"] == 50
    assert work["managed_unique_bytes"] == 100
    personal = buckets["personal"]
    assert personal["item_count"] == 1
    assert personal["asset_count"] == 3
    assert personal["inline_bytes"] == 0
    assert personal["logical_bytes"] == 250
    assert personal["managed_logical_bytes"] == 200
    assert personal["referenced_bytes"] == 50
    assert personal["managed_unique_bytes"] == 100

    # A tag is multi-valued: the buckets add up to 3, the library has 2 items.
    assert sum(bucket["item_count"] for bucket in result["buckets"]) == 3
    assert result["totals"]["item_count"] == 2
    for bucket in result["buckets"]:
        assert bucket["additive"] is False
        assert bucket["additive_item_count"] is False
        assert bucket["not_applicable"] == []
    assert result["additive"] is False
    assert result["coverage"] == {
        "state": "full",
        "unknown_count": 0,
        "stale": False,
        "reasons": [],
    }
    # The standalone totals read yields the same block, computed independently.
    assert _totals(service, db) == result["totals"]


def test_asset_dimensions_measure_matching_assets_only(
    service: CompositionService, db: Database
) -> None:
    _seed_design_example(db)
    result = _composition(service, db, dimension="storage_mode")
    buckets = _by_key(result)
    assert set(buckets) == {"inline", "managed", "reference"}
    assert buckets["managed"]["item_count"] == 1
    assert buckets["managed"]["asset_count"] == 2
    assert buckets["managed"]["managed_logical_bytes"] == 200
    assert buckets["managed"]["managed_unique_bytes"] == 100
    assert buckets["reference"]["asset_count"] == 1
    assert buckets["reference"]["referenced_bytes"] == 50
    # A reference asset never counts as managed local usage.
    assert buckets["reference"]["managed_unique_bytes"] == 0
    assert buckets["inline"]["inline_bytes"] == 20
    assert buckets["inline"]["managed_unique_bytes"] == 0
    # The three storage modes partition the assets, but the flags stay false:
    # only single-valued item counts may be additive.
    for bucket in result["buckets"]:
        assert bucket["additive"] is False
        assert bucket["additive_item_count"] is False
    assert sum(b["asset_count"] for b in result["buckets"]) == 4


# ---------------------------------------------------------------------------
# Empty library and single-valued dimensions
# ---------------------------------------------------------------------------


def test_empty_database_returns_zeros_and_full_coverage(
    service: CompositionService, db: Database
) -> None:
    result = _composition(service, db, dimension="primary_type")
    assert result["buckets"] == []
    assert result["totals"] == ZERO_TOTALS
    assert result["coverage"]["state"] == "full"

    overview = _overview(service, db)
    assert overview["totals"] == ZERO_TOTALS
    assert overview["by_primary_type"] == []
    assert overview["by_storage_mode"] == []
    assert overview["coverage"]["state"] == "full"
    assert _totals(service, db) == ZERO_TOTALS


def test_single_value_item_dimensions_are_additive(
    service: CompositionService, db: Database
) -> None:
    first, second, third = _id(1), _id(2), _id(3)
    with db.transaction() as conn:
        _item(conn, first, primary_type="note", category="Work")
        _asset(conn, _id(101), first, size_bytes=1, sha256=_digest("one"))
        _item(
            conn,
            second,
            primary_type="document",
            security_level="private",
            category="   ",
        )
        _asset(
            conn,
            _id(102),
            second,
            storage_mode="managed",
            size_bytes=4,
            sha256=_digest("two"),
        )
        _item(conn, third, primary_type="webpage")

    by_type = _by_key(_composition(service, db, dimension="primary_type"))
    assert set(by_type) == {"note", "document", "webpage"}
    assert by_type["note"]["item_count"] == 1
    assert by_type["note"]["inline_bytes"] == 1
    assert by_type["document"]["asset_count"] == 1
    assert by_type["document"]["managed_unique_bytes"] == 4
    assert by_type["webpage"]["logical_bytes"] == 0
    for bucket in by_type.values():
        # Every item lands in exactly one bucket, so item_count partitions.
        assert bucket["additive_item_count"] is True
        assert bucket["additive"] is False

    by_category = _by_key(_composition(service, db, dimension="category"))
    assert set(by_category) == {"Work", UNKNOWN_BUCKET}
    assert by_category["Work"]["item_count"] == 1
    assert by_category[UNKNOWN_BUCKET]["item_count"] == 2
    assert by_category[UNKNOWN_BUCKET]["additive_item_count"] is True

    by_security = _by_key(_composition(service, db, dimension="security_level"))
    assert set(by_security) == {"normal", "private"}
    assert by_security["normal"]["item_count"] == 2
    assert by_security["private"]["item_count"] == 1
    assert sum(b["item_count"] for b in by_security.values()) == 3

    totals = _totals(service, db)
    assert totals["item_count"] == 3
    assert totals["asset_count"] == 2
    assert totals["inline_bytes"] == 1
    assert totals["logical_bytes"] == 5
    assert totals["managed_unique_bytes"] == 4


def test_mime_type_is_normalised_and_unknown_when_blank(
    service: CompositionService, db: Database
) -> None:
    with db.transaction() as conn:
        _item(conn, _id(1), tags=("a",))
        _asset(conn, _id(101), _id(1), mime_type="Application/PDF", size_bytes=3)
        _item(conn, _id(2), tags=("b",))
        _asset(conn, _id(102), _id(2), mime_type="", size_bytes=5)

    buckets = _by_key(_composition(service, db, dimension="mime_type"))
    assert set(buckets) == {"application/pdf", UNKNOWN_BUCKET}
    assert buckets["application/pdf"]["item_count"] == 1
    assert buckets[UNKNOWN_BUCKET]["item_count"] == 1
    assert buckets[UNKNOWN_BUCKET]["additive_item_count"] is False


# ---------------------------------------------------------------------------
# Unknown / NULL classification
# ---------------------------------------------------------------------------


def test_null_blank_and_unknown_values_land_in_unknown_buckets(
    service: CompositionService, db: Database
) -> None:
    first, second, third, fourth = _id(1), _id(2), _id(3), _id(4)
    with db.transaction() as conn:
        _item(conn, first, tags=("work", ""), category=None)
        _asset(conn, _id(101), first, size_bytes=5)
        # Valid JSON, but not a tag array: unclassified instead of a tag value.
        _item(conn, second, primary_type="mystery", tags_json='{"tag": "work"}')
        _asset(conn, _id(102), second, size_bytes=7, mime_type="")
        _item(conn, third, tags=())
        _item(conn, fourth, tags_json="not json")
        # Unparsable stored timestamp: classified as unknown, never dropped
        # and never silently treated as year 1 or as "now".
        conn.execute(
            "UPDATE items SET created_at = ? WHERE id = ?",
            ("not-a-timestamp", second),
        )

    by_type = _by_key(_composition(service, db, dimension="primary_type"))
    assert set(by_type) == {"note", UNKNOWN_BUCKET}
    assert by_type["note"]["item_count"] == 3
    assert by_type[UNKNOWN_BUCKET]["item_count"] == 1
    assert by_type[UNKNOWN_BUCKET]["additive_item_count"] is True

    by_category = _by_key(_composition(service, db, dimension="category"))
    assert set(by_category) == {UNKNOWN_BUCKET}
    assert by_category[UNKNOWN_BUCKET]["item_count"] == 4

    by_tag = _by_key(_composition(service, db, dimension="tag"))
    assert set(by_tag) == {"work", UNKNOWN_BUCKET}
    assert by_tag["work"]["item_count"] == 1
    # The blank tag element, the non-array JSON and the malformed JSON are all
    # unknown; the untagged item simply has no tag value.
    assert by_tag[UNKNOWN_BUCKET]["item_count"] == 3
    # A single item can appear in both the value bucket and unknown.
    assert (
        by_tag["work"]["item_count"] + by_tag[UNKNOWN_BUCKET]["item_count"] == 4
    )

    by_month = _by_key(_composition(service, db, dimension="created_month"))
    assert set(by_month) == {"2026-11", UNKNOWN_BUCKET}
    assert by_month[UNKNOWN_BUCKET]["item_count"] == 1

    by_mime = _by_key(_composition(service, db, dimension="mime_type"))
    assert set(by_mime) == {"text/plain", UNKNOWN_BUCKET}
    assert by_mime[UNKNOWN_BUCKET]["item_count"] == 1

    totals = _totals(service, db)
    assert totals["item_count"] == 4
    assert totals["inline_bytes"] == 12
    # Unknown buckets are classified values, not undeterminable metrics: the
    # result is still complete.
    for dimension in ("primary_type", "category", "tag", "created_month"):
        result = _composition(service, db, dimension=dimension)
        assert result["coverage"]["state"] == "full"
        assert result["coverage"]["unknown_count"] == 0


# ---------------------------------------------------------------------------
# Fail-closed visibility
# ---------------------------------------------------------------------------


def _seed_visibility_mix(db: Database) -> None:
    with db.transaction() as conn:
        _item(conn, _id(1), primary_type="note", tags=("keep",))
        _asset(conn, _id(101), _id(1), size_bytes=10, sha256=_digest("visible"))
        _source(conn, _id(201), _id(1), kind="text", source_app="chrome")
        _item(
            conn,
            _id(2),
            primary_type="image",
            tags=("gone",),
            deleted_at=AS_OF - timedelta(days=1),
        )
        _asset(
            conn,
            _id(102),
            _id(2),
            storage_mode="managed",
            size_bytes=999,
            sha256=_digest("deleted"),
        )
        _source(conn, _id(202), _id(2), kind="file")
        _item(
            conn,
            _id(3),
            primary_type="video",
            tags=("secret-tag",),
            security_level="secret",
        )
        _asset(conn, _id(103), _id(3), size_bytes=500, sha256=_digest("secret"))
        _source(conn, _id(203), _id(3), kind="url")
        _item(
            conn,
            _id(4),
            primary_type="audio",
            tags=("unknown-security-tag",),
            security_level="weird",
        )
        _asset(
            conn, _id(104), _id(4), size_bytes=700, sha256=_digest("unknown")
        )
        _source(conn, _id(204), _id(4), kind="url")


def test_deleted_secret_and_unknown_security_are_excluded_before_aggregation(
    service: CompositionService, db: Database
) -> None:
    _seed_visibility_mix(db)

    for dimension in (
        "primary_type",
        "tag",
        "storage_mode",
        "source_kind",
        "source_app",
        "category",
        "security_level",
    ):
        result = _composition(service, db, dimension=dimension)
        keys = set(_by_key(result))
        assert keys <= {
            "note",
            "keep",
            "inline",
            "text",
            "chrome",
            "normal",
            UNKNOWN_BUCKET,
        }
        assert result["totals"] == {
            "item_count": 1,
            "asset_count": 1,
            "inline_bytes": 10,
            "logical_bytes": 10,
            "managed_logical_bytes": 0,
            "referenced_bytes": 0,
            "managed_unique_bytes": 0,
            "additive": False,
            # Totals are dimension-independent, so every metric applies.
            "not_applicable": [],
        }
        # No totals, bucket, reason or error may reveal the excluded rows.
        serialised = json.dumps(result)
        for leaked in (
            "secret",
            "image",
            "video",
            "audio",
            "gone",
            "secret-tag",
            "unknown-security-tag",
        ):
            assert leaked not in serialised

    security_buckets = _by_key(
        _composition(service, db, dimension="security_level")
    )
    # Unknown security values fail closed: they do not even form an unknown
    # bucket that would admit they exist.
    assert set(security_buckets) == {"normal"}
    assert _composition(service, db, dimension="primary_type")["coverage"][
        "state"
    ] == "full"


def test_include_deleted_adds_deleted_items_but_never_secret(
    service: CompositionService, db: Database
) -> None:
    _seed_visibility_mix(db)

    default = _composition(service, db, dimension="primary_type")
    assert default["totals"]["item_count"] == 1
    widened = _composition(service, db, dimension="primary_type", include_deleted=True)
    assert widened["totals"]["item_count"] == 2
    assert widened["totals"]["managed_logical_bytes"] == 999
    assert widened["totals"]["managed_unique_bytes"] == 999
    assert set(_by_key(widened)) == {"note", "image"}
    # Secret and unknown security stay excluded even in the deleted-inclusive
    # historical range.
    assert "video" not in json.dumps(widened)
    assert "audio" not in json.dumps(widened)
    assert "secret" not in json.dumps(widened)
    with db.read() as conn:
        assert (
            service.totals(
                conn,
                as_of=AS_OF,
                time_zone=TZ_UTC,
                include_deleted=True,
            )["item_count"]
            == 2
        )


def test_cloud_audience_requires_cloud_allowed_and_drops_private(
    service: CompositionService, db: Database
) -> None:
    with db.transaction() as conn:
        _item(conn, _id(1), cloud_policy="cloud_allowed")
        _asset(conn, _id(101), _id(1), size_bytes=3)
        _item(
            conn, _id(2), security_level="private", cloud_policy="cloud_allowed"
        )
        _asset(conn, _id(102), _id(2), size_bytes=5)
        _item(conn, _id(3))
        _asset(conn, _id(103), _id(3), size_bytes=7)
        _item(conn, _id(4), security_level="private")
        _asset(conn, _id(104), _id(4), size_bytes=11)

    local = _totals(service, db)
    assert local["item_count"] == 4
    assert local["inline_bytes"] == 26

    cloud = _composition(service, db, dimension="primary_type", audience="cloud")
    assert cloud["audience"] == "cloud"
    assert cloud["totals"]["item_count"] == 1
    assert cloud["totals"]["inline_bytes"] == 3
    assert set(_by_key(cloud)) == {"note"}
    assert _totals(service, db, audience="cloud")["item_count"] == 1


# ---------------------------------------------------------------------------
# Integrity: same hash, different size
# ---------------------------------------------------------------------------


def test_same_hash_different_size_makes_managed_unique_unknown(
    service: CompositionService, db: Database
) -> None:
    shared = _digest("conflicting-hash")
    with db.transaction() as conn:
        _item(conn, _id(1), primary_type="note")
        _asset(
            conn,
            _id(101),
            _id(1),
            storage_mode="managed",
            size_bytes=100,
            sha256=shared,
        )
        _item(conn, _id(2), primary_type="note")
        _asset(
            conn,
            _id(102),
            _id(2),
            storage_mode="managed",
            size_bytes=250,
            sha256=shared,
        )
        _item(conn, _id(3), primary_type="document")
        _asset(
            conn,
            _id(103),
            _id(3),
            storage_mode="managed",
            size_bytes=40,
            sha256=_digest("healthy-hash"),
        )
        _item(conn, _id(4), primary_type="webpage")
        _asset(conn, _id(104), _id(4), size_bytes=5, sha256=_digest("inline"))

    result = _composition(service, db, dimension="primary_type")
    totals = result["totals"]
    # The determinable measurements are still reported exactly...
    assert totals["item_count"] == 4
    assert totals["asset_count"] == 4
    assert totals["inline_bytes"] == 5
    assert totals["logical_bytes"] == 395
    assert totals["managed_logical_bytes"] == 390
    assert totals["referenced_bytes"] == 0
    # ...but the unique managed size cannot be invented.
    assert totals["managed_unique_bytes"] is None
    assert result["coverage"] == {
        "state": "partial",
        "unknown_count": 1,
        "stale": False,
        "reasons": [{"code": HASH_SIZE_CONFLICT, "count": 1}],
    }

    buckets = _by_key(result)
    assert buckets["note"]["managed_unique_bytes"] is None
    assert buckets["note"]["managed_logical_bytes"] == 350
    # The conflict is scoped: unaffected buckets keep their exact value.
    assert buckets["document"]["managed_unique_bytes"] == 40
    assert buckets["webpage"]["managed_unique_bytes"] == 0
    assert buckets["webpage"]["not_applicable"] == []

    by_storage = _by_key(_composition(service, db, dimension="storage_mode"))
    assert by_storage["managed"]["managed_unique_bytes"] is None
    assert by_storage["inline"]["managed_unique_bytes"] == 0

    overview = _overview(service, db)
    assert overview["totals"]["managed_unique_bytes"] is None
    assert overview["coverage"] == result["coverage"]


# ---------------------------------------------------------------------------
# Source dimensions
# ---------------------------------------------------------------------------


def test_source_dimensions_report_counts_and_never_invent_asset_ownership(
    service: CompositionService, db: Database
) -> None:
    first, second = _id(1), _id(2)
    with db.transaction() as conn:
        _item(conn, first)
        _source(conn, _id(201), first, kind="text", source_app="chrome")
        _source(conn, _id(202), first, kind="file")
        _asset(conn, _id(101), first, size_bytes=10)
        _item(conn, second)
        _source(conn, _id(203), second, kind="text", source_app="chrome")

    by_kind = _by_key(_composition(service, db, dimension="source_kind"))
    assert set(by_kind) == {"text", "file"}
    assert by_kind["text"]["item_count"] == 2
    assert by_kind["text"]["source_count"] == 2
    assert by_kind["file"]["item_count"] == 1
    assert by_kind["file"]["source_count"] == 1
    for bucket in by_kind.values():
        # v4 has no asset -> source attribution: N/A, never a fabricated zero.
        assert bucket["asset_count"] is None
        assert bucket["inline_bytes"] is None
        assert bucket["logical_bytes"] is None
        assert bucket["managed_logical_bytes"] is None
        assert bucket["referenced_bytes"] is None
        assert bucket["managed_unique_bytes"] is None
        assert bucket["not_applicable"] == list(SOURCE_NOT_APPLICABLE)
        assert bucket["additive"] is False
        assert bucket["additive_item_count"] is False

    by_app = _by_key(_composition(service, db, dimension="source_app"))
    assert set(by_app) == {"chrome", UNKNOWN_BUCKET}
    assert by_app["chrome"]["item_count"] == 2
    assert by_app["chrome"]["source_count"] == 2
    assert by_app[UNKNOWN_BUCKET]["item_count"] == 1
    assert by_app[UNKNOWN_BUCKET]["source_count"] == 1

    # Totals stay dimension-independent and still measure the real assets.
    totals = _totals(service, db)
    assert totals["item_count"] == 2
    assert totals["asset_count"] == 1
    assert totals["inline_bytes"] == 10
    assert "source_count" not in totals
    # Only source dimensions expose a source count.
    tag_result = _composition(service, db, dimension="tag")
    assert tag_result["buckets"] == []


# ---------------------------------------------------------------------------
# Time zones and ranges
# ---------------------------------------------------------------------------


def test_created_month_uses_the_request_time_zone(
    service: CompositionService, db: Database
) -> None:
    with db.transaction() as conn:
        # 2025-12-31T16:30Z == 2026-01-01 00:30 Asia/Shanghai.
        _item(conn, _id(1), created_at=datetime(2025, 12, 31, 16, 30, tzinfo=UTC))
        _asset(conn, _id(101), _id(1), size_bytes=7, sha256=_digest("jan"))
        _item(conn, _id(2), created_at=datetime(2025, 12, 15, tzinfo=UTC))
        _asset(
            conn,
            _id(102),
            _id(2),
            storage_mode="managed",
            size_bytes=30,
            sha256=_digest("dec"),
        )
        _item(conn, _id(3), created_at=datetime(2026, 1, 1, tzinfo=UTC))
        _asset(conn, _id(103), _id(3), storage_mode="reference", size_bytes=5)

    shanghai = _composition(
        service, db, dimension="created_month", time_zone=TZ_SHANGHAI
    )
    assert shanghai["time_zone"] == "Asia/Shanghai"
    shanghai_buckets = _by_key(shanghai)
    assert set(shanghai_buckets) == {"2026-01", "2025-12"}
    assert shanghai_buckets["2026-01"]["item_count"] == 2
    assert shanghai_buckets["2026-01"]["inline_bytes"] == 7
    assert shanghai_buckets["2026-01"]["referenced_bytes"] == 5
    assert shanghai_buckets["2026-01"]["managed_unique_bytes"] == 0
    assert shanghai_buckets["2025-12"]["item_count"] == 1
    assert shanghai_buckets["2025-12"]["managed_logical_bytes"] == 30
    assert shanghai_buckets["2025-12"]["managed_unique_bytes"] == 30

    utc = _by_key(_composition(service, db, dimension="created_month"))
    assert set(utc) == {"2025-12", "2026-01"}
    assert utc["2025-12"]["item_count"] == 2
    assert utc["2025-12"]["logical_bytes"] == 37
    assert utc["2026-01"]["item_count"] == 1
    assert utc["2026-01"]["referenced_bytes"] == 5

    # Month buckets partition the items in both zones.
    for result in (
        shanghai,
        _composition(service, db, dimension="created_month"),
    ):
        assert sum(b["item_count"] for b in result["buckets"]) == 3
        assert all(b["additive_item_count"] is True for b in result["buckets"])


def test_range_is_left_closed_and_right_open(
    service: CompositionService, db: Database
) -> None:
    with db.transaction() as conn:
        _item(conn, _id(1), created_at=datetime(2026, 1, 1, tzinfo=UTC))
        _item(conn, _id(2), created_at=datetime(2026, 2, 1, tzinfo=UTC))
        _item(conn, _id(3), created_at=datetime(2026, 3, 1, tzinfo=UTC))

    start = datetime(2026, 1, 1, tzinfo=UTC)
    end = datetime(2026, 3, 1, tzinfo=UTC)
    result = _composition(
        service,
        db,
        dimension="created_month",
        from_time=start,
        to_time=end,
    )
    assert result["range"] == {
        "from": format_timestamp(start),
        "to": format_timestamp(end),
    }
    # The lower bound is included, the upper bound is not.
    assert result["totals"]["item_count"] == 2
    assert set(_by_key(result)) == {"2026-01", "2026-02"}
    assert _totals(service, db)["item_count"] == 3

    empty = _composition(
        service,
        db,
        dimension="created_month",
        from_time=datetime(2026, 5, 1, tzinfo=UTC),
        to_time=datetime(2026, 5, 1, tzinfo=UTC),
    )
    assert empty["totals"] == ZERO_TOTALS
    assert empty["buckets"] == []
    assert empty["coverage"]["state"] == "full"


# ---------------------------------------------------------------------------
# Overview and metadata
# ---------------------------------------------------------------------------


def test_overview_returns_totals_and_two_dashboard_dimensions(
    service: CompositionService, db: Database
) -> None:
    _seed_design_example(db)
    overview = _overview(service, db)

    assert set(overview) == {
        "totals",
        "by_primary_type",
        "by_storage_mode",
        "as_of",
        "time_zone",
        "algorithm_version",
        "settings_hash",
        "audience",
        "coverage",
    }
    assert overview["totals"] == _composition(
        service, db, dimension="tag"
    )["totals"]
    by_type = _by_key({"buckets": overview["by_primary_type"]})
    assert set(by_type) == {"note"}
    assert by_type["note"]["item_count"] == 2
    assert by_type["note"]["asset_count"] == 4
    assert by_type["note"]["additive_item_count"] is True
    by_storage = _by_key({"buckets": overview["by_storage_mode"]})
    assert set(by_storage) == {"inline", "managed", "reference"}
    assert by_storage["managed"]["managed_unique_bytes"] == 100
    assert by_storage["inline"]["inline_bytes"] == 20
    assert by_storage["reference"]["referenced_bytes"] == 50
    assert sum(b["asset_count"] for b in overview["by_storage_mode"]) == 4
    assert overview["audience"] == "local"
    assert overview["coverage"]["state"] == "full"


def test_metadata_fields_are_stable_and_track_settings(
    service: CompositionService, db: Database
) -> None:
    _seed_design_example(db)
    first = _composition(service, db, dimension="tag")
    second = _composition(service, db, dimension="tag")

    assert first == second
    assert first["as_of"] == format_timestamp(AS_OF)
    assert first["time_zone"] == "UTC"
    assert first["algorithm_version"] == COMPOSITION_ALGORITHM_VERSION
    assert first["audience"] == "local"
    assert first["settings_hash"] == MemorySettings().settings_hash
    assert _overview(service, db)["settings_hash"] == first["settings_hash"]

    with db.transaction() as conn:
        save_memory_settings(conn, MemorySettings(settings_revision=2))
    changed = _composition(service, db, dimension="tag")
    assert changed["settings_hash"] != first["settings_hash"]
    assert changed["settings_hash"] == MemorySettings(
        settings_revision=2
    ).settings_hash
    # Only the provenance changed; the measurements did not.
    assert changed["totals"] == first["totals"]


# ---------------------------------------------------------------------------
# Input validation and performance shape
# ---------------------------------------------------------------------------


def test_invalid_inputs_are_rejected_with_stable_fields(
    service: CompositionService, db: Database
) -> None:
    with pytest.raises(ValidationError) as excinfo:
        _composition(service, db, dimension="bogus")
    assert excinfo.value.field == "dimension"
    assert "primary_type" in excinfo.value.details["allowed"]

    with pytest.raises(ValidationError) as excinfo:
        with db.read() as conn:
            service.composition(
                conn,
                dimension="tag",
                as_of=datetime(2026, 1, 1),
                time_zone=TZ_UTC,
            )
    assert excinfo.value.field == "as_of"

    with pytest.raises(ValidationError) as excinfo:
        _composition(service, db, dimension="tag", audience="everyone")
    assert excinfo.value.field == "audience"

    with pytest.raises(ValidationError) as excinfo:
        _composition(service, db, dimension="tag", time_zone="UTC")
    assert excinfo.value.field == "time_zone"
    assert excinfo.value.code == "memory_invalid_query"

    with pytest.raises(ValidationError) as excinfo:
        _composition(
            service,
            db,
            dimension="tag",
            from_time=datetime(2026, 3, 1, tzinfo=UTC),
            to_time=datetime(2026, 1, 1, tzinfo=UTC),
        )
    assert excinfo.value.field == "range"
    assert excinfo.value.code == "memory_invalid_query"

    with pytest.raises(ValidationError) as excinfo:
        _composition(service, db, dimension="tag", include_deleted=1)
    assert excinfo.value.field == "include_deleted"
    assert excinfo.value.code == "memory_invalid_query"

    with pytest.raises(TypeError):
        CompositionService("not-a-database")  # type: ignore[arg-type]


def _read_statement_count(db: Database, call) -> int:
    """Count the read statements one call issues (``SELECT`` or ``WITH``)."""

    statements: list[str] = []
    with db.read() as conn:
        conn.set_trace_callback(statements.append)
        try:
            call(conn)
        finally:
            conn.set_trace_callback(None)
    return len(
        [
            statement
            for statement in statements
            if statement.lstrip().upper().startswith(("SELECT", "WITH"))
        ]
    )


def test_query_count_does_not_grow_with_the_number_of_items(
    service: CompositionService, db: Database
) -> None:
    with db.transaction() as conn:
        _item(conn, _id(1), tags=("work",))
        _asset(conn, _id(101), _id(1), size_bytes=1, sha256=_digest("a"))
        _item(conn, _id(2), tags=("work", "personal"))
        _asset(
            conn,
            _id(102),
            _id(2),
            storage_mode="managed",
            size_bytes=2,
            sha256=_digest("b"),
        )

    def run(conn) -> None:
        service.composition(
            conn, dimension="tag", as_of=AS_OF, time_zone=TZ_UTC
        )

    small = _read_statement_count(db, run)
    with db.transaction() as conn:
        for index in range(10):
            item_id = _id(10 + index)
            _item(conn, item_id, tags=("work", f"tag-{index}"))
            _asset(
                conn,
                _id(200 + index),
                item_id,
                size_bytes=1,
                sha256=_digest(f"extra-{index}"),
            )
    large = _read_statement_count(db, run)
    # Batched SQL: 10 more items and assets must not add a statement.  The
    # budget is settings + two totals statements + two dimension statements.
    assert small == large
    assert small <= 6

    month_count = _read_statement_count(
        db,
        lambda conn: service.composition(
            conn,
            dimension="created_month",
            as_of=AS_OF,
            time_zone=TZ_UTC,
        ),
    )
    # One scoped item projection plus two grouped per-item statements.
    assert month_count <= 6
    overview_count = _read_statement_count(
        db, lambda conn: service.overview(conn, as_of=AS_OF, time_zone=TZ_UTC)
    )
    # Two dashboard dimensions of two statements each + two totals statements.
    assert overview_count <= 8
