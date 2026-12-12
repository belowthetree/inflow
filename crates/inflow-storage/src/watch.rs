//! Persistence primitives for external file and folder watch targets
//! (`watch_targets`, schema v10).
//!
//! All write operations take a `&Transaction` so callers compose them inside a
//! single `Db::write` unit; read helpers take `&Connection` and batch item
//! lookups in chunks of 500 to stay well below SQLite's bind parameter limit.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use inflow_domain::enums::StorageMode;
use inflow_domain::ids::ItemId;
use inflow_domain::{IwError, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};

use crate::db::{
    storage_error, ts_from_micros, ts_from_micros_opt, ts_to_micros, ts_to_micros_opt,
};

const BATCH_SIZE: usize = 500;

const WATCH_COLUMNS: &str = "item_id, target_kind, watch_mode, canonical_path, drive_kind, \
    status, last_size_bytes, last_mtime_us, last_sha256, last_fingerprint, last_event_at, \
    last_synced_at, last_pipeline_at, consecutive_triggers, cooldown_until, dirty_while_running, \
    deferred_reason, last_error_code, updated_at";

/// Whether a watch target points at a single external file or a folder tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchTargetKind {
    File,
    Folder,
}

impl WatchTargetKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Folder => "folder",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "file" => Ok(Self::File),
            "folder" => Ok(Self::Folder),
            other => Err(IwError::validation(
                "target_kind",
                format!("unknown target_kind: {other}"),
            )),
        }
    }
}

/// Per-item watch mode override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchMode {
    Inherit,
    Enabled,
    Disabled,
}

impl WatchMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "inherit" => Ok(Self::Inherit),
            "enabled" => Ok(Self::Enabled),
            "disabled" => Ok(Self::Disabled),
            other => Err(IwError::validation(
                "watch_mode",
                format!("watch_mode must be one of: inherit, enabled, disabled (got {other})"),
            )),
        }
    }
}

/// Physical/logical storage medium hosting the watched path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchDriveKind {
    Fixed,
    Removable,
    Network,
    Unknown,
}

impl WatchDriveKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Removable => "removable",
            Self::Network => "network",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fixed" => Ok(Self::Fixed),
            "removable" => Ok(Self::Removable),
            "network" => Ok(Self::Network),
            "unknown" => Ok(Self::Unknown),
            other => Err(IwError::validation(
                "drive_kind",
                format!("unknown drive_kind: {other}"),
            )),
        }
    }
}

/// Runtime health / scheduling state of one watch target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchStatus {
    Active,
    Idle,
    PausedPower,
    Throttled,
    Missing,
    CloudPlaceholder,
    UnsupportedDrive,
    Error,
}

impl WatchStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Idle => "idle",
            Self::PausedPower => "paused_power",
            Self::Throttled => "throttled",
            Self::Missing => "missing",
            Self::CloudPlaceholder => "cloud_placeholder",
            Self::UnsupportedDrive => "unsupported_drive",
            Self::Error => "error",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "idle" => Ok(Self::Idle),
            "paused_power" => Ok(Self::PausedPower),
            "throttled" => Ok(Self::Throttled),
            "missing" => Ok(Self::Missing),
            "cloud_placeholder" => Ok(Self::CloudPlaceholder),
            "unsupported_drive" => Ok(Self::UnsupportedDrive),
            "error" => Ok(Self::Error),
            other => Err(IwError::validation(
                "status",
                format!("unknown watch status: {other}"),
            )),
        }
    }
}

/// One persisted row from `watch_targets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchTargetRecord {
    pub item_id: ItemId,
    pub target_kind: WatchTargetKind,
    pub watch_mode: WatchMode,
    pub canonical_path: String,
    pub drive_kind: WatchDriveKind,
    pub status: WatchStatus,
    pub last_size_bytes: Option<u64>,
    pub last_mtime_us: Option<i64>,
    pub last_sha256: Option<String>,
    pub last_fingerprint: Option<String>,
    pub last_event_at: Option<DateTime<Utc>>,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_pipeline_at: Option<DateTime<Utc>>,
    pub consecutive_triggers: u32,
    pub cooldown_until: Option<DateTime<Utc>>,
    pub dirty_while_running: bool,
    pub deferred_reason: Option<String>,
    pub last_error_code: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Watch target enriched with the item's storage mode (`managed` vs `reference`)
/// for eligibility evaluation without N+1 queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchTargetWithStorage {
    pub record: WatchTargetRecord,
    pub storage_mode: StorageMode,
}

/// Input used when creating or refreshing a target row during capture/relocate.
#[derive(Debug, Clone)]
pub struct UpsertWatchTarget {
    pub item_id: ItemId,
    pub target_kind: WatchTargetKind,
    pub watch_mode: WatchMode,
    pub canonical_path: String,
    pub drive_kind: WatchDriveKind,
    pub status: WatchStatus,
    pub last_size_bytes: Option<u64>,
    pub last_mtime_us: Option<i64>,
    pub last_sha256: Option<String>,
    pub last_fingerprint: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// State update applied by the watch scheduler after probing or syncing an item.
#[derive(Debug, Clone)]
pub struct WatchStatePatch {
    pub drive_kind: Option<WatchDriveKind>,
    pub status: WatchStatus,
    pub last_size_bytes: Option<Option<u64>>,
    pub last_mtime_us: Option<Option<i64>>,
    pub last_sha256: Option<Option<String>>,
    pub last_fingerprint: Option<Option<String>>,
    pub last_event_at: Option<DateTime<Utc>>,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_pipeline_at: Option<DateTime<Utc>>,
    pub consecutive_triggers: Option<u32>,
    pub cooldown_until: Option<Option<DateTime<Utc>>>,
    pub dirty_while_running: Option<bool>,
    pub deferred_reason: Option<Option<String>>,
    pub last_error_code: Option<Option<String>>,
    pub updated_at: DateTime<Utc>,
}

impl WatchStatePatch {
    #[must_use]
    pub fn status_only(status: WatchStatus, updated_at: DateTime<Utc>) -> Self {
        Self {
            drive_kind: None,
            status,
            last_size_bytes: None,
            last_mtime_us: None,
            last_sha256: None,
            last_fingerprint: None,
            last_event_at: None,
            last_synced_at: None,
            last_pipeline_at: None,
            consecutive_triggers: None,
            cooldown_until: None,
            dirty_while_running: None,
            deferred_reason: None,
            last_error_code: None,
            updated_at,
        }
    }
}

/// Insert a watch target or update its path/metadata while preserving explicit
/// user `watch_mode` choices on conflict.
pub fn upsert_watch_target(tx: &Transaction<'_>, target: &UpsertWatchTarget) -> Result<()> {
    let trimmed_path = target.canonical_path.trim();
    if trimmed_path.is_empty() {
        return Err(IwError::validation(
            "canonical_path",
            "watch target path must not be empty",
        ));
    }
    let size_i64 = target
        .last_size_bytes
        .map(i64::try_from)
        .transpose()
        .map_err(|_| IwError::validation("last_size_bytes", "file size exceeds sqlite range"))?;
    tx.execute(
        "INSERT INTO watch_targets (
             item_id, target_kind, watch_mode, canonical_path, drive_kind, status,
             last_size_bytes, last_mtime_us, last_sha256, last_fingerprint, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(item_id) DO UPDATE SET
             target_kind = excluded.target_kind,
             canonical_path = excluded.canonical_path,
             drive_kind = excluded.drive_kind,
             status = excluded.status,
             last_size_bytes = COALESCE(excluded.last_size_bytes, watch_targets.last_size_bytes),
             last_mtime_us = COALESCE(excluded.last_mtime_us, watch_targets.last_mtime_us),
             last_sha256 = COALESCE(excluded.last_sha256, watch_targets.last_sha256),
             last_fingerprint = COALESCE(excluded.last_fingerprint, watch_targets.last_fingerprint),
             deferred_reason = NULL,
             last_error_code = NULL,
             updated_at = excluded.updated_at",
        params![
            target.item_id.to_string(),
            target.target_kind.as_str(),
            target.watch_mode.as_str(),
            trimmed_path,
            target.drive_kind.as_str(),
            target.status.as_str(),
            size_i64,
            target.last_mtime_us,
            target.last_sha256.as_deref(),
            target.last_fingerprint.as_deref(),
            ts_to_micros(target.updated_at),
        ],
    )
    .map_err(|error| storage_error("failed to upsert watch target", &error))?;
    Ok(())
}

/// Read one watch target by `item_id`.
pub fn get_watch_target(conn: &Connection, item_id: ItemId) -> Result<Option<WatchTargetRecord>> {
    let sql = format!("SELECT {WATCH_COLUMNS} FROM watch_targets WHERE item_id = ?1");
    let row = conn
        .query_row(&sql, [item_id.to_string()], row_to_record)
        .optional()
        .map_err(|error| storage_error("failed to read watch target", &error))?;
    row.transpose()
}

/// Batch-read watch targets for a set of item IDs (chunked by 500, zero N+1).
pub fn watch_targets_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, WatchTargetRecord>> {
    let mut out = HashMap::new();
    if item_ids.is_empty() {
        return Ok(out);
    }
    for chunk in item_ids.chunks(BATCH_SIZE) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql =
            format!("SELECT {WATCH_COLUMNS} FROM watch_targets WHERE item_id IN ({placeholders})");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|error| storage_error("failed to prepare batch watch target query", &error))?;
        let params: Vec<String> = chunk.iter().map(ToString::to_string).collect();
        let rows = stmt
            .query_map(params_from_iter(params.iter()), row_to_record)
            .map_err(|error| storage_error("failed to query batch watch targets", &error))?;
        for row in rows {
            let record =
                row.map_err(|error| storage_error("failed to decode watch target row", &error))??;
            out.insert(record.item_id, record);
        }
    }
    Ok(out)
}

/// List all non-deleted, non-secret watch targets together with each item's
/// latest storage mode (`managed` vs `reference`).
pub fn list_active_watch_targets(conn: &Connection) -> Result<Vec<WatchTargetWithStorage>> {
    let sql = "SELECT w.item_id, w.target_kind, w.watch_mode, w.canonical_path, w.drive_kind, \
                      w.status, w.last_size_bytes, w.last_mtime_us, w.last_sha256, \
                      w.last_fingerprint, w.last_event_at, w.last_synced_at, w.last_pipeline_at, \
                      w.consecutive_triggers, w.cooldown_until, w.dirty_while_running, \
                      w.deferred_reason, w.last_error_code, w.updated_at, \
                      COALESCE(( \
                          SELECT a.storage_mode FROM assets a \
                          WHERE a.item_id = w.item_id AND a.storage_mode <> 'inline' \
                          ORDER BY a.created_at DESC, a.id DESC LIMIT 1 \
                      ), 'reference') AS storage_mode \
               FROM watch_targets w \
               JOIN items i ON i.id = w.item_id \
               WHERE i.deleted_at IS NULL \
                 AND i.security_level <> 'secret' \
               ORDER BY w.updated_at DESC, w.item_id ASC";
    let mut stmt = conn
        .prepare(sql)
        .map_err(|error| storage_error("failed to prepare active watch targets query", &error))?;
    let rows = stmt
        .query_map([], |row| {
            let record = row_to_record(row)?;
            let raw_mode: String = row.get(19)?;
            Ok((record, raw_mode))
        })
        .map_err(|error| storage_error("failed to query active watch targets", &error))?;
    let mut out = Vec::new();
    for row in rows {
        let (record_res, raw_mode) =
            row.map_err(|error| storage_error("failed to read active watch target", &error))?;
        let record = record_res?;
        let storage_mode =
            StorageMode::parse(&raw_mode, "storage_mode").unwrap_or(StorageMode::Reference);
        out.push(WatchTargetWithStorage {
            record,
            storage_mode,
        });
    }
    Ok(out)
}

/// Update one item's explicit `watch_mode` (`inherit` / `enabled` / `disabled`).
pub fn update_watch_mode(
    tx: &Transaction<'_>,
    item_id: ItemId,
    watch_mode: WatchMode,
    now: DateTime<Utc>,
) -> Result<bool> {
    let next_status = if watch_mode == WatchMode::Disabled {
        WatchStatus::Idle
    } else {
        WatchStatus::Active
    };
    let changed = tx
        .execute(
            "UPDATE watch_targets
             SET watch_mode = ?2,
                 status = CASE WHEN ?2 = 'disabled' THEN 'idle' WHEN status = 'idle' THEN ?3 ELSE status END,
                 deferred_reason = CASE WHEN ?2 = 'disabled' THEN NULL ELSE deferred_reason END,
                 updated_at = ?4
             WHERE item_id = ?1",
            params![
                item_id.to_string(),
                watch_mode.as_str(),
                next_status.as_str(),
                ts_to_micros(now),
            ],
        )
        .map_err(|error| storage_error("failed to update watch mode", &error))?;
    Ok(changed > 0)
}

/// Disable watching for a soft-deleted item so active OS handles are shed immediately.
pub fn disable_watch_target(
    tx: &Transaction<'_>,
    item_id: ItemId,
    now: DateTime<Utc>,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE watch_targets
             SET watch_mode = 'disabled',
                 status = 'idle',
                 dirty_while_running = 0,
                 deferred_reason = NULL,
                 updated_at = ?2
             WHERE item_id = ?1",
            params![item_id.to_string(), ts_to_micros(now)],
        )
        .map_err(|error| storage_error("failed to disable watch target", &error))?;
    Ok(changed > 0)
}

/// Update the stored canonical path after a folder/file relocation and reset error state.
pub fn update_watch_target_path(
    tx: &Transaction<'_>,
    item_id: ItemId,
    canonical_path: &str,
    drive_kind: WatchDriveKind,
    now: DateTime<Utc>,
) -> Result<bool> {
    let trimmed = canonical_path.trim();
    if trimmed.is_empty() {
        return Err(IwError::validation(
            "canonical_path",
            "watch target path must not be empty",
        ));
    }
    let changed = tx
        .execute(
            "UPDATE watch_targets
             SET canonical_path = ?2,
                 drive_kind = ?3,
                 status = CASE WHEN watch_mode = 'disabled' THEN 'idle' ELSE 'active' END,
                 deferred_reason = NULL,
                 last_error_code = NULL,
                 updated_at = ?4
             WHERE item_id = ?1",
            params![
                item_id.to_string(),
                trimmed,
                drive_kind.as_str(),
                ts_to_micros(now),
            ],
        )
        .map_err(|error| storage_error("failed to relocate watch target path", &error))?;
    Ok(changed > 0)
}

/// Apply a scheduler state update to an existing watch target.
pub fn update_watch_state(
    tx: &Transaction<'_>,
    item_id: ItemId,
    patch: &WatchStatePatch,
) -> Result<bool> {
    let Some(current) = get_watch_target(tx, item_id)? else {
        return Ok(false);
    };
    let drive_kind = patch.drive_kind.unwrap_or(current.drive_kind);
    let last_size_bytes = patch.last_size_bytes.unwrap_or(current.last_size_bytes);
    let last_size_i64 = last_size_bytes
        .map(i64::try_from)
        .transpose()
        .map_err(|_| IwError::validation("last_size_bytes", "file size exceeds sqlite range"))?;
    let last_mtime_us = patch.last_mtime_us.unwrap_or(current.last_mtime_us);
    let last_sha256 = match &patch.last_sha256 {
        Some(v) => v.clone(),
        None => current.last_sha256,
    };
    let last_fingerprint = match &patch.last_fingerprint {
        Some(v) => v.clone(),
        None => current.last_fingerprint,
    };
    let last_event_at = patch.last_event_at.or(current.last_event_at);
    let last_synced_at = patch.last_synced_at.or(current.last_synced_at);
    let last_pipeline_at = patch.last_pipeline_at.or(current.last_pipeline_at);
    let consecutive_triggers = patch
        .consecutive_triggers
        .unwrap_or(current.consecutive_triggers);
    let cooldown_until = patch.cooldown_until.unwrap_or(current.cooldown_until);
    let dirty_while_running = patch
        .dirty_while_running
        .unwrap_or(current.dirty_while_running);
    let deferred_reason = match &patch.deferred_reason {
        Some(v) => v.clone(),
        None => current.deferred_reason,
    };
    let last_error_code = match &patch.last_error_code {
        Some(v) => v.clone(),
        None => current.last_error_code,
    };

    let changed = tx
        .execute(
            "UPDATE watch_targets
             SET drive_kind = ?2,
                 status = ?3,
                 last_size_bytes = ?4,
                 last_mtime_us = ?5,
                 last_sha256 = ?6,
                 last_fingerprint = ?7,
                 last_event_at = ?8,
                 last_synced_at = ?9,
                 last_pipeline_at = ?10,
                 consecutive_triggers = ?11,
                 cooldown_until = ?12,
                 dirty_while_running = ?13,
                 deferred_reason = ?14,
                 last_error_code = ?15,
                 updated_at = ?16
             WHERE item_id = ?1",
            params![
                item_id.to_string(),
                drive_kind.as_str(),
                patch.status.as_str(),
                last_size_i64,
                last_mtime_us,
                last_sha256.as_deref(),
                last_fingerprint.as_deref(),
                ts_to_micros_opt(last_event_at),
                ts_to_micros_opt(last_synced_at),
                ts_to_micros_opt(last_pipeline_at),
                i64::from(consecutive_triggers),
                ts_to_micros_opt(cooldown_until),
                i64::from(dirty_while_running),
                deferred_reason.as_deref(),
                last_error_code.as_deref(),
                ts_to_micros(patch.updated_at),
            ],
        )
        .map_err(|error| storage_error("failed to update watch target state", &error))?;
    Ok(changed > 0)
}

/// Record that an item changed while a background parse/analyze job was already running.
pub fn mark_dirty_while_running(
    tx: &Transaction<'_>,
    item_id: ItemId,
    now: DateTime<Utc>,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE watch_targets
             SET dirty_while_running = 1,
                 last_event_at = ?2,
                 updated_at = ?2
             WHERE item_id = ?1",
            params![item_id.to_string(), ts_to_micros(now)],
        )
        .map_err(|error| storage_error("failed to mark watch target dirty", &error))?;
    Ok(changed > 0)
}

/// Atomically clear `dirty_while_running` and return `true` if it was set.
pub fn take_dirty_while_running(
    tx: &Transaction<'_>,
    item_id: ItemId,
    now: DateTime<Utc>,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE watch_targets
             SET dirty_while_running = 0,
                 updated_at = ?2
             WHERE item_id = ?1 AND dirty_while_running = 1",
            params![item_id.to_string(), ts_to_micros(now)],
        )
        .map_err(|error| storage_error("failed to consume watch dirty flag", &error))?;
    Ok(changed > 0)
}

/// Record the timestamp of the latest semantic pipeline dispatch for cooldown checks.
pub fn touch_last_pipeline_at(
    tx: &Transaction<'_>,
    item_id: ItemId,
    now: DateTime<Utc>,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE watch_targets
             SET last_pipeline_at = ?2,
                 updated_at = ?2
             WHERE item_id = ?1",
            params![item_id.to_string(), ts_to_micros(now)],
        )
        .map_err(|error| storage_error("failed to touch watch last_pipeline_at", &error))?;
    Ok(changed > 0)
}

fn row_to_record(row: &Row<'_>) -> rusqlite::Result<Result<WatchTargetRecord>> {
    let raw_item_id: String = row.get(0)?;
    let raw_target_kind: String = row.get(1)?;
    let raw_watch_mode: String = row.get(2)?;
    let canonical_path: String = row.get(3)?;
    let raw_drive_kind: String = row.get(4)?;
    let raw_status: String = row.get(5)?;
    let raw_size: Option<i64> = row.get(6)?;
    let last_mtime_us: Option<i64> = row.get(7)?;
    let last_sha256: Option<String> = row.get(8)?;
    let last_fingerprint: Option<String> = row.get(9)?;
    let raw_last_event: Option<i64> = row.get(10)?;
    let raw_last_synced: Option<i64> = row.get(11)?;
    let raw_last_pipeline: Option<i64> = row.get(12)?;
    let raw_triggers: i64 = row.get(13)?;
    let raw_cooldown: Option<i64> = row.get(14)?;
    let raw_dirty: i64 = row.get(15)?;
    let deferred_reason: Option<String> = row.get(16)?;
    let last_error_code: Option<String> = row.get(17)?;
    let raw_updated: i64 = row.get(18)?;

    let parsed = (|| -> Result<WatchTargetRecord> {
        let item_id = ItemId::parse(&raw_item_id, "item_id")?;
        let target_kind = WatchTargetKind::parse(&raw_target_kind)?;
        let watch_mode = WatchMode::parse(&raw_watch_mode)?;
        let drive_kind = WatchDriveKind::parse(&raw_drive_kind)?;
        let status = WatchStatus::parse(&raw_status)?;
        let last_size_bytes = raw_size
            .map(u64::try_from)
            .transpose()
            .map_err(|_| IwError::storage("stored watch last_size_bytes is negative"))?;
        let consecutive_triggers = u32::try_from(raw_triggers)
            .map_err(|_| IwError::storage("stored watch consecutive_triggers is out of range"))?;
        Ok(WatchTargetRecord {
            item_id,
            target_kind,
            watch_mode,
            canonical_path,
            drive_kind,
            status,
            last_size_bytes,
            last_mtime_us,
            last_sha256,
            last_fingerprint,
            last_event_at: ts_from_micros_opt(raw_last_event)?,
            last_synced_at: ts_from_micros_opt(raw_last_synced)?,
            last_pipeline_at: ts_from_micros_opt(raw_last_pipeline)?,
            consecutive_triggers,
            cooldown_until: ts_from_micros_opt(raw_cooldown)?,
            dirty_while_running: raw_dirty != 0,
            deferred_reason,
            last_error_code,
            updated_at: ts_from_micros(raw_updated)?,
        })
    })();
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
    use inflow_domain::models::Item;
    use inflow_domain::validate::utc_now;
    use inflow_testkit::TempDataDir;

    use super::*;
    use crate::db::Db;
    use crate::repositories;

    fn seed_item(db: &Db, item_type: ItemType) -> ItemId {
        let now = utc_now();
        let item_id = ItemId::new_v7();
        let item = Item::from_parts(
            item_id,
            "watch fixture",
            item_type,
            SecurityLevel::Normal,
            CloudPolicy::LocalOnly,
            1,
            now,
            now,
            None,
            None,
            None,
            &[],
            None,
        )
        .expect("build item");
        db.write(|tx| repositories::insert_item(tx, &item))
            .expect("insert item");
        item_id
    }

    #[test]
    fn upsert_read_batch_and_dirty_flag_round_trip() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let item_a = seed_item(&db, ItemType::Document);
        let item_b = seed_item(&db, ItemType::Folder);
        let now = utc_now();

        db.write(|tx| {
            upsert_watch_target(
                tx,
                &UpsertWatchTarget {
                    item_id: item_a,
                    target_kind: WatchTargetKind::File,
                    watch_mode: WatchMode::Inherit,
                    canonical_path: "E:/docs/spec.md".to_owned(),
                    drive_kind: WatchDriveKind::Fixed,
                    status: WatchStatus::Active,
                    last_size_bytes: Some(128),
                    last_mtime_us: Some(1_000_000),
                    last_sha256: Some("a".repeat(64)),
                    last_fingerprint: None,
                    updated_at: now,
                },
            )?;
            upsert_watch_target(
                tx,
                &UpsertWatchTarget {
                    item_id: item_b,
                    target_kind: WatchTargetKind::Folder,
                    watch_mode: WatchMode::Enabled,
                    canonical_path: "E:/docs/project".to_owned(),
                    drive_kind: WatchDriveKind::Fixed,
                    status: WatchStatus::Active,
                    last_size_bytes: None,
                    last_mtime_us: None,
                    last_sha256: None,
                    last_fingerprint: Some("fp-1".to_owned()),
                    updated_at: now,
                },
            )
        })
        .expect("upsert targets");

        let batch = db
            .read(|conn| watch_targets_for_items(conn, &[item_a, item_b]))
            .expect("batch read");
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[&item_a].canonical_path, "E:/docs/spec.md");
        assert_eq!(batch[&item_b].watch_mode, WatchMode::Enabled);

        db.write(|tx| {
            assert!(mark_dirty_while_running(tx, item_a, now)?);
            assert!(update_watch_mode(tx, item_a, WatchMode::Disabled, now)?);
            Ok(())
        })
        .expect("mark dirty & disable");

        let after_disable = db
            .read(|conn| get_watch_target(conn, item_a))
            .expect("get")
            .expect("present");
        assert_eq!(after_disable.watch_mode, WatchMode::Disabled);
        assert_eq!(after_disable.status, WatchStatus::Idle);
        assert!(after_disable.dirty_while_running);

        let consumed = db
            .write(|tx| take_dirty_while_running(tx, item_a, now))
            .expect("take dirty");
        assert!(consumed);
        let second_consume = db
            .write(|tx| take_dirty_while_running(tx, item_a, now))
            .expect("second take");
        assert!(!second_consume);
    }

    #[test]
    fn upsert_preserves_explicit_user_watch_mode_and_updates_state() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let item_id = seed_item(&db, ItemType::Document);
        let now = utc_now();

        db.write(|tx| {
            upsert_watch_target(
                tx,
                &UpsertWatchTarget {
                    item_id,
                    target_kind: WatchTargetKind::File,
                    watch_mode: WatchMode::Disabled,
                    canonical_path: "E:/docs/a.txt".to_owned(),
                    drive_kind: WatchDriveKind::Fixed,
                    status: WatchStatus::Idle,
                    last_size_bytes: Some(10),
                    last_mtime_us: None,
                    last_sha256: None,
                    last_fingerprint: None,
                    updated_at: now,
                },
            )?;
            upsert_watch_target(
                tx,
                &UpsertWatchTarget {
                    item_id,
                    target_kind: WatchTargetKind::File,
                    watch_mode: WatchMode::Inherit,
                    canonical_path: "E:/docs/b.txt".to_owned(),
                    drive_kind: WatchDriveKind::Removable,
                    status: WatchStatus::Active,
                    last_size_bytes: Some(20),
                    last_mtime_us: Some(2_000),
                    last_sha256: None,
                    last_fingerprint: None,
                    updated_at: now,
                },
            )
        })
        .expect("re-upsert");

        let stored = db
            .read(|conn| get_watch_target(conn, item_id))
            .expect("get")
            .expect("present");
        assert_eq!(stored.watch_mode, WatchMode::Disabled);
        assert_eq!(stored.canonical_path, "E:/docs/b.txt");
        assert_eq!(stored.drive_kind, WatchDriveKind::Removable);

        let mut patch = WatchStatePatch::status_only(WatchStatus::PausedPower, now);
        patch.deferred_reason = Some(Some("power_saver".to_owned()));
        db.write(|tx| update_watch_state(tx, item_id, &patch))
            .expect("patch state");
        let patched = db
            .read(|conn| get_watch_target(conn, item_id))
            .expect("get")
            .expect("present");
        assert_eq!(patched.status, WatchStatus::PausedPower);
        assert_eq!(patched.deferred_reason.as_deref(), Some("power_saver"));
    }
}
