"""SQLite connection management, schema creation, and transactions.

The database is opened in WAL mode with foreign keys enabled.  Every write is
performed through an explicit transaction context and every SQL value is bound
through parameters.  Schema versioning uses both ``PRAGMA user_version`` and a
``schema_migrations`` audit table.
"""

from __future__ import annotations

import sqlite3
import threading
from contextlib import contextmanager
from pathlib import Path
from types import TracebackType
from typing import Iterator

from ..domain.errors import SchemaError, StorageError
from ..domain.validation import format_timestamp, utc_now

SCHEMA_VERSION = 4

_SCHEMA_V1_TABLES: tuple[str, ...] = (
    """
    CREATE TABLE items (
        id TEXT PRIMARY KEY NOT NULL,
        title TEXT NOT NULL,
        primary_type TEXT NOT NULL,
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        current_revision INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        summary TEXT,
        deleted_at TEXT,
        CHECK (length(id) = 36),
        CHECK (current_revision >= 1)
    )
    """,
    """
    CREATE TABLE sources (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        uri_or_path TEXT NOT NULL,
        captured_at TEXT NOT NULL,
        source_app TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        CHECK (length(id) = 36)
    )
    """,
    """
    CREATE TABLE assets (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        storage_mode TEXT NOT NULL,
        object_key TEXT,
        original_name TEXT NOT NULL,
        mime_type TEXT NOT NULL,
        size_bytes INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        created_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (size_bytes >= 0),
        CHECK (length(sha256) = 64),
        CHECK (
            (storage_mode = 'managed' AND object_key IS NOT NULL)
            OR (storage_mode = 'reference' AND object_key IS NULL)
            OR storage_mode = 'inline'
        )
    )
    """,
    """
    CREATE TABLE documents (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        canonical_text TEXT NOT NULL,
        parser_id TEXT NOT NULL,
        parser_version TEXT NOT NULL,
        content_hash TEXT NOT NULL,
        created_at TEXT NOT NULL,
        source_locator TEXT,
        UNIQUE (item_id, revision),
        CHECK (length(id) = 36),
        CHECK (revision >= 1),
        CHECK (length(content_hash) = 64)
    )
    """,
    """
    CREATE TABLE revisions (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        patch_json TEXT NOT NULL,
        actor TEXT NOT NULL,
        created_at TEXT NOT NULL,
        UNIQUE (item_id, revision),
        CHECK (length(id) = 36),
        CHECK (revision >= 1)
    )
    """,
    """
    CREATE TABLE app_metadata (
        key TEXT PRIMARY KEY NOT NULL,
        value TEXT NOT NULL
    )
    """,
    """
    CREATE TABLE schema_migrations (
        version INTEGER PRIMARY KEY NOT NULL,
        applied_at TEXT NOT NULL
    )
    """,
    "CREATE INDEX idx_items_created_at ON items(created_at DESC, id DESC)",
    "CREATE INDEX idx_items_type ON items(primary_type, created_at DESC)",
    "CREATE INDEX idx_items_security ON items(security_level, created_at DESC)",
    "CREATE INDEX idx_sources_item ON sources(item_id)",
    "CREATE INDEX idx_assets_item ON assets(item_id)",
    "CREATE INDEX idx_assets_sha256 ON assets(sha256)",
    "CREATE INDEX idx_documents_item ON documents(item_id, revision DESC)",
    "CREATE INDEX idx_revisions_item ON revisions(item_id, revision DESC)",
)

_FTS_TRIGRAM = (
    "CREATE VIRTUAL TABLE documents_fts USING fts5("
    "document_id UNINDEXED, item_id UNINDEXED, title, body, "
    "tokenize='trigram')"
)
_FTS_UNICODE61 = (
    "CREATE VIRTUAL TABLE documents_fts USING fts5("
    "document_id UNINDEXED, item_id UNINDEXED, title, body, "
    "tokenize='unicode61 remove_diacritics 2')"
)

# Schema v2 adds structured chunks, index generations, and item classification.
# ``ALTER TABLE`` statements run on both fresh and migrated databases; v1 never
# had these columns, so applying them exactly once per database is safe.
_SCHEMA_V2_TABLES: tuple[str, ...] = (
    "ALTER TABLE items ADD COLUMN category TEXT",
    "ALTER TABLE items ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]'",
    """
    CREATE TABLE index_generations (
        generation INTEGER PRIMARY KEY NOT NULL,
        chunker_version TEXT NOT NULL,
        status TEXT NOT NULL,
        document_count INTEGER NOT NULL DEFAULT 0,
        chunk_count INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        completed_at TEXT,
        CHECK (generation >= 1),
        CHECK (status IN ('building', 'ready', 'failed')),
        CHECK (document_count >= 0),
        CHECK (chunk_count >= 0)
    )
    """,
    """
    CREATE TABLE chunks (
        id TEXT PRIMARY KEY NOT NULL,
        document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        generation INTEGER NOT NULL
            REFERENCES index_generations(generation) ON DELETE CASCADE,
        ordinal INTEGER NOT NULL,
        heading TEXT,
        content TEXT NOT NULL,
        content_hash TEXT NOT NULL,
        char_start INTEGER NOT NULL,
        char_end INTEGER NOT NULL,
        chunker_version TEXT NOT NULL,
        created_at TEXT NOT NULL,
        UNIQUE (document_id, generation, ordinal),
        CHECK (length(id) = 36),
        CHECK (revision >= 1),
        CHECK (ordinal >= 0),
        CHECK (char_start >= 0),
        CHECK (char_end >= char_start),
        CHECK (length(content_hash) = 64)
    )
    """,
    "CREATE INDEX idx_chunks_item ON chunks(item_id, revision DESC)",
    "CREATE INDEX idx_chunks_document "
    "ON chunks(document_id, generation, ordinal)",
    "CREATE INDEX idx_chunks_generation ON chunks(generation)",
)

_CHUNKS_FTS_TRIGRAM = (
    "CREATE VIRTUAL TABLE chunks_fts USING fts5("
    "chunk_id UNINDEXED, item_id UNINDEXED, generation UNINDEXED, "
    "title, body, tokenize='trigram')"
)
_CHUNKS_FTS_UNICODE61 = (
    "CREATE VIRTUAL TABLE chunks_fts USING fts5("
    "chunk_id UNINDEXED, item_id UNINDEXED, generation UNINDEXED, "
    "title, body, tokenize='unicode61 remove_diacritics 2')"
)

# Schema v3 adds embedding generations/vectors for hybrid retrieval and an
# audit trail for agent tool calls.  Vectors are derived data: they reference
# chunks (the search layer) and are deleted by cascade when a chunk or an
# embedding generation is removed.
_SCHEMA_V3_TABLES: tuple[str, ...] = (
    """
    CREATE TABLE embedding_generations (
        generation INTEGER PRIMARY KEY NOT NULL,
        index_generation INTEGER NOT NULL,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        dimensions INTEGER NOT NULL,
        status TEXT NOT NULL,
        chunk_count INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        completed_at TEXT,
        CHECK (generation >= 1),
        CHECK (index_generation >= 1),
        CHECK (dimensions > 0),
        CHECK (chunk_count >= 0),
        CHECK (status IN ('building', 'ready', 'failed'))
    )
    """,
    """
    CREATE TABLE chunk_embeddings (
        chunk_id TEXT NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
        generation INTEGER NOT NULL
            REFERENCES embedding_generations(generation) ON DELETE CASCADE,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        dimensions INTEGER NOT NULL,
        vector BLOB NOT NULL,
        content_hash TEXT NOT NULL,
        created_at TEXT NOT NULL,
        PRIMARY KEY (chunk_id, generation),
        CHECK (dimensions > 0),
        CHECK (length(content_hash) = 64)
    )
    """,
    "CREATE INDEX idx_chunk_embeddings_generation "
    "ON chunk_embeddings(generation)",
    "CREATE INDEX idx_chunk_embeddings_item ON chunk_embeddings(item_id)",
    """
    CREATE TABLE agent_audit (
        id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL,
        tool TEXT NOT NULL,
        risk TEXT NOT NULL,
        scopes_json TEXT NOT NULL DEFAULT '[]',
        arguments_json TEXT NOT NULL DEFAULT '{}',
        outcome TEXT NOT NULL,
        error_code TEXT,
        confirmed INTEGER NOT NULL DEFAULT 0,
        actor TEXT NOT NULL,
        created_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (outcome IN (
            'ok', 'error', 'denied', 'needs_confirmation'
        ))
    )
    """,
    "CREATE INDEX idx_agent_audit_session "
    "ON agent_audit(session_id, created_at DESC)",
)

# Schema v4 persists Agent conversations.  ``agent_messages`` is append-only
# conversation state (one row per user/agent turn, ordered by ``sequence``);
# ``citations`` stores the core's snake_case citation dicts as a JSON array.
# Session ids are opaque, caller-supplied strings (``session-<uuid>`` from the
# desktop, ``agent-<uuid>`` from the core), so no CHECK constraints apply.
_SCHEMA_V4_TABLES: tuple[str, ...] = (
    """
    CREATE TABLE agent_sessions (
        session_id TEXT PRIMARY KEY NOT NULL,
        title TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    )
    """,
    """
    CREATE TABLE agent_messages (
        id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL
            REFERENCES agent_sessions(session_id) ON DELETE CASCADE,
        sequence INTEGER NOT NULL,
        role TEXT NOT NULL,
        content TEXT NOT NULL,
        status TEXT,
        mode TEXT,
        steps INTEGER,
        citations TEXT NOT NULL DEFAULT '[]',
        created_at TEXT NOT NULL,
        UNIQUE (session_id, sequence)
    )
    """,
    "CREATE INDEX idx_agent_sessions_updated "
    "ON agent_sessions(updated_at DESC)",
    "CREATE INDEX idx_agent_messages_session "
    "ON agent_messages(session_id, sequence)",
)


class Database:
    """Owns one SQLite connection and the schema version for the core."""

    def __init__(
        self,
        path: str | Path,
        *,
        timeout: float = 5.0,
    ) -> None:
        self._lock = threading.RLock()
        self._closed = False
        self._tx_depth = 0
        self._schema_version = 0
        self._fts_tokenizer = ""
        self._connection: sqlite3.Connection | None = None
        path_text = str(path)
        if path_text == ":memory:":
            self._path: Path | None = None
            self._database = ":memory:"
        else:
            try:
                self._path = Path(path).expanduser().resolve()
            except (TypeError, ValueError, RuntimeError, OSError) as exc:
                self._closed = True
                raise StorageError("database path is invalid") from exc
            try:
                self._path.parent.mkdir(parents=True, exist_ok=True)
            except OSError as exc:
                self._closed = True
                raise StorageError(
                    f"failed to create database directory: {self._path.parent}"
                ) from exc
            self._database = str(self._path)

        try:
            self._connection = sqlite3.connect(
                self._database,
                timeout=timeout,
                isolation_level=None,
                check_same_thread=False,
            )
        except sqlite3.Error as exc:
            self._closed = True
            raise StorageError(
                f"failed to open SQLite database: {exc}"
            ) from exc

        try:
            assert self._connection is not None
            self._connection.row_factory = sqlite3.Row
            self._configure_connection()
            self._initialize_schema()
        except Exception:
            with self._lock:
                if self._connection is not None:
                    self._connection.close()
                    self._connection = None
                self._closed = True
            raise

    @property
    def path(self) -> Path | None:
        """Absolute database path, or ``None`` for an in-memory database."""

        return self._path

    @property
    def schema_version(self) -> int:
        """Schema version currently loaded by this connection."""

        return self._schema_version

    @property
    def fts_tokenizer(self) -> str:
        """Tokenizer used by ``documents_fts`` (``trigram`` or ``unicode61``)."""

        return self._fts_tokenizer

    @property
    def closed(self) -> bool:
        return self._closed

    def _require_connection(self) -> sqlite3.Connection:
        if self._closed or self._connection is None:
            raise StorageError(
                "database connection is closed", code="database_closed"
            )
        return self._connection

    def _configure_connection(self) -> None:
        connection = self._require_connection()
        try:
            connection.execute("PRAGMA foreign_keys = ON")
            connection.execute("PRAGMA busy_timeout = 5000")
            connection.execute("PRAGMA synchronous = NORMAL")
            connection.execute("PRAGMA journal_mode = WAL").fetchone()
            connection.execute("PRAGMA wal_autocheckpoint = 1000")
        except sqlite3.Error as exc:
            raise StorageError(
                f"failed to configure SQLite connection: {exc}"
            ) from exc

    def _initialize_schema(self) -> None:
        connection = self._require_connection()
        try:
            version = int(connection.execute("PRAGMA user_version").fetchone()[0])
        except sqlite3.Error as exc:
            raise StorageError(f"failed to read schema version: {exc}") from exc

        if version > SCHEMA_VERSION:
            raise SchemaError(
                f"database schema version {version} is newer than supported "
                f"version {SCHEMA_VERSION}",
                details={"database_version": version, "supported": SCHEMA_VERSION},
            )

        if version == 0:
            with self.transaction() as conn:
                for statement in _SCHEMA_V1_TABLES:
                    conn.execute(statement)
                tokenizer = self._create_fts(conn)
                for statement in _SCHEMA_V2_TABLES:
                    conn.execute(statement)
                self._create_chunks_fts(conn, tokenizer)
                for statement in _SCHEMA_V3_TABLES:
                    conn.execute(statement)
                for statement in _SCHEMA_V4_TABLES:
                    conn.execute(statement)
                conn.execute(
                    "INSERT INTO app_metadata(key, value) VALUES (?, ?)",
                    ("fts_tokenizer", tokenizer),
                )
                conn.execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES (?, ?)",
                    (SCHEMA_VERSION, format_timestamp(utc_now())),
                )
                conn.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
            self._schema_version = SCHEMA_VERSION
            self._fts_tokenizer = tokenizer
        elif version == 1:
            with self.transaction() as conn:
                tokenizer = self._read_fts_tokenizer(conn)
                for statement in _SCHEMA_V2_TABLES:
                    conn.execute(statement)
                self._create_chunks_fts(conn, tokenizer)
                for statement in _SCHEMA_V3_TABLES:
                    conn.execute(statement)
                for statement in _SCHEMA_V4_TABLES:
                    conn.execute(statement)
                conn.execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES (?, ?)",
                    (SCHEMA_VERSION, format_timestamp(utc_now())),
                )
                conn.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
            self._schema_version = SCHEMA_VERSION
            self._fts_tokenizer = tokenizer
        elif version == 2:
            with self.transaction() as conn:
                tokenizer = self._read_fts_tokenizer(conn)
                for statement in _SCHEMA_V3_TABLES:
                    conn.execute(statement)
                for statement in _SCHEMA_V4_TABLES:
                    conn.execute(statement)
                conn.execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES (?, ?)",
                    (SCHEMA_VERSION, format_timestamp(utc_now())),
                )
                conn.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
            self._schema_version = SCHEMA_VERSION
            self._fts_tokenizer = tokenizer
        elif version == 3:
            with self.transaction() as conn:
                tokenizer = self._read_fts_tokenizer(conn)
                for statement in _SCHEMA_V4_TABLES:
                    conn.execute(statement)
                conn.execute(
                    "INSERT INTO schema_migrations(version, applied_at) VALUES (?, ?)",
                    (SCHEMA_VERSION, format_timestamp(utc_now())),
                )
                conn.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
            self._schema_version = SCHEMA_VERSION
            self._fts_tokenizer = tokenizer
        else:
            self._schema_version = version
            self._fts_tokenizer = self._read_fts_tokenizer(connection)

    @staticmethod
    def _create_chunks_fts(
        connection: sqlite3.Connection, tokenizer: str
    ) -> None:
        statement = (
            _CHUNKS_FTS_TRIGRAM
            if tokenizer == "trigram"
            else _CHUNKS_FTS_UNICODE61
        )
        try:
            connection.execute(statement)
        except sqlite3.OperationalError as exc:
            raise SchemaError(
                "failed to create the structured chunk search index"
            ) from exc

    @staticmethod
    def _create_fts(connection: sqlite3.Connection) -> str:
        try:
            connection.execute(_FTS_TRIGRAM)
            return "trigram"
        except sqlite3.OperationalError:
            try:
                connection.execute(_FTS_UNICODE61)
                return "unicode61"
            except sqlite3.OperationalError as exc:
                raise SchemaError(
                    "SQLite FTS5 is required but is not available in this "
                    "Python/SQLite build"
                ) from exc

    @staticmethod
    def _read_fts_tokenizer(connection: sqlite3.Connection) -> str:
        try:
            row = connection.execute(
                "SELECT value FROM app_metadata WHERE key = ?",
                ("fts_tokenizer",),
            ).fetchone()
        except sqlite3.Error as exc:
            raise SchemaError(f"failed to read FTS metadata: {exc}") from exc
        if row is None or row["value"] not in {"trigram", "unicode61"}:
            raise SchemaError("database is missing FTS tokenizer metadata")
        return str(row["value"])

    @contextmanager
    def read(self) -> Iterator[sqlite3.Connection]:
        """Yield the shared connection for read-only statements."""

        with self._lock:
            connection = self._require_connection()
            try:
                yield connection
            except sqlite3.Error as exc:
                raise StorageError(
                    f"database read failed: {exc}"
                ) from exc

    @contextmanager
    def transaction(self) -> Iterator[sqlite3.Connection]:
        """Run statements in an immediate transaction with rollback on error.

        Nested calls use SQLite savepoints so helper layers can compose without
        accidentally committing an outer unit of work.
        """

        with self._lock:
            connection = self._require_connection()
            depth = self._tx_depth
            savepoint = f"infoworld_sp_{depth}"
            try:
                if depth == 0:
                    connection.execute("BEGIN IMMEDIATE")
                else:
                    connection.execute(f"SAVEPOINT {savepoint}")
            except sqlite3.Error as exc:
                raise StorageError(
                    f"failed to begin database transaction: {exc}"
                ) from exc

            self._tx_depth = depth + 1
            try:
                yield connection
            except sqlite3.Error as exc:
                self._rollback(connection, depth, savepoint)
                raise StorageError(
                    f"database transaction failed: {exc}"
                ) from exc
            except BaseException:
                self._rollback(connection, depth, savepoint)
                raise
            else:
                try:
                    if depth == 0:
                        connection.commit()
                    else:
                        connection.execute(f"RELEASE SAVEPOINT {savepoint}")
                except sqlite3.Error as exc:
                    self._rollback(connection, depth, savepoint)
                    raise StorageError(
                        f"failed to commit database transaction: {exc}"
                    ) from exc
                finally:
                    self._tx_depth = depth

    def _rollback(
        self, connection: sqlite3.Connection, depth: int, savepoint: str
    ) -> None:
        try:
            if depth == 0:
                connection.rollback()
            else:
                connection.execute(f"ROLLBACK TO SAVEPOINT {savepoint}")
                connection.execute(f"RELEASE SAVEPOINT {savepoint}")
        except sqlite3.Error:
            # Preserve the original error; closing the connection will roll
            # back any remaining transaction state.
            try:
                connection.rollback()
            except sqlite3.Error:
                pass
        finally:
            self._tx_depth = depth

    def close(self) -> None:
        """Close the connection.  Calling ``close`` repeatedly is safe."""

        with self._lock:
            if self._closed:
                return
            self._closed = True
            if self._connection is not None:
                try:
                    self._connection.close()
                finally:
                    self._connection = None

    def __enter__(self) -> "Database":
        self._require_connection()
        return self

    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        self.close()
