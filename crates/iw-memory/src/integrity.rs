//! Recorded physical-availability checks behind `source_persisted`.
//!
//! The completeness metric must never probe a reference path or hash a large
//! object while a user is looking at a dashboard. A bounded background
//! `memory_verify` task is the only writer of `memory_integrity_checks`; every
//! reader (completeness, snapshots, `memory_status`) only looks at the latest
//! observation. "Never checked" and "checked too long ago" are therefore normal,
//! first-class answers (`unknown` + `freshness=never|stale_check`), not errors.
//!
//! This module is a thin persistence layer: it validates and stores one
//! observation per call and returns the newest observation per item. It never
//! touches `items`/`assets` content and never reads the filesystem.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Transaction};
use serde_json::json;
use uuid::Uuid;

use iw_domain::{IwError, Result};
use iw_storage::db::{ts_from_micros, ts_to_micros};

use crate::outbox::storage_error;
use crate::timezones::truncate_micros;

/// The only persisted result values (mirrors the table CHECK constraint).
pub const CHECK_RESULTS: [&str; 4] = ["ok", "missing", "hash_mismatch", "error"];

// Keep every `IN (...)` list far below SQLite's bound-variable limit so a large
// library is queried in a few deterministic batches instead of failing.
const MAX_ITEMS_PER_QUERY: usize = 900;

/// The newest recorded physical-availability observation of one item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestCheck {
    /// Asset the observation belongs to, when it was asset-scoped.
    pub asset_id: Option<String>,
    /// One of [`CHECK_RESULTS`].
    pub result: String,
    /// When the bytes/path were actually observed; `None` when the stored
    /// timestamp is unreadable (callers must treat that as "never checked").
    pub checked_at: Option<DateTime<Utc>>,
}

/// Persist one physical-availability observation and return its id.
///
/// `asset_id` may be `None` for an item-level observation (for example a
/// reference path that is not backed by an asset row); when it is given the
/// asset must belong to `item_id` so a check can never be attributed to the
/// wrong item. `checked_at` is when the bytes/path were actually observed;
/// `now` is when the row is written (defaults to the current time).
///
/// # Errors
///
/// `validation_error` for invalid ids, an unknown result or an asset that does
/// not belong to the item; `storage_error` when SQLite reports a failure.
pub fn record_check(
    tx: &Transaction<'_>,
    item_id: &str,
    asset_id: Option<&str>,
    result: &str,
    checked_at: DateTime<Utc>,
    now: Option<DateTime<Utc>>,
) -> Result<String> {
    let canonical_item = canonical_id(item_id, "item_id")?;
    let canonical_asset = match asset_id {
        Some(value) => Some(canonical_id(value, "asset_id")?),
        None => None,
    };
    if !CHECK_RESULTS.contains(&result) {
        return Err(IwError::validation(
            "result",
            format!("result must be one of: {}", CHECK_RESULTS.join(", ")),
        )
        .with_detail("allowed", json!(CHECK_RESULTS)));
    }
    if let Some(asset) = &canonical_asset {
        let owner: Option<String> = tx
            .query_row(
                "SELECT item_id FROM assets WHERE id = ?1",
                [asset.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| storage_error("failed to validate the integrity asset", &error))?;
        if owner.as_deref() != Some(canonical_item.as_str()) {
            return Err(
                IwError::validation("asset_id", "asset does not belong to the item")
                    .with_detail("item_id", canonical_item),
            );
        }
    }
    let check_id = Uuid::now_v7().to_string();
    let created = now.map_or_else(|| truncate_micros(Utc::now()), truncate_micros);
    tx.execute(
        "INSERT INTO memory_integrity_checks(\
         id, item_id, asset_id, result, checked_at, created_at\
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            check_id,
            canonical_item,
            canonical_asset,
            result,
            ts_to_micros(truncate_micros(checked_at)),
            ts_to_micros(created),
        ],
    )
    .map_err(|error| storage_error("failed to record the integrity check", &error))?;
    Ok(check_id)
}

/// Return the newest recorded check per item.
///
/// Items without any observation are absent from the mapping. Ids are validated
/// and de-duplicated before batching, and large sets are split into deterministic
/// `IN (...)` batches.
///
/// # Errors
///
/// `validation_error` for a non-UUID id; `storage_error` when SQLite reports a
/// failure.
pub fn latest_checks(
    conn: &Connection,
    item_ids: &[String],
) -> Result<HashMap<String, LatestCheck>> {
    let mut ordered: Vec<String> = Vec::with_capacity(item_ids.len());
    let mut seen: HashSet<String> = HashSet::new();
    for value in item_ids {
        let canonical = canonical_id(value, "item_ids")?;
        if seen.insert(canonical.clone()) {
            ordered.push(canonical);
        }
    }
    let mut latest: HashMap<String, LatestCheck> = HashMap::new();
    for batch in ordered.chunks(MAX_ITEMS_PER_QUERY) {
        let placeholders = vec!["?"; batch.len()].join(", ");
        let sql = format!(
            "SELECT item_id, asset_id, result, checked_at FROM (\
             SELECT item_id, asset_id, result, checked_at, \
             ROW_NUMBER() OVER (\
               PARTITION BY item_id \
               ORDER BY checked_at DESC, created_at DESC, id DESC\
             ) AS position \
             FROM memory_integrity_checks \
             WHERE item_id IN ({placeholders})\
             ) WHERE position = 1"
        );
        let params: Vec<SqlValue> = batch
            .iter()
            .map(|item_id| SqlValue::Text(item_id.clone()))
            .collect();
        let mut statement = conn
            .prepare(&sql)
            .map_err(|error| storage_error("failed to prepare the latest checks", &error))?;
        let rows = statement
            .query_map(params_from_iter(params.iter()), |row| {
                let checked_at = match row.get::<_, SqlValue>(3)? {
                    SqlValue::Integer(micros) => ts_from_micros(micros).ok(),
                    _ => None,
                };
                Ok((
                    row.get::<_, String>(0)?,
                    LatestCheck {
                        asset_id: row.get(1)?,
                        result: row.get(2)?,
                        checked_at,
                    },
                ))
            })
            .map_err(|error| storage_error("failed to read the latest checks", &error))?;
        for row in rows {
            let (item_id, check) = row
                .map_err(|error| storage_error("failed to read an integrity check row", &error))?;
            latest.insert(item_id, check);
        }
    }
    Ok(latest)
}

fn canonical_id(value: &str, field: &str) -> Result<String> {
    Uuid::parse_str(value.trim())
        .map(|uuid| uuid.to_string())
        .map_err(|_| IwError::validation(field, format!("{field} must be a UUID")))
}
