"""Persisted Agent conversation history: schema, repository, service, RPC.

The contract lives in ``docs/agent-history-design.md``.  These tests cover the
v4 migration paths (fresh/v1/v2/v3), the transactional history repository,
streaming-run persistence (answered/cancelled/llm_unavailable), list pagination,
the API/IPC boundaries, and concurrent worker writes.
"""

from __future__ import annotations

import json
import sqlite3
import threading
import time
from datetime import datetime, timezone

import pytest

from infoworld.agent.history import (
    AgentSessionNotFound,
    MAX_SESSION_TITLE_LENGTH,
    append_message,
    ensure_session,
    get_session,
    list_sessions,
    truncate_title,
)
from infoworld.api.application import ApplicationAPI
from infoworld.domain.errors import InfoWorldError, StorageError, ValidationError
from infoworld.domain.validation import format_timestamp
from infoworld.ipc.application import RemoteApplicationAPI
from infoworld.ipc.errors import CoreClientError
from infoworld.ipc.protocol import (
    APPLICATION_ERROR,
    INVALID_PARAMS,
    METHOD_NOT_FOUND,
    CoreDispatcher,
)
from infoworld.rag.chat import ChatCancelled, ChatReply
from infoworld.services import InfoService
from infoworld.storage import Database, ItemRepository, SCHEMA_VERSION
from infoworld.storage.database import (
    _CHUNKS_FTS_TRIGRAM,
    _CHUNKS_FTS_UNICODE61,
    _FTS_TRIGRAM,
    _FTS_UNICODE61,
    _SCHEMA_V1_TABLES,
    _SCHEMA_V2_TABLES,
    _SCHEMA_V3_TABLES,
)

NOTE_TEXT = "项目预算由财务部门确认，金额是一千元。"
QUESTION = "项目预算由谁确认？"
CITATION = {
    "index": 1,
    "item_id": "123e4567-e89b-42d3-a456-426614174000",
    "document_id": "123e4567-e89b-42d3-a456-426614174001",
    "chunk_id": "123e4567-e89b-42d3-a456-426614174002",
    "title": "预算",
    "source_locator": None,
    "snippet": "项目预算由财务部门确认",
}


def _moment(second: int = 0) -> datetime:
    return datetime(2026, 11, 27, 12, 0, second, tzinfo=timezone.utc)


def _stamp(second: int = 0) -> str:
    return format_timestamp(_moment(second))


# ----------------------------------------------------------------------
# Schema v4 migrations
# ----------------------------------------------------------------------
_LEGACY_ITEM_ID = "123e4567-e89b-42d3-a456-426614174221"
_LEGACY_ITEM_TITLE = "迁移前的条目"


def _build_legacy_database(path, version: int) -> None:
    """Create a real v1/v2/v3 database with FTS metadata and one item."""

    connection = sqlite3.connect(path)
    try:
        for statement in _SCHEMA_V1_TABLES:
            connection.execute(statement)
        try:
            connection.execute(_FTS_TRIGRAM)
            tokenizer = "trigram"
        except sqlite3.OperationalError:  # pragma: no cover - SQLite build
            connection.execute(_FTS_UNICODE61)
            tokenizer = "unicode61"
        connection.execute(
            "INSERT INTO app_metadata(key, value) VALUES (?, ?)",
            ("fts_tokenizer", tokenizer),
        )
        connection.execute(
            "INSERT INTO schema_migrations(version, applied_at) "
            "VALUES (?, ?)",
            (1, _stamp(1)),
        )
        connection.execute(
            "INSERT INTO items("
            "id, title, primary_type, security_level, cloud_policy, "
            "current_revision, created_at, updated_at, summary, deleted_at"
            ") VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            (
                _LEGACY_ITEM_ID,
                _LEGACY_ITEM_TITLE,
                "note",
                "normal",
                "local_only",
                1,
                _stamp(1),
                _stamp(1),
                None,
                None,
            ),
        )
        if version >= 2:
            for statement in _SCHEMA_V2_TABLES:
                connection.execute(statement)
            connection.execute(
                _CHUNKS_FTS_TRIGRAM
                if tokenizer == "trigram"
                else _CHUNKS_FTS_UNICODE61
            )
            connection.execute(
                "INSERT INTO schema_migrations(version, applied_at) "
                "VALUES (?, ?)",
                (2, _stamp(2)),
            )
        if version >= 3:
            for statement in _SCHEMA_V3_TABLES:
                connection.execute(statement)
            connection.execute(
                "INSERT INTO schema_migrations(version, applied_at) "
                "VALUES (?, ?)",
                (3, _stamp(3)),
            )
        connection.execute(f"PRAGMA user_version = {version}")
        connection.commit()
    finally:
        connection.close()


def test_fresh_database_has_agent_history_tables_and_schema_version_six(
    tmp_path,
) -> None:
    db = Database(tmp_path / "fresh" / "infoworld.db")
    try:
        assert db.schema_version == SCHEMA_VERSION == 6
        with db.read() as conn:
            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'table'"
                )
            }
            indexes = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'index'"
                )
            }
            user_version = conn.execute("PRAGMA user_version").fetchone()[0]
            applied = [
                row[0]
                for row in conn.execute(
                    "SELECT version FROM schema_migrations ORDER BY version"
                )
            ]
            assert conn.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
        assert {"agent_sessions", "agent_messages"} <= tables
        assert {
            "idx_agent_sessions_updated",
            "idx_agent_messages_session",
        } <= indexes
        assert user_version == SCHEMA_VERSION
        assert applied[-1] == SCHEMA_VERSION

        # The migration-shaped tables are usable straight away.
        with db.transaction() as conn:
            ensure_session(conn, "agent-fresh", QUESTION, now=_moment(0))
            append_message(conn, "agent-fresh", "user", QUESTION, now=_moment(0))
        with db.read() as conn:
            sessions, total = list_sessions(conn, limit=30, offset=0)
        assert total == 1
        assert sessions[0]["message_count"] == 1
    finally:
        db.close()


@pytest.mark.parametrize("version", [1, 2, 3])
def test_legacy_database_migrates_to_current_schema_and_keeps_data(tmp_path, version) -> None:
    path = tmp_path / "infoworld.db"
    _build_legacy_database(path, version)

    db = Database(path)
    try:
        assert db.schema_version == SCHEMA_VERSION == 6
        assert db.fts_tokenizer in {"trigram", "unicode61"}
        with db.read() as conn:
            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'table'"
                )
            }
            user_version = conn.execute("PRAGMA user_version").fetchone()[0]
            applied = [
                row[0]
                for row in conn.execute(
                    "SELECT version FROM schema_migrations ORDER BY version"
                )
            ]
            assert conn.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
            item = ItemRepository().get(conn, _LEGACY_ITEM_ID)
        assert {"items", "agent_sessions", "agent_messages"} <= tables
        # v5 memory tables are created by the same upgrade transaction.
        assert {"memory_entries", "memory_events", "memory_snapshots"} <= tables
        assert user_version == SCHEMA_VERSION
        assert applied[-1] == SCHEMA_VERSION
        assert item is not None and item.title == _LEGACY_ITEM_TITLE

        with db.transaction() as conn:
            ensure_session(conn, "agent-upgraded", "升级后的问题", now=_moment(0))
            append_message(
                conn, "agent-upgraded", "user", "升级后的问题", now=_moment(0)
            )
        with db.read() as conn:
            detail = get_session(conn, "agent-upgraded")
        assert detail is not None
        assert [message["role"] for message in detail["messages"]] == ["user"]

        # Reopening a v4 database must not re-run the migration.
        db.close()
        reopened = Database(path)
        try:
            assert reopened.schema_version == SCHEMA_VERSION
            with reopened.read() as conn:
                assert get_session(conn, "agent-upgraded") is not None
        finally:
            reopened.close()
    finally:
        if not db.closed:
            db.close()


# ----------------------------------------------------------------------
# Repository behaviour
# ----------------------------------------------------------------------
def test_ensure_session_keeps_the_first_title(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            first = ensure_session(conn, "session-one", "第一个问题", now=_moment(0))
            second = ensure_session(conn, "session-one", "完全不同的问题", now=_moment(5))
            row = conn.execute(
                "SELECT created_at, updated_at FROM agent_sessions "
                "WHERE session_id = ?",
                ("session-one",),
            ).fetchone()
        assert first["title"] == "第一个问题"
        assert second["title"] == "第一个问题"
        assert second["created_at"] == first["created_at"]
        # ``ensure_session`` alone never moves the update timestamp.
        assert format_timestamp(_moment(5)) != second["updated_at"]
        assert row["updated_at"] == first["updated_at"]
    finally:
        db.close()


def test_append_message_allocates_sequence_and_updates_session(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            ensure_session(conn, "session-seq", "问题", now=_moment(0))
            append_message(conn, "session-seq", "user", "问题", now=_moment(0))
            append_message(
                conn,
                "session-seq",
                "agent",
                "回答",
                status="answered",
                mode="deterministic",
                steps=2,
                citations=[CITATION],
                now=_moment(1),
            )
            append_message(
                conn,
                "session-seq",
                "user",
                "追问",
                now=_moment(2),
            )
            rows = conn.execute(
                "SELECT sequence, role, content FROM agent_messages "
                "WHERE session_id = ? ORDER BY sequence",
                ("session-seq",),
            ).fetchall()
            updated = conn.execute(
                "SELECT updated_at, created_at FROM agent_sessions "
                "WHERE session_id = ?",
                ("session-seq",),
            ).fetchone()
        assert [(row["sequence"], row["role"]) for row in rows] == [
            (1, "user"),
            (2, "agent"),
            (3, "user"),
        ]
        assert updated["updated_at"] == _stamp(2)
        assert updated["created_at"] == _stamp(0)
    finally:
        db.close()


def test_append_message_rejects_an_unknown_session(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with pytest.raises(AgentSessionNotFound) as caught:
            with db.transaction() as conn:
                append_message(conn, "session-missing", "user", "q")
        assert caught.value.code == "agent_session_not_found"
        assert caught.value.details["session_id"] == "session-missing"
        with db.read() as conn:
            assert conn.execute(
                "SELECT COUNT(*) FROM agent_messages"
            ).fetchone()[0] == 0
    finally:
        db.close()


def test_citations_round_trip_as_snake_case_json(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            ensure_session(conn, "session-cite", QUESTION, now=_moment(0))
            append_message(
                conn,
                "session-cite",
                "agent",
                "根据预算文档……",
                status="answered",
                mode="deterministic",
                steps=2,
                citations=[CITATION, {"index": 2, "title": "预算"}],
                now=_moment(1),
            )
            stored = conn.execute(
                "SELECT citations FROM agent_messages"
            ).fetchone()[0]
        decoded = json.loads(stored)
        assert decoded[0]["item_id"] == CITATION["item_id"]
        assert decoded[0]["source_locator"] is None

        with db.read() as conn:
            detail = get_session(conn, "session-cite")
        message = detail["messages"][0]
        assert message["citations"] == [CITATION, {"index": 2, "title": "预算"}]
        assert message["status"] == "answered"
        assert message["mode"] == "deterministic"
        assert message["steps"] == 2
        assert message["created_at"] == _stamp(1)

        # A corrupt stored payload is a structured storage error, not silence.
        with db.transaction() as conn:
            conn.execute(
                "UPDATE agent_messages SET citations = ? WHERE session_id = ?",
                ("not json", "session-cite"),
            )
        with db.read() as conn, pytest.raises(StorageError):
            get_session(conn, "session-cite")
    finally:
        db.close()


def test_list_sessions_orders_counts_and_paginates(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            ensure_session(conn, "session-one", "一", now=_moment(0))
            append_message(conn, "session-one", "user", "一", now=_moment(0))
            ensure_session(conn, "session-two", "二", now=_moment(1))
            append_message(conn, "session-two", "user", "二", now=_moment(1))
            append_message(
                conn,
                "session-two",
                "agent",
                "回答",
                status="answered",
                now=_moment(3),
            )
            ensure_session(conn, "session-three", "三", now=_moment(2))
            append_message(conn, "session-three", "user", "三", now=_moment(2))

        with db.read() as conn:
            first_page, total = list_sessions(conn, limit=2, offset=0)
            second_page, second_total = list_sessions(conn, limit=2, offset=2)
            everything, _ = list_sessions(conn, limit=30, offset=0)

        assert total == second_total == 3
        assert [session["session_id"] for session in first_page] == [
            "session-two",
            "session-three",
        ]
        assert [session["message_count"] for session in first_page] == [2, 1]
        assert [session["session_id"] for session in second_page] == [
            "session-one"
        ]
        assert [session["session_id"] for session in everything] == [
            "session-two",
            "session-three",
            "session-one",
        ]
        assert set(first_page[0]) == {
            "session_id",
            "title",
            "created_at",
            "updated_at",
            "message_count",
        }
        assert first_page[0]["updated_at"] == _stamp(3)
        assert first_page[0]["created_at"] == _stamp(1)

        # Documented tie-break: same updated_at sorts by session_id DESC.
        with db.transaction() as conn:
            ensure_session(conn, "session-a", "a", now=_moment(9))
            append_message(conn, "session-a", "user", "a", now=_moment(9))
            ensure_session(conn, "session-b", "b", now=_moment(9))
            append_message(conn, "session-b", "user", "b", now=_moment(9))
        with db.read() as conn:
            tied, _ = list_sessions(conn, limit=2, offset=0)
        assert [session["session_id"] for session in tied] == [
            "session-b",
            "session-a",
        ]

        with db.read() as conn:
            empty, total = list_sessions(conn, limit=5, offset=50)
        assert empty == [] and total == 5
    finally:
        db.close()


def test_get_session_is_ordered_and_read_only(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            ensure_session(conn, "session-read", "问题", now=_moment(0))
            append_message(conn, "session-read", "user", "问题", now=_moment(0))
            append_message(
                conn,
                "session-read",
                "agent",
                "回答",
                status="answered",
                mode="llm",
                steps=1,
                now=_moment(1),
            )
        with db.read() as conn:
            detail = get_session(conn, "session-read")
            updated_before = conn.execute(
                "SELECT updated_at FROM agent_sessions WHERE session_id = ?",
                ("session-read",),
            ).fetchone()[0]
        assert detail is not None
        assert set(detail) == {
            "session_id",
            "title",
            "created_at",
            "updated_at",
            "messages",
        }
        assert [message["role"] for message in detail["messages"]] == [
            "user",
            "agent",
        ]
        assert set(detail["messages"][0]) == {
            "id",
            "role",
            "content",
            "status",
            "mode",
            "steps",
            "citations",
            "created_at",
        }
        assert detail["messages"][0]["status"] is None
        assert detail["messages"][0]["mode"] is None
        assert detail["messages"][0]["steps"] is None
        assert detail["messages"][0]["citations"] == []
        with db.read() as conn:
            updated_after = conn.execute(
                "SELECT updated_at FROM agent_sessions WHERE session_id = ?",
                ("session-read",),
            ).fetchone()[0]
        assert updated_before == updated_after == _stamp(1)
    finally:
        db.close()


def test_get_session_returns_none_for_unknown(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.read() as conn:
            assert get_session(conn, "agent-unknown") is None
    finally:
        db.close()


# ----------------------------------------------------------------------
# CJK-safe title truncation
# ----------------------------------------------------------------------
def test_cjk_titles_are_truncated_by_code_points() -> None:
    assert truncate_title("  周报\n\n 预算  ") == "周报 预算"
    assert truncate_title("") == ""
    assert truncate_title("预" * 59) == "预" * 59

    clipped = truncate_title("预" * 120)
    assert len(clipped) == MAX_SESSION_TITLE_LENGTH == 60
    assert clipped == "预" * 60
    # The UTF-8 encoding is valid: no byte-level cut was made.
    assert clipped.encode("utf-8").decode("utf-8") == clipped

    emoji = truncate_title("😀" * 80)
    assert len(emoji) == 60
    assert emoji.encode("utf-8").decode("utf-8") == emoji

    # A combining mark left dangling by the cut is dropped, not split.
    combining = truncate_title("e\u0301" * 80)
    assert len(combining) <= 60
    assert combining[-1] != "\u0301"
    assert combining.endswith("e")

    long_question = "预算" * 50
    assert len(truncate_title(long_question)) == 60


def test_service_truncates_the_stored_title(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        long_question = "预算" * 80
        with db.transaction() as conn:
            session = ensure_session(
                conn, "session-title", long_question, now=_moment(0)
            )
        assert len(session["title"]) == 60
        assert session["title"] == "预算" * 30
    finally:
        db.close()


# ----------------------------------------------------------------------
# History input validation
# ----------------------------------------------------------------------
@pytest.mark.parametrize(
    "session_id",
    [None, 5, "", "   ", "bad id", "会话", "x" * 201],
)
def test_session_id_validation(tmp_path, session_id) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.read() as conn:
            with pytest.raises(ValidationError) as caught:
                get_session(conn, session_id)
        assert caught.value.details["field"] == "session_id"
    finally:
        db.close()


@pytest.mark.parametrize(
    "kwargs",
    [
        {"limit": 0},
        {"limit": 101},
        {"limit": True},
        {"limit": "30"},
        {"offset": -1},
        {"offset": True},
    ],
)
def test_list_sessions_validates_paging(tmp_path, kwargs) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.read() as conn:
            with pytest.raises(ValidationError):
                list_sessions(conn, **kwargs)
    finally:
        db.close()


def test_message_payload_validation(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with db.transaction() as conn:
            ensure_session(conn, "session-bad", "q", now=_moment(0))
            for kwargs in (
                {"role": "system"},
                {"steps": True},
                {"steps": -1},
                {"citations": "not-a-list"},
                {"citations": [{"index": 1}, "nope"]},
            ):
                payload = {"role": "user", "content": "q", **kwargs}
                with pytest.raises(ValidationError):
                    append_message(conn, "session-bad", now=_moment(0), **payload)
            with pytest.raises(ValidationError):
                append_message(conn, "session-bad", "user", 5, now=_moment(0))
            assert conn.execute(
                "SELECT COUNT(*) FROM agent_messages"
            ).fetchone()[0] == 0
    finally:
        db.close()


# ----------------------------------------------------------------------
# Streaming runs persist history
# ----------------------------------------------------------------------
class GateStreamChat:
    """Provider that emits one delta, waits, then either finishes or cancels."""

    provider_id = "fake-gate"
    model = "fake-model"
    supports_tools = True

    def __init__(self) -> None:
        self.first_sent = threading.Event()
        self.release = threading.Event()
        self.cancelled = threading.Event()

    def available(self) -> bool:
        return True

    def chat(self, messages, *, tools=None):
        raise AssertionError("stream expected")

    def chat_stream(self, messages, *, tools=None, on_text=None, cancel=None):
        on_text("first")
        self.first_sent.set()
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if cancel is not None and cancel():
                self.cancelled.set()
                raise ChatCancelled("first")
            if self.release.is_set():
                on_text(" second")
                return ChatReply(text="first second")
            time.sleep(0.005)
        raise AssertionError("gate was never released")  # pragma: no cover


def _install_provider(service: InfoService, provider) -> None:
    service._chat_provider = provider
    service._agent_service_cache = None


def _wait_run_done(
    service: InfoService, run_id: str, *, timeout: float = 10.0
) -> dict:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        page = service.read_agent_run(run_id)
        if page["done"]:
            return page["result"]
        time.sleep(0.01)
    raise AssertionError("agent run did not finish before the deadline")


@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


def test_deterministic_run_persists_user_and_agent_turns(service) -> None:
    item = service.capture_text(NOTE_TEXT, title="预算")

    started = service.start_agent_run(QUESTION, mode="deterministic")
    session_id = started["session_id"]
    assert session_id.startswith("agent-")
    result = _wait_run_done(service, started["run_id"])
    assert result["status"] == "answered"

    listed = service.list_agent_sessions()
    assert listed["total"] == 1
    summary = listed["sessions"][0]
    assert summary["session_id"] == session_id
    assert summary["title"] == QUESTION
    assert summary["message_count"] == 2

    detail = service.get_agent_session(session_id)
    assert detail["session_id"] == session_id
    assert detail["title"] == QUESTION
    user_message, agent_message = detail["messages"]
    assert user_message["role"] == "user"
    assert user_message["content"] == QUESTION
    assert user_message["status"] is None
    assert user_message["citations"] == []
    assert agent_message["role"] == "agent"
    assert agent_message["content"] == result["answer"]
    assert agent_message["status"] == "answered"
    assert agent_message["mode"] == "deterministic"
    assert agent_message["steps"] == result["steps"] == 2
    assert agent_message["citations"] == result["citations"]
    assert agent_message["citations"][0]["item_id"] == item.id

    rendered = json.dumps(listed, ensure_ascii=False, allow_nan=False)
    assert QUESTION in rendered
    assert detail["created_at"].endswith("+00:00")
    assert detail["updated_at"].endswith("+00:00")
    assert user_message["created_at"].endswith("+00:00")
    assert json.dumps(detail, ensure_ascii=False, allow_nan=False)


def test_follow_up_question_appends_to_the_same_session(service) -> None:
    service.capture_text(NOTE_TEXT, title="预算")
    first = service.start_agent_run(QUESTION, mode="deterministic")
    _wait_run_done(service, first["run_id"])

    second = service.start_agent_run(
        "预算是多少？",
        session_id=first["session_id"],
        mode="deterministic",
    )
    assert second["session_id"] == first["session_id"]
    _wait_run_done(service, second["run_id"])

    detail = service.get_agent_session(first["session_id"])
    assert [message["role"] for message in detail["messages"]] == [
        "user",
        "agent",
        "user",
        "agent",
    ]
    assert detail["messages"][2]["content"] == "预算是多少？"
    # The first question keeps owning the title.
    assert detail["title"] == QUESTION
    assert service.list_agent_sessions()["sessions"][0]["message_count"] == 4


def test_cancelled_run_persists_a_cancelled_turn(service) -> None:
    provider = GateStreamChat()
    _install_provider(service, provider)
    started = service.start_agent_run("Question", mode="llm")
    assert provider.first_sent.wait(5.0)

    assert service.cancel_agent_run(started["run_id"]) == {"cancelled": True}
    result = _wait_run_done(service, started["run_id"])
    assert result["status"] == "cancelled"

    detail = service.get_agent_session(started["session_id"])
    agent_message = detail["messages"][1]
    assert agent_message["role"] == "agent"
    assert agent_message["status"] == "cancelled"
    assert agent_message["content"] == "first"
    assert agent_message["mode"] == "llm"


def test_llm_unavailable_run_persists_an_empty_turn(service) -> None:
    started = service.start_agent_run("Question", mode="llm")
    result = _wait_run_done(service, started["run_id"])
    assert result["status"] == "llm_unavailable"

    detail = service.get_agent_session(started["session_id"])
    agent_message = detail["messages"][1]
    assert agent_message["status"] == "llm_unavailable"
    assert agent_message["content"] == ""
    assert agent_message["steps"] == 0
    assert agent_message["citations"] == []
    assert "provider" not in agent_message["content"].lower()


def test_agent_ask_does_not_persist_history(service) -> None:
    service.capture_text(NOTE_TEXT, title="预算")
    payload = service.agent_ask(QUESTION, mode="deterministic", session_id="svc-session")
    assert payload["status"] == "answered"
    assert service.list_agent_sessions() == {"sessions": [], "total": 0}


def test_list_agent_sessions_paginates_and_orders_by_update(service) -> None:
    service.capture_text(NOTE_TEXT, title="预算")
    older = service.start_agent_run("第一个问题", mode="deterministic")
    _wait_run_done(service, older["run_id"])
    newer = service.start_agent_run("第二个问题", mode="deterministic")
    _wait_run_done(service, newer["run_id"])

    listed = service.list_agent_sessions()
    assert listed["total"] == 2
    assert [session["session_id"] for session in listed["sessions"]] == [
        newer["session_id"],
        older["session_id"],
    ]

    page = service.list_agent_sessions(limit=1, offset=1)
    assert page["total"] == 2
    assert [session["session_id"] for session in page["sessions"]] == [
        older["session_id"]
    ]
    assert service.list_agent_sessions(limit=5, offset=10) == {
        "sessions": [],
        "total": 2,
    }


@pytest.mark.parametrize(
    "kwargs",
    [{"limit": 0}, {"limit": 101}, {"limit": True}, {"offset": -1}],
)
def test_service_list_history_validates_paging(service, kwargs) -> None:
    with pytest.raises(ValidationError):
        service.list_agent_sessions(**kwargs)


def test_service_get_history_rejects_unknown_and_bad_ids(service) -> None:
    with pytest.raises(InfoWorldError) as missing:
        service.get_agent_session("agent-missing")
    assert missing.value.code == "agent_session_not_found"
    assert missing.value.details["session_id"] == "agent-missing"

    with pytest.raises(ValidationError) as invalid:
        service.get_agent_session("bad id")
    assert invalid.value.details["field"] == "session_id"


def test_start_agent_run_validates_session_shape_and_persists_before_start(
    service, monkeypatch
) -> None:
    from infoworld.agent import history

    with pytest.raises(ValidationError) as invalid:
        service.start_agent_run("Question", session_id="bad id")
    assert invalid.value.details["field"] == "session_id"
    assert len(service._agent_runs) == 0
    assert service.list_agent_sessions()["total"] == 0

    def boom(*args, **kwargs):
        raise StorageError("history write failed")

    monkeypatch.setattr(history, "append_message", boom)
    with pytest.raises(StorageError):
        service.start_agent_run("Question", mode="deterministic")
    assert len(service._agent_runs) == 0
    # The failed transaction rolled the session insert back as well.
    assert service.list_agent_sessions()["total"] == 0


def test_completion_history_failure_never_blocks_the_result(
    service, monkeypatch
) -> None:
    from infoworld.agent import history

    provider = GateStreamChat()
    _install_provider(service, provider)
    started = service.start_agent_run("Question", mode="llm")
    assert provider.first_sent.wait(5.0)

    original = history.append_message

    def boom(*args, **kwargs):
        raise RuntimeError("C:\\secret\\provider-path")

    monkeypatch.setattr(history, "append_message", boom)
    provider.release.set()
    result = _wait_run_done(service, started["run_id"])
    monkeypatch.setattr(history, "append_message", original)

    assert result["status"] == "answered"
    assert result["answer"] == "first second"
    assert "secret" not in json.dumps(result, ensure_ascii=False)
    # Best effort: the user turn survived, the failed agent write did not.
    detail = service.get_agent_session(started["session_id"])
    assert [message["role"] for message in detail["messages"]] == ["user"]


def test_history_survives_a_service_restart(tmp_path) -> None:
    first = InfoService(tmp_path / "data")
    try:
        first.capture_text(NOTE_TEXT, title="预算")
        started = first.start_agent_run(QUESTION, mode="deterministic")
        _wait_run_done(first, started["run_id"])
        session_id = started["session_id"]
    finally:
        first.close()

    second = InfoService(tmp_path / "data")
    try:
        detail = second.get_agent_session(session_id)
        assert [message["role"] for message in detail["messages"]] == [
            "user",
            "agent",
        ]
        assert detail["messages"][1]["status"] == "answered"
        assert second.list_agent_sessions()["total"] == 1
    finally:
        second.close()


def test_concurrent_worker_writes_keep_sequences_consistent(tmp_path) -> None:
    service = InfoService(tmp_path / "data")
    try:
        service.capture_text(NOTE_TEXT, title="预算")
        session_id = "session-concurrent"
        started = [
            service.start_agent_run(
                QUESTION, session_id=session_id, mode="deterministic"
            )
            for _ in range(5)
        ]
        for payload in started:
            _wait_run_done(service, payload["run_id"])

        detail = service.get_agent_session(session_id)
        messages = detail["messages"]
        assert len(messages) == 10
        user_messages = [
            message for message in messages if message["role"] == "user"
        ]
        agent_messages = [
            message for message in messages if message["role"] == "agent"
        ]
        assert len(user_messages) == len(agent_messages) == 5
        assert all(message["content"] == QUESTION for message in user_messages)
        assert all(
            message["status"] == "answered" for message in agent_messages
        )

        with service._db.read() as conn:
            rows = conn.execute(
                "SELECT sequence FROM agent_messages WHERE session_id = ? "
                "ORDER BY sequence",
                (session_id,),
            ).fetchall()
            integrity = conn.execute("PRAGMA integrity_check").fetchone()[0]
        assert [row["sequence"] for row in rows] == list(range(1, 11))
        assert integrity == "ok"
        assert service.list_agent_sessions()["sessions"][0]["message_count"] == 10
    finally:
        service.close()


# ----------------------------------------------------------------------
# ApplicationAPI and IPC boundaries
# ----------------------------------------------------------------------
def _wait_api_run_done(api: ApplicationAPI, run_id: str) -> dict:
    deadline = time.monotonic() + 10.0
    while time.monotonic() < deadline:
        page = api.agent_events(run_id)
        if page["done"]:
            return page["result"]
        time.sleep(0.01)
    raise AssertionError("agent run did not finish before the deadline")


def test_application_api_history_round_trip(tmp_path) -> None:
    api = ApplicationAPI(tmp_path / "app")
    try:
        api.capture_text(NOTE_TEXT, title="预算")
        started = api.agent_start(QUESTION, mode="deterministic")
        _wait_api_run_done(api, started["run_id"])

        listed = api.invoke("list_agent_sessions")
        assert listed["ok"] is True
        assert listed["data"]["total"] == 1
        summary = listed["data"]["sessions"][0]
        assert summary["session_id"] == started["session_id"]
        assert summary["message_count"] == 2
        assert set(summary) == {
            "session_id",
            "title",
            "created_at",
            "updated_at",
            "message_count",
        }

        detail = api.invoke(
            "get_agent_session", session_id=started["session_id"]
        )
        assert detail["ok"] is True
        assert [message["role"] for message in detail["data"]["messages"]] == [
            "user",
            "agent",
        ]
        assert detail["data"]["messages"][1]["citations"]
        json.dumps(detail, ensure_ascii=False, allow_nan=False)

        paged = api.invoke("list_agent_sessions", limit=1, offset=1)
        assert paged["data"] == {"sessions": [], "total": 1}

        empty = api.invoke("list_agent_sessions", limit=0)
        assert empty["ok"] is False
        assert empty["error"]["code"] == "validation_error"
        assert empty["error"]["details"]["field"] == "limit"

        unknown = api.invoke("get_agent_session", session_id="agent-missing")
        assert unknown["ok"] is False
        assert unknown["error"]["code"] == "agent_session_not_found"
        assert unknown["error"]["details"]["session_id"] == "agent-missing"
        assert unknown["error"]["operation"] == "get_agent_session"
    finally:
        api.close()


class _FakeDispatcherAPI:
    """Dispatcher double: records the invoked operation and parameters."""

    def __init__(self) -> None:
        self.calls: list[tuple[str, dict]] = []

    def invoke(self, operation, **kwargs):
        self.calls.append((operation, kwargs))
        return {"ok": True, "data": {"operation": operation, "params": kwargs}}


_TOKEN = "t" * 48


def _dispatch(method: str, params: dict, api=None):
    api = api or _FakeDispatcherAPI()
    dispatcher = CoreDispatcher(api, _TOKEN)
    body = json.dumps(
        {
            "jsonrpc": "2.0",
            "id": "req-1",
            "method": method,
            "params": params,
            "infoworld_token": _TOKEN,
        }
    ).encode("utf-8")
    return dispatcher.handle_frame(body)


def test_dispatcher_whitelists_history_methods() -> None:
    api = _FakeDispatcherAPI()

    listed = _dispatch(
        "list_agent_sessions", {"limit": 5, "offset": 10}, api
    )
    assert listed.response["result"]["operation"] == "list_agent_sessions"
    assert api.calls[-1] == (
        "list_agent_sessions",
        {"limit": 5, "offset": 10},
    )

    defaults = _dispatch("list_agent_sessions", {}, api)
    assert defaults.response["result"]["operation"] == "list_agent_sessions"
    assert api.calls[-1] == ("list_agent_sessions", {})

    unknown_param = _dispatch(
        "list_agent_sessions", {"cursor": 0}, api
    )
    assert unknown_param.response["error"]["code"] == INVALID_PARAMS
    assert (
        unknown_param.response["error"]["data"]["operation"]
        == "list_agent_sessions"
    )

    detail = _dispatch(
        "get_agent_session", {"session_id": "agent-1"}, api
    )
    assert detail.response["result"]["operation"] == "get_agent_session"
    assert api.calls[-1] == ("get_agent_session", {"session_id": "agent-1"})

    missing = _dispatch("get_agent_session", {})
    assert missing.response["error"]["code"] == INVALID_PARAMS
    assert missing.response["error"]["data"]["details"]["field"] == "session_id"

    extra = _dispatch(
        "get_agent_session", {"session_id": "agent-1", "limit": 5}
    )
    assert extra.response["error"]["code"] == INVALID_PARAMS

    unknown_method = _dispatch("agent_history_clear", {})
    assert unknown_method.response["error"]["code"] == METHOD_NOT_FOUND


def test_dispatcher_maps_unknown_session_to_application_error() -> None:
    class FailingAPI:
        def invoke(self, operation, **kwargs):
            return {
                "ok": False,
                "error": {
                    "code": "agent_session_not_found",
                    "message": "agent session was not found",
                    "details": {"session_id": kwargs.get("session_id")},
                    "operation": operation,
                },
            }

    outcome = _dispatch(
        "get_agent_session", {"session_id": "agent-missing"}, FailingAPI()
    )
    error = outcome.response["error"]
    assert error["code"] == APPLICATION_ERROR
    assert error["data"]["code"] == "agent_session_not_found"
    assert error["data"]["details"]["session_id"] == "agent-missing"


class _FakeClient:
    def __init__(self) -> None:
        self.calls: list[tuple[str, dict]] = []

    def request(self, method, params):
        self.calls.append((method, params))
        return {"sessions": [], "total": 0}


def test_remote_application_forwards_history_calls(tmp_path) -> None:
    client = _FakeClient()
    remote = RemoteApplicationAPI(client, tmp_path)

    remote.list_agent_sessions()
    remote.list_agent_sessions(limit=5, offset=2)
    remote.get_agent_session("agent-1")

    assert client.calls == [
        ("list_agent_sessions", {"limit": 30, "offset": 0}),
        ("list_agent_sessions", {"limit": 5, "offset": 2}),
        ("get_agent_session", {"session_id": "agent-1"}),
    ]


def test_remote_application_maps_unknown_session_error(tmp_path) -> None:
    class FailingClient:
        def request(self, method, params):
            raise CoreClientError(
                "agent session was not found",
                rpc_code=APPLICATION_ERROR,
                code="agent_session_not_found",
                details={"session_id": params.get("session_id")},
                operation=method,
            )

    remote = RemoteApplicationAPI(FailingClient(), tmp_path)
    with pytest.raises(InfoWorldError) as caught:
        remote.get_agent_session("agent-missing")
    assert caught.value.code == "agent_session_not_found"
    assert caught.value.details["session_id"] == "agent-missing"
