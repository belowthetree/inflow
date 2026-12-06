//! Search-First left-drawer history persistence (`search_history` table, schema v7).
//!
//! Records user-committed searches (`agent` submissions and `instant_click`
//! result opens). Completely decoupled from `memory_events` privacy toggles:
//! users can inspect, filter, pin, delete or clear their search history at any
//! time. Secrets are never written here.

use chrono::{DateTime, Utc};
use iw_domain::ids::ItemId;
use iw_domain::{ErrorCode, IwError, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{storage_error, ts_from_micros, ts_to_micros};

/// Maximum normalized query length persisted in `search_history` (Unicode scalar values).
pub const MAX_HISTORY_QUERY_CHARS: usize = 2_000;
/// Default page size for `list_page`.
pub const DEFAULT_SEARCH_HISTORY_LIMIT: u32 = 50;
/// Maximum page size accepted by `list_page`.
pub const MAX_SEARCH_HISTORY_LIMIT: u32 = 100;
/// Sliding window within which identical committed searches merge in place (10 minutes).
///
/// The window spans `agent` and `instant_click` rows alike: one user turn must
/// only ever occupy one history entry.
const HISTORY_DEDUP_WINDOW_MICROS: i64 = 10 * 60 * 1_000_000;

/// Closed discriminator for search history rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchHistoryKind {
    Agent,
    InstantClick,
}

impl SearchHistoryKind {
    /// Stored wire string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::InstantClick => "instant_click",
        }
    }

    /// Parse stored/wire string.
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "agent" => Ok(Self::Agent),
            "instant_click" => Ok(Self::InstantClick),
            _ => Err(IwError::validation(
                "kind",
                "kind must be 'agent' or 'instant_click'",
            )),
        }
    }
}

/// Optional search filters persisted alongside a search history entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHistoryFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_before: Option<String>,
}

/// One persisted search history record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHistoryRecord {
    pub id: String,
    pub query: String,
    pub kind: SearchHistoryKind,
    pub search_mode: String,
    pub filters: SearchHistoryFilters,
    pub session_id: Option<String>,
    pub clicked_item_id: Option<String>,
    pub result_count: u64,
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One page of search history records plus exact total matching count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHistoryPage {
    pub entries: Vec<SearchHistoryRecord>,
    pub total: u64,
}

/// Parameters for recording a user-initiated `instant_click` search.
#[derive(Debug, Clone)]
pub struct RecordInstantClickParams<'a> {
    pub query: &'a str,
    pub search_mode: &'a str,
    pub filters: &'a SearchHistoryFilters,
    pub clicked_item_id: Option<&'a str>,
    pub result_count: u64,
}

/// Normalize and validate a search query string.
pub fn normalize_query(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IwError::validation("query", "query must not be empty"));
    }
    if trimmed.chars().count() > MAX_HISTORY_QUERY_CHARS {
        return Err(IwError::validation(
            "query",
            format!("query must be at most {MAX_HISTORY_QUERY_CHARS} characters"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Validate a search mode (`hybrid`, `fts` or `vector`).
pub fn normalize_search_mode(raw: &str) -> Result<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "hybrid" => Ok("hybrid"),
        "fts" => Ok("fts"),
        "vector" => Ok("vector"),
        _ => Err(IwError::validation(
            "search_mode",
            "search_mode must be one of: hybrid, fts, vector",
        )),
    }
}

fn normalize_history_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let parsed = Uuid::parse_str(trimmed)
        .map_err(|_| IwError::validation("id", "id must be a canonical UUID"))?;
    Ok(parsed.hyphenated().to_string())
}

fn encode_filters(filters: &SearchHistoryFilters) -> Result<String> {
    serde_json::to_string(filters)
        .map_err(|error| IwError::internal(format!("failed to encode search filters: {error}")))
}

fn decode_filters(raw: &str) -> Result<SearchHistoryFilters> {
    serde_json::from_str(raw).map_err(|error| {
        IwError::storage("stored search_history filters_json is corrupt")
            .with_detail("reason", error.to_string())
    })
}

fn history_not_found(id: &str) -> IwError {
    IwError::new(ErrorCode::ItemNotFound, "search history entry not found")
        .with_detail("history_id", id)
}

const HISTORY_COLUMNS: &str = "id, query, kind, search_mode, filters_json, session_id, \
    clicked_item_id, result_count, pinned, created_at, updated_at";

fn map_row(row: &Row<'_>) -> rusqlite::Result<RawHistoryRow> {
    Ok(RawHistoryRow {
        id: row.get(0)?,
        query: row.get(1)?,
        kind: row.get(2)?,
        search_mode: row.get(3)?,
        filters_json: row.get(4)?,
        session_id: row.get(5)?,
        clicked_item_id: row.get(6)?,
        result_count: row.get(7)?,
        pinned: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

struct RawHistoryRow {
    id: String,
    query: String,
    kind: String,
    search_mode: String,
    filters_json: String,
    session_id: Option<String>,
    clicked_item_id: Option<String>,
    result_count: i64,
    pinned: i64,
    created_at: i64,
    updated_at: i64,
}

impl RawHistoryRow {
    fn into_record(self) -> Result<SearchHistoryRecord> {
        Ok(SearchHistoryRecord {
            id: self.id,
            query: self.query,
            kind: SearchHistoryKind::parse(&self.kind)?,
            search_mode: self.search_mode,
            filters: decode_filters(&self.filters_json)?,
            session_id: self.session_id,
            clicked_item_id: self.clicked_item_id,
            result_count: u64::try_from(self.result_count)
                .map_err(|_| IwError::storage("negative search_history result_count"))?,
            pinned: self.pinned != 0,
            created_at: ts_from_micros(self.created_at)?,
            updated_at: ts_from_micros(self.updated_at)?,
        })
    }
}

/// Record an `instant_click` search history entry, merging in place when an
/// identical query+mode+filters history row was updated within the 10-minute
/// dedup window.
///
/// The lookup spans both `agent` and `instant_click` rows so a result click
/// inside an active Agent turn folds into that turn's history instead of
/// creating a duplicate: a matched `agent` row keeps its kind, session and
/// pinned state, while the click refreshes `clicked_item_id` (a new value wins,
/// `None` keeps the previous one), `result_count` and `updated_at`.
pub fn record_instant_click(
    tx: &Transaction<'_>,
    input: &RecordInstantClickParams<'_>,
    now: DateTime<Utc>,
) -> Result<SearchHistoryRecord> {
    let query = normalize_query(input.query)?;
    let search_mode = normalize_search_mode(input.search_mode)?;
    let filters_json = encode_filters(input.filters)?;
    let clicked_item_id = match input.clicked_item_id {
        Some(raw) if !raw.trim().is_empty() => {
            let id = ItemId::parse(raw, "clicked_item_id")?;
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM items WHERE id = ?1 AND deleted_at IS NULL",
                    [id.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| storage_error("failed to verify clicked item", &error))?;
            exists
        }
        _ => None,
    };

    let stamp = ts_to_micros(now);
    let result_count = i64::try_from(input.result_count).unwrap_or(i64::MAX);
    let cutoff = stamp.saturating_sub(HISTORY_DEDUP_WINDOW_MICROS);

    let existing_id = recent_history_id(
        tx,
        RecentKinds::AnyCommitted,
        &query,
        search_mode,
        &filters_json,
        cutoff,
    )?;

    let id = if let Some(id) = existing_id {
        tx.execute(
            "UPDATE search_history
             SET clicked_item_id = COALESCE(?1, clicked_item_id),
                 result_count = ?2,
                 updated_at = ?3
             WHERE id = ?4",
            params![clicked_item_id, result_count, stamp, id],
        )
        .map_err(|error| storage_error("failed to update search history", &error))?;
        id
    } else {
        let id = Uuid::now_v7().to_string();
        tx.execute(
            "INSERT INTO search_history (
                id, query, kind, search_mode, filters_json, session_id,
                clicked_item_id, result_count, pinned, created_at, updated_at
             ) VALUES (?1, ?2, 'instant_click', ?3, ?4, NULL, ?5, ?6, 0, ?7, ?7)",
            params![
                id,
                query,
                search_mode,
                filters_json,
                clicked_item_id,
                result_count,
                stamp,
            ],
        )
        .map_err(|error| storage_error("failed to insert search history", &error))?;
        id
    };

    get_entry_in_tx(tx, &id)
}

/// Upsert the `search_history` entry linked to an Agent `session_id`.
///
/// The first turn creates the `kind = 'agent'` row (using the trimmed query);
/// subsequent follow-up turns in the same session keep the original
/// title/query, mode, filters and pinned flag while bumping `updated_at` and a
/// non-zero `result_count`.
///
/// When the session has no row yet, the newest matching `instant_click` row
/// inside the same 10-minute window (identical normalized query, mode and
/// filters) is adopted instead of inserting a duplicate: its id, `created_at`,
/// pinned flag and clicked item are kept, while `kind` becomes `agent`,
/// `session_id` binds to this session and `updated_at` moves to `now`. Only one
/// such row is adopted and another Agent session's row is never adopted or
/// rebound.
pub fn upsert_agent_search(
    tx: &Transaction<'_>,
    session_id: &str,
    query: &str,
    search_mode: &str,
    filters: &SearchHistoryFilters,
    result_count: u64,
    now: DateTime<Utc>,
) -> Result<SearchHistoryRecord> {
    let query = normalize_query(query)?;
    let search_mode = normalize_search_mode(search_mode)?;
    let filters_json = encode_filters(filters)?;
    let stamp = ts_to_micros(now);
    let result_count = i64::try_from(result_count).unwrap_or(i64::MAX);

    let existing_id: Option<String> = tx
        .query_row(
            "SELECT id FROM search_history
             WHERE kind = 'agent' AND session_id = ?1
             LIMIT 1",
            [session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to check search history session", &error))?;

    let id = if let Some(id) = existing_id {
        touch_agent_history(tx, &id, result_count, stamp)?;
        id
    } else {
        let cutoff = stamp.saturating_sub(HISTORY_DEDUP_WINDOW_MICROS);
        let adoptable = recent_history_id(
            tx,
            RecentKinds::InstantClickOnly,
            &query,
            search_mode,
            &filters_json,
            cutoff,
        )?;
        match adoptable {
            Some(id) => adopt_instant_history(tx, &id, session_id, result_count, stamp)?,
            None => insert_agent_history(
                tx,
                &query,
                search_mode,
                &filters_json,
                session_id,
                result_count,
                stamp,
            )?,
        }
    };

    get_entry_in_tx(tx, &id)
}

/// Read one page of search history ordered by `pinned DESC, updated_at DESC, id DESC`.
pub fn list_page(
    conn: &Connection,
    query_filter: Option<&str>,
    limit: u32,
    offset: u32,
) -> Result<SearchHistoryPage> {
    if !(1..=MAX_SEARCH_HISTORY_LIMIT).contains(&limit) {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {MAX_SEARCH_HISTORY_LIMIT}"),
        )
        .with_detail("max", MAX_SEARCH_HISTORY_LIMIT));
    }
    let filter = query_filter.map(str::trim).filter(|value| !value.is_empty());
    let mut entries = Vec::new();
    let total: i64 = if let Some(filter_text) = filter {
        let escaped = escape_like(filter_text);
        let pattern = format!("%{escaped}%");
        let mut statement = conn
            .prepare(&format!(
                "SELECT {HISTORY_COLUMNS} FROM search_history
                 WHERE lower(query) LIKE lower(?1) ESCAPE '\\'
                 ORDER BY pinned DESC, updated_at DESC, id DESC
                 LIMIT ?2 OFFSET ?3"
            ))
            .map_err(|error| storage_error("failed to prepare filtered search history", &error))?;
        let rows = statement
            .query_map(
                params![pattern, i64::from(limit), i64::from(offset)],
                map_row,
            )
            .map_err(|error| storage_error("failed to query filtered search history", &error))?;
        for row in rows {
            entries.push(
                row.map_err(|error| storage_error("failed to read search history row", &error))?
                    .into_record()?,
            );
        }
        conn.query_row(
            "SELECT COUNT(*) FROM search_history WHERE lower(query) LIKE lower(?1) ESCAPE '\\'",
            [pattern],
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to count filtered search history", &error))?
    } else {
        let mut statement = conn
            .prepare(&format!(
                "SELECT {HISTORY_COLUMNS} FROM search_history
                 ORDER BY pinned DESC, updated_at DESC, id DESC
                 LIMIT ?1 OFFSET ?2"
            ))
            .map_err(|error| storage_error("failed to prepare search history query", &error))?;
        let rows = statement
            .query_map(params![i64::from(limit), i64::from(offset)], map_row)
            .map_err(|error| storage_error("failed to query search history", &error))?;
        for row in rows {
            entries.push(
                row.map_err(|error| storage_error("failed to read search history row", &error))?
                    .into_record()?,
            );
        }
        conn.query_row("SELECT COUNT(*) FROM search_history", [], |row| row.get(0))
            .map_err(|error| storage_error("failed to count search history", &error))?
    };

    Ok(SearchHistoryPage {
        entries,
        total: u64::try_from(total)
            .map_err(|_| IwError::storage("negative search_history count"))?,
    })
}

/// Pin or unpin one search history entry.
pub fn set_pinned(
    tx: &Transaction<'_>,
    id: &str,
    pinned: bool,
) -> Result<SearchHistoryRecord> {
    let id = normalize_history_id(id)?;
    let updated = tx
        .execute(
            "UPDATE search_history SET pinned = ?1 WHERE id = ?2",
            params![i64::from(pinned), id],
        )
        .map_err(|error| storage_error("failed to update search history pin state", &error))?;
    if updated == 0 {
        return Err(history_not_found(&id));
    }
    get_entry_in_tx(tx, &id)
}

/// Delete one search history entry and its exclusively-owned `agent_sessions` row.
///
/// Never deletes items, secrets or persistent memory events.
pub fn delete_entry(tx: &Transaction<'_>, id: &str) -> Result<String> {
    let id = normalize_history_id(id)?;
    let session_id: Option<Option<String>> = tx
        .query_row(
            "SELECT session_id FROM search_history WHERE id = ?1",
            [&id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to read search history before delete", &error))?;
    let Some(session_id) = session_id else {
        return Err(history_not_found(&id));
    };

    tx.execute("DELETE FROM search_history WHERE id = ?1", [&id])
        .map_err(|error| storage_error("failed to delete search history entry", &error))?;

    if let Some(session_id) = session_id {
        let remaining_refs: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM search_history WHERE session_id = ?1",
                [&session_id],
                |row| row.get(0),
            )
            .map_err(|error| storage_error("failed to check session references", &error))?;
        if remaining_refs == 0 {
            tx.execute(
                "DELETE FROM agent_sessions WHERE session_id = ?1",
                [&session_id],
            )
            .map_err(|error| storage_error("failed to delete orphaned agent session", &error))?;
        }
    }
    Ok(id)
}

/// Clear search history rows (all rows if `include_pinned`, else unpinned rows only)
/// and clean up orphaned `agent_sessions` owned by those rows.
pub fn clear_entries(tx: &Transaction<'_>, include_pinned: bool) -> Result<u64> {
    let sessions_sql = if include_pinned {
        "SELECT DISTINCT session_id FROM search_history WHERE session_id IS NOT NULL"
    } else {
        "SELECT DISTINCT session_id FROM search_history WHERE pinned = 0 AND session_id IS NOT NULL"
    };
    let mut statement = tx
        .prepare(sessions_sql)
        .map_err(|error| storage_error("failed to collect sessions to clear", &error))?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| storage_error("failed to read sessions to clear", &error))?;
    let mut session_ids = Vec::new();
    for row in rows {
        session_ids
            .push(row.map_err(|error| storage_error("failed to read session id", &error))?);
    }
    drop(statement);

    let delete_sql = if include_pinned {
        "DELETE FROM search_history"
    } else {
        "DELETE FROM search_history WHERE pinned = 0"
    };
    let cleared = tx
        .execute(delete_sql, [])
        .map_err(|error| storage_error("failed to clear search history", &error))?;

    for session_id in session_ids {
        let remaining: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM search_history WHERE session_id = ?1",
                [&session_id],
                |row| row.get(0),
            )
            .map_err(|error| storage_error("failed to check session references", &error))?;
        if remaining == 0 {
            tx.execute(
                "DELETE FROM agent_sessions WHERE session_id = ?1",
                [&session_id],
            )
            .map_err(|error| storage_error("failed to delete cleared agent session", &error))?;
        }
    }

    Ok(u64::try_from(cleared).unwrap_or(0))
}

/// Which committed history kinds a recent-row lookup may match.
#[derive(Debug, Clone, Copy)]
enum RecentKinds {
    /// Newest `agent` or `instant_click` row: a result click folds into it.
    AnyCommitted,
    /// Newest `instant_click` row only: an Agent turn may adopt a click row,
    /// never another session's Agent row.
    InstantClickOnly,
}

impl RecentKinds {
    /// Static `kind` predicate; never contains user input.
    const fn predicate(self) -> &'static str {
        match self {
            Self::AnyCommitted => "kind IN ('agent', 'instant_click')",
            Self::InstantClickOnly => "kind = 'instant_click'",
        }
    }
}

/// Id of the most recently updated history row matching the normalized
/// query/mode/filters inside the sliding dedup window.
fn recent_history_id(
    tx: &Transaction<'_>,
    kinds: RecentKinds,
    query: &str,
    search_mode: &str,
    filters_json: &str,
    cutoff: i64,
) -> Result<Option<String>> {
    tx.query_row(
        &format!(
            "SELECT id FROM search_history
             WHERE {}
               AND query = ?1
               AND search_mode = ?2
               AND filters_json = ?3
               AND updated_at >= ?4
             ORDER BY updated_at DESC, created_at DESC, id DESC
             LIMIT 1",
            kinds.predicate()
        ),
        params![query, search_mode, filters_json, cutoff],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| storage_error("failed to look up recent search history", &error))
}

/// Keep a session's original query/mode/filters/pinned row and refresh recency.
fn touch_agent_history(
    tx: &Transaction<'_>,
    id: &str,
    result_count: i64,
    stamp: i64,
) -> Result<()> {
    tx.execute(
        "UPDATE search_history
         SET updated_at = ?1,
             result_count = CASE WHEN ?2 > 0 THEN ?2 ELSE result_count END
         WHERE id = ?3",
        params![stamp, result_count, id],
    )
    .map_err(|error| storage_error("failed to touch agent search history", &error))?;
    Ok(())
}

/// Bind one recent `instant_click` row to a new Agent session.
///
/// The row keeps its id, `created_at`, pinned flag and clicked item; only
/// `kind`, `session_id`, `updated_at` and a non-zero result count change.
fn adopt_instant_history(
    tx: &Transaction<'_>,
    id: &str,
    session_id: &str,
    result_count: i64,
    stamp: i64,
) -> Result<String> {
    let adopted = tx
        .execute(
            "UPDATE search_history
             SET kind = 'agent',
                 session_id = ?1,
                 updated_at = ?2,
                 result_count = CASE WHEN ?3 > 0 THEN ?3 ELSE result_count END
             WHERE id = ?4 AND kind = 'instant_click'",
            params![session_id, stamp, result_count, id],
        )
        .map_err(|error| storage_error("failed to adopt instant_click search history", &error))?;
    if adopted != 1 {
        return Err(
            IwError::storage("instant_click search history changed while adopting")
                .with_detail("history_id", id),
        );
    }
    Ok(id.to_owned())
}

/// Insert the first history row owned by an Agent session.
fn insert_agent_history(
    tx: &Transaction<'_>,
    query: &str,
    search_mode: &str,
    filters_json: &str,
    session_id: &str,
    result_count: i64,
    stamp: i64,
) -> Result<String> {
    let id = Uuid::now_v7().to_string();
    tx.execute(
        "INSERT INTO search_history (
            id, query, kind, search_mode, filters_json, session_id,
            clicked_item_id, result_count, pinned, created_at, updated_at
         ) VALUES (?1, ?2, 'agent', ?3, ?4, ?5, NULL, ?6, 0, ?7, ?7)",
        params![
            id,
            query,
            search_mode,
            filters_json,
            session_id,
            result_count,
            stamp,
        ],
    )
    .map_err(|error| storage_error("failed to insert agent search history", &error))?;
    Ok(id)
}

fn get_entry_in_tx(tx: &Transaction<'_>, id: &str) -> Result<SearchHistoryRecord> {
    let row = tx
        .query_row(
            &format!("SELECT {HISTORY_COLUMNS} FROM search_history WHERE id = ?1"),
            [id],
            map_row,
        )
        .map_err(|error| storage_error("failed to read search history entry", &error))?;
    row.into_record()
}

fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped
}
