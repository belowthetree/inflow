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

SCHEMA_VERSION = 6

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


# Schema v5 adds persistent memory.  The eight semantic tables are
# ``memory_events`` (desensitised explicit behaviour), ``memory_entries`` (the
# current semantic projection), ``memory_entry_revisions`` (full semantics per
# revision), ``memory_evidence`` (versioned links), ``memory_demands``
# (rebuildable rolling counters), ``memory_snapshots`` (composition/completeness
# history plus ready snapshots), ``memory_outbox`` (transactional change feed
# with a monotonic watermark) and ``memory_suppressions`` (durable forgotten
# signatures).  Four support tables keep projection watermarks, paging cursors,
# the memory audit trail, and the last physical-integrity observation.  Memory
# never copies authoritative content: entries hold the minimal user-visible
# semantic text and evidence references items/events/messages by id.
_SCHEMA_V5_TABLES: tuple[str, ...] = (
    """
    CREATE TABLE memory_events (
        id TEXT PRIMARY KEY NOT NULL,
        action_id TEXT NOT NULL,
        event_type TEXT NOT NULL,
        origin TEXT NOT NULL DEFAULT 'user_explicit',
        intent TEXT NOT NULL,
        session_id TEXT,
        subject_type TEXT NOT NULL,
        subject_id TEXT,
        subject_json TEXT NOT NULL DEFAULT '[]',
        subject_hash TEXT NOT NULL,
        burst_fingerprint TEXT,
        occurred_at TEXT NOT NULL,
        captured_at TEXT NOT NULL,
        is_counted INTEGER NOT NULL DEFAULT 1,
        duplicate_of_event_id TEXT
            REFERENCES memory_events(id) ON DELETE CASCADE,
        promotion_eligible INTEGER NOT NULL DEFAULT 1,
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        query_text TEXT,
        algorithm_version TEXT NOT NULL,
        created_at TEXT NOT NULL,
        UNIQUE (action_id),
        CHECK (length(id) = 36),
        CHECK (event_type IN (
            'search', 'ask', 'capture', 'open', 'update', 'export'
        )),
        CHECK (origin = 'user_explicit'),
        CHECK (intent IN (
            'retrieve', 'summarize', 'organize', 'track_completion',
            'convert', 'capture', 'maintain', 'export', 'unknown'
        )),
        CHECK (session_id IS NULL OR length(session_id) BETWEEN 1 AND 200),
        CHECK (subject_type IN (
            'item', 'primary_type', 'category', 'tag', 'source',
            'source_kind', 'source_app', 'storage_mode', 'mime_type',
            'global', 'unknown'
        )),
        CHECK (subject_id IS NULL OR length(subject_id) BETWEEN 1 AND 200),
        CHECK (length(subject_hash) = 64),
        CHECK (burst_fingerprint IS NULL OR length(burst_fingerprint) = 64),
        CHECK (length(algorithm_version) BETWEEN 1 AND 64),
        CHECK (is_counted IN (0, 1)),
        CHECK (promotion_eligible IN (0, 1)),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (
            query_text IS NULL
            OR (security_level = 'private' AND cloud_policy = 'local_only')
        ),
        CHECK (is_counted = 1 OR duplicate_of_event_id IS NOT NULL)
    )
    """,
    "CREATE INDEX idx_memory_events_session ON memory_events("
    "session_id, intent, subject_hash, burst_fingerprint, occurred_at)",
    "CREATE INDEX idx_memory_events_subject ON memory_events("
    "intent, subject_hash, is_counted, occurred_at)",
    "CREATE INDEX idx_memory_events_occurred ON memory_events(occurred_at)",
    """
    CREATE TABLE memory_entries (
        id TEXT PRIMARY KEY NOT NULL,
        kind TEXT NOT NULL,
        status TEXT NOT NULL,
        origin TEXT NOT NULL,
        is_derived INTEGER NOT NULL DEFAULT 0,
        title TEXT NOT NULL,
        content TEXT NOT NULL,
        intent TEXT,
        subject_json TEXT NOT NULL DEFAULT '[]',
        subject_hash TEXT,
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0,
        user_confirmed_at TEXT,
        confirmed_revision INTEGER,
        confirmed_content_hash TEXT,
        confirmed_evidence_epoch INTEGER,
        current_revision INTEGER NOT NULL DEFAULT 1,
        content_hash TEXT NOT NULL,
        algorithm_version TEXT,
        evidence_state TEXT NOT NULL DEFAULT 'supported',
        evidence_epoch INTEGER NOT NULL DEFAULT 0,
        last_evidence_at TEXT,
        last_activity_at TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (kind IN ('preference', 'demand', 'note')),
        CHECK (status IN ('candidate', 'active', 'rejected', 'archived')),
        CHECK (origin IN ('user', 'rule', 'parser', 'model', 'agent', 'system')),
        CHECK (intent IS NULL OR intent IN (
            'retrieve', 'summarize', 'organize', 'track_completion',
            'convert', 'capture', 'maintain', 'export', 'unknown'
        )),
        CHECK (length(title) BETWEEN 1 AND 200),
        CHECK (length(content) <= 4000),
        CHECK (length(subject_hash) = 64 OR subject_hash IS NULL),
        CHECK (is_derived IN (0, 1)),
        CHECK (pinned IN (0, 1)),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (evidence_state IN (
            'supported', 'stale', 'missing', 'quarantined'
        )),
        CHECK (current_revision >= 1),
        CHECK (length(content_hash) = 64),
        CHECK (evidence_epoch >= 0),
        CHECK (
            user_confirmed_at IS NULL
            OR (
                confirmed_revision IS NOT NULL
                AND confirmed_content_hash IS NOT NULL
                AND confirmed_evidence_epoch IS NOT NULL
            )
        ),
        CHECK (
            kind <> 'demand'
            OR (intent IS NOT NULL AND subject_hash IS NOT NULL)
        )
    )
    """,
    "CREATE INDEX idx_memory_entries_kind ON memory_entries("
    "kind, status, updated_at DESC)",
    "CREATE INDEX idx_memory_entries_subject ON memory_entries("
    "kind, intent, subject_hash, status)",
    "CREATE INDEX idx_memory_entries_status ON memory_entries("
    "status, pinned DESC, updated_at DESC)",
    """
    CREATE TABLE memory_entry_revisions (
        entry_id TEXT NOT NULL
            REFERENCES memory_entries(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        kind TEXT NOT NULL,
        status TEXT NOT NULL,
        origin TEXT NOT NULL,
        is_derived INTEGER NOT NULL DEFAULT 0,
        title TEXT NOT NULL,
        content TEXT NOT NULL,
        intent TEXT,
        subject_json TEXT NOT NULL DEFAULT '[]',
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        pinned INTEGER NOT NULL DEFAULT 0,
        user_confirmed_at TEXT,
        confirmed_revision INTEGER,
        confirmed_content_hash TEXT,
        confirmed_evidence_epoch INTEGER,
        evidence_state TEXT NOT NULL DEFAULT 'supported',
        evidence_epoch INTEGER NOT NULL DEFAULT 0,
        content_hash TEXT NOT NULL,
        actor TEXT NOT NULL,
        change_reason TEXT NOT NULL,
        created_at TEXT NOT NULL,
        PRIMARY KEY (entry_id, revision),
        CHECK (revision >= 1),
        CHECK (kind IN ('preference', 'demand', 'note')),
        CHECK (status IN ('candidate', 'active', 'rejected', 'archived')),
        CHECK (origin IN ('user', 'rule', 'parser', 'model', 'agent', 'system')),
        CHECK (length(title) BETWEEN 1 AND 200),
        CHECK (length(content) <= 4000),
        CHECK (is_derived IN (0, 1)),
        CHECK (pinned IN (0, 1)),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (evidence_state IN (
            'supported', 'stale', 'missing', 'quarantined'
        )),
        CHECK (length(content_hash) = 64),
        CHECK (length(actor) BETWEEN 1 AND 64),
        CHECK (length(change_reason) BETWEEN 1 AND 100)
    )
    """,
    """
    CREATE TABLE memory_evidence (
        id TEXT PRIMARY KEY NOT NULL,
        entry_id TEXT NOT NULL
            REFERENCES memory_entries(id) ON DELETE CASCADE,
        evidence_type TEXT NOT NULL,
        event_id TEXT REFERENCES memory_events(id) ON DELETE CASCADE,
        message_session_id TEXT,
        message_sequence INTEGER,
        item_id TEXT REFERENCES items(id) ON DELETE CASCADE,
        confirmation_revision INTEGER,
        source_revision INTEGER,
        source_hash TEXT,
        observed_at TEXT,
        created_at TEXT NOT NULL,
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        FOREIGN KEY (message_session_id, message_sequence)
            REFERENCES agent_messages(session_id, sequence)
            ON DELETE CASCADE,
        CHECK (length(id) = 36),
        CHECK (evidence_type IN (
            'event', 'message', 'item', 'user_confirmation'
        )),
        CHECK (source_hash IS NULL OR length(source_hash) = 64),
        CHECK (source_revision IS NULL OR source_revision >= 1),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (
            (
                evidence_type = 'event'
                AND event_id IS NOT NULL
                AND message_session_id IS NULL
                AND message_sequence IS NULL
                AND item_id IS NULL
                AND confirmation_revision IS NULL
            )
            OR (
                evidence_type = 'message'
                AND event_id IS NULL
                AND message_session_id IS NOT NULL
                AND message_sequence IS NOT NULL
                AND item_id IS NULL
                AND confirmation_revision IS NULL
            )
            OR (
                evidence_type = 'item'
                AND event_id IS NULL
                AND message_session_id IS NULL
                AND message_sequence IS NULL
                AND item_id IS NOT NULL
                AND confirmation_revision IS NULL
            )
            OR (
                evidence_type = 'user_confirmation'
                AND event_id IS NULL
                AND message_session_id IS NULL
                AND message_sequence IS NULL
                AND item_id IS NULL
                AND confirmation_revision IS NOT NULL
            )
        )
    )
    """,
    "CREATE INDEX idx_memory_evidence_entry ON memory_evidence(entry_id)",
    "CREATE INDEX idx_memory_evidence_event ON memory_evidence(event_id)",
    "CREATE INDEX idx_memory_evidence_item ON memory_evidence(item_id)",
    """
    CREATE TABLE memory_demands (
        entry_id TEXT NOT NULL
            REFERENCES memory_entries(id) ON DELETE CASCADE,
        window_days INTEGER NOT NULL,
        raw_event_count INTEGER NOT NULL DEFAULT 0,
        qualified_count INTEGER NOT NULL DEFAULT 0,
        active_days INTEGER NOT NULL DEFAULT 0,
        distinct_sessions INTEGER NOT NULL DEFAULT 0,
        retained_window_first TEXT,
        retained_window_last TEXT,
        previous_qualified_count INTEGER NOT NULL DEFAULT 0,
        delta INTEGER NOT NULL DEFAULT 0,
        decayed_score REAL NOT NULL DEFAULT 0,
        half_life_days INTEGER NOT NULL,
        window_start TEXT NOT NULL,
        window_end TEXT NOT NULL,
        time_zone TEXT NOT NULL,
        as_of TEXT NOT NULL,
        observation_started_at TEXT,
        backfill_status TEXT NOT NULL DEFAULT 'none',
        window_coverage TEXT NOT NULL DEFAULT 'full',
        algorithm_version TEXT NOT NULL,
        event_watermark INTEGER NOT NULL DEFAULT 0,
        settings_hash TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        PRIMARY KEY (entry_id, window_days),
        CHECK (window_days IN (7, 30, 90)),
        CHECK (raw_event_count >= 0),
        CHECK (qualified_count >= 0),
        CHECK (active_days >= 0),
        CHECK (distinct_sessions >= 0),
        CHECK (previous_qualified_count >= 0),
        CHECK (delta = qualified_count - previous_qualified_count),
        CHECK (decayed_score >= 0),
        CHECK (half_life_days >= 1),
        CHECK (backfill_status IN ('none', 'partial', 'complete')),
        CHECK (window_coverage IN ('full', 'partial')),
        CHECK (event_watermark >= 0),
        CHECK (length(algorithm_version) BETWEEN 1 AND 64),
        CHECK (length(settings_hash) BETWEEN 8 AND 80)
    )
    """,
    "CREATE INDEX idx_memory_demands_window ON memory_demands("
    "window_days, window_end)",
    """
    CREATE TABLE memory_snapshots (
        id TEXT PRIMARY KEY NOT NULL,
        snapshot_kind TEXT NOT NULL,
        granularity TEXT NOT NULL,
        scope_json TEXT NOT NULL DEFAULT '{}',
        scope_hash TEXT NOT NULL,
        period_start TEXT NOT NULL,
        period_end TEXT NOT NULL,
        as_of TEXT NOT NULL,
        time_zone TEXT NOT NULL,
        state TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        algorithm_version TEXT NOT NULL,
        source_watermark TEXT NOT NULL DEFAULT '{}',
        settings_hash TEXT NOT NULL,
        permission_epoch INTEGER NOT NULL DEFAULT 0,
        audience TEXT NOT NULL,
        coverage_json TEXT NOT NULL DEFAULT '{}',
        created_at TEXT NOT NULL,
        completed_at TEXT,
        stale_at TEXT,
        CHECK (length(id) = 36),
        CHECK (snapshot_kind IN ('overview', 'composition', 'completeness')),
        CHECK (granularity IN ('day', 'month')),
        CHECK (state IN ('building', 'ready', 'stale', 'failed')),
        CHECK (audience IN ('local', 'cloud')),
        CHECK (permission_epoch >= 0),
        CHECK (length(scope_hash) = 64),
        CHECK (length(settings_hash) BETWEEN 8 AND 80),
        CHECK (length(algorithm_version) BETWEEN 1 AND 64)
    )
    """,
    "CREATE UNIQUE INDEX uq_memory_snapshots_ready ON memory_snapshots("
    "scope_hash, snapshot_kind, granularity, period_start, period_end, "
    "as_of, algorithm_version, settings_hash, permission_epoch, audience"
    ") WHERE state = 'ready'",
    "CREATE INDEX idx_memory_snapshots_lookup ON memory_snapshots("
    "snapshot_kind, granularity, state, period_start DESC)",
    "CREATE INDEX idx_memory_snapshots_scope ON memory_snapshots("
    "scope_hash, snapshot_kind, state)",
    """
    CREATE TABLE memory_outbox (
        id TEXT PRIMARY KEY NOT NULL,
        sequence INTEGER NOT NULL,
        aggregate_type TEXT NOT NULL,
        aggregate_id TEXT NOT NULL,
        operation TEXT NOT NULL,
        payload_json TEXT NOT NULL DEFAULT '{}',
        watermark_json TEXT NOT NULL DEFAULT '{}',
        status TEXT NOT NULL DEFAULT 'pending',
        attempts INTEGER NOT NULL DEFAULT 0,
        available_at TEXT NOT NULL,
        processed_at TEXT,
        last_error_code TEXT,
        created_at TEXT NOT NULL,
        UNIQUE (sequence),
        CHECK (length(id) = 36),
        CHECK (sequence >= 1),
        CHECK (status IN ('pending', 'processing', 'done', 'failed')),
        CHECK (attempts >= 0),
        CHECK (length(aggregate_type) BETWEEN 1 AND 40),
        CHECK (length(aggregate_id) BETWEEN 1 AND 80),
        CHECK (length(operation) BETWEEN 1 AND 40)
    )
    """,
    "CREATE UNIQUE INDEX uq_memory_outbox_idempotent ON memory_outbox("
    "aggregate_type, aggregate_id, operation, watermark_json)",
    "CREATE INDEX idx_memory_outbox_pending ON memory_outbox("
    "status, available_at, sequence)",
    """
    CREATE TABLE memory_checkpoints (
        projection TEXT PRIMARY KEY NOT NULL,
        outbox_sequence INTEGER NOT NULL DEFAULT 0,
        updated_at TEXT NOT NULL,
        CHECK (outbox_sequence >= 0),
        CHECK (length(projection) BETWEEN 1 AND 40)
    )
    """,
    """
    CREATE TABLE memory_suppressions (
        id TEXT PRIMARY KEY NOT NULL,
        signature TEXT NOT NULL UNIQUE,
        key_id TEXT NOT NULL,
        algorithm_version TEXT NOT NULL,
        reason_code TEXT,
        forgotten_at TEXT NOT NULL,
        created_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(signature) = 64),
        CHECK (length(key_id) BETWEEN 8 AND 64),
        CHECK (length(algorithm_version) BETWEEN 1 AND 64),
        CHECK (reason_code IS NULL OR length(reason_code) <= 64)
    )
    """,
    """
    CREATE TABLE memory_cursors (
        id TEXT PRIMARY KEY NOT NULL,
        query_hash TEXT NOT NULL,
        scope_json TEXT NOT NULL DEFAULT '{}',
        up_to_sequence INTEGER NOT NULL DEFAULT 0,
        snapshot_id TEXT,
        audience TEXT NOT NULL,
        settings_hash TEXT NOT NULL,
        permission_epoch INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        expires_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(query_hash) = 64),
        CHECK (up_to_sequence >= 0),
        CHECK (audience IN ('local', 'cloud')),
        CHECK (permission_epoch >= 0)
    )
    """,
    "CREATE INDEX idx_memory_cursors_expiry ON memory_cursors(expires_at)",
    """
    CREATE TABLE memory_confirmations (
        id TEXT PRIMARY KEY NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        operation TEXT NOT NULL,
        target_kind TEXT NOT NULL,
        target_id TEXT,
        expected_revision INTEGER,
        content_hash TEXT,
        action_id TEXT,
        audience TEXT NOT NULL,
        expires_at TEXT NOT NULL,
        consumed_at TEXT,
        created_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(token_hash) = 64),
        CHECK (audience IN ('local', 'cloud')),
        CHECK (expected_revision IS NULL OR expected_revision >= 1),
        CHECK (content_hash IS NULL OR length(content_hash) = 64)
    )
    """,
    "CREATE INDEX idx_memory_confirmations_expiry ON memory_confirmations("
    "expires_at)",
    """
    CREATE TABLE memory_audit (
        id TEXT PRIMARY KEY NOT NULL,
        operation TEXT NOT NULL,
        actor TEXT NOT NULL,
        outcome TEXT NOT NULL,
        target_kind TEXT,
        target_id TEXT,
        details_json TEXT NOT NULL DEFAULT '{}',
        created_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (outcome IN ('ok', 'error', 'denied', 'needs_confirmation')),
        CHECK (length(operation) BETWEEN 1 AND 64),
        CHECK (length(actor) BETWEEN 1 AND 64)
    )
    """,
    "CREATE INDEX idx_memory_audit_created ON memory_audit(created_at DESC)",
    "CREATE INDEX idx_memory_audit_operation ON memory_audit("
    "operation, created_at DESC)",
    """
    CREATE TABLE memory_integrity_checks (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        asset_id TEXT REFERENCES assets(id) ON DELETE CASCADE,
        result TEXT NOT NULL,
        checked_at TEXT NOT NULL,
        created_at TEXT NOT NULL,
        CHECK (length(id) = 36),
        CHECK (result IN ('ok', 'missing', 'hash_mismatch', 'error'))
    )
    """,
    "CREATE INDEX idx_memory_integrity_item ON memory_integrity_checks("
    "item_id, checked_at DESC)",
)

# Schema v6 stores the intrinsic content format as its own column rather than
# a classification tag.  The column is nullable so existing v5 rows upgrade
# without a backfill; new captures derive it and the parser refreshes it.
_SCHEMA_V6_TABLES: tuple[str, ...] = (
    "ALTER TABLE items ADD COLUMN format TEXT",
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
        self._timeout = timeout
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
                for statement in _SCHEMA_V5_TABLES:
                    conn.execute(statement)
                for statement in _SCHEMA_V6_TABLES:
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
            return

        if version == SCHEMA_VERSION:
            self._schema_version = version
            self._fts_tokenizer = self._read_fts_tokenizer(connection)
            return

        # Upgrades apply every later group in order.  ``version`` is the schema
        # the database was last created/upgraded with, so a v1 database still
        # receives v2..v6 exactly once inside this single transaction.
        with self.transaction() as conn:
            tokenizer = self._read_fts_tokenizer(conn)
            if version == 1:
                for statement in _SCHEMA_V2_TABLES:
                    conn.execute(statement)
                self._create_chunks_fts(conn, tokenizer)
            if version <= 2:
                for statement in _SCHEMA_V3_TABLES:
                    conn.execute(statement)
            if version <= 3:
                for statement in _SCHEMA_V4_TABLES:
                    conn.execute(statement)
            if version <= 4:
                for statement in _SCHEMA_V5_TABLES:
                    conn.execute(statement)
            if version <= 5:
                for statement in _SCHEMA_V6_TABLES:
                    conn.execute(statement)
            conn.execute(
                "INSERT INTO schema_migrations(version, applied_at) VALUES (?, ?)",
                (SCHEMA_VERSION, format_timestamp(utc_now())),
            )
            conn.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")
        self._schema_version = SCHEMA_VERSION
        self._fts_tokenizer = tokenizer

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
    def snapshot_read(self) -> Iterator[sqlite3.Connection]:
        """Yield a connection inside one consistent WAL read snapshot.

        Memory aggregates span several authoritative tables (items, assets,
        sources, chunks, generations, jobs) and must never observe a
        half-committed change between two statements.  :meth:`read` only holds
        the shared-connection lock, so aggregates use this helper instead: a
        second connection opens a deferred transaction and the first statement
        pins a stable snapshot for every following statement.  The connection
        is ``query_only`` and the transaction is rolled back on exit.

        In-memory databases cannot open a second connection; the shared
        connection is yielded with the same read semantics as :meth:`read`.
        """

        if self._path is None:
            with self._lock:
                connection = self._require_connection()
                try:
                    yield connection
                except sqlite3.Error as exc:
                    raise StorageError(
                        f"database read failed: {exc}"
                    ) from exc
            return

        try:
            connection = sqlite3.connect(
                str(self._path),
                timeout=self._timeout,
                isolation_level=None,
                check_same_thread=False,
            )
        except sqlite3.Error as exc:
            raise StorageError(
                f"failed to open a read snapshot: {exc}"
            ) from exc
        try:
            connection.row_factory = sqlite3.Row
            connection.execute("PRAGMA query_only = ON")
            connection.execute("PRAGMA busy_timeout = 5000")
            connection.execute("PRAGMA foreign_keys = ON")
            connection.execute("BEGIN")
            # The first read pins the snapshot for every later statement.
            connection.execute("SELECT COUNT(*) FROM sqlite_master").fetchone()
            try:
                yield connection
            except sqlite3.Error as exc:
                raise StorageError(
                    f"database read failed: {exc}"
                ) from exc
        finally:
            try:
                connection.execute("ROLLBACK")
            except sqlite3.Error:
                pass
            connection.close()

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
