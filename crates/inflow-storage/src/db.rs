//! Connection handling, schema migration, transactions and SQLite error mapping.
//!
//! One writer connection behind a mutex, plus a short-lived read-only connection
//! per [`Db::read`] / [`Db::snapshot`] call. Nothing else in the crate touches
//! `rusqlite` connection setup, so the PRAGMAs below apply everywhere.
//!
//! ## Why reads do not share the writer connection
//!
//! Python's `Database.read()` handed out the single connection while holding an
//! `RLock`. That makes a `read()` nested inside a `write()` deadlock the process,
//! and it serialises reads against writes. Opening a tiny read-only connection
//! instead is both deadlock-free and closer to WAL's design; the cost is one
//! `sqlite3_open` per read (tens of microseconds on this data size).
//!
//! ## Timestamps
//!
//! Every `*_at` column is an `INTEGER` holding UTC microseconds since the Unix
//! epoch (plan §7.2). Use [`ts_to_micros`] / [`ts_from_micros`] at the boundary
//! and never format timestamps into SQL.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
pub use rusqlite::Connection;
use rusqlite::{OpenFlags, Transaction, TransactionBehavior};

use inflow_domain::{ErrorCode, IwError, Result};

use crate::schema;

/// Default `busy_timeout` for every connection (plan §7.2).
pub const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

/// Convert a timestamp to the wire form used by every table.
pub fn ts_to_micros(value: DateTime<Utc>) -> i64 {
    value.timestamp_micros()
}

/// Convert a stored microsecond timestamp back to UTC.
pub fn ts_from_micros(value: i64) -> Result<DateTime<Utc>> {
    Utc.timestamp_micros(value)
        .single()
        .ok_or_else(|| IwError::storage("stored timestamp is out of range"))
}

/// Convert an optional timestamp to its stored form.
pub fn ts_to_micros_opt(value: Option<DateTime<Utc>>) -> Option<i64> {
    value.map(ts_to_micros)
}

/// Convert an optional stored timestamp back to UTC.
pub fn ts_from_micros_opt(value: Option<i64>) -> Result<Option<DateTime<Utc>>> {
    match value {
        None => Ok(None),
        Some(raw) => ts_from_micros(raw).map(Some),
    }
}

/// Read one `app_metadata` value by key.
///
/// A missing row is `Ok(None)`; a real SQL failure is a stable `storage_error`
/// whose message never contains a data-directory path (the diagnostics live in
/// `details`).
///
/// # Errors
///
/// `storage_error` when the row cannot be read.
pub fn read_metadata(connection: &Connection, key: &str) -> Result<Option<String>> {
    match connection.query_row(
        "SELECT value FROM app_metadata WHERE key = ?1",
        (key,),
        |row| row.get::<_, String>(0),
    ) {
        Ok(value) => Ok(Some(value)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(metadata_error("failed to read app metadata", key, &error)),
    }
}

/// Upsert one `app_metadata` value inside the caller's transaction.
///
/// The caller owns the transaction boundary, so a metadata marker can commit
/// atomically with the rows it describes.
///
/// # Errors
///
/// `storage_error` when the row cannot be written.
pub fn write_metadata(transaction: &Transaction<'_>, key: &str, value: &str) -> Result<()> {
    transaction
        .execute(
            "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (key, value),
        )
        .map_err(|error| metadata_error("failed to write app metadata", key, &error))?;
    Ok(())
}

/// Delete one `app_metadata` value inside the caller's transaction.
///
/// Idempotent: deleting a missing key succeeds without changing anything. The
/// caller owns the transaction boundary, so a deletion can commit atomically
/// with the rows it relates to.
///
/// # Errors
///
/// `storage_error` when the row cannot be deleted.
pub fn delete_metadata(transaction: &Transaction<'_>, key: &str) -> Result<()> {
    transaction
        .execute("DELETE FROM app_metadata WHERE key = ?1", (key,))
        .map_err(|error| metadata_error("failed to delete app metadata", key, &error))?;
    Ok(())
}

/// Map one `rusqlite` failure to a stable storage error without a local path.
///
/// The message stays the generic `context` and the SQLite text goes into
/// `details["reason"]`, so a data-directory path can never be echoed into a log
/// line (§9.10). Callers that know which key failed add that as a detail.
pub fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(context).with_detail("reason", error.to_string())
}

/// Map a metadata statement failure without leaking the database path.
fn metadata_error(context: &str, key: &str, error: &rusqlite::Error) -> IwError {
    storage_error(context, error).with_detail("key", key)
}

/// The database handle: one write connection, on-demand read connections.
#[derive(Debug)]
pub struct Db {
    path: PathBuf,
    writer: Mutex<Connection>,
    busy_timeout: Duration,
}

impl Db {
    /// Open (creating if needed) the database at `path` and bring the schema up
    /// to [`schema::SCHEMA_VERSION`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_timeout(path, BUSY_TIMEOUT)
    }

    /// Open with a custom `busy_timeout`.
    pub fn open_with_timeout(path: impl AsRef<Path>, busy_timeout: Duration) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    IwError::new(
                        ErrorCode::StorageError,
                        format!("failed to create database directory: {error}"),
                    )
                })?;
            }
        }
        let mut connection = Connection::open(&path).map_err(|error| {
            IwError::new(
                ErrorCode::StorageError,
                format!(
                    "failed to open SQLite database: {}",
                    sqlite_message(&error, &path)
                ),
            )
        })?;
        configure(&connection, busy_timeout)?;
        initialize_schema(&mut connection, &path)?;
        Ok(Self {
            path,
            writer: Mutex::new(connection),
            busy_timeout,
        })
    }

    /// The absolute database file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The schema version this database was created/opened with.
    pub fn schema_version(&self) -> i32 {
        schema::SCHEMA_VERSION
    }

    /// The FTS5 tokenizer in use (`trigram`).
    pub fn fts_tokenizer(&self) -> &'static str {
        schema::FTS_TOKENIZER
    }

    /// Run `body` inside a `BEGIN IMMEDIATE` transaction, committing on `Ok`.
    ///
    /// The closure receives a `&Transaction`, which is what every write API in
    /// this crate takes. Composing two repository calls therefore means putting
    /// both inside one `write` call — there is no implicit nesting, and calling
    /// [`Db::write`] again from inside a transaction would deadlock on the
    /// writer mutex (the borrow checker makes that impossible in practice:
    /// repositories only ever see `&Transaction`, never `&Db`).
    pub fn write<T>(&self, body: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| IwError::internal("database writer mutex is poisoned"))?;
        let transaction = guard
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| self.map_error("failed to begin database transaction", &error))?;
        match body(&transaction) {
            Ok(value) => {
                transaction.commit().map_err(|error| {
                    self.map_error("failed to commit database transaction", &error)
                })?;
                Ok(value)
            }
            Err(error) => {
                // Dropping the transaction rolls back; an explicit rollback keeps
                // the failure visible in traces.
                let _ = transaction.rollback();
                Err(error)
            }
        }
    }

    /// Run `body` with a read-only connection (each statement sees the latest
    /// committed state).
    pub fn read<T>(&self, body: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let connection = self.open_reader()?;
        let outcome = body(&connection);
        close_quietly(connection);
        outcome
    }

    /// Run `body` inside one consistent WAL read snapshot.
    ///
    /// Aggregates that span several tables must never observe a half-committed
    /// change, so the first statement pins the snapshot for every later one.
    pub fn snapshot<T>(&self, body: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let connection = self.open_reader()?;
        let outcome = (|| {
            connection
                .execute_batch("BEGIN DEFERRED")
                .map_err(|error| self.map_error("failed to begin a read snapshot", &error))?;
            // The first read is what actually pins the snapshot.
            connection
                .query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(|error| self.map_error("failed to pin a read snapshot", &error))?;
            body(&connection)
        })();
        let _ = connection.execute_batch("ROLLBACK");
        close_quietly(connection);
        outcome
    }

    /// Run `PRAGMA integrity_check` on the writer connection.
    pub fn integrity_check(&self) -> Result<Vec<String>> {
        let guard = self
            .writer
            .lock()
            .map_err(|_| IwError::internal("database writer mutex is poisoned"))?;
        let mut statement = guard
            .prepare("PRAGMA integrity_check")
            .map_err(|error| self.map_error("failed to prepare integrity check", &error))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| self.map_error("integrity check failed", &error))?;
        let mut problems = Vec::new();
        for row in rows {
            let line = row.map_err(|error| self.map_error("integrity check failed", &error))?;
            if line != "ok" {
                problems.push(line);
            }
        }
        Ok(problems)
    }

    /// Run `PRAGMA foreign_key_check` and return the offending table names.
    pub fn foreign_key_violations(&self) -> Result<Vec<String>> {
        let guard = self
            .writer
            .lock()
            .map_err(|_| IwError::internal("database writer mutex is poisoned"))?;
        let mut statement = guard
            .prepare("PRAGMA foreign_key_check")
            .map_err(|error| self.map_error("failed to prepare foreign key check", &error))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| self.map_error("foreign key check failed", &error))?;
        let mut tables = Vec::new();
        for row in rows {
            tables.push(row.map_err(|error| self.map_error("foreign key check failed", &error))?);
        }
        Ok(tables)
    }

    fn open_reader(&self) -> Result<Connection> {
        let connection = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|error| {
            IwError::new(
                ErrorCode::StorageError,
                format!(
                    "failed to open a read connection: {}",
                    sqlite_message(&error, &self.path)
                ),
            )
        })?;
        connection
            .busy_timeout(self.busy_timeout)
            .map_err(|error| self.map_error("failed to configure a read connection", &error))?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 PRAGMA query_only = ON;
                 PRAGMA temp_store = MEMORY;",
            )
            .map_err(|error| self.map_error("failed to configure a read connection", &error))?;
        Ok(connection)
    }

    /// Map a `rusqlite` error to a stable [`IwError`], stripping the data
    /// directory from the message so logs never leak local paths (§9.10).
    pub fn map_error(&self, context: &str, error: &rusqlite::Error) -> IwError {
        let message = format!("{context}: {}", sqlite_message(error, &self.path));
        match error {
            rusqlite::Error::SqliteFailure(inner, _)
                if inner.code == rusqlite::ErrorCode::DatabaseCorrupt =>
            {
                IwError::new(ErrorCode::StorageError, message).with_detail("reason", "corrupt")
            }
            _ => IwError::new(ErrorCode::StorageError, message),
        }
    }
}

fn close_quietly(connection: Connection) {
    let _ = connection.close();
}

/// Replace the database path (and its parent) in an error message.
fn sqlite_message(error: &rusqlite::Error, path: &Path) -> String {
    let raw = error.to_string();
    let display = path.display().to_string();
    let mut message = raw.replace(&display, "<db>");
    if let Some(parent) = path.parent() {
        let parent = parent.display().to_string();
        if !parent.is_empty() {
            message = message.replace(&parent, "<data-dir>");
        }
    }
    message
}

fn configure(connection: &Connection, busy_timeout: Duration) -> Result<()> {
    connection
        .busy_timeout(busy_timeout)
        .map_err(|error| storage("failed to configure SQLite busy_timeout", &error))?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA synchronous = FULL;
             PRAGMA wal_autocheckpoint = 1000;
             PRAGMA temp_store = MEMORY;",
        )
        .map_err(|error| storage("failed to configure SQLite pragmas", &error))?;
    // `PRAGMA journal_mode` returns a row, so it cannot go through execute_batch.
    let mode: String = connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|error| storage("failed to enable WAL journal mode", &error))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(IwError::new(
            ErrorCode::StorageError,
            format!("SQLite refused WAL journal mode (got {mode})"),
        ));
    }
    Ok(())
}

fn storage(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::new(ErrorCode::StorageError, format!("{context}: {error}"))
}

fn initialize_schema(connection: &mut Connection, path: &Path) -> Result<()> {
    let version: i32 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| storage("failed to read schema version", &error))?;

    if version > schema::SCHEMA_VERSION {
        return Err(IwError::new(
            ErrorCode::SchemaError,
            format!(
                "database schema version {version} is newer than supported version {}",
                schema::SCHEMA_VERSION
            ),
        )
        .with_detail("database_version", version)
        .with_detail("supported", schema::SCHEMA_VERSION));
    }

    if version == 0 {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| storage("failed to begin schema creation", &error))?;
        for statement in schema::STATEMENTS {
            transaction
                .execute_batch(statement)
                .map_err(|error| storage("failed to create the schema", &error))?;
        }
        transaction
            .execute(
                "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)",
                ("fts_tokenizer", schema::FTS_TOKENIZER),
            )
            .map_err(|error| storage("failed to record the FTS tokenizer", &error))?;
        transaction
            .pragma_update(None, "user_version", schema::SCHEMA_VERSION)
            .map_err(|error| storage("failed to set the schema version", &error))?;
        transaction
            .commit()
            .map_err(|error| storage("failed to commit schema creation", &error))?;
        return verify_schema(connection, path);
    }

    // v1 → v2 adds cross-process locks; v2 → v3 adds pipeline runs/logs,
    // dynamic relations and narratives; v3 → v4 adds the semantic entity
    // embedding table; v4 → v5 adds item-level vectors; v5 → v6 adds the
    // password-vault `secrets` table; v6 → v7 adds `search_history` (with
    // one-time backfill from existing `agent_sessions`) and the nullable
    // `agent_messages.presentation_json` column; v7 → v8 adds
    // `folder_snapshots` and `folder_entries` for reference-mode folder items;
    // v8 → v9 adds `item_snapshots` for derived visual snapshots (3D models,
    // extensible to future formats); v9 → v10 adds `watch_targets` for
    // power-aware external file/folder monitoring with metadata-only backfill;
    // v10 → v11 widens `narratives.purpose` from 500 to 10000 characters via
    // an in-place table rebuild;
    // v11 → v12 adds `item_links` linking text notes to deduplicated child webpages;
    // v12 → v13 adds `item_vectors.source_revision` and
    // `pipeline_stage_runs.input_fingerprint` for vector freshness and
    // fingerprinted stage checkpoints;
    // v13 → v14 clears unproven/stale `item_vectors` rows and strictly
    // re-derives them from complete, content-hash-verified current-revision
    // chunks of the active ready generation (also invoked for v12 → v14).
    // One immediate transaction serialises concurrent openers; IF NOT EXISTS
    // makes an opener that read the old version before waiting harmless, and no
    // existing row is rewritten (except the v10 → v11 `narratives` table
    // rebuild when the old 500-character CHECK is present).
    if version < schema::SCHEMA_VERSION {
        // `PRAGMA foreign_keys` is a no-op inside a transaction; disable it
        // beforehand when `narratives` (v11) or `subscriptions` (v17) may be
        // rebuilt so `ON DELETE CASCADE` does not wipe child rows when
        // `DROP TABLE` runs.
        let disable_foreign_keys = version < 17;
        if disable_foreign_keys {
            connection
                .execute_batch("PRAGMA foreign_keys = OFF;")
                .map_err(|error| storage("failed to disable foreign keys for migration", &error))?;
        }
        let migrate_result = migrate_schema(connection, version);
        let restore_result = if disable_foreign_keys {
            connection
                .execute_batch("PRAGMA foreign_keys = ON;")
                .map_err(|error| {
                    storage("failed to re-enable foreign keys after migration", &error)
                })
        } else {
            Ok(())
        };
        migrate_result?;
        restore_result?;
    }

    // Existing database: the tokenizer is recorded metadata, not a per-open
    // guess, so a mismatched tokenizer is a hard schema error.
    let stored: Option<String> = connection
        .query_row(
            "SELECT value FROM app_metadata WHERE key = 'fts_tokenizer'",
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(storage("failed to read FTS tokenizer metadata", &other)),
        })?;
    match stored.as_deref() {
        Some(schema::FTS_TOKENIZER) => Ok(()),
        Some(other) => Err(IwError::new(
            ErrorCode::SchemaError,
            "database was created with an unsupported FTS tokenizer",
        )
        .with_detail("tokenizer", other)),
        None => Err(IwError::new(
            ErrorCode::SchemaError,
            "database is missing FTS tokenizer metadata",
        )),
    }?;
    verify_schema(connection, path)
}

fn migrate_schema(connection: &mut Connection, version: i32) -> Result<()> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| storage("failed to begin the schema migration", &error))?;
    transaction
        .execute_batch(schema::LOCKS_DDL)
        .map_err(|error| storage("failed to create the locks table", &error))?;
    transaction
        .execute_batch(schema::PIPELINE_DDL)
        .map_err(|error| storage("failed to create the pipeline schema", &error))?;
    transaction
        .execute_batch(schema::ENTITY_VECTORS_DDL)
        .map_err(|error| storage("failed to create the entity embedding table", &error))?;
    transaction
        .execute_batch(schema::ITEM_VECTORS_DDL)
        .map_err(|error| storage("failed to create the item vector table", &error))?;
    transaction
        .execute_batch(schema::SECRETS_DDL)
        .map_err(|error| storage("failed to create the secrets table", &error))?;
    transaction
        .execute_batch(schema::SEARCH_HISTORY_DDL)
        .map_err(|error| storage("failed to create the search_history table", &error))?;
    transaction
        .execute_batch(schema::FOLDER_SNAPSHOTS_DDL)
        .map_err(|error| storage("failed to create the folder snapshot tables", &error))?;
    transaction
        .execute_batch(schema::ITEM_SNAPSHOTS_DDL)
        .map_err(|error| storage("failed to create the item_snapshots table", &error))?;
    transaction
        .execute_batch(schema::WATCH_TARGETS_DDL)
        .map_err(|error| storage("failed to create the watch_targets table", &error))?;
    transaction
        .execute_batch(schema::ITEM_LINKS_DDL)
        .map_err(|error| storage("failed to create the item_links table", &error))?;
    transaction
        .execute_batch(schema::SUBSCRIPTIONS_DDL)
        .map_err(|error| storage("failed to create the subscription tables", &error))?;
    transaction
        .execute_batch(schema::SUBSCRIPTION_DIGESTS_DDL)
        .map_err(|error| storage("failed to create the subscription digest tables", &error))?;
    ensure_agent_message_presentation_column(&transaction)?;
    if version < 7 {
        backfill_agent_sessions_into_search_history(&transaction)?;
    }
    if version < 10 {
        backfill_watch_targets(&transaction)?;
    }
    if version < 11 {
        ensure_narratives_purpose_limit(&transaction)?;
    }
    ensure_item_vectors_source_revision_column(&transaction)?;
    ensure_pipeline_stage_runs_fingerprint_column(&transaction)?;
    if version < 14 {
        crate::item_vectors::rebuild_verified_for_migration(&transaction)?;
    }
    if version < 17 {
        ensure_subscriptions_kind_v17(&transaction)?;
    }
    transaction
        .pragma_update(None, "user_version", schema::SCHEMA_VERSION)
        .map_err(|error| storage("failed to record the schema version", &error))?;
    transaction
        .commit()
        .map_err(|error| storage("failed to commit the schema migration", &error))?;
    Ok(())
}

/// Idempotently widen `narratives.purpose` from 500 to 10000 characters on v10 → v11 upgrade.
fn ensure_narratives_purpose_limit(transaction: &Transaction<'_>) -> Result<()> {
    let ddl: Option<String> = transaction
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'narratives'",
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(storage("failed to inspect narratives table DDL", &other)),
        })?;
    let Some(ddl) = ddl else {
        return Ok(());
    };
    if !ddl.contains("length(purpose) BETWEEN 1 AND 500") {
        return Ok(());
    }
    transaction
        .execute_batch(schema::NARRATIVES_REBUILD_V11_DDL)
        .map_err(|error| storage("failed to widen narratives.purpose constraint", &error))?;
    let mut statement = transaction
        .prepare("PRAGMA foreign_key_check(narrative_items)")
        .map_err(|error| storage("failed to check narrative_items foreign keys", &error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| storage("failed to read narrative_items foreign key check", &error))?;
    if rows
        .next()
        .map_err(|error| {
            storage(
                "failed to inspect narrative_items foreign key check",
                &error,
            )
        })?
        .is_some()
    {
        return Err(IwError::new(
            ErrorCode::SchemaError,
            "narrative_items foreign key check failed after widening narratives.purpose",
        ));
    }
    Ok(())
}

/// Idempotently widen `subscriptions.kind` CHECK constraint to include
/// `'local_maildir'` on v15/v16 → v17 upgrade while preserving all subscription rows
/// and child `subscription_items` / `subscription_runs` foreign-key references.
fn ensure_subscriptions_kind_v17(transaction: &Transaction<'_>) -> Result<()> {
    let ddl: Option<String> = transaction
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'subscriptions'",
            [],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(storage("failed to inspect subscriptions table DDL", &other)),
        })?;
    let Some(ddl) = ddl else {
        return Ok(());
    };
    if ddl.contains("'local_maildir'") {
        return Ok(());
    }
    transaction
        .execute_batch(schema::SUBSCRIPTIONS_REBUILD_V17_DDL)
        .map_err(|error| storage("failed to widen subscriptions.kind constraint", &error))?;

    for child in ["subscription_items", "subscription_runs"] {
        let pragma = format!("PRAGMA foreign_key_check({child})");
        let mut statement = transaction
            .prepare(&pragma)
            .map_err(|error| storage(&format!("failed to check {child} foreign keys"), &error))?;
        let mut rows = statement.query([]).map_err(|error| {
            storage(&format!("failed to read {child} foreign key check"), &error)
        })?;
        if rows
            .next()
            .map_err(|error| {
                storage(
                    &format!("failed to inspect {child} foreign key check"),
                    &error,
                )
            })?
            .is_some()
        {
            return Err(IwError::new(
                ErrorCode::SchemaError,
                format!(
                    "{child} foreign key check failed after widening subscriptions.kind constraint"
                ),
            ));
        }
    }
    Ok(())
}

/// Idempotently add `agent_messages.presentation_json` during v6 -> v7 upgrade.
fn ensure_agent_message_presentation_column(transaction: &Transaction<'_>) -> Result<()> {
    let mut statement = transaction
        .prepare("PRAGMA table_info(agent_messages)")
        .map_err(|error| storage("failed to inspect agent_messages columns", &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|error| storage("failed to read agent_messages columns", &error))?;
    let mut has_column = false;
    for row in rows {
        if row.map_err(|error| storage("failed to read agent_messages column", &error))?
            == "presentation_json"
        {
            has_column = true;
            break;
        }
    }
    drop(statement);
    if !has_column {
        transaction
            .execute_batch("ALTER TABLE agent_messages ADD COLUMN presentation_json TEXT")
            .map_err(|error| {
                storage("failed to add presentation_json to agent_messages", &error)
            })?;
    }
    Ok(())
}

fn table_has_column(transaction: &Transaction<'_>, table: &str, column: &str) -> Result<bool> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut statement = transaction
        .prepare(&pragma)
        .map_err(|error| storage(&format!("failed to inspect {table} columns"), &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|error| storage(&format!("failed to read {table} columns"), &error))?;
    for row in rows {
        if row.map_err(|error| storage(&format!("failed to read {table} column"), &error))?
            == column
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Idempotently add `item_vectors.source_revision` during v12 → v13+ upgrade.
///
/// Row population and stale-row invalidation are handled by
/// [`crate::item_vectors::rebuild_verified_for_migration`] in `version < 14`.
fn ensure_item_vectors_source_revision_column(transaction: &Transaction<'_>) -> Result<()> {
    if table_has_column(transaction, "item_vectors", "source_revision")? {
        return Ok(());
    }
    transaction
        .execute_batch(
            "ALTER TABLE item_vectors
             ADD COLUMN source_revision INTEGER NOT NULL DEFAULT 1 CHECK (source_revision > 0);",
        )
        .map_err(|error| storage("failed to add source_revision to item_vectors", &error))?;
    Ok(())
}

/// Idempotently add `pipeline_stage_runs.input_fingerprint` during v12 → v13 upgrade.
fn ensure_pipeline_stage_runs_fingerprint_column(transaction: &Transaction<'_>) -> Result<()> {
    if table_has_column(transaction, "pipeline_stage_runs", "input_fingerprint")? {
        return Ok(());
    }
    transaction
        .execute_batch(
            "ALTER TABLE pipeline_stage_runs
             ADD COLUMN input_fingerprint TEXT
             CHECK (input_fingerprint IS NULL OR length(input_fingerprint) = 64);",
        )
        .map_err(|error| {
            storage(
                "failed to add input_fingerprint to pipeline_stage_runs",
                &error,
            )
        })?;
    Ok(())
}

/// One-time migration backfill: project existing `agent_sessions` into
/// `search_history` (`kind = 'agent'`) so upgrading users keep their drawer history.
fn backfill_agent_sessions_into_search_history(transaction: &Transaction<'_>) -> Result<()> {
    let mut statement = transaction
        .prepare(
            "SELECT s.session_id, s.title, s.created_at, s.updated_at
             FROM agent_sessions s
             WHERE NOT EXISTS (
                 SELECT 1 FROM search_history h WHERE h.session_id = s.session_id
             )
             ORDER BY s.created_at ASC, s.session_id ASC",
        )
        .map_err(|error| {
            storage(
                "failed to query agent_sessions for history backfill",
                &error,
            )
        })?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|error| storage("failed to read agent_sessions for history backfill", &error))?;
    let mut pending = Vec::new();
    for row in rows {
        pending.push(row.map_err(|error| {
            storage(
                "failed to read agent_sessions row for history backfill",
                &error,
            )
        })?);
    }
    drop(statement);

    for (session_id, title, created_at, updated_at) in pending {
        let query = title.trim();
        if query.is_empty() {
            continue;
        }
        let bounded: String = query.chars().take(2000).collect();
        let id = uuid::Uuid::now_v7().to_string();
        transaction
            .execute(
                "INSERT INTO search_history (
                    id, query, kind, search_mode, filters_json, session_id,
                    clicked_item_id, result_count, pinned, created_at, updated_at
                 ) VALUES (?1, ?2, 'agent', 'hybrid', '{}', ?3, NULL, 0, 0, ?4, ?5)",
                rusqlite::params![id, bounded, session_id, created_at, updated_at],
            )
            .map_err(|error| {
                storage(
                    "failed to backfill search_history from agent_sessions",
                    &error,
                )
            })?;
    }
    Ok(())
}

/// One-time metadata-only backfill for v9 -> v10: seed `watch_targets` for
/// existing active external file and folder items purely from persisted SQLite
/// rows (zero disk I/O during database open).
fn backfill_watch_targets(transaction: &Transaction<'_>) -> Result<()> {
    transaction
        .execute_batch(
            "INSERT OR IGNORE INTO watch_targets (
                 item_id, target_kind, watch_mode, canonical_path, drive_kind, status,
                 last_size_bytes, last_sha256, last_fingerprint, updated_at
             )
             SELECT
                 i.id,
                 CASE WHEN s.kind = 'folder' THEN 'folder' ELSE 'file' END,
                 'inherit',
                 s.uri_or_path,
                 'fixed',
                 'idle',
                 CASE WHEN s.kind = 'file' THEN (
                     SELECT a.size_bytes FROM assets a
                     WHERE a.item_id = i.id AND a.storage_mode <> 'inline'
                     ORDER BY a.created_at DESC, a.id DESC LIMIT 1
                 ) ELSE NULL END,
                 CASE WHEN s.kind = 'file' THEN (
                     SELECT a.sha256 FROM assets a
                     WHERE a.item_id = i.id AND a.storage_mode <> 'inline'
                     ORDER BY a.created_at DESC, a.id DESC LIMIT 1
                 ) ELSE NULL END,
                 CASE WHEN s.kind = 'folder' THEN (
                     SELECT fs.fingerprint FROM folder_snapshots fs
                     WHERE fs.item_id = i.id
                     ORDER BY fs.revision DESC, fs.scanned_at DESC LIMIT 1
                 ) ELSE NULL END,
                 i.updated_at
             FROM items i
             JOIN sources s ON s.id = (
                 SELECT s2.id FROM sources s2
                 WHERE s2.item_id = i.id
                   AND s2.kind IN ('file', 'folder')
                   AND length(trim(s2.uri_or_path)) > 0
                 ORDER BY s2.captured_at DESC, s2.id DESC
                 LIMIT 1
             )
             WHERE i.deleted_at IS NULL
               AND i.security_level <> 'secret';",
        )
        .map_err(|error| storage("failed to backfill watch_targets", &error))?;
    Ok(())
}

/// Verify that every expected table exists and that SQLite agrees the file is sane.
pub fn verify_schema(connection: &Connection, path: &Path) -> Result<()> {
    let mut missing: Vec<&str> = Vec::new();
    for table in schema::TABLES {
        let found: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type IN ('table','view') AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .map_err(|error| storage("failed to inspect the schema", &error))?;
        if found == 0 {
            missing.push(table);
        }
    }
    if !missing.is_empty() {
        return Err(IwError::new(
            ErrorCode::SchemaError,
            format!(
                "database at <db> is missing {} expected table(s)",
                missing.len()
            ),
        )
        .with_detail("missing", missing.join(",")));
    }
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_round_trip_through_micros() {
        let now = Utc::now();
        let micros = ts_to_micros(now);
        let decoded = ts_from_micros(micros).expect("decode");
        assert_eq!(decoded.timestamp_micros(), micros);
        // Microseconds are the storage granularity; nothing finer survives.
        assert_eq!(decoded.timestamp_subsec_nanos() % 1000, 0);
    }

    #[test]
    fn optional_timestamps_round_trip() {
        assert_eq!(ts_from_micros_opt(None).expect("none"), None);
        let now = inflow_domain::validate::utc_now();
        assert_eq!(
            ts_from_micros_opt(ts_to_micros_opt(Some(now))).expect("some"),
            Some(now),
            "utc_now() is already microsecond-aligned, so it round-trips exactly"
        );
    }

    #[test]
    fn out_of_range_micros_is_a_storage_error() {
        let error = ts_from_micros(i64::MAX).expect_err("reject");
        assert_eq!(error.code(), ErrorCode::StorageError);
    }
}
