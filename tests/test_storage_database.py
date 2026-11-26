"""Integration tests for SQLite schema, transactions, and safety."""

from __future__ import annotations

import sqlite3

import pytest

from infoworld.domain import Item
from infoworld.domain.errors import SchemaError, StorageError
from infoworld.storage import Database, ItemRepository, SCHEMA_VERSION

ITEM_ID = "123e4567-e89b-42d3-a456-426614174000"


def test_schema_is_initialised_with_wal_foreign_keys_and_version(tmp_path) -> None:
    path = tmp_path / "nested" / "infoworld.db"
    db = Database(path)
    try:
        assert path.is_file()
        assert db.schema_version == SCHEMA_VERSION
        assert db.fts_tokenizer in {"trigram", "unicode61"}

        with db.read() as conn:
            assert conn.execute("PRAGMA journal_mode").fetchone()[0].lower() == "wal"
            assert conn.execute("PRAGMA foreign_keys").fetchone()[0] == 1
            assert conn.execute("PRAGMA user_version").fetchone()[0] == SCHEMA_VERSION
            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'table'"
                )
            }
            assert {
                "items",
                "sources",
                "assets",
                "documents",
                "revisions",
                "documents_fts",
                "chunks",
                "chunks_fts",
                "index_generations",
                "app_metadata",
                "schema_migrations",
            }.issubset(tables)
            migration = conn.execute(
                "SELECT version FROM schema_migrations"
            ).fetchone()
            assert migration[0] == SCHEMA_VERSION
    finally:
        db.close()

    reopened = Database(path)
    try:
        assert reopened.schema_version == SCHEMA_VERSION
        with reopened.read() as conn:
            assert conn.execute("SELECT COUNT(*) FROM items").fetchone()[0] == 0
    finally:
        reopened.close()


def test_transaction_rolls_back_on_python_error(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with pytest.raises(RuntimeError):
            with db.transaction() as conn:
                conn.execute(
                    "INSERT INTO app_metadata(key, value) VALUES (?, ?)",
                    ("rolled-back", "yes"),
                )
                raise RuntimeError("boom")
        with db.read() as conn:
            assert (
                conn.execute(
                    "SELECT value FROM app_metadata WHERE key = ?",
                    ("rolled-back",),
                ).fetchone()
                is None
            )
    finally:
        db.close()


def test_foreign_keys_are_enforced(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    try:
        with pytest.raises(StorageError):
            with db.transaction() as conn:
                conn.execute(
                    "INSERT INTO sources(id, item_id, kind, uri_or_path, "
                    "captured_at, metadata_json) VALUES (?, ?, ?, ?, ?, ?)",
                    (
                        "123e4567-e89b-42d3-a456-426614174099",
                        "123e4567-e89b-42d3-a456-426614174098",
                        "file",
                        "C:/missing.txt",
                        "2026-01-01T00:00:00.000000+00:00",
                        "{}",
                    ),
                )
        with db.read() as conn:
            assert conn.execute("SELECT COUNT(*) FROM sources").fetchone()[0] == 0
    finally:
        db.close()


def test_bound_parameters_do_not_execute_sql(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    repo = ItemRepository()
    malicious = "note'); DROP TABLE items; --"
    try:
        item = Item(id=ITEM_ID, title=malicious)
        with db.transaction() as conn:
            repo.insert(conn, item)
        with db.read() as conn:
            loaded = repo.get(conn, ITEM_ID)
            assert loaded is not None
            assert loaded.title == malicious
            tables = {
                row[0]
                for row in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'table'"
                )
            }
            assert "items" in tables
    finally:
        db.close()


def test_database_rejects_newer_schema(tmp_path) -> None:
    path = tmp_path / "db.sqlite"
    db = Database(path)
    db.close()
    connection = sqlite3.connect(path)
    connection.execute("PRAGMA user_version = 99")
    connection.commit()
    connection.close()

    with pytest.raises(SchemaError) as caught:
        Database(path)
    assert caught.value.details["database_version"] == 99


def test_database_close_is_idempotent_and_rejects_use(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    db.close()
    db.close()
    assert db.closed
    with pytest.raises(StorageError) as caught:
        with db.read():
            pass
    assert caught.value.code == "database_closed"
