//! Items, sources, assets, documents, chunks and revisions (M1, task A1).
//!
//! The repository layer is a set of **stateless free functions** over
//! `rusqlite`; there are no repository structs. Writes take a
//! [`Transaction`] because only the caller knows which rows must commit
//! together (plan §9.2: an item and its parse job share one transaction), while
//! reads take a [`Connection`]. Multi-table reads such as [`item_detail`] must
//! be called from [`Db::snapshot`](crate::db::Db::snapshot) so every child table
//! is read from the same WAL snapshot and a half-committed change is impossible.
//!
//! ## Conventions
//!
//! * **Errors** — SQL failures and corrupt JSON columns become
//!   [`IwError::storage`](inflow_domain::IwError::storage); invalid *input* (for
//!   example an unknown `format` passed to [`update_item_classification`])
//!   becomes [`IwError::validation`](inflow_domain::IwError::validation); a stale
//!   `expected_revision` becomes `revision_conflict`. Messages never contain the
//!   data-directory path (plan §9.10).
//! * **Timestamps** — every `*_at` column is UTC microseconds, converted only
//!   through [`crate::db::ts_to_micros`] / [`crate::db::ts_from_micros`].
//! * **JSON** — `tags_json` is a compact array of strings, `metadata_json` and
//!   `patch_json` are compact objects (serde_json's `Map` keeps keys sorted,
//!   matching the legacy `sort_keys=True` encoding). A malformed stored JSON
//!   value is corruption and fails loudly instead of being treated as empty.
//!   An unknown stored `format` is a validation error (field `format`), never
//!   silently dropped.
//! * **Ordering** — list reads are deterministic: items by `created_at DESC,
//!   id DESC`; sources/assets by capture time; documents/revisions by
//!   `revision DESC`; chunks by `ordinal ASC`.
//! * **Pagination** — [`ListQuery::limit`] `0` returns an empty vector without
//!   touching SQLite, and larger values are clamped to [`MAX_LIST_LIMIT`]
//!   (1000) so a caller cannot ask for an unbounded result set by accident.
//! * **Full-text tables** — [`add_document`] writes the `documents_fts` row in
//!   the same transaction (it needs the item title for the indexed `title`
//!   column). `chunks_fts` is *not* written here: the index manager in
//!   `crate::index` owns chunk and FTS index maintenance, so chunks are only
//!   inserted into the `chunks` table to avoid two writers for one row.
//!   FTS5 tables do not participate in foreign-key cascades; a hard delete path
//!   must therefore delete the matching `documents_fts`/`chunks_fts` rows as
//!   well. The repository currently exposes no hard-delete function, so there is
//!   no cascading FTS cleanup to do here.
//! * **Foreign keys** — every child insert relies on the connection's
//!   `foreign_keys=ON`; deleting an item cascades to its sources, assets,
//!   documents, revisions and chunks (schema `ON DELETE CASCADE`).
//!
//! ## Optimistic concurrency
//!
//! [`update_item_with_revision_guard`] is the only write path that checks a
//! revision number. It reads the row inside the caller's transaction, compares
//! `current_revision`, and refuses to write on a mismatch (plan §9.9/§9.15). The
//! patch callback must return the same id with a **strictly higher**
//! `current_revision`; the counter is what makes concurrent updates detectable,
//! so a patch that forgets to bump it is rejected instead of silently breaking
//! the invariant.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, Row, Transaction};
use serde_json::{Map, Value};
use uuid::Uuid;

use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::ids::{AssetId, ChunkId, DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::models::{
    Asset, Document, DocumentChunk, Item, ItemDetail, JsonMap, Revision, Source,
};
use inflow_domain::validate::{
    normalize_category, normalize_format, normalize_tags, normalize_title,
};
use inflow_domain::{ErrorCode, IwError, Result};

use crate::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros, ts_to_micros_opt};

/// Largest page [`list_items`] will return, no matter what the caller asks for.
///
/// A page size of `0` is honoured as "empty page" (so `offset`-only probes do
/// not accidentally read everything); anything above this cap is clamped down.
pub const MAX_LIST_LIMIT: u32 = 1000;

/// How many ids one `IN (?, …)` statement binds.
///
/// Stays comfortably below SQLite's default 999-variable ceiling while keeping
/// batch reads to one query per 500 ids instead of one query per id (the point
/// of the `*_for_items` family is avoiding N+1).
const ID_BATCH: usize = 500;

const ITEM_COLUMNS: &str = "id, title, primary_type, security_level, cloud_policy, \
     current_revision, created_at, updated_at, summary, deleted_at, category, tags_json, format";

const SOURCE_COLUMNS: &str =
    "id, item_id, kind, uri_or_path, captured_at, source_app, metadata_json";

const ASSET_COLUMNS: &str = "id, item_id, storage_mode, object_key, original_name, mime_type, \
     size_bytes, sha256, created_at";

const DOCUMENT_COLUMNS: &str = "id, item_id, revision, canonical_text, parser_id, \
     parser_version, content_hash, created_at, source_locator";

const REVISION_COLUMNS: &str = "id, item_id, revision, patch_json, actor, created_at";

const CHUNK_COLUMNS: &str = "id, document_id, item_id, revision, generation, ordinal, heading, \
     content, content_hash, char_start, char_end, chunker_version, created_at";

/// List filters, replacing the legacy keyword arguments of `ItemRepository.list`.
///
/// Build one with [`ListQuery::new`] and chain the `with_*` setters; the struct
/// is plain data so callers may also construct it directly.
#[derive(Debug, Clone, Default)]
pub struct ListQuery {
    /// Maximum number of rows to return (`0` = empty page, clamped to
    /// [`MAX_LIST_LIMIT`]).
    pub limit: u32,
    /// Number of rows to skip, applied after `ORDER BY`.
    pub offset: u32,
    /// Restrict to one primary type.
    pub item_type: Option<ItemType>,
    /// Restrict to one security level.
    pub security_level: Option<SecurityLevel>,
    /// Restrict to one exact category.
    pub category: Option<String>,
    /// Include soft-deleted items (they are hidden by default).
    pub include_deleted: bool,
}

impl ListQuery {
    /// A query with the given page size and no filters.
    #[must_use]
    pub fn new(limit: u32) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }

    /// Skip `offset` rows.
    #[must_use]
    pub fn with_offset(mut self, offset: u32) -> Self {
        self.offset = offset;
        self
    }

    /// Restrict to one primary type.
    #[must_use]
    pub fn with_item_type(mut self, item_type: ItemType) -> Self {
        self.item_type = Some(item_type);
        self
    }

    /// Restrict to one security level.
    #[must_use]
    pub fn with_security_level(mut self, security_level: SecurityLevel) -> Self {
        self.security_level = Some(security_level);
        self
    }

    /// Restrict to one exact category.
    #[must_use]
    pub fn with_category(mut self, category: impl Into<String>) -> Self {
        self.category = Some(category.into());
        self
    }

    /// Include soft-deleted items.
    #[must_use]
    pub fn with_include_deleted(mut self, include_deleted: bool) -> Self {
        self.include_deleted = include_deleted;
        self
    }
}

// ---------------------------------------------------------------------------
// items
// ---------------------------------------------------------------------------

/// Insert one item.
///
/// The item is already validated by its constructors; the schema `CHECK`s are
/// the second line of defence.
pub fn insert_item(tx: &Transaction<'_>, item: &Item) -> Result<()> {
    let tags = encode_tags(item.tags())?;
    tx.execute(
        "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                            current_revision, created_at, updated_at, summary, deleted_at,
                            category, tags_json, format)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            item.id().to_string(),
            item.title(),
            item.primary_type().as_str(),
            item.security_level().as_str(),
            item.cloud_policy().as_str(),
            i64::from(item.current_revision()),
            ts_to_micros(item.created_at()),
            ts_to_micros(item.updated_at()),
            item.summary(),
            ts_to_micros_opt(item.deleted_at()),
            item.category(),
            tags,
            item.format().map(|format| format.as_str()),
        ],
    )
    .map_err(|error| storage("failed to insert item", error))?;
    Ok(())
}

/// Load one item, hiding soft-deleted rows unless `include_deleted` is set.
pub fn get_item(conn: &Connection, item_id: ItemId, include_deleted: bool) -> Result<Option<Item>> {
    let mut sql = format!("SELECT {ITEM_COLUMNS} FROM items WHERE id = ?1");
    if !include_deleted {
        sql.push_str(" AND deleted_at IS NULL");
    }
    query_optional(conn, &sql, [item_id.to_string()], row_to_item)
}

/// List items newest first (`created_at DESC, id DESC`).
///
/// `query.limit == 0` returns an empty vector without running SQL; larger values
/// are clamped to [`MAX_LIST_LIMIT`]. See [`ListQuery`] for the filters.
pub fn list_items(conn: &Connection, query: &ListQuery) -> Result<Vec<Item>> {
    let limit = query.limit.min(MAX_LIST_LIMIT);
    if limit == 0 {
        return Ok(Vec::new());
    }

    let mut clauses: Vec<&str> = Vec::new();
    let mut values: Vec<SqlValue> = Vec::new();
    if !query.include_deleted {
        clauses.push("deleted_at IS NULL");
    }
    if let Some(item_type) = query.item_type {
        clauses.push("primary_type = ?");
        values.push(SqlValue::Text(item_type.as_str().to_owned()));
    }
    if let Some(security_level) = query.security_level {
        clauses.push("security_level = ?");
        values.push(SqlValue::Text(security_level.as_str().to_owned()));
    }
    if let Some(category) = query.category.as_deref() {
        clauses.push("category = ?");
        values.push(SqlValue::Text(category.to_owned()));
    }
    values.push(SqlValue::Integer(i64::from(limit)));
    values.push(SqlValue::Integer(i64::from(query.offset)));

    let sql = format!(
        "SELECT {ITEM_COLUMNS} FROM items {} ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?",
        where_clause(&clauses)
    );
    collect_rows(conn, &sql, params_from_iter(values), row_to_item)
}

/// Load several items with one batched query per [`ID_BATCH`] ids.
///
/// Missing and soft-deleted ids are skipped; duplicate ids are ignored. The
/// result is ordered `created_at DESC, id DESC` (same order as [`list_items`]),
/// so callers do not inherit SQLite's arbitrary `IN` order.
pub fn items_by_ids(conn: &Connection, ids: &[ItemId], include_deleted: bool) -> Result<Vec<Item>> {
    let mut items = load_for_ids(ids, |batch| {
        let sql = format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE id IN ({}){}",
            placeholders(batch.len()),
            if include_deleted {
                ""
            } else {
                " AND deleted_at IS NULL"
            }
        );
        collect_rows(conn, &sql, id_params(batch), row_to_item)
    })?;
    items.sort_by(|left, right| {
        right
            .created_at()
            .cmp(&left.created_at())
            .then_with(|| right.id().cmp(&left.id()))
    });
    Ok(items)
}

/// Update only the classification-derived columns (`category`, `tags`,
/// `format`), leaving timestamps and the revision counter untouched.
///
/// Inputs are normalised with the same domain helpers the constructors use, so
/// an unknown `format` is a `validation_error`. Returns whether a row matched.
pub fn update_item_classification(
    tx: &Transaction<'_>,
    item_id: ItemId,
    category: Option<&str>,
    tags: &[String],
    format: Option<&str>,
) -> Result<bool> {
    let category = normalize_category(category)?;
    let tags = normalize_tags(Some(tags))?;
    let format = normalize_format(format)?;
    let changed = tx
        .execute(
            "UPDATE items SET category = ?1, tags_json = ?2, format = ?3 WHERE id = ?4",
            params![
                category,
                encode_tags(&tags)?,
                format.map(|format| format.as_str()),
                item_id.to_string(),
            ],
        )
        .map_err(|error| storage("failed to update item classification", error))?;
    Ok(changed == 1)
}

/// Compare-and-set only Agent-managed category/tags while preserving `format`,
/// timestamps and the item revision. Both the input revision and the exact
/// pre-model classification baseline must still match. A zero return means the
/// item is missing/deleted or a newer writer has changed either baseline.
pub fn update_item_classification_with_guard(
    tx: &Transaction<'_>,
    item_id: ItemId,
    expected_revision: u32,
    expected_category: Option<&str>,
    expected_tags: &[String],
    category: Option<&str>,
    tags: &[String],
) -> Result<bool> {
    let expected_category = normalize_category(expected_category)?;
    let expected_tags = encode_tags(&normalize_tags(Some(expected_tags))?)?;
    let category = normalize_category(category)?;
    let tags = encode_tags(&normalize_tags(Some(tags))?)?;
    let changed = tx
        .execute(
            "UPDATE items SET category = ?1, tags_json = ?2
             WHERE id = ?3 AND current_revision = ?4 AND deleted_at IS NULL
               AND category IS ?5 AND tags_json = ?6",
            params![
                category,
                tags,
                item_id.to_string(),
                i64::from(expected_revision),
                expected_category,
                expected_tags,
            ],
        )
        .map_err(|error| storage("failed to apply guarded item classification", error))?;
    Ok(changed == 1)
}

/// Compare-and-set Agent-managed `category`, `tags`, and optionally `summary`.
///
/// When `summary` is `None`, this delegates directly to
/// [`update_item_classification_with_guard`] so callers that only submit
/// classification leave any existing summary untouched. When `summary` is
/// `Some`, the guard additionally checks that `summary IS expected_summary` so
/// concurrent edits or manual user summaries are never overwritten.
#[allow(clippy::too_many_arguments)]
pub fn update_item_classification_and_summary_with_guard(
    tx: &Transaction<'_>,
    item_id: ItemId,
    expected_revision: u32,
    expected_category: Option<&str>,
    expected_tags: &[String],
    expected_summary: Option<&str>,
    category: Option<&str>,
    tags: &[String],
    summary: Option<&str>,
) -> Result<bool> {
    let Some(next_summary) = summary.map(str::trim).filter(|text| !text.is_empty()) else {
        return update_item_classification_with_guard(
            tx,
            item_id,
            expected_revision,
            expected_category,
            expected_tags,
            category,
            tags,
        );
    };
    let expected_category = normalize_category(expected_category)?;
    let expected_tags = encode_tags(&normalize_tags(Some(expected_tags))?)?;
    let expected_summary = expected_summary
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let category = normalize_category(category)?;
    let tags = encode_tags(&normalize_tags(Some(tags))?)?;
    let changed = tx
        .execute(
            "UPDATE items SET category = ?1, tags_json = ?2, summary = ?3
             WHERE id = ?4 AND current_revision = ?5 AND deleted_at IS NULL
               AND category IS ?6 AND tags_json = ?7 AND summary IS ?8",
            params![
                category,
                tags,
                next_summary,
                item_id.to_string(),
                i64::from(expected_revision),
                expected_category,
                expected_tags,
                expected_summary,
            ],
        )
        .map_err(|error| {
            storage(
                "failed to apply guarded item classification and summary",
                error,
            )
        })?;
    Ok(changed == 1)
}

/// Overwrite the mutable columns of an item as one unit.
///
/// `title`, `summary`, `category`, `tags`, `current_revision`, `updated_at` and
/// `deleted_at` are written; `primary_type`, `security_level`, `cloud_policy`,
/// `created_at` and `format` are immutable here (matching the legacy
/// `update_metadata`). Returns whether a row matched.
pub fn update_item(tx: &Transaction<'_>, item: &Item) -> Result<bool> {
    let tags = encode_tags(item.tags())?;
    let changed = tx
        .execute(
            "UPDATE items SET title = ?1, summary = ?2, category = ?3, tags_json = ?4,
                              current_revision = ?5, updated_at = ?6, deleted_at = ?7
             WHERE id = ?8",
            params![
                item.title(),
                item.summary(),
                item.category(),
                tags,
                i64::from(item.current_revision()),
                ts_to_micros(item.updated_at()),
                ts_to_micros_opt(item.deleted_at()),
                item.id().to_string(),
            ],
        )
        .map_err(|error| storage("failed to update item", error))?;
    Ok(changed == 1)
}

/// Write only the mutable cloud-routing policy of one item.
///
/// `cloud_policy` is deliberately excluded from [`update_item`] (it is not part
/// of the legacy metadata patch), so an explicit policy change uses this
/// dedicated single-column update inside the caller's transaction. Returns
/// whether a row matched.
pub fn update_item_cloud_policy(
    tx: &Transaction<'_>,
    item_id: ItemId,
    policy: CloudPolicy,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE items SET cloud_policy = ?1 WHERE id = ?2",
            params![policy.as_str(), item_id.to_string()],
        )
        .map_err(|error| storage("failed to update the item cloud policy", error))?;
    Ok(changed == 1)
}

/// Every non-secret, non-deleted item that has no narrative membership.
///
/// Used by the one-time standalone-narrative backfill: an item that belongs to
/// no narrative may still get a single-item narrative from the new pipeline
/// behavior, while an item already in a narrative must not be re-queued.
pub fn items_without_narratives(connection: &Connection) -> Result<Vec<ItemId>> {
    let mut statement = connection
        .prepare(
            "SELECT i.id FROM items i
             WHERE i.deleted_at IS NULL AND i.security_level <> 'secret'
               AND NOT EXISTS (
                   SELECT 1 FROM narrative_items ni WHERE ni.item_id = i.id
               )
             ORDER BY i.created_at ASC, i.id ASC",
        )
        .map_err(|error| storage("failed to select items without narratives", error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| storage("failed to select items without narratives", error))?;
    let mut items = Vec::new();
    for row in rows {
        let raw = row.map_err(|error| storage("failed to read an item id", error))?;
        items.push(ItemId::parse(&raw, "id")?);
    }
    Ok(items)
}

/// Move every non-secret, non-deleted `local_only` item to `cloud_allowed`.
///
/// This is the storage half of the one-time cloud-default migration: the item's
/// revision and timestamps are untouched, because routing is not a metadata
/// edit. Secret content is never widened (a stored secret is an anomaly the
/// capture path refuses), and soft-deleted rows stay as they were.
///
/// The ids are selected first and the update runs inside the caller's
/// transaction, so the returned list is exactly the set the migration must give
/// a fresh pipeline pass.
///
/// # Errors
///
/// `storage_error` when the rows cannot be read or written, and
/// `validation_error` if a stored id is not a valid [`ItemId`].
pub fn migrate_local_items_to_cloud(tx: &Transaction<'_>) -> Result<Vec<ItemId>> {
    const SELECT_SQL: &str = "SELECT id FROM items \
         WHERE cloud_policy = 'local_only' AND security_level <> 'secret' AND deleted_at IS NULL \
         ORDER BY created_at ASC, id ASC";
    const UPDATE_SQL: &str = "UPDATE items SET cloud_policy = 'cloud_allowed' \
         WHERE cloud_policy = 'local_only' AND security_level <> 'secret' AND deleted_at IS NULL";

    let migrated = {
        let mut statement = tx
            .prepare(SELECT_SQL)
            .map_err(|error| storage("failed to select local-only items", error))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| storage("failed to select local-only items", error))?;
        let mut migrated = Vec::new();
        for row in rows {
            let raw = row.map_err(|error| storage("failed to read a local-only item id", error))?;
            migrated.push(ItemId::parse(&raw, "id")?);
        }
        migrated
    };

    if !migrated.is_empty() {
        tx.execute(UPDATE_SQL, [])
            .map_err(|error| storage("failed to migrate the item cloud policy", error))?;
    }
    Ok(migrated)
}

/// Narrow every `private` item that may still use remote models to `local_only`.
///
/// This is the storage half of the `private_local_only_v1` migration: it runs
/// after [`migrate_local_items_to_cloud`], which widens every non-secret
/// `local_only` row, and puts the `private` rows back under the invariant that
/// private content never leaves the machine. Soft-deleted rows are included (the
/// invariant is about the stored data, not its visibility); `current_revision`,
/// `created_at` and `updated_at` are untouched because routing is not a metadata
/// edit, and nothing is enqueued. A row already `local_only` does not match, so
/// running the statement twice changes nothing.
///
/// # Errors
///
/// `storage_error` when the rows cannot be written.
pub fn migrate_private_items_to_local_only(tx: &Transaction<'_>) -> Result<u64> {
    const UPDATE_SQL: &str = "UPDATE items SET cloud_policy = 'local_only' \
         WHERE security_level = 'private' AND cloud_policy = 'cloud_allowed'";
    let changed = tx
        .execute(UPDATE_SQL, [])
        .map_err(|error| storage("failed to narrow private items to local_only", error))?;
    Ok(changed as u64)
}

/// Promote active password-vault description items from the legacy forced
/// `private + local_only` default to `normal + cloud_allowed`.
///
/// The password secret itself remains sealed in `secrets` and never leaves the
/// machine; only the searchable description item becomes eligible for cloud
/// pipeline processing. Non-vault `private` items and soft-deleted rows are
/// untouched, and `current_revision` / timestamps are preserved. Returns the
/// active migrated item ids in deterministic order so the core migration can
/// enqueue one fresh `process_pipeline` pass for each.
///
/// # Errors
///
/// `storage_error` when the rows cannot be read or written, and
/// `validation_error` if a stored id is not a valid [`ItemId`].
pub fn migrate_secret_descriptions_to_cloud(tx: &Transaction<'_>) -> Result<Vec<ItemId>> {
    const SELECT_SQL: &str = "SELECT i.id FROM items i \
         WHERE i.security_level = 'private' AND i.cloud_policy = 'local_only' \
           AND i.deleted_at IS NULL \
           AND EXISTS (SELECT 1 FROM secrets s WHERE s.item_id = i.id) \
         ORDER BY i.created_at ASC, i.id ASC";
    const UPDATE_SQL: &str = "UPDATE items \
         SET security_level = 'normal', cloud_policy = 'cloud_allowed' \
         WHERE security_level = 'private' AND cloud_policy = 'local_only' \
           AND deleted_at IS NULL \
           AND EXISTS (SELECT 1 FROM secrets s WHERE s.item_id = items.id)";

    let migrated = {
        let mut statement = tx
            .prepare(SELECT_SQL)
            .map_err(|error| storage("failed to select legacy password descriptions", error))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| storage("failed to select legacy password descriptions", error))?;
        let mut migrated = Vec::new();
        for row in rows {
            let raw =
                row.map_err(|error| storage("failed to read a legacy password item id", error))?;
            migrated.push(ItemId::parse(&raw, "id")?);
        }
        migrated
    };

    if !migrated.is_empty() {
        tx.execute(UPDATE_SQL, [])
            .map_err(|error| storage("failed to migrate password descriptions to cloud", error))?;
    }
    Ok(migrated)
}

/// Read-modify-write one item behind an optimistic-concurrency check.
///
/// Inside `tx` this first selects the row (soft-deleted rows count as missing
/// and produce `item_not_found`), then compares `current_revision` with
/// `expected_revision`. A mismatch returns `revision_conflict` with
/// `expected_revision` and `actual_revision` in `details` **before** anything is
/// written, so a stale writer cannot modify the row (plan §9.9).
///
/// `patch` receives the current item and must return the new item with the same
/// id and a strictly higher `current_revision` (a patch that does not bump the
/// counter is rejected with `validation_error`, preserving §9.15).
pub fn update_item_with_revision_guard(
    tx: &Transaction<'_>,
    item_id: ItemId,
    expected_revision: u32,
    patch: impl FnOnce(&Item) -> Result<Item>,
) -> Result<Item> {
    let current = get_item(tx, item_id, false)?.ok_or_else(|| IwError::item_not_found(item_id))?;
    let actual = current.current_revision();
    if actual != expected_revision {
        return Err(IwError::new(
            ErrorCode::RevisionConflict,
            format!(
                "item revision conflict: expected revision {expected_revision}, \
                 database holds revision {actual}"
            ),
        )
        .with_detail("item_id", item_id.to_string())
        .with_detail("expected_revision", expected_revision)
        .with_detail("actual_revision", actual));
    }

    let next = patch(&current)?;
    if next.id() != item_id {
        return Err(IwError::internal(
            "revision-guarded patch must keep the item id",
        ));
    }
    if next.current_revision() <= actual {
        return Err(IwError::validation(
            "current_revision",
            format!("current_revision must increase (was {actual})"),
        ));
    }
    if !update_item(tx, &next)? {
        return Err(IwError::item_not_found(item_id));
    }
    Ok(next)
}

/// Count every item row, including soft-deleted ones.
pub fn count_items(conn: &Connection) -> Result<u64> {
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
        .map_err(|error| storage("failed to count items", error))?;
    count_to_u64(count)
}

/// Count the visible items of every category, largest category first.
///
/// Only rows the desktop can show take part: soft-deleted items are excluded,
/// and so is everything that carries no usable category — both a `NULL` column
/// and a value that is blank after trimming. There is deliberately no
/// "uncategorised" bucket, so the result is exactly the category list the
/// library page renders.
///
/// The order is `count DESC, category ASC`: the biggest category leads the list
/// and equally sized categories keep a stable, locale-independent (binary) name
/// order, so two reads of an unchanged library return the same page.
pub fn list_category_counts(conn: &Connection) -> Result<Vec<(String, u64)>> {
    let mut statement = conn
        .prepare(
            "SELECT category, COUNT(*) FROM items
             WHERE deleted_at IS NULL
               AND category IS NOT NULL
               AND trim(category) <> ''
             GROUP BY category
             ORDER BY COUNT(*) DESC, category ASC",
        )
        .map_err(|error| storage("failed to count categories", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| storage("failed to count categories", error))?;
    let mut counts = Vec::new();
    for row in rows {
        let (category, count) =
            row.map_err(|error| storage("failed to read a category count", error))?;
        counts.push((category, count_to_u64(count)?));
    }
    Ok(counts)
}

// ---------------------------------------------------------------------------
// sources
// ---------------------------------------------------------------------------

/// Insert one provenance record.
pub fn add_source(tx: &Transaction<'_>, source: &Source) -> Result<()> {
    let metadata = encode_mapping(source.metadata(), "source.metadata")?;
    tx.execute(
        "INSERT INTO sources (id, item_id, kind, uri_or_path, captured_at, source_app,
                              metadata_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            source.id().to_string(),
            source.item_id().to_string(),
            source.kind().as_str(),
            source.uri(),
            ts_to_micros(source.captured_at()),
            source.source_app(),
            metadata,
        ],
    )
    .map_err(|error| storage("failed to insert source", error))?;
    Ok(())
}

/// All sources of one item, oldest capture first.
pub fn sources_for_item(conn: &Connection, item_id: ItemId) -> Result<Vec<Source>> {
    let sql = format!(
        "SELECT {SOURCE_COLUMNS} FROM sources WHERE item_id = ?1 \
         ORDER BY captured_at ASC, id ASC"
    );
    collect_rows(conn, &sql, [item_id.to_string()], row_to_source)
}

/// Batch variant of [`sources_for_item`], keyed by item id.
///
/// Items without sources (including ids that do not exist) have no map entry;
/// every returned vector keeps the `captured_at ASC, id ASC` order.
pub fn sources_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, Vec<Source>>> {
    let rows = load_for_ids(item_ids, |batch| {
        let sql = format!(
            "SELECT {SOURCE_COLUMNS} FROM sources WHERE item_id IN ({}) \
             ORDER BY item_id, captured_at ASC, id ASC",
            placeholders(batch.len())
        );
        collect_rows(conn, &sql, id_params(batch), row_to_source)
    })?;
    Ok(group_sources(rows))
}

/// The newest active item whose file source matches `path` exactly.
///
/// Used by `capture_file` to fold a repeated capture of the same on-disk file
/// into the existing item instead of opening a duplicate item and job. Only
/// `file` sources on non-deleted items qualify; the newest capture wins when
/// several items share the path (different byte contents are still separate
/// captures — the caller compares asset hashes).
pub fn find_active_item_by_file_path(conn: &Connection, path: &str) -> Result<Option<ItemId>> {
    let mut statement = conn
        .prepare(
            "SELECT s.item_id FROM sources s \
             JOIN items i ON i.id = s.item_id \
             WHERE s.kind = 'file' AND s.uri_or_path = ?1 AND i.deleted_at IS NULL \
             ORDER BY s.captured_at DESC, s.id DESC \
             LIMIT 1",
        )
        .map_err(|error| storage("failed to prepare file path lookup", error))?;
    let mut rows = statement
        .query(params![path])
        .map_err(|error| storage("failed to look up item by file path", error))?;
    if let Some(row) = rows
        .next()
        .map_err(|error| storage("failed to read file path lookup row", error))?
    {
        return Ok(Some(ItemId::parse(
            &text(row, "item_id")?,
            "sources.item_id",
        )?));
    }
    Ok(None)
}

/// The newest active managed image item whose content hash, security level,
/// and optional source URL match exactly.
///
/// Used by `capture_image_bytes` to fold repeated captures of identical image
/// bytes from the same page (or inline/blob origin) without collapsing distinct
/// pages, unrelated local file items, or distinct security levels.
pub fn find_active_managed_image_by_sha256(
    conn: &Connection,
    sha256: &str,
    source_url: Option<&str>,
    security_level: SecurityLevel,
) -> Result<Option<ItemId>> {
    let security = security_level.as_str();
    let mut statement = match source_url {
        Some(_) => conn.prepare(
            "SELECT i.id AS item_id FROM items i \
             JOIN assets a ON a.item_id = i.id \
             JOIN sources s ON s.item_id = i.id \
             WHERE i.primary_type = 'image' \
               AND i.deleted_at IS NULL \
               AND i.security_level = ?3 \
               AND a.storage_mode = 'managed' \
               AND a.sha256 = ?1 \
               AND s.kind = 'url' \
               AND s.uri_or_path = ?2 \
             ORDER BY i.created_at DESC, i.id DESC \
             LIMIT 1",
        ),
        None => conn.prepare(
            "SELECT i.id AS item_id FROM items i \
             JOIN assets a ON a.item_id = i.id \
             JOIN sources s ON s.item_id = i.id \
             WHERE i.primary_type = 'image' \
               AND i.deleted_at IS NULL \
               AND i.security_level = ?2 \
               AND a.storage_mode = 'managed' \
               AND a.sha256 = ?1 \
               AND s.kind = 'file' \
               AND s.uri_or_path LIKE 'inline-image:%' \
               AND NOT EXISTS ( \
                   SELECT 1 FROM sources su WHERE su.item_id = i.id AND su.kind = 'url' \
               ) \
             ORDER BY i.created_at DESC, i.id DESC \
             LIMIT 1",
        ),
    }
    .map_err(|error| storage("failed to prepare managed image lookup", error))?;

    let mut rows = match source_url {
        Some(url) => statement.query(params![sha256, url, security]),
        None => statement.query(params![sha256, security]),
    }
    .map_err(|error| storage("failed to look up managed image by sha256", error))?;

    if let Some(row) = rows
        .next()
        .map_err(|error| storage("failed to read managed image lookup row", error))?
    {
        return Ok(Some(ItemId::parse(&text(row, "item_id")?, "items.id")?));
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// assets
// ---------------------------------------------------------------------------

/// Insert one asset row.
pub fn add_asset(tx: &Transaction<'_>, asset: &Asset) -> Result<()> {
    let size_bytes = i64::try_from(asset.size_bytes()).map_err(|_| {
        IwError::validation(
            "size_bytes",
            "size_bytes is too large to store as an integer",
        )
    })?;
    tx.execute(
        "INSERT INTO assets (id, item_id, storage_mode, object_key, original_name, mime_type,
                             size_bytes, sha256, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            asset.id().to_string(),
            asset.item_id().to_string(),
            asset.storage_mode().as_str(),
            asset.object_key(),
            asset.original_name(),
            asset.mime_type(),
            size_bytes,
            asset.sha256(),
            ts_to_micros(asset.created_at()),
        ],
    )
    .map_err(|error| storage("failed to insert asset", error))?;
    Ok(())
}

/// All assets of one item, oldest first.
pub fn assets_for_item(conn: &Connection, item_id: ItemId) -> Result<Vec<Asset>> {
    let sql = format!(
        "SELECT {ASSET_COLUMNS} FROM assets WHERE item_id = ?1 \
         ORDER BY created_at ASC, id ASC"
    );
    collect_rows(conn, &sql, [item_id.to_string()], row_to_asset)
}

/// Batch variant of [`assets_for_item`], keyed by item id.
pub fn assets_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, Vec<Asset>>> {
    let rows = load_for_ids(item_ids, |batch| {
        let sql = format!(
            "SELECT {ASSET_COLUMNS} FROM assets WHERE item_id IN ({}) \
             ORDER BY item_id, created_at ASC, id ASC",
            placeholders(batch.len())
        );
        collect_rows(conn, &sql, id_params(batch), row_to_asset)
    })?;
    Ok(group_assets(rows))
}

/// Load one asset by id.
pub fn asset_by_id(conn: &Connection, asset_id: AssetId) -> Result<Option<Asset>> {
    let sql = format!("SELECT {ASSET_COLUMNS} FROM assets WHERE id = ?1");
    query_optional(conn, &sql, [asset_id.to_string()], row_to_asset)
}

/// Remove all persisted asset rows of one item inside a write transaction.
///
/// Used when refreshing webpage captures so repeated fetches replace prior
/// snapshot/image asset rows instead of accumulating duplicates. Managed bytes
/// in `ObjectStore` remain content-addressed and untouched.
pub fn delete_assets_for_item(tx: &Transaction<'_>, item_id: ItemId) -> Result<usize> {
    let deleted = tx
        .execute(
            "DELETE FROM assets WHERE item_id = ?1",
            [item_id.to_string()],
        )
        .map_err(|error| storage("failed to delete item assets", error))?;
    Ok(deleted)
}

// ---------------------------------------------------------------------------
// documents
// ---------------------------------------------------------------------------

/// Insert one document row **and** its `documents_fts` mirror.
///
/// The legacy repository took the item title on every document insert because
/// the FTS row indexes it; `item_title` is that title. Both inserts belong to
/// the caller's transaction (`Db::write`), so a document is either searchable or
/// absent, never half-inserted. Chunk FTS rows are the index manager's
/// responsibility, not this function's.
pub fn add_document(tx: &Transaction<'_>, document: &Document, item_title: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO documents (id, item_id, revision, canonical_text, parser_id,
                                parser_version, content_hash, created_at, source_locator)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            document.id().to_string(),
            document.item_id().to_string(),
            i64::from(document.revision()),
            document.canonical_text(),
            document.parser_id(),
            document.parser_version(),
            document.content_hash(),
            ts_to_micros(document.created_at()),
            document.source_locator(),
        ],
    )
    .map_err(|error| storage("failed to insert document", error))?;
    tx.execute(
        "INSERT INTO documents_fts (document_id, item_id, title, body)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            document.id().to_string(),
            document.item_id().to_string(),
            item_title,
            document.canonical_text(),
        ],
    )
    .map_err(|error| storage("failed to index document", error))?;
    Ok(())
}

/// Documents of one item, newest revision first.
pub fn documents_for_item(conn: &Connection, item_id: ItemId) -> Result<Vec<Document>> {
    let sql = format!(
        "SELECT {DOCUMENT_COLUMNS} FROM documents WHERE item_id = ?1 ORDER BY revision DESC"
    );
    collect_rows(conn, &sql, [item_id.to_string()], row_to_document)
}

/// Batch variant of [`documents_for_item`], keyed by item id.
pub fn documents_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, Vec<Document>>> {
    let rows = load_for_ids(item_ids, |batch| {
        let sql = format!(
            "SELECT {DOCUMENT_COLUMNS} FROM documents WHERE item_id IN ({}) \
             ORDER BY item_id, revision DESC",
            placeholders(batch.len())
        );
        collect_rows(conn, &sql, id_params(batch), row_to_document)
    })?;
    Ok(group_documents(rows))
}

/// The document with the highest revision for one item, if any.
pub fn latest_document(conn: &Connection, item_id: ItemId) -> Result<Option<Document>> {
    let sql = format!(
        "SELECT {DOCUMENT_COLUMNS} FROM documents WHERE item_id = ?1 \
         ORDER BY revision DESC LIMIT 1"
    );
    query_optional(conn, &sql, [item_id.to_string()], row_to_document)
}

/// Load one document by id.
pub fn document_by_id(conn: &Connection, document_id: DocumentId) -> Result<Option<Document>> {
    let sql = format!("SELECT {DOCUMENT_COLUMNS} FROM documents WHERE id = ?1");
    query_optional(conn, &sql, [document_id.to_string()], row_to_document)
}

/// Find the newest document of `item_id` whose canonical text hashes to
/// `content_hash`.
///
/// This is the crash-recovery dedupe probe (plan §9.12): a parse job that was
/// interrupted after the document was committed can look up whether the same
/// text is already stored instead of inserting a second document row.
pub fn document_by_content_hash(
    conn: &Connection,
    item_id: ItemId,
    content_hash: &str,
) -> Result<Option<Document>> {
    let content_hash = content_hash.trim().to_ascii_lowercase();
    if content_hash.len() != 64 || !content_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(IwError::validation(
            "content_hash",
            "content_hash must be a 64-character SHA-256 hex digest",
        ));
    }
    let sql = format!(
        "SELECT {DOCUMENT_COLUMNS} FROM documents WHERE item_id = ?1 AND content_hash = ?2 \
         ORDER BY revision DESC LIMIT 1"
    );
    query_optional(
        conn,
        &sql,
        params![item_id.to_string(), content_hash],
        row_to_document,
    )
}

// ---------------------------------------------------------------------------
// revisions
// ---------------------------------------------------------------------------

/// Insert one revision marker.
pub fn add_revision(tx: &Transaction<'_>, revision: &Revision) -> Result<()> {
    let patch = encode_mapping(revision.patch(), "revision.patch")?;
    tx.execute(
        "INSERT INTO revisions (id, item_id, revision, patch_json, actor, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            revision.id().to_string(),
            revision.item_id().to_string(),
            i64::from(revision.revision()),
            patch,
            revision.actor().as_str(),
            ts_to_micros(revision.created_at()),
        ],
    )
    .map_err(|error| storage("failed to insert revision", error))?;
    Ok(())
}

/// Revision markers of one item, newest revision first.
pub fn revisions_for_item(conn: &Connection, item_id: ItemId) -> Result<Vec<Revision>> {
    let sql = format!(
        "SELECT {REVISION_COLUMNS} FROM revisions WHERE item_id = ?1 ORDER BY revision DESC"
    );
    collect_rows(conn, &sql, [item_id.to_string()], row_to_revision)
}

/// Batch variant of [`revisions_for_item`], keyed by item id.
pub fn revisions_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, Vec<Revision>>> {
    let rows = load_for_ids(item_ids, |batch| {
        let sql = format!(
            "SELECT {REVISION_COLUMNS} FROM revisions WHERE item_id IN ({}) \
             ORDER BY item_id, revision DESC",
            placeholders(batch.len())
        );
        collect_rows(conn, &sql, id_params(batch), row_to_revision)
    })?;
    Ok(group_revisions(rows))
}

// ---------------------------------------------------------------------------
// chunks
// ---------------------------------------------------------------------------

/// Insert a batch of chunks in order; returns how many rows were written.
///
/// The chunks must already be bound to an existing `index_generations` row and
/// document (foreign keys are enforced). A UNIQUE violation on
/// `(document_id, generation, ordinal)` aborts the batch and, because this runs
/// inside the caller's transaction, the whole transaction rolls back. The
/// `chunks_fts` mirror is the index layer's responsibility.
pub fn add_chunks(tx: &Transaction<'_>, chunks: &[DocumentChunk]) -> Result<usize> {
    if chunks.is_empty() {
        return Ok(0);
    }
    let mut statement = tx
        .prepare(
            "INSERT INTO chunks (id, document_id, item_id, revision, generation, ordinal,
                                 heading, content, content_hash, char_start, char_end,
                                 chunker_version, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )
        .map_err(|error| storage("failed to prepare the chunk insert", error))?;
    for chunk in chunks {
        statement
            .execute(params![
                chunk.id().to_string(),
                chunk.document_id().to_string(),
                chunk.item_id().to_string(),
                i64::from(chunk.revision()),
                chunk.generation(),
                i64::from(chunk.ordinal()),
                chunk.heading(),
                chunk.content(),
                chunk.content_hash(),
                i64::from(chunk.char_start()),
                i64::from(chunk.char_end()),
                chunk.chunker_version(),
                ts_to_micros(chunk.created_at()),
            ])
            .map_err(|error| storage("failed to insert chunk", error))?;
    }
    Ok(chunks.len())
}

/// Chunks of one document in one generation, ordered by `ordinal`.
pub fn chunks_for_document(
    conn: &Connection,
    document_id: DocumentId,
    generation: i64,
) -> Result<Vec<DocumentChunk>> {
    let sql = format!(
        "SELECT {CHUNK_COLUMNS} FROM chunks WHERE document_id = ?1 AND generation = ?2 \
         ORDER BY ordinal ASC"
    );
    collect_rows(
        conn,
        &sql,
        params![document_id.to_string(), generation],
        row_to_chunk,
    )
}

/// Delete the chunks of one document in one generation; returns the row count.
pub fn delete_chunks_for_document(
    tx: &Transaction<'_>,
    document_id: DocumentId,
    generation: i64,
) -> Result<usize> {
    let deleted = tx
        .execute(
            "DELETE FROM chunks WHERE document_id = ?1 AND generation = ?2",
            params![document_id.to_string(), generation],
        )
        .map_err(|error| storage("failed to delete document chunks", error))?;
    Ok(deleted)
}

/// Count every chunk in one generation.
pub fn count_chunks_for_generation(conn: &Connection, generation: i64) -> Result<u64> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM chunks WHERE generation = ?1",
            [generation],
            |row| row.get(0),
        )
        .map_err(|error| storage("failed to count chunks", error))?;
    count_to_u64(count)
}

/// Delete every chunk in one generation; returns the row count.
pub fn delete_chunks_for_generation(tx: &Transaction<'_>, generation: i64) -> Result<usize> {
    let deleted = tx
        .execute("DELETE FROM chunks WHERE generation = ?1", [generation])
        .map_err(|error| storage("failed to delete generation chunks", error))?;
    Ok(deleted)
}

// ---------------------------------------------------------------------------
// aggregates
// ---------------------------------------------------------------------------

/// An item with all of its related rows.
///
/// Call this from `Db::snapshot` so the item and its children come from one WAL
/// snapshot; a plain `Db::read` would let a concurrent commit change the child
/// tables between statements.
pub fn item_detail(
    conn: &Connection,
    item_id: ItemId,
    include_deleted: bool,
) -> Result<Option<ItemDetail>> {
    let Some(item) = get_item(conn, item_id, include_deleted)? else {
        return Ok(None);
    };
    Ok(Some(ItemDetail::new(
        item,
        sources_for_item(conn, item_id)?,
        assets_for_item(conn, item_id)?,
        documents_for_item(conn, item_id)?,
        revisions_for_item(conn, item_id)?,
    )))
}

/// Batch variant of [`item_detail`].
///
/// Missing and hidden items are skipped; results keep the [`items_by_ids`]
/// order (`created_at DESC, id DESC`). Child collections are read with the
/// batched `*_for_items` queries (no N+1).
pub fn item_details(
    conn: &Connection,
    item_ids: &[ItemId],
    include_deleted: bool,
) -> Result<Vec<ItemDetail>> {
    let items = items_by_ids(conn, item_ids, include_deleted)?;
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let found: Vec<ItemId> = items.iter().map(Item::id).collect();
    let mut sources = sources_for_items(conn, &found)?;
    let mut assets = assets_for_items(conn, &found)?;
    let mut documents = documents_for_items(conn, &found)?;
    let mut revisions = revisions_for_items(conn, &found)?;
    Ok(items
        .into_iter()
        .map(|item| {
            let item_id = item.id();
            ItemDetail::new(
                item,
                sources.remove(&item_id).unwrap_or_default(),
                assets.remove(&item_id).unwrap_or_default(),
                documents.remove(&item_id).unwrap_or_default(),
                revisions.remove(&item_id).unwrap_or_default(),
            )
        })
        .collect())
}

// ---------------------------------------------------------------------------
// row mapping
// ---------------------------------------------------------------------------

fn row_to_item(row: &Row<'_>) -> Result<Item> {
    let id = ItemId::parse(&text(row, "id")?, "item_id")?;
    let primary_type = ItemType::parse(&text(row, "primary_type")?, "primary_type")?;
    let security_level = SecurityLevel::parse(&text(row, "security_level")?, "security_level")?;
    let cloud_policy = CloudPolicy::parse(&text(row, "cloud_policy")?, "cloud_policy")?;
    let tags = decode_tags(&text(row, "tags_json")?)?;
    let format = opt_text(row, "format")?;
    Item::from_parts(
        id,
        &text(row, "title")?,
        primary_type,
        security_level,
        cloud_policy,
        unsigned(row, "current_revision")?,
        timestamp(row, "created_at")?,
        timestamp(row, "updated_at")?,
        opt_text(row, "summary")?.as_deref(),
        opt_timestamp(row, "deleted_at")?,
        opt_text(row, "category")?.as_deref(),
        &tags,
        format.as_deref(),
    )
}

fn row_to_source(row: &Row<'_>) -> Result<Source> {
    Source::from_parts(
        SourceId::parse(&text(row, "id")?, "source_id")?,
        ItemId::parse(&text(row, "item_id")?, "item_id")?,
        SourceKind::parse(&text(row, "kind")?, "kind")?,
        &text(row, "uri_or_path")?,
        timestamp(row, "captured_at")?,
        opt_text(row, "source_app")?.as_deref(),
        decode_mapping(&text(row, "metadata_json")?, "sources.metadata_json")?,
    )
}

fn row_to_asset(row: &Row<'_>) -> Result<Asset> {
    Asset::from_parts(
        AssetId::parse(&text(row, "id")?, "asset_id")?,
        ItemId::parse(&text(row, "item_id")?, "item_id")?,
        StorageMode::parse(&text(row, "storage_mode")?, "storage_mode")?,
        &text(row, "original_name")?,
        &text(row, "mime_type")?,
        size_bytes(row, "size_bytes")?,
        &text(row, "sha256")?,
        timestamp(row, "created_at")?,
        opt_text(row, "object_key")?.as_deref(),
    )
}

fn row_to_document(row: &Row<'_>) -> Result<Document> {
    Document::from_parts(
        DocumentId::parse(&text(row, "id")?, "document_id")?,
        ItemId::parse(&text(row, "item_id")?, "item_id")?,
        unsigned(row, "revision")?,
        &text(row, "canonical_text")?,
        &text(row, "parser_id")?,
        &text(row, "parser_version")?,
        &text(row, "content_hash")?,
        timestamp(row, "created_at")?,
        opt_text(row, "source_locator")?.as_deref(),
    )
}

fn row_to_revision(row: &Row<'_>) -> Result<Revision> {
    Revision::from_parts(
        RevisionId::parse(&text(row, "id")?, "revision_id")?,
        ItemId::parse(&text(row, "item_id")?, "item_id")?,
        unsigned(row, "revision")?,
        decode_mapping(&text(row, "patch_json")?, "revisions.patch_json")?,
        ActorKind::parse(&text(row, "actor")?, "actor")?,
        timestamp(row, "created_at")?,
    )
}

fn row_to_chunk(row: &Row<'_>) -> Result<DocumentChunk> {
    DocumentChunk::from_parts(
        ChunkId::parse(&text(row, "id")?, "chunk_id")?,
        DocumentId::parse(&text(row, "document_id")?, "document_id")?,
        ItemId::parse(&text(row, "item_id")?, "item_id")?,
        unsigned(row, "revision")?,
        integer(row, "generation")?,
        unsigned(row, "ordinal")?,
        &text(row, "content")?,
        &text(row, "content_hash")?,
        unsigned(row, "char_start")?,
        unsigned(row, "char_end")?,
        &text(row, "chunker_version")?,
        timestamp(row, "created_at")?,
        opt_text(row, "heading")?.as_deref(),
    )
}

fn row_to_item_link(row: &Row<'_>) -> Result<StoredItemLink> {
    Ok(StoredItemLink {
        parent_item_id: ItemId::parse(&text(row, "parent_item_id")?, "item_links.parent_item_id")?,
        child_item_id: ItemId::parse(&text(row, "child_item_id")?, "item_links.child_item_id")?,
        url: text(row, "url")?,
        ordinal: unsigned(row, "ordinal")?,
        created_at: timestamp(row, "created_at")?,
    })
}

// ---------------------------------------------------------------------------
// byte-level helpers
// ---------------------------------------------------------------------------

fn text(row: &Row<'_>, column: &str) -> Result<String> {
    row.get::<_, String>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn opt_text(row: &Row<'_>, column: &str) -> Result<Option<String>> {
    row.get::<_, Option<String>>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn integer(row: &Row<'_>, column: &str) -> Result<i64> {
    row.get::<_, i64>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn opt_integer(row: &Row<'_>, column: &str) -> Result<Option<i64>> {
    row.get::<_, Option<i64>>(column)
        .map_err(|error| storage(format!("failed to read {column}"), error))
}

fn unsigned(row: &Row<'_>, column: &str) -> Result<u32> {
    let raw = integer(row, column)?;
    u32::try_from(raw)
        .map_err(|_| IwError::storage(format!("stored {column} is out of range: {raw}")))
}

fn size_bytes(row: &Row<'_>, column: &str) -> Result<u64> {
    let raw = integer(row, column)?;
    u64::try_from(raw).map_err(|_| IwError::storage(format!("stored {column} is negative: {raw}")))
}

fn timestamp(row: &Row<'_>, column: &str) -> Result<DateTime<Utc>> {
    ts_from_micros(integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored {column} is not a valid timestamp")))
}

fn opt_timestamp(row: &Row<'_>, column: &str) -> Result<Option<DateTime<Utc>>> {
    ts_from_micros_opt(opt_integer(row, column)?)
        .map_err(|_| IwError::storage(format!("stored {column} is not a valid timestamp")))
}

fn count_to_u64(value: i64) -> Result<u64> {
    u64::try_from(value)
        .map_err(|_| IwError::storage(format!("stored row count is negative: {value}")))
}

// ---------------------------------------------------------------------------
// JSON helpers
// ---------------------------------------------------------------------------

fn encode_tags(tags: &[String]) -> Result<String> {
    serde_json::to_string(tags)
        .map_err(|error| IwError::storage(format!("failed to encode item tags: {error}")))
}

fn decode_tags(raw: &str) -> Result<Vec<String>> {
    serde_json::from_str::<Vec<String>>(raw).map_err(|_| {
        IwError::storage("stored items.tags_json is not a JSON array of strings")
            .with_detail("field", "items.tags_json")
    })
}

fn encode_mapping(value: &JsonMap, field: &str) -> Result<String> {
    serde_json::to_string(value)
        .map_err(|error| IwError::storage(format!("failed to encode {field}: {error}")))
}

fn decode_mapping(raw: &str, field: &str) -> Result<Map<String, Value>> {
    serde_json::from_str::<Map<String, Value>>(raw)
        .map_err(|_| IwError::storage(format!("stored {field} is not a JSON object")))
}

// ---------------------------------------------------------------------------
// query helpers
// ---------------------------------------------------------------------------

/// Run a query and map zero or one row.
fn query_optional<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    mapper: impl FnOnce(&Row<'_>) -> Result<T>,
) -> Result<Option<T>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage("failed to prepare a query", error))?;
    let mut rows = statement
        .query(params)
        .map_err(|error| storage("failed to run a query", error))?;
    match rows
        .next()
        .map_err(|error| storage("failed to read a query row", error))?
    {
        Some(row) => Ok(Some(mapper(row)?)),
        None => Ok(None),
    }
}

/// One parent-note to child-webpage link row persisted in `item_links`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredItemLink {
    pub parent_item_id: ItemId,
    pub child_item_id: ItemId,
    pub url: String,
    pub ordinal: u32,
    pub created_at: DateTime<Utc>,
}

/// The newest active webpage item matching `url` and `security_level`.
///
/// Secret-level items are strictly isolated from non-secret notes so automatic
/// text link extraction never leaks or cross-links vault material.
pub fn find_active_webpage_by_url(
    conn: &Connection,
    url: &str,
    security_level: SecurityLevel,
) -> Result<Option<Item>> {
    let sql = format!(
        "SELECT {ITEM_COLUMNS} FROM items \
         WHERE deleted_at IS NULL \
           AND primary_type = 'webpage' \
           AND security_level = ?1 \
           AND EXISTS ( \
               SELECT 1 FROM sources s \
               WHERE s.item_id = items.id AND s.kind = 'url' AND s.uri_or_path = ?2 \
           ) \
         ORDER BY created_at DESC, id DESC \
         LIMIT 1"
    );
    query_optional(
        conn,
        &sql,
        params![security_level.as_str(), url],
        row_to_item,
    )
}

/// Promote an inline note item to a `webpage` item in place when manual
/// re-analysis detects that its sole content is a single HTTP(S) URL.
///
/// Clears derived metadata (`summary`, `category`, `tags_json`), clears any
/// child rows in `item_links`, and replaces prior `sources` with the
/// normalized `SourceKind::Url` record while leaving `current_revision` and
/// `created_at` untouched until the ensuing `fetch_webpage` commits a new revision.
pub fn promote_item_to_webpage(
    tx: &Transaction<'_>,
    item_id: ItemId,
    title: &str,
    url_source: &Source,
    now: DateTime<Utc>,
) -> Result<bool> {
    let cleaned_title = normalize_title(title)?;
    let changed = tx
        .execute(
            "UPDATE items
             SET primary_type = 'webpage',
                 format = 'html',
                 title = ?1,
                 summary = NULL,
                 category = NULL,
                 tags_json = '[]',
                 updated_at = MAX(created_at, ?2)
             WHERE id = ?3 AND deleted_at IS NULL",
            params![cleaned_title, ts_to_micros(now), item_id.to_string()],
        )
        .map_err(|error| storage("failed to promote item to webpage", error))?;
    if changed == 0 {
        return Ok(false);
    }

    tx.execute(
        "DELETE FROM sources WHERE item_id = ?1",
        params![item_id.to_string()],
    )
    .map_err(|error| storage("failed to clear existing sources on promote", error))?;
    add_source(tx, url_source)?;
    replace_item_links(tx, item_id, &[], now)?;
    Ok(true)
}

/// Replace all child webpage links for `parent_item_id` atomically inside `tx`.
pub fn replace_item_links(
    tx: &Transaction<'_>,
    parent_item_id: ItemId,
    links: &[(ItemId, &str)],
    now: DateTime<Utc>,
) -> Result<()> {
    tx.execute(
        "DELETE FROM item_links WHERE parent_item_id = ?1",
        params![parent_item_id.to_string()],
    )
    .map_err(|error| storage("failed to clear existing item_links", error))?;

    if links.is_empty() {
        return Ok(());
    }

    let created_at = ts_to_micros(now);
    let mut statement = tx
        .prepare(
            "INSERT INTO item_links (id, parent_item_id, child_item_id, url, ordinal, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .map_err(|error| storage("failed to prepare item_links insert", error))?;
    let parent_text = parent_item_id.to_string();
    for (ordinal, (child_item_id, url)) in links.iter().enumerate() {
        let ordinal_i64 = i64::try_from(ordinal)
            .map_err(|_| IwError::validation("ordinal", "link ordinal exceeds range"))?;
        statement
            .execute(params![
                Uuid::now_v7().to_string(),
                parent_text,
                child_item_id.to_string(),
                *url,
                ordinal_i64,
                created_at,
            ])
            .map_err(|error| storage("failed to insert item_links row", error))?;
    }
    Ok(())
}

/// Batch load persisted child webpage links grouped by `parent_item_id`.
///
/// Links for each parent keep ascending `ordinal` order (first-seen URL order).
pub fn item_links_for_parents(
    conn: &Connection,
    parent_ids: &[ItemId],
) -> Result<HashMap<ItemId, Vec<StoredItemLink>>> {
    let rows = load_for_ids(parent_ids, |batch| {
        let sql = format!(
            "SELECT parent_item_id, child_item_id, url, ordinal, created_at \
             FROM item_links \
             WHERE parent_item_id IN ({}) \
             ORDER BY parent_item_id, ordinal ASC",
            placeholders(batch.len())
        );
        collect_rows(conn, &sql, id_params(batch), row_to_item_link)
    })?;
    let mut grouped: HashMap<ItemId, Vec<StoredItemLink>> = HashMap::new();
    for row in rows {
        grouped.entry(row.parent_item_id).or_default().push(row);
    }
    Ok(grouped)
}

/// Batch load items alongside their newest document (if parsed/fetched), keyed by item id.
pub fn items_with_documents(
    conn: &Connection,
    ids: &[ItemId],
    include_deleted: bool,
) -> Result<(Vec<Item>, HashMap<ItemId, Document>)> {
    let items = items_by_ids(conn, ids, include_deleted)?;
    if items.is_empty() {
        return Ok((items, HashMap::new()));
    }
    let found: Vec<ItemId> = items.iter().map(Item::id).collect();
    let docs = load_for_ids(&found, |batch| {
        let sql = format!(
            "SELECT {DOCUMENT_COLUMNS} FROM documents \
             WHERE item_id IN ({}) \
               AND revision = ( \
                   SELECT MAX(d2.revision) FROM documents d2 WHERE d2.item_id = documents.item_id \
               )",
            placeholders(batch.len())
        );
        collect_rows(conn, &sql, id_params(batch), row_to_document)
    })?;
    let mut latest = HashMap::with_capacity(docs.len());
    for doc in docs {
        latest.insert(doc.item_id(), doc);
    }
    Ok((items, latest))
}

/// Run a query and map every row.
fn collect_rows<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    mapper: impl Fn(&Row<'_>) -> Result<T>,
) -> Result<Vec<T>> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| storage("failed to prepare a query", error))?;
    let mut rows = statement
        .query(params)
        .map_err(|error| storage("failed to run a query", error))?;
    let mut mapped = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage("failed to read a query row", error))?
    {
        mapped.push(mapper(row)?);
    }
    Ok(mapped)
}

fn where_clause(clauses: &[&str]) -> String {
    if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    }
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}

fn id_params(batch: &[ItemId]) -> impl rusqlite::Params {
    let values: Vec<SqlValue> = batch
        .iter()
        .map(|id| SqlValue::Text(id.to_string()))
        .collect();
    params_from_iter(values)
}

/// Deduplicate ids and run `load_batch` once per [`ID_BATCH`] ids, concatenating
/// the results in input order.
fn load_for_ids<T>(
    ids: &[ItemId],
    mut load_batch: impl FnMut(&[ItemId]) -> Result<Vec<T>>,
) -> Result<Vec<T>> {
    let unique = unique_ids(ids);
    let mut rows = Vec::new();
    for batch in unique.chunks(ID_BATCH) {
        rows.extend(load_batch(batch)?);
    }
    Ok(rows)
}

fn unique_ids(ids: &[ItemId]) -> Vec<ItemId> {
    let mut seen = HashSet::with_capacity(ids.len());
    ids.iter()
        .copied()
        .filter(|item_id| seen.insert(*item_id))
        .collect()
}

fn group_sources(rows: Vec<Source>) -> HashMap<ItemId, Vec<Source>> {
    let mut grouped: HashMap<ItemId, Vec<Source>> = HashMap::new();
    for row in rows {
        grouped.entry(row.item_id()).or_default().push(row);
    }
    grouped
}

fn group_assets(rows: Vec<Asset>) -> HashMap<ItemId, Vec<Asset>> {
    let mut grouped: HashMap<ItemId, Vec<Asset>> = HashMap::new();
    for row in rows {
        grouped.entry(row.item_id()).or_default().push(row);
    }
    grouped
}

fn group_documents(rows: Vec<Document>) -> HashMap<ItemId, Vec<Document>> {
    let mut grouped: HashMap<ItemId, Vec<Document>> = HashMap::new();
    for row in rows {
        grouped.entry(row.item_id()).or_default().push(row);
    }
    grouped
}

fn group_revisions(rows: Vec<Revision>) -> HashMap<ItemId, Vec<Revision>> {
    let mut grouped: HashMap<ItemId, Vec<Revision>> = HashMap::new();
    for row in rows {
        grouped.entry(row.item_id()).or_default().push(row);
    }
    grouped
}

/// Map one `rusqlite` failure to a storage error without leaking local paths.
fn storage(context: impl std::fmt::Display, error: rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}
