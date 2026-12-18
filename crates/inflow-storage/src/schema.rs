//! The current v14 schema (plan §7, `docs/pipeline-narrative-design.md`, the
//! semantic entity index, the item-level vectors, the password vault, the
//! Search-First history & Agent presentation layer, folder snapshots/trees,
//! derived visual snapshots, external file/folder watch state, widened
//! narrative `purpose` cap, child webpage `item_links`, `item_vectors.source_revision`
//! with verified migration re-derivation, and `pipeline_stage_runs.input_fingerprint`).
//!
//! One current DDL plus explicit `PRAGMA user_version` migration branches in
//! [`crate::db`]. The rewrite has no compatibility burden (plan §2.1/D3), so
//! there is no migration chain from the Python schema.
//!
//! ## Differences from the Python schema (all deliberate)
//!
//! | Python | here | why |
//! | --- | --- | --- |
//! | `schema_migrations` table + v1→v6 chain | dropped, versioned by `PRAGMA user_version` | no migration burden (§2.1) |
//! | ISO-8601 `TEXT` timestamps | `INTEGER` UTC microseconds | sortable, compact, no parse step (§7.2) |
//! | `unicode61` FTS fallback | `trigram` always | bundled SQLite always has FTS5; S6 proved trigram is strictly better |
//! | `job_metadata` table | folded into `app_metadata` | §7.1 |
//!
//! Everything else (columns, `CHECK` constraints, foreign keys, indexes) is a
//! faithful transcription of `src/infoworld/storage/database.py` and
//! `src/infoworld/jobs/repository.py` so the invariants the Python core relied on
//! still hold at the storage boundary.

/// Current schema version, stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i32 = 17;

/// Maximum Unicode scalar / SQLite length accepted by `narratives.purpose`
/// (matches `inflow-pipeline`'s `max_purpose_chars` option upper bound).
pub const MAX_NARRATIVE_PURPOSE_STORAGE_CHARS: usize = 10_000;

/// Tokenizer used by both FTS5 tables.
pub const FTS_TOKENIZER: &str = "trigram";

/// Lifecycle state of one index or embedding generation.
///
/// Shared by [`crate::index`] and [`crate::vectors`] because both tables use the
/// same `CHECK (status IN ('building','ready','failed'))` constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GenerationStatus {
    /// Being populated; not readable by retrieval yet.
    Building,
    /// Complete and readable; exactly one per index generation chain.
    Ready,
    /// Aborted build; kept for diagnostics.
    Failed,
}

impl GenerationStatus {
    /// The value stored in the `status` column.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Building => "building",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }

    /// Parse a stored status value.
    pub fn parse(value: &str, field: &str) -> inflow_domain::Result<Self> {
        match value {
            "building" => Ok(Self::Building),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            other => Err(inflow_domain::IwError::validation(
                field,
                format!("{field} must be one of: building, ready, failed (got {other})"),
            )),
        }
    }
}

/// Cross-process maintenance and worker locks, introduced in schema v2.
/// The same DDL is used by fresh creation and the v1→v2 migration.
pub(crate) const LOCKS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS locks (
        name TEXT PRIMARY KEY NOT NULL,
        owner_id TEXT NOT NULL,
        fencing_token INTEGER NOT NULL,
        acquired_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        CHECK (length(name) BETWEEN 1 AND 100),
        CHECK (length(owner_id) = 36),
        CHECK (fencing_token > 0)
    );
    CREATE INDEX IF NOT EXISTS idx_locks_expires ON locks(expires_at);
";

/// Durable item pipeline runs, stage attempts, logs, dynamic relations and
/// many-to-many narratives, introduced in schema v3. Kept as one batch so both
/// fresh creation and v1/v2 upgrades execute byte-identical DDL.
pub(crate) const PIPELINE_DDL: &str = "
    CREATE TABLE IF NOT EXISTS pipeline_runs (
        job_id TEXT PRIMARY KEY NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        input_revision INTEGER NOT NULL,
        status TEXT NOT NULL,
        current_stage TEXT,
        outcome TEXT,
        settings_json TEXT NOT NULL,
        error_code TEXT,
        error_message TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        started_at INTEGER,
        finished_at INTEGER,
        CHECK (length(job_id) = 36),
        CHECK (length(item_id) = 36),
        CHECK (input_revision > 0),
        CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
        CHECK (outcome IS NULL OR outcome IN ('completed', 'stopped', 'no_work', 'failed', 'cancelled')),
        CHECK (json_valid(settings_json))
    );
    CREATE INDEX IF NOT EXISTS idx_pipeline_runs_item
        ON pipeline_runs(item_id, input_revision DESC, updated_at DESC);

    CREATE TABLE IF NOT EXISTS pipeline_stage_runs (
        id TEXT PRIMARY KEY NOT NULL,
        job_id TEXT NOT NULL REFERENCES pipeline_runs(job_id) ON DELETE CASCADE,
        stage_id TEXT NOT NULL,
        attempt INTEGER NOT NULL,
        ordinal INTEGER NOT NULL,
        status TEXT NOT NULL,
        decision TEXT,
        result_json TEXT NOT NULL DEFAULT '{}',
        error_code TEXT,
        error_message TEXT,
        started_at INTEGER,
        finished_at INTEGER,
        duration_ms INTEGER,
        input_fingerprint TEXT,
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(stage_id) BETWEEN 1 AND 100),
        CHECK (attempt > 0),
        CHECK (ordinal >= 0),
        CHECK (status IN ('running', 'succeeded', 'skipped', 'failed', 'interrupted')),
        CHECK (decision IS NULL OR decision IN ('continue', 'skip', 'stop')),
        CHECK (json_valid(result_json)),
        CHECK (duration_ms IS NULL OR duration_ms >= 0),
        CHECK (input_fingerprint IS NULL OR length(input_fingerprint) = 64),
        UNIQUE(job_id, stage_id, attempt)
    );
    CREATE INDEX IF NOT EXISTS idx_pipeline_stage_runs_job
        ON pipeline_stage_runs(job_id, attempt, ordinal, id);

    CREATE TABLE IF NOT EXISTS pipeline_logs (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        job_id TEXT NOT NULL REFERENCES pipeline_runs(job_id) ON DELETE CASCADE,
        stage_run_id TEXT REFERENCES pipeline_stage_runs(id) ON DELETE CASCADE,
        attempt INTEGER NOT NULL,
        level TEXT NOT NULL,
        event TEXT NOT NULL,
        message TEXT NOT NULL,
        data_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL,
        CHECK (attempt > 0),
        CHECK (level IN ('info', 'warning', 'error')),
        CHECK (length(event) BETWEEN 1 AND 100),
        CHECK (json_valid(data_json))
    );
    CREATE INDEX IF NOT EXISTS idx_pipeline_logs_job ON pipeline_logs(job_id, id);

    CREATE TABLE IF NOT EXISTS item_relations (
        id TEXT PRIMARY KEY NOT NULL,
        from_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        to_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        kind TEXT NOT NULL DEFAULT 'related_to',
        origin TEXT NOT NULL DEFAULT 'pipeline',
        score REAL NOT NULL,
        evidence_json TEXT NOT NULL DEFAULT '{}',
        source_revision INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (from_item_id < to_item_id),
        CHECK (kind = 'related_to'),
        CHECK (origin = 'pipeline'),
        CHECK (score >= 0.0 AND score <= 1.0),
        CHECK (json_valid(evidence_json)),
        CHECK (source_revision > 0),
        UNIQUE(from_item_id, to_item_id, kind)
    );
    CREATE INDEX IF NOT EXISTS idx_item_relations_to ON item_relations(to_item_id, kind);
    CREATE INDEX IF NOT EXISTS idx_item_relations_from ON item_relations(from_item_id, kind);

    CREATE TABLE IF NOT EXISTS narratives (
        id TEXT PRIMARY KEY NOT NULL,
        title TEXT NOT NULL,
        purpose_key TEXT NOT NULL,
        purpose TEXT NOT NULL,
        summary TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'active',
        origin TEXT NOT NULL DEFAULT 'agent',
        algorithm_version INTEGER NOT NULL DEFAULT 1,
        revision INTEGER NOT NULL DEFAULT 1,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(title) BETWEEN 1 AND 200),
        CHECK (length(purpose_key) BETWEEN 1 AND 100),
        CHECK (length(purpose) BETWEEN 1 AND 10000),
        CHECK (status IN ('active', 'stale')),
        CHECK (origin IN ('agent', 'user')),
        CHECK (algorithm_version > 0),
        CHECK (revision > 0)
    );
    CREATE INDEX IF NOT EXISTS idx_narratives_updated ON narratives(updated_at DESC, id);

    CREATE TABLE IF NOT EXISTS narrative_items (
        narrative_id TEXT NOT NULL REFERENCES narratives(id) ON DELETE CASCADE,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        added_at INTEGER NOT NULL,
        PRIMARY KEY(narrative_id, item_id)
    );
    CREATE INDEX IF NOT EXISTS idx_narrative_items_item
        ON narrative_items(item_id, narrative_id);
";

/// Idempotent v10 → v11 table rebuild widening `narratives.purpose` from 500
/// to 10000 characters without renaming the old `narratives` table (so
/// `narrative_items` keeps its `REFERENCES narratives(id)` intact). Callers must
/// disable `PRAGMA foreign_keys` outside the transaction before running this
/// batch and re-enable it afterward.
pub(crate) const NARRATIVES_REBUILD_V11_DDL: &str = "
    CREATE TABLE narratives_v11 (
        id TEXT PRIMARY KEY NOT NULL,
        title TEXT NOT NULL,
        purpose_key TEXT NOT NULL,
        purpose TEXT NOT NULL,
        summary TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'active',
        origin TEXT NOT NULL DEFAULT 'agent',
        algorithm_version INTEGER NOT NULL DEFAULT 1,
        revision INTEGER NOT NULL DEFAULT 1,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(title) BETWEEN 1 AND 200),
        CHECK (length(purpose_key) BETWEEN 1 AND 100),
        CHECK (length(purpose) BETWEEN 1 AND 10000),
        CHECK (status IN ('active', 'stale')),
        CHECK (origin IN ('agent', 'user')),
        CHECK (algorithm_version > 0),
        CHECK (revision > 0)
    );
    INSERT INTO narratives_v11 (
        id, title, purpose_key, purpose, summary, status, origin,
        algorithm_version, revision, created_at, updated_at
    )
    SELECT
        id, title, purpose_key, purpose, summary, status, origin,
        algorithm_version, revision, created_at, updated_at
    FROM narratives;
    DROP TABLE narratives;
    ALTER TABLE narratives_v11 RENAME TO narratives;
    CREATE INDEX IF NOT EXISTS idx_narratives_updated ON narratives(updated_at DESC, id);
";

/// Semantic vectors for pipeline-derived entities (categories, tags and
/// narratives), introduced in schema v4.
///
/// One row per entity per current embedding identity. A provider/model/width
/// change overwrites the row; rows for entities that are no longer produced are
/// left in place and are ignored by identity-filtered reads (they are cheap and
/// avoid deleting a label another item may still use).
pub(crate) const ENTITY_VECTORS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS entity_embeddings (
        kind TEXT NOT NULL,
        entity_key TEXT NOT NULL,
        text_hash TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        dimensions INTEGER NOT NULL,
        vector BLOB NOT NULL,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY (kind, entity_key),
        CHECK (kind IN ('category', 'tag', 'narrative')),
        CHECK (length(entity_key) BETWEEN 1 AND 200),
        CHECK (length(text_hash) = 64),
        CHECK (dimensions > 0),
        CHECK (length(vector) = dimensions * 4)
    );
    CREATE INDEX IF NOT EXISTS idx_entity_embeddings_kind
        ON entity_embeddings(kind);
";

/// Item-level semantic vectors, introduced in schema v5.
///
/// One row per item, derived from the mean of the item's chunk vectors, so the
/// relation builder can compare two items without joining every chunk. The row
/// is overwritten in place when the embedding identity or the item text
/// changes; rows for items that no longer have chunks are left in place and are
/// ignored by the identity-filtered reads in [`crate::item_vectors`].
pub(crate) const ITEM_VECTORS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS item_vectors (
        item_id TEXT PRIMARY KEY NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        text_hash TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        dimensions INTEGER NOT NULL,
        vector BLOB NOT NULL,
        source_revision INTEGER NOT NULL DEFAULT 1,
        updated_at INTEGER NOT NULL,
        CHECK (length(item_id) = 36),
        CHECK (length(text_hash) = 64),
        CHECK (dimensions > 0),
        CHECK (length(vector) = dimensions * 4),
        CHECK (source_revision > 0)
    );
    CREATE INDEX IF NOT EXISTS idx_item_vectors_identity
        ON item_vectors(provider_id, model, dimensions);
";

/// Password vault rows, introduced in schema v6.
///
/// The description of a password is an ordinary item (documents, chunks, FTS
/// and vectors); this table only stores the sealed password plus the unique
/// `item_id` that indexes it. `ciphertext` is AES-256-GCM output including the
/// authentication tag, so its lower bound is the 16-byte tag. `key_id` is the
/// rotation hook and `nonce` is the 12-byte GCM nonce.
pub(crate) const SECRETS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS secrets (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL UNIQUE REFERENCES items(id) ON DELETE CASCADE,
        key_id TEXT NOT NULL,
        nonce BLOB NOT NULL,
        ciphertext BLOB NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(key_id) BETWEEN 1 AND 64),
        CHECK (length(nonce) = 12),
        CHECK (length(ciphertext) >= 16)
    );
    CREATE INDEX IF NOT EXISTS idx_secrets_item ON secrets(item_id);
";

/// Search-First left-drawer history, introduced in schema v7.
///
/// Records user-committed searches (`agent` runs and `instant_click` opens),
/// decoupled from the persistent-memory behavior-collection toggles so users
/// can view, pin, delete or clear their search history explicitly.
pub(crate) const SEARCH_HISTORY_DDL: &str = "
    CREATE TABLE IF NOT EXISTS search_history (
        id TEXT PRIMARY KEY NOT NULL,
        query TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('agent', 'instant_click')),
        search_mode TEXT NOT NULL DEFAULT 'hybrid'
            CHECK (search_mode IN ('hybrid', 'fts', 'vector')),
        filters_json TEXT NOT NULL DEFAULT '{}'
            CHECK (json_valid(filters_json)),
        session_id TEXT REFERENCES agent_sessions(session_id) ON DELETE SET NULL,
        clicked_item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
        result_count INTEGER NOT NULL DEFAULT 0 CHECK (result_count >= 0),
        pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(trim(query)) BETWEEN 1 AND 2000)
    );
    CREATE INDEX IF NOT EXISTS idx_search_history_order
        ON search_history(pinned DESC, updated_at DESC, id DESC);
    CREATE INDEX IF NOT EXISTS idx_search_history_session
        ON search_history(session_id);
";

/// Folder capture snapshots and indexed directory trees, introduced in schema v8.
///
/// Folders are stored as first-class reference items (`sources.kind = 'folder'`)
/// without duplicating file bytes into `objects/`. Each analyzed revision writes
/// one `folder_snapshots` row plus bounded `folder_entries` rows supporting
/// lazy tree navigation, representative preview images and optional promotion of
/// individual child files into standalone items (`linked_item_id`).
pub(crate) const FOLDER_SNAPSHOTS_DDL: &str = "
    CREATE INDEX IF NOT EXISTS idx_sources_kind_uri
        ON sources(kind, uri_or_path);

    CREATE TABLE IF NOT EXISTS folder_snapshots (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        root_path TEXT NOT NULL,
        fingerprint TEXT NOT NULL,
        folder_kind TEXT NOT NULL,
        scan_status TEXT NOT NULL,
        total_files INTEGER NOT NULL DEFAULT 0,
        total_dirs INTEGER NOT NULL DEFAULT 0,
        total_bytes INTEGER NOT NULL DEFAULT 0,
        indexed_files INTEGER NOT NULL DEFAULT 0,
        sampled_files INTEGER NOT NULL DEFAULT 0,
        skipped_ignored INTEGER NOT NULL DEFAULT 0,
        skipped_unreadable INTEGER NOT NULL DEFAULT 0,
        max_depth_reached INTEGER NOT NULL DEFAULT 0,
        latest_mtime INTEGER,
        stats_json TEXT NOT NULL DEFAULT '{}',
        analysis_json TEXT,
        diff_json TEXT,
        scanned_at INTEGER NOT NULL,
        UNIQUE (item_id, revision),
        CHECK (length(id) = 36),
        CHECK (length(item_id) = 36),
        CHECK (revision >= 1),
        CHECK (length(fingerprint) = 64),
        CHECK (folder_kind IN (
            'code_repo', 'docs_collection', 'media_library',
            'data_workspace', 'mixed', 'empty'
        )),
        CHECK (scan_status IN ('complete', 'truncated', 'partial_error')),
        CHECK (total_files >= 0),
        CHECK (total_dirs >= 0),
        CHECK (total_bytes >= 0),
        CHECK (indexed_files >= 0),
        CHECK (sampled_files >= 0),
        CHECK (skipped_ignored >= 0),
        CHECK (skipped_unreadable >= 0),
        CHECK (max_depth_reached >= 0),
        CHECK (json_valid(stats_json)),
        CHECK (analysis_json IS NULL OR json_valid(analysis_json)),
        CHECK (diff_json IS NULL OR json_valid(diff_json))
    );
    CREATE INDEX IF NOT EXISTS idx_folder_snapshots_item
        ON folder_snapshots(item_id, revision DESC, scanned_at DESC);

    CREATE TABLE IF NOT EXISTS folder_entries (
        id TEXT PRIMARY KEY NOT NULL,
        snapshot_id TEXT NOT NULL REFERENCES folder_snapshots(id) ON DELETE CASCADE,
        item_id TEXT NOT NULL,
        relative_path TEXT NOT NULL,
        parent_path TEXT NOT NULL,
        name TEXT NOT NULL,
        entry_kind TEXT NOT NULL,
        extension TEXT,
        format_family TEXT NOT NULL,
        size_bytes INTEGER NOT NULL DEFAULT 0,
        child_count INTEGER NOT NULL DEFAULT 0,
        mtime INTEGER,
        depth INTEGER NOT NULL DEFAULT 0,
        importance_rank INTEGER NOT NULL DEFAULT 0,
        sample_status TEXT NOT NULL DEFAULT 'not_sampled',
        excerpt TEXT,
        linked_item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
        UNIQUE (snapshot_id, relative_path),
        CHECK (length(id) = 36),
        CHECK (length(snapshot_id) = 36),
        CHECK (length(item_id) = 36),
        CHECK (length(relative_path) >= 1),
        CHECK (length(name) >= 1),
        CHECK (entry_kind IN ('dir', 'file')),
        CHECK (size_bytes >= 0),
        CHECK (child_count >= 0),
        CHECK (depth >= 0),
        CHECK (sample_status IN (
            'not_sampled', 'sampled', 'skipped_secret',
            'skipped_binary', 'skipped_too_large', 'parse_failed'
        )),
        CHECK (linked_item_id IS NULL OR length(linked_item_id) = 36)
    );
    CREATE INDEX IF NOT EXISTS idx_folder_entries_parent
        ON folder_entries(snapshot_id, parent_path, entry_kind, name);
    CREATE INDEX IF NOT EXISTS idx_folder_entries_item_path
        ON folder_entries(item_id, relative_path);
    CREATE INDEX IF NOT EXISTS idx_folder_entries_linked
        ON folder_entries(linked_item_id) WHERE linked_item_id IS NOT NULL;
";

/// Derived visual snapshots for parsed items (3D model renders, extensible to
/// other formats), introduced in schema v9.
///
/// Snapshot bytes live in the content-addressed `ObjectStore` (`object_key` +
/// `sha256`), keeping `assets` strictly reserved for the user's original source
/// bytes. Each `(item_id, revision, role)` pair is unique so re-parsing a
/// revision updates its derived snapshot cleanly without accumulating stale rows.
pub(crate) const ITEM_SNAPSHOTS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS item_snapshots (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        role TEXT NOT NULL,
        kind TEXT NOT NULL,
        object_key TEXT NOT NULL,
        sha256 TEXT NOT NULL,
        mime_type TEXT NOT NULL,
        width INTEGER NOT NULL,
        height INTEGER NOT NULL,
        size_bytes INTEGER NOT NULL,
        meta_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL,
        UNIQUE (item_id, revision, role),
        CHECK (length(id) = 36),
        CHECK (length(item_id) = 36),
        CHECK (revision >= 1),
        CHECK (role IN ('primary', 'contact_sheet')),
        CHECK (kind IN ('model_3d')),
        CHECK (length(sha256) = 64),
        CHECK (mime_type IN ('image/png', 'image/jpeg', 'image/webp')),
        CHECK (width > 0 AND height > 0),
        CHECK (size_bytes > 0),
        CHECK (json_valid(meta_json))
    );
    CREATE INDEX IF NOT EXISTS idx_item_snapshots_item
        ON item_snapshots(item_id, revision DESC, role);
";

/// External file and folder watch tracking state, introduced in schema v10.
///
/// One row per monitored (or eligible) external item. Deleting the item cascades
/// automatically; deleting or moving the external path on disk only transitions
/// `status = 'missing'` without ever deleting the user's library item.
pub(crate) const WATCH_TARGETS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS watch_targets (
        item_id TEXT PRIMARY KEY NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        target_kind TEXT NOT NULL,
        watch_mode TEXT NOT NULL DEFAULT 'inherit',
        canonical_path TEXT NOT NULL,
        drive_kind TEXT NOT NULL DEFAULT 'fixed',
        status TEXT NOT NULL DEFAULT 'idle',
        last_size_bytes INTEGER,
        last_mtime_us INTEGER,
        last_sha256 TEXT,
        last_fingerprint TEXT,
        last_event_at INTEGER,
        last_synced_at INTEGER,
        last_pipeline_at INTEGER,
        consecutive_triggers INTEGER NOT NULL DEFAULT 0,
        cooldown_until INTEGER,
        dirty_while_running INTEGER NOT NULL DEFAULT 0,
        deferred_reason TEXT,
        last_error_code TEXT,
        updated_at INTEGER NOT NULL,
        CHECK (length(item_id) = 36),
        CHECK (target_kind IN ('file', 'folder')),
        CHECK (watch_mode IN ('inherit', 'enabled', 'disabled')),
        CHECK (length(canonical_path) >= 1),
        CHECK (drive_kind IN ('fixed', 'removable', 'network', 'unknown')),
        CHECK (status IN (
            'active', 'idle', 'paused_power', 'throttled',
            'missing', 'cloud_placeholder', 'unsupported_drive', 'error'
        )),
        CHECK (last_size_bytes IS NULL OR last_size_bytes >= 0),
        CHECK (last_sha256 IS NULL OR length(last_sha256) = 64),
        CHECK (consecutive_triggers >= 0),
        CHECK (dirty_while_running IN (0, 1))
    );
    CREATE INDEX IF NOT EXISTS idx_watch_targets_status
        ON watch_targets(status, watch_mode);
    CREATE INDEX IF NOT EXISTS idx_watch_targets_path
        ON watch_targets(canonical_path);
";

/// Schema v12 table linking parent text notes to deduplicated child webpage items.
pub(crate) const ITEM_LINKS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS item_links (
        id TEXT PRIMARY KEY NOT NULL,
        parent_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        child_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        url TEXT NOT NULL,
        ordinal INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(parent_item_id) = 36),
        CHECK (length(child_item_id) = 36),
        CHECK (parent_item_id <> child_item_id),
        CHECK (length(url) BETWEEN 1 AND 2048),
        CHECK (ordinal >= 0)
    );
    CREATE UNIQUE INDEX IF NOT EXISTS idx_item_links_parent_url
        ON item_links(parent_item_id, url);
    CREATE UNIQUE INDEX IF NOT EXISTS idx_item_links_parent_ordinal
        ON item_links(parent_item_id, ordinal);
    CREATE INDEX IF NOT EXISTS idx_item_links_child
        ON item_links(child_item_id);
";

/// External subscription feeds, per-item deduplication/ownership ledger, and
/// sync run audit history, introduced in schema v15.
pub(crate) const SUBSCRIPTIONS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS subscriptions (
        id TEXT PRIMARY KEY NOT NULL,
        kind TEXT NOT NULL,
        name TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1,
        status TEXT NOT NULL DEFAULT 'active',
        config_json TEXT NOT NULL DEFAULT '{}',
        cursor_json TEXT NOT NULL DEFAULT '{}',
        poll_interval_sec INTEGER NOT NULL DEFAULT 1800,
        security_level TEXT NOT NULL DEFAULT 'normal',
        cloud_policy TEXT NOT NULL DEFAULT 'cloud_allowed',
        default_category TEXT,
        default_tags_json TEXT NOT NULL DEFAULT '[]',
        auto_pipeline_mode TEXT NOT NULL DEFAULT 'follow_global',
        max_items_per_sync INTEGER NOT NULL DEFAULT 20,
        last_synced_at INTEGER,
        next_sync_at INTEGER,
        consecutive_failures INTEGER NOT NULL DEFAULT 0,
        backoff_until INTEGER,
        last_error_code TEXT,
        last_error_message TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (kind IN ('rss_atom', 'json_feed', 'email_imap', 'web_page', 'local_maildir')),
        CHECK (length(trim(name)) BETWEEN 1 AND 200),
        CHECK (enabled IN (0, 1)),
        CHECK (status IN ('active', 'paused', 'error', 'auth_required', 'gone')),
        CHECK (json_valid(config_json)),
        CHECK (json_valid(cursor_json)),
        CHECK (poll_interval_sec >= 300),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (NOT (security_level = 'private' AND cloud_policy = 'cloud_allowed')),
        CHECK (json_valid(default_tags_json)),
        CHECK (auto_pipeline_mode IN ('follow_global', 'local_only', 'always')),
        CHECK (max_items_per_sync BETWEEN 1 AND 200),
        CHECK (consecutive_failures >= 0)
    );
    CREATE INDEX IF NOT EXISTS idx_subscriptions_schedule
        ON subscriptions(enabled, status, next_sync_at);

    CREATE TABLE IF NOT EXISTS subscription_items (
        id TEXT PRIMARY KEY NOT NULL,
        subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
        external_key TEXT NOT NULL,
        content_hash TEXT NOT NULL,
        item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
        ownership TEXT NOT NULL DEFAULT 'created',
        published_at INTEGER,
        first_seen_at INTEGER NOT NULL,
        last_seen_at INTEGER NOT NULL,
        status TEXT NOT NULL DEFAULT 'ingested',
        UNIQUE (subscription_id, external_key),
        CHECK (length(id) = 36),
        CHECK (length(subscription_id) = 36),
        CHECK (length(external_key) BETWEEN 1 AND 512),
        CHECK (length(content_hash) = 64),
        CHECK (item_id IS NULL OR length(item_id) = 36),
        CHECK (ownership IN ('created', 'linked_existing')),
        CHECK (status IN ('ingested', 'filtered', 'deleted_by_user', 'skipped_initial'))
    );
    CREATE INDEX IF NOT EXISTS idx_subscription_items_item
        ON subscription_items(item_id) WHERE item_id IS NOT NULL;
    CREATE INDEX IF NOT EXISTS idx_subscription_items_seen
        ON subscription_items(subscription_id, last_seen_at DESC);

    CREATE TABLE IF NOT EXISTS subscription_runs (
        id TEXT PRIMARY KEY NOT NULL,
        subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
        trigger TEXT NOT NULL,
        status TEXT NOT NULL,
        fetched_count INTEGER NOT NULL DEFAULT 0,
        ingested_count INTEGER NOT NULL DEFAULT 0,
        deduped_count INTEGER NOT NULL DEFAULT 0,
        filtered_count INTEGER NOT NULL DEFAULT 0,
        error_code TEXT,
        error_message TEXT,
        started_at INTEGER NOT NULL,
        finished_at INTEGER,
        duration_ms INTEGER,
        CHECK (length(id) = 36),
        CHECK (length(subscription_id) = 36),
        CHECK (trigger IN ('schedule', 'manual', 'wake')),
        CHECK (status IN ('running', 'succeeded', 'partial', 'failed', 'skipped_power')),
        CHECK (fetched_count >= 0 AND ingested_count >= 0 AND deduped_count >= 0 AND filtered_count >= 0),
        CHECK (duration_ms IS NULL OR duration_ms >= 0)
    );
    CREATE INDEX IF NOT EXISTS idx_subscription_runs_sub
        ON subscription_runs(subscription_id, started_at DESC);
";

/// Rebuild `subscriptions` in place when upgrading from v15/v16 to v17 so
/// `kind` CHECK allows `'local_maildir'`.
///
/// Foreign-key enforcement MUST be disabled by the caller beforehand (`PRAGMA
/// foreign_keys = OFF;` before opening the transaction) so `DROP TABLE
/// subscriptions` does not cascade-delete rows in `subscription_items` /
/// `subscription_runs`.
pub(crate) const SUBSCRIPTIONS_REBUILD_V17_DDL: &str = "
    CREATE TABLE subscriptions_v17 (
        id TEXT PRIMARY KEY NOT NULL,
        kind TEXT NOT NULL,
        name TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1,
        status TEXT NOT NULL DEFAULT 'active',
        config_json TEXT NOT NULL DEFAULT '{}',
        cursor_json TEXT NOT NULL DEFAULT '{}',
        poll_interval_sec INTEGER NOT NULL DEFAULT 1800,
        security_level TEXT NOT NULL DEFAULT 'normal',
        cloud_policy TEXT NOT NULL DEFAULT 'cloud_allowed',
        default_category TEXT,
        default_tags_json TEXT NOT NULL DEFAULT '[]',
        auto_pipeline_mode TEXT NOT NULL DEFAULT 'follow_global',
        max_items_per_sync INTEGER NOT NULL DEFAULT 20,
        last_synced_at INTEGER,
        next_sync_at INTEGER,
        consecutive_failures INTEGER NOT NULL DEFAULT 0,
        backoff_until INTEGER,
        last_error_code TEXT,
        last_error_message TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (kind IN ('rss_atom', 'json_feed', 'email_imap', 'web_page', 'local_maildir')),
        CHECK (length(trim(name)) BETWEEN 1 AND 200),
        CHECK (enabled IN (0, 1)),
        CHECK (status IN ('active', 'paused', 'error', 'auth_required', 'gone')),
        CHECK (json_valid(config_json)),
        CHECK (json_valid(cursor_json)),
        CHECK (poll_interval_sec >= 300),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (NOT (security_level = 'private' AND cloud_policy = 'cloud_allowed')),
        CHECK (json_valid(default_tags_json)),
        CHECK (auto_pipeline_mode IN ('follow_global', 'local_only', 'always')),
        CHECK (max_items_per_sync BETWEEN 1 AND 200),
        CHECK (consecutive_failures >= 0)
    );
    INSERT INTO subscriptions_v17 (
        id, kind, name, enabled, status, config_json, cursor_json,
        poll_interval_sec, security_level, cloud_policy, default_category,
        default_tags_json, auto_pipeline_mode, max_items_per_sync,
        last_synced_at, next_sync_at, consecutive_failures, backoff_until,
        last_error_code, last_error_message, created_at, updated_at
    )
    SELECT
        id, kind, name, enabled, status, config_json, cursor_json,
        poll_interval_sec, security_level, cloud_policy, default_category,
        default_tags_json, auto_pipeline_mode, max_items_per_sync,
        last_synced_at, next_sync_at, consecutive_failures, backoff_until,
        last_error_code, last_error_message, created_at, updated_at
    FROM subscriptions;
    DROP TABLE subscriptions;
    ALTER TABLE subscriptions_v17 RENAME TO subscriptions;
    CREATE INDEX IF NOT EXISTS idx_subscriptions_schedule
        ON subscriptions(enabled, status, next_sync_at);
";

/// Scheduled AI subscription digest definitions and execution audit runs,
/// introduced in schema v16 (Phase 3).
pub(crate) const SUBSCRIPTION_DIGESTS_DDL: &str = "
    CREATE TABLE IF NOT EXISTS subscription_digests (
        id TEXT PRIMARY KEY NOT NULL,
        name TEXT NOT NULL,
        enabled INTEGER NOT NULL DEFAULT 1,
        scope_kind TEXT NOT NULL,
        scope_subscription_ids_json TEXT NOT NULL DEFAULT '[]',
        scope_value TEXT,
        cadence TEXT NOT NULL DEFAULT 'daily',
        schedule_hour INTEGER NOT NULL DEFAULT 9,
        schedule_minute INTEGER NOT NULL DEFAULT 0,
        schedule_weekday INTEGER NOT NULL DEFAULT 1,
        tz_offset_minutes INTEGER NOT NULL DEFAULT 480,
        max_source_items INTEGER NOT NULL DEFAULT 30,
        skip_when_empty INTEGER NOT NULL DEFAULT 1,
        custom_prompt TEXT,
        security_level TEXT NOT NULL DEFAULT 'normal',
        cloud_policy TEXT NOT NULL DEFAULT 'cloud_allowed',
        output_category TEXT,
        output_tags_json TEXT NOT NULL DEFAULT '[]',
        last_run_at INTEGER,
        last_window_end_at INTEGER,
        next_run_at INTEGER,
        last_digest_item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
        last_error_code TEXT,
        last_error_message TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(trim(name)) BETWEEN 1 AND 120),
        CHECK (enabled IN (0, 1)),
        CHECK (scope_kind IN ('all', 'subscriptions', 'category', 'tag')),
        CHECK (json_valid(scope_subscription_ids_json)),
        CHECK (cadence IN ('daily', 'weekly')),
        CHECK (schedule_hour BETWEEN 0 AND 23),
        CHECK (schedule_minute BETWEEN 0 AND 59),
        CHECK (schedule_weekday BETWEEN 1 AND 7),
        CHECK (tz_offset_minutes BETWEEN -720 AND 840),
        CHECK (max_source_items BETWEEN 1 AND 100),
        CHECK (skip_when_empty IN (0, 1)),
        CHECK (custom_prompt IS NULL OR length(custom_prompt) <= 500),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (NOT (security_level = 'private' AND cloud_policy = 'cloud_allowed')),
        CHECK (json_valid(output_tags_json)),
        CHECK (last_digest_item_id IS NULL OR length(last_digest_item_id) = 36)
    );
    CREATE INDEX IF NOT EXISTS idx_subscription_digests_schedule
        ON subscription_digests(enabled, next_run_at);

    CREATE TABLE IF NOT EXISTS subscription_digest_runs (
        id TEXT PRIMARY KEY NOT NULL,
        digest_id TEXT NOT NULL REFERENCES subscription_digests(id) ON DELETE CASCADE,
        trigger TEXT NOT NULL,
        status TEXT NOT NULL,
        generation_mode TEXT NOT NULL DEFAULT 'llm',
        window_start_at INTEGER NOT NULL,
        window_end_at INTEGER NOT NULL,
        source_item_count INTEGER NOT NULL DEFAULT 0,
        cited_item_count INTEGER NOT NULL DEFAULT 0,
        excluded_private_count INTEGER NOT NULL DEFAULT 0,
        digest_item_id TEXT REFERENCES items(id) ON DELETE SET NULL,
        model_id TEXT,
        error_code TEXT,
        error_message TEXT,
        started_at INTEGER NOT NULL,
        finished_at INTEGER,
        duration_ms INTEGER,
        CHECK (length(id) = 36),
        CHECK (length(digest_id) = 36),
        CHECK (trigger IN ('schedule', 'manual', 'wake')),
        CHECK (status IN ('running', 'succeeded', 'skipped_empty', 'failed', 'skipped_power')),
        CHECK (generation_mode IN ('llm', 'local_extractive')),
        CHECK (window_end_at >= window_start_at),
        CHECK (source_item_count >= 0 AND cited_item_count >= 0 AND excluded_private_count >= 0),
        CHECK (digest_item_id IS NULL OR length(digest_item_id) = 36),
        CHECK (duration_ms IS NULL OR duration_ms >= 0)
    );
    CREATE INDEX IF NOT EXISTS idx_subscription_digest_runs_digest
        ON subscription_digest_runs(digest_id, started_at DESC);
";

/// Ordered DDL statements for a fresh database.
///
/// Order matters: foreign keys require the referenced table to exist first, so
/// `items` precedes `sources`/`assets`/`documents`, `agent_messages` precedes
/// `memory_evidence`, and so on.
pub(crate) const STATEMENTS: &[&str] = &[
    // --------------------------------------------------------------------
    // Core entities
    // --------------------------------------------------------------------
    "
    CREATE TABLE items (
        id TEXT PRIMARY KEY NOT NULL,
        title TEXT NOT NULL,
        primary_type TEXT NOT NULL,
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        current_revision INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        summary TEXT,
        deleted_at INTEGER,
        category TEXT,
        tags_json TEXT NOT NULL DEFAULT '[]',
        format TEXT,
        CHECK (length(id) = 36),
        CHECK (current_revision >= 1)
    )
    ",
    "
    CREATE TABLE sources (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        kind TEXT NOT NULL,
        uri_or_path TEXT NOT NULL,
        captured_at INTEGER NOT NULL,
        source_app TEXT,
        metadata_json TEXT NOT NULL DEFAULT '{}',
        CHECK (length(id) = 36)
    )
    ",
    "
    CREATE TABLE assets (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        storage_mode TEXT NOT NULL,
        object_key TEXT,
        original_name TEXT NOT NULL,
        mime_type TEXT NOT NULL,
        size_bytes INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (size_bytes >= 0),
        CHECK (length(sha256) = 64),
        CHECK (
            (storage_mode = 'managed' AND object_key IS NOT NULL)
            OR (storage_mode = 'reference' AND object_key IS NULL)
            OR storage_mode = 'inline'
        )
    )
    ",
    "
    CREATE TABLE documents (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        canonical_text TEXT NOT NULL,
        parser_id TEXT NOT NULL,
        parser_version TEXT NOT NULL,
        content_hash TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        source_locator TEXT,
        UNIQUE (item_id, revision),
        CHECK (length(id) = 36),
        CHECK (revision >= 1),
        CHECK (length(content_hash) = 64)
    )
    ",
    "
    CREATE TABLE revisions (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL,
        patch_json TEXT NOT NULL,
        actor TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        UNIQUE (item_id, revision),
        CHECK (length(id) = 36),
        CHECK (revision >= 1)
    )
    ",
    "
    CREATE TABLE app_metadata (
        key TEXT PRIMARY KEY NOT NULL,
        value TEXT NOT NULL
    )
    ",
    // --------------------------------------------------------------------
    // Core indexes
    // --------------------------------------------------------------------
    "CREATE INDEX idx_items_created_at ON items(created_at DESC, id DESC)",
    "CREATE INDEX idx_items_type ON items(primary_type, created_at DESC)",
    "CREATE INDEX idx_items_security ON items(security_level, created_at DESC)",
    "CREATE INDEX idx_sources_item ON sources(item_id)",
    "CREATE INDEX idx_assets_item ON assets(item_id)",
    "CREATE INDEX idx_assets_sha256 ON assets(sha256)",
    "CREATE INDEX idx_documents_item ON documents(item_id, revision DESC)",
    "CREATE INDEX idx_revisions_item ON revisions(item_id, revision DESC)",
    // --------------------------------------------------------------------
    // Document full-text index
    // --------------------------------------------------------------------
    "
    CREATE VIRTUAL TABLE documents_fts USING fts5(
        document_id UNINDEXED, item_id UNINDEXED, title, body,
        tokenize='trigram')
    ",
    // --------------------------------------------------------------------
    // Structured chunks and index generations
    // --------------------------------------------------------------------
    "
    CREATE TABLE index_generations (
        generation INTEGER PRIMARY KEY NOT NULL,
        chunker_version TEXT NOT NULL,
        status TEXT NOT NULL,
        document_count INTEGER NOT NULL DEFAULT 0,
        chunk_count INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        completed_at INTEGER,
        CHECK (generation >= 1),
        CHECK (status IN ('building', 'ready', 'failed')),
        CHECK (document_count >= 0),
        CHECK (chunk_count >= 0)
    )
    ",
    "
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
        created_at INTEGER NOT NULL,
        UNIQUE (document_id, generation, ordinal),
        CHECK (length(id) = 36),
        CHECK (revision >= 1),
        CHECK (ordinal >= 0),
        CHECK (char_start >= 0),
        CHECK (char_end >= char_start),
        CHECK (length(content_hash) = 64)
    )
    ",
    "CREATE INDEX idx_chunks_item ON chunks(item_id, revision DESC)",
    "CREATE INDEX idx_chunks_document ON chunks(document_id, generation, ordinal)",
    "CREATE INDEX idx_chunks_generation ON chunks(generation)",
    "
    CREATE VIRTUAL TABLE chunks_fts USING fts5(
        chunk_id UNINDEXED, item_id UNINDEXED, generation UNINDEXED,
        title, body, tokenize='trigram')
    ",
    // --------------------------------------------------------------------
    // Embedding generations and vectors
    // --------------------------------------------------------------------
    "
    CREATE TABLE embedding_generations (
        generation INTEGER PRIMARY KEY NOT NULL,
        index_generation INTEGER NOT NULL,
        provider_id TEXT NOT NULL,
        model TEXT NOT NULL,
        dimensions INTEGER NOT NULL,
        status TEXT NOT NULL,
        chunk_count INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        completed_at INTEGER,
        CHECK (generation >= 1),
        CHECK (index_generation >= 1),
        CHECK (dimensions > 0),
        CHECK (chunk_count >= 0),
        CHECK (status IN ('building', 'ready', 'failed'))
    )
    ",
    "
    CREATE TABLE chunk_embeddings (
        chunk_id TEXT NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
        generation INTEGER NOT NULL
            REFERENCES embedding_generations(generation) ON DELETE CASCADE,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        dimensions INTEGER NOT NULL,
        vector BLOB NOT NULL,
        content_hash TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        PRIMARY KEY (chunk_id, generation),
        CHECK (dimensions > 0),
        CHECK (length(content_hash) = 64)
    )
    ",
    "CREATE INDEX idx_chunk_embeddings_generation ON chunk_embeddings(generation)",
    "CREATE INDEX idx_chunk_embeddings_item ON chunk_embeddings(item_id)",
    // --------------------------------------------------------------------
    // Agent audit and conversation history
    // --------------------------------------------------------------------
    "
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
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (outcome IN ('ok', 'error', 'denied', 'needs_confirmation'))
    )
    ",
    "CREATE INDEX idx_agent_audit_session ON agent_audit(session_id, created_at DESC)",
    "
    CREATE TABLE agent_sessions (
        session_id TEXT PRIMARY KEY NOT NULL,
        title TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    )
    ",
    "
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
        presentation_json TEXT,
        created_at INTEGER NOT NULL,
        UNIQUE (session_id, sequence)
    )
    ",
    "CREATE INDEX idx_agent_sessions_updated ON agent_sessions(updated_at DESC)",
    "CREATE INDEX idx_agent_messages_session ON agent_messages(session_id, sequence)",
    // --------------------------------------------------------------------
    // Persistent memory (§7.1 keeps the whole semantic model)
    // --------------------------------------------------------------------
    "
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
        occurred_at INTEGER NOT NULL,
        captured_at INTEGER NOT NULL,
        is_counted INTEGER NOT NULL DEFAULT 1,
        duplicate_of_event_id TEXT
            REFERENCES memory_events(id) ON DELETE CASCADE,
        promotion_eligible INTEGER NOT NULL DEFAULT 1,
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        query_text TEXT,
        algorithm_version TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        UNIQUE (action_id),
        CHECK (length(id) = 36),
        CHECK (event_type IN ('search', 'ask', 'capture', 'open', 'update', 'export')),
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
    ",
    "CREATE INDEX idx_memory_events_session ON memory_events(session_id, intent, subject_hash, burst_fingerprint, occurred_at)",
    "CREATE INDEX idx_memory_events_subject ON memory_events(intent, subject_hash, is_counted, occurred_at)",
    "CREATE INDEX idx_memory_events_occurred ON memory_events(occurred_at)",
    "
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
        user_confirmed_at INTEGER,
        confirmed_revision INTEGER,
        confirmed_content_hash TEXT,
        confirmed_evidence_epoch INTEGER,
        current_revision INTEGER NOT NULL DEFAULT 1,
        content_hash TEXT NOT NULL,
        algorithm_version TEXT,
        evidence_state TEXT NOT NULL DEFAULT 'supported',
        evidence_epoch INTEGER NOT NULL DEFAULT 0,
        last_evidence_at INTEGER,
        last_activity_at INTEGER,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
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
        CHECK (subject_hash IS NULL OR length(subject_hash) = 64),
        CHECK (is_derived IN (0, 1)),
        CHECK (pinned IN (0, 1)),
        CHECK (security_level IN ('normal', 'private')),
        CHECK (cloud_policy IN ('local_only', 'cloud_allowed')),
        CHECK (evidence_state IN ('supported', 'stale', 'missing', 'quarantined')),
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
        CHECK (kind <> 'demand' OR (intent IS NOT NULL AND subject_hash IS NOT NULL))
    )
    ",
    "CREATE INDEX idx_memory_entries_kind ON memory_entries(kind, status, updated_at DESC)",
    "CREATE INDEX idx_memory_entries_subject ON memory_entries(kind, intent, subject_hash, status)",
    "CREATE INDEX idx_memory_entries_status ON memory_entries(status, pinned DESC, updated_at DESC)",
    "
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
        user_confirmed_at INTEGER,
        confirmed_revision INTEGER,
        confirmed_content_hash TEXT,
        confirmed_evidence_epoch INTEGER,
        evidence_state TEXT NOT NULL DEFAULT 'supported',
        evidence_epoch INTEGER NOT NULL DEFAULT 0,
        content_hash TEXT NOT NULL,
        actor TEXT NOT NULL,
        change_reason TEXT NOT NULL,
        created_at INTEGER NOT NULL,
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
        CHECK (evidence_state IN ('supported', 'stale', 'missing', 'quarantined')),
        CHECK (length(content_hash) = 64),
        CHECK (length(actor) BETWEEN 1 AND 64),
        CHECK (length(change_reason) BETWEEN 1 AND 100)
    )
    ",
    "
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
        observed_at INTEGER,
        created_at INTEGER NOT NULL,
        security_level TEXT NOT NULL,
        cloud_policy TEXT NOT NULL,
        FOREIGN KEY (message_session_id, message_sequence)
            REFERENCES agent_messages(session_id, sequence)
            ON DELETE CASCADE,
        CHECK (length(id) = 36),
        CHECK (evidence_type IN ('event', 'message', 'item', 'user_confirmation')),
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
    ",
    "CREATE INDEX idx_memory_evidence_entry ON memory_evidence(entry_id)",
    "CREATE INDEX idx_memory_evidence_event ON memory_evidence(event_id)",
    "CREATE INDEX idx_memory_evidence_item ON memory_evidence(item_id)",
    "
    CREATE TABLE memory_demands (
        entry_id TEXT NOT NULL
            REFERENCES memory_entries(id) ON DELETE CASCADE,
        window_days INTEGER NOT NULL,
        raw_event_count INTEGER NOT NULL DEFAULT 0,
        qualified_count INTEGER NOT NULL DEFAULT 0,
        active_days INTEGER NOT NULL DEFAULT 0,
        distinct_sessions INTEGER NOT NULL DEFAULT 0,
        retained_window_first INTEGER,
        retained_window_last INTEGER,
        previous_qualified_count INTEGER NOT NULL DEFAULT 0,
        delta INTEGER NOT NULL DEFAULT 0,
        decayed_score REAL NOT NULL DEFAULT 0,
        half_life_days INTEGER NOT NULL,
        window_start INTEGER NOT NULL,
        window_end INTEGER NOT NULL,
        time_zone TEXT NOT NULL,
        as_of INTEGER NOT NULL,
        observation_started_at INTEGER,
        backfill_status TEXT NOT NULL DEFAULT 'none',
        window_coverage TEXT NOT NULL DEFAULT 'full',
        algorithm_version TEXT NOT NULL,
        event_watermark INTEGER NOT NULL DEFAULT 0,
        settings_hash TEXT NOT NULL,
        updated_at INTEGER NOT NULL,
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
    ",
    "CREATE INDEX idx_memory_demands_window ON memory_demands(window_days, window_end)",
    "
    CREATE TABLE memory_snapshots (
        id TEXT PRIMARY KEY NOT NULL,
        snapshot_kind TEXT NOT NULL,
        granularity TEXT NOT NULL,
        scope_json TEXT NOT NULL DEFAULT '{}',
        scope_hash TEXT NOT NULL,
        period_start INTEGER NOT NULL,
        period_end INTEGER NOT NULL,
        as_of INTEGER NOT NULL,
        time_zone TEXT NOT NULL,
        state TEXT NOT NULL,
        payload_json TEXT NOT NULL,
        algorithm_version TEXT NOT NULL,
        source_watermark TEXT NOT NULL DEFAULT '{}',
        settings_hash TEXT NOT NULL,
        permission_epoch INTEGER NOT NULL DEFAULT 0,
        audience TEXT NOT NULL,
        coverage_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL,
        completed_at INTEGER,
        stale_at INTEGER,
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
    ",
    "CREATE UNIQUE INDEX uq_memory_snapshots_ready ON memory_snapshots(scope_hash, snapshot_kind, granularity, period_start, period_end, as_of, algorithm_version, settings_hash, permission_epoch, audience) WHERE state = 'ready'",
    "CREATE INDEX idx_memory_snapshots_lookup ON memory_snapshots(snapshot_kind, granularity, state, period_start DESC)",
    "CREATE INDEX idx_memory_snapshots_scope ON memory_snapshots(scope_hash, snapshot_kind, state)",
    "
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
        available_at INTEGER NOT NULL,
        processed_at INTEGER,
        last_error_code TEXT,
        created_at INTEGER NOT NULL,
        UNIQUE (sequence),
        CHECK (length(id) = 36),
        CHECK (sequence >= 1),
        CHECK (status IN ('pending', 'processing', 'done', 'failed')),
        CHECK (attempts >= 0),
        CHECK (length(aggregate_type) BETWEEN 1 AND 40),
        CHECK (length(aggregate_id) BETWEEN 1 AND 80),
        CHECK (length(operation) BETWEEN 1 AND 40)
    )
    ",
    "CREATE UNIQUE INDEX uq_memory_outbox_idempotent ON memory_outbox(aggregate_type, aggregate_id, operation, watermark_json)",
    "CREATE INDEX idx_memory_outbox_pending ON memory_outbox(status, available_at, sequence)",
    "
    CREATE TABLE memory_checkpoints (
        projection TEXT PRIMARY KEY NOT NULL,
        outbox_sequence INTEGER NOT NULL DEFAULT 0,
        updated_at INTEGER NOT NULL,
        CHECK (outbox_sequence >= 0),
        CHECK (length(projection) BETWEEN 1 AND 40)
    )
    ",
    "
    CREATE TABLE memory_suppressions (
        id TEXT PRIMARY KEY NOT NULL,
        signature TEXT NOT NULL UNIQUE,
        key_id TEXT NOT NULL,
        algorithm_version TEXT NOT NULL,
        reason_code TEXT,
        forgotten_at INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(signature) = 64),
        CHECK (length(key_id) BETWEEN 8 AND 64),
        CHECK (length(algorithm_version) BETWEEN 1 AND 64),
        CHECK (reason_code IS NULL OR length(reason_code) <= 64)
    )
    ",
    "
    CREATE TABLE memory_cursors (
        id TEXT PRIMARY KEY NOT NULL,
        query_hash TEXT NOT NULL,
        scope_json TEXT NOT NULL DEFAULT '{}',
        up_to_sequence INTEGER NOT NULL DEFAULT 0,
        snapshot_id TEXT,
        audience TEXT NOT NULL,
        settings_hash TEXT NOT NULL,
        permission_epoch INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(query_hash) = 64),
        CHECK (up_to_sequence >= 0),
        CHECK (audience IN ('local', 'cloud')),
        CHECK (permission_epoch >= 0)
    )
    ",
    "CREATE INDEX idx_memory_cursors_expiry ON memory_cursors(expires_at)",
    "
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
        expires_at INTEGER NOT NULL,
        consumed_at INTEGER,
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (length(token_hash) = 64),
        CHECK (audience IN ('local', 'cloud')),
        CHECK (expected_revision IS NULL OR expected_revision >= 1),
        CHECK (content_hash IS NULL OR length(content_hash) = 64)
    )
    ",
    "CREATE INDEX idx_memory_confirmations_expiry ON memory_confirmations(expires_at)",
    "
    CREATE TABLE memory_audit (
        id TEXT PRIMARY KEY NOT NULL,
        operation TEXT NOT NULL,
        actor TEXT NOT NULL,
        outcome TEXT NOT NULL,
        target_kind TEXT,
        target_id TEXT,
        details_json TEXT NOT NULL DEFAULT '{}',
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (outcome IN ('ok', 'error', 'denied', 'needs_confirmation')),
        CHECK (length(operation) BETWEEN 1 AND 64),
        CHECK (length(actor) BETWEEN 1 AND 64)
    )
    ",
    "CREATE INDEX idx_memory_audit_created ON memory_audit(created_at DESC)",
    "CREATE INDEX idx_memory_audit_operation ON memory_audit(operation, created_at DESC)",
    "
    CREATE TABLE memory_integrity_checks (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
        asset_id TEXT REFERENCES assets(id) ON DELETE CASCADE,
        result TEXT NOT NULL,
        checked_at INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        CHECK (length(id) = 36),
        CHECK (result IN ('ok', 'missing', 'hash_mismatch', 'error'))
    )
    ",
    "CREATE INDEX idx_memory_integrity_item ON memory_integrity_checks(item_id, checked_at DESC)",
    // --------------------------------------------------------------------
    // Background jobs (jobs schema v2, transcribed verbatim; `job_metadata`
    // is folded into `app_metadata`)
    // --------------------------------------------------------------------
    "
    CREATE TABLE jobs (
        id TEXT PRIMARY KEY NOT NULL,
        item_id TEXT REFERENCES items(id) ON DELETE CASCADE,
        type TEXT NOT NULL,
        status TEXT NOT NULL,
        priority INTEGER NOT NULL DEFAULT 0,
        idempotency_key TEXT NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0,
        max_attempts INTEGER NOT NULL DEFAULT 3,
        subject_type TEXT NOT NULL,
        subject_id TEXT NOT NULL,
        item_revision INTEGER,
        index_generation INTEGER,
        embedding_generation INTEGER,
        lease_expires_at INTEGER,
        next_attempt_at INTEGER,
        progress INTEGER NOT NULL DEFAULT 0,
        error_code TEXT,
        error_message TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        started_at INTEGER,
        finished_at INTEGER,
        UNIQUE (idempotency_key),
        CHECK (length(id) = 36),
        CHECK (item_id IS NULL OR length(item_id) = 36),
        CHECK (subject_type IN ('item', 'memory_global')),
        CHECK (length(subject_id) BETWEEN 1 AND 300),
        CHECK (item_revision IS NULL OR item_revision > 0),
        CHECK (index_generation IS NULL OR index_generation > 0),
        CHECK (embedding_generation IS NULL OR embedding_generation > 0),
        CHECK (
            type NOT IN ('parse_document', 'analyze_folder', 'fetch_webpage', 'embed_document', 'process_pipeline')
            OR (subject_type = 'item' AND item_id IS NOT NULL AND subject_id = item_id)
        ),
        CHECK (
            type NOT IN (
                'memory_bootstrap', 'memory_rebuild',
                'memory_verify', 'memory_cleanup'
            )
            OR (
                subject_type = 'memory_global'
                AND item_id IS NULL
                AND item_revision IS NULL
                AND index_generation IS NULL
                AND embedding_generation IS NULL
            )
        ),
        CHECK (NOT (subject_type = 'memory_global' AND item_id IS NOT NULL)),
        CHECK (status IN (
            'queued', 'running', 'retry_wait',
            'succeeded', 'failed', 'cancelled'
        )),
        CHECK (priority BETWEEN -1000 AND 1000),
        CHECK (attempts >= 0),
        CHECK (max_attempts >= 1),
        CHECK (attempts <= max_attempts),
        CHECK (progress BETWEEN 0 AND 100)
    )
    ",
    "CREATE INDEX idx_jobs_claim ON jobs(status, priority DESC, created_at ASC)",
    "CREATE INDEX idx_jobs_item ON jobs(item_id, type, created_at DESC)",
    "CREATE INDEX idx_jobs_status ON jobs(status, updated_at DESC)",
    "CREATE INDEX idx_jobs_subject ON jobs(subject_type, subject_id, created_at DESC)",
    LOCKS_DDL,
    PIPELINE_DDL,
    ENTITY_VECTORS_DDL,
    ITEM_VECTORS_DDL,
    SECRETS_DDL,
    SEARCH_HISTORY_DDL,
    FOLDER_SNAPSHOTS_DDL,
    ITEM_SNAPSHOTS_DDL,
    WATCH_TARGETS_DDL,
    ITEM_LINKS_DDL,
    SUBSCRIPTIONS_DDL,
    SUBSCRIPTION_DIGESTS_DDL,
];

/// Every table created by [`STATEMENTS`], including the two FTS5 virtual tables.
///
/// Used by the schema-conformance test and by `Db::verify_schema`.
pub const TABLES: &[&str] = &[
    "items",
    "sources",
    "assets",
    "documents",
    "revisions",
    "app_metadata",
    "documents_fts",
    "index_generations",
    "chunks",
    "chunks_fts",
    "embedding_generations",
    "chunk_embeddings",
    "agent_audit",
    "agent_sessions",
    "agent_messages",
    "memory_events",
    "memory_entries",
    "memory_entry_revisions",
    "memory_evidence",
    "memory_demands",
    "memory_snapshots",
    "memory_outbox",
    "memory_checkpoints",
    "memory_suppressions",
    "memory_cursors",
    "memory_confirmations",
    "memory_audit",
    "memory_integrity_checks",
    "jobs",
    "locks",
    "pipeline_runs",
    "pipeline_stage_runs",
    "pipeline_logs",
    "item_relations",
    "narratives",
    "narrative_items",
    "entity_embeddings",
    "item_vectors",
    "secrets",
    "search_history",
    "folder_snapshots",
    "folder_entries",
    "item_snapshots",
    "watch_targets",
    "item_links",
    "subscriptions",
    "subscription_items",
    "subscription_runs",
    "subscription_digests",
    "subscription_digest_runs",
];
