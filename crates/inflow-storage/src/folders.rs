//! Folder capture snapshots and indexed directory trees (`folder_snapshots` and
//! `folder_entries`, schema v8).
//!
//! Folders are stored in `reference` mode: their local path lives in `sources`
//! (`kind = 'folder'`) and `folder_snapshots.root_path`, while indexed metadata
//! and bounded tree entries live in SQLite for instant browsing, search and
//! semantic synthesis.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use inflow_domain::ids::ItemId;
use inflow_domain::{IwError, Result};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{
    storage_error, ts_from_micros, ts_from_micros_opt, ts_to_micros, ts_to_micros_opt,
};

/// Default page size for `list_entries`.
pub const DEFAULT_FOLDER_ENTRIES_LIMIT: u32 = 200;
/// Maximum page size accepted by `list_entries`.
pub const MAX_FOLDER_ENTRIES_LIMIT: u32 = 500;

/// High-level profile classification of a captured folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderKind {
    CodeRepo,
    DocsCollection,
    MediaLibrary,
    DataWorkspace,
    Mixed,
    Empty,
}

impl FolderKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CodeRepo => "code_repo",
            Self::DocsCollection => "docs_collection",
            Self::MediaLibrary => "media_library",
            Self::DataWorkspace => "data_workspace",
            Self::Mixed => "mixed",
            Self::Empty => "empty",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "code_repo" => Ok(Self::CodeRepo),
            "docs_collection" => Ok(Self::DocsCollection),
            "media_library" => Ok(Self::MediaLibrary),
            "data_workspace" => Ok(Self::DataWorkspace),
            "mixed" => Ok(Self::Mixed),
            "empty" => Ok(Self::Empty),
            other => Err(IwError::validation(
                "folder_kind",
                format!("unknown folder_kind: {other}"),
            )),
        }
    }
}

/// Completion state of a folder scan snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderScanStatus {
    Complete,
    Truncated,
    PartialError,
}

impl FolderScanStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Truncated => "truncated",
            Self::PartialError => "partial_error",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "complete" => Ok(Self::Complete),
            "truncated" => Ok(Self::Truncated),
            "partial_error" => Ok(Self::PartialError),
            other => Err(IwError::validation(
                "scan_status",
                format!("unknown scan_status: {other}"),
            )),
        }
    }
}

/// Whether one row in `folder_entries` is a subdirectory or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderEntryKind {
    Dir,
    File,
}

impl FolderEntryKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dir => "dir",
            Self::File => "file",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "dir" => Ok(Self::Dir),
            "file" => Ok(Self::File),
            other => Err(IwError::validation(
                "entry_kind",
                format!("unknown entry_kind: {other}"),
            )),
        }
    }
}

/// Sampling status of one entry during L1 folder analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderSampleStatus {
    NotSampled,
    Sampled,
    SkippedSecret,
    SkippedBinary,
    SkippedTooLarge,
    ParseFailed,
}

impl FolderSampleStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotSampled => "not_sampled",
            Self::Sampled => "sampled",
            Self::SkippedSecret => "skipped_secret",
            Self::SkippedBinary => "skipped_binary",
            Self::SkippedTooLarge => "skipped_too_large",
            Self::ParseFailed => "parse_failed",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "not_sampled" => Ok(Self::NotSampled),
            "sampled" => Ok(Self::Sampled),
            "skipped_secret" => Ok(Self::SkippedSecret),
            "skipped_binary" => Ok(Self::SkippedBinary),
            "skipped_too_large" => Ok(Self::SkippedTooLarge),
            "parse_failed" => Ok(Self::ParseFailed),
            other => Err(IwError::validation(
                "sample_status",
                format!("unknown sample_status: {other}"),
            )),
        }
    }
}

/// Sort order for `list_entries`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FolderEntrySort {
    #[default]
    Name,
    SizeDesc,
    MtimeDesc,
    Importance,
}

impl FolderEntrySort {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw.map(str::trim).filter(|value| !value.is_empty()) {
            None | Some("name") => Ok(Self::Name),
            Some("size_desc") | Some("size") => Ok(Self::SizeDesc),
            Some("mtime_desc") | Some("mtime") | Some("recent") => Ok(Self::MtimeDesc),
            Some("importance") => Ok(Self::Importance),
            Some(other) => Err(IwError::validation(
                "sort",
                format!(
                    "sort must be one of: name, size_desc, mtime_desc, importance (got {other})"
                ),
            )),
        }
    }
}

/// Persisted `folder_snapshots` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderSnapshotRecord {
    pub id: String,
    pub item_id: ItemId,
    pub revision: u32,
    pub root_path: String,
    pub fingerprint: String,
    pub folder_kind: FolderKind,
    pub scan_status: FolderScanStatus,
    pub total_files: u64,
    pub total_dirs: u64,
    pub total_bytes: u64,
    pub indexed_files: u64,
    pub sampled_files: u64,
    pub skipped_ignored: u64,
    pub skipped_unreadable: u64,
    pub max_depth_reached: u32,
    pub latest_mtime: Option<DateTime<Utc>>,
    pub stats_json: String,
    pub analysis_json: Option<String>,
    pub diff_json: Option<String>,
    pub scanned_at: DateTime<Utc>,
}

/// New snapshot payload to insert or replace for `(item_id, revision)`.
#[derive(Debug, Clone)]
pub struct NewFolderSnapshot {
    pub item_id: ItemId,
    pub revision: u32,
    pub root_path: String,
    pub fingerprint: String,
    pub folder_kind: FolderKind,
    pub scan_status: FolderScanStatus,
    pub total_files: u64,
    pub total_dirs: u64,
    pub total_bytes: u64,
    pub indexed_files: u64,
    pub sampled_files: u64,
    pub skipped_ignored: u64,
    pub skipped_unreadable: u64,
    pub max_depth_reached: u32,
    pub latest_mtime: Option<DateTime<Utc>>,
    pub stats_json: String,
    pub analysis_json: Option<String>,
    pub diff_json: Option<String>,
    pub scanned_at: DateTime<Utc>,
}

/// Persisted `folder_entries` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderEntryRecord {
    pub id: String,
    pub snapshot_id: String,
    pub item_id: ItemId,
    pub relative_path: String,
    pub parent_path: String,
    pub name: String,
    pub entry_kind: FolderEntryKind,
    pub extension: Option<String>,
    pub format_family: String,
    pub size_bytes: u64,
    pub child_count: u64,
    pub mtime: Option<DateTime<Utc>>,
    pub depth: u32,
    pub importance_rank: i32,
    pub sample_status: FolderSampleStatus,
    pub excerpt: Option<String>,
    pub linked_item_id: Option<ItemId>,
}

/// New entry payload to persist inside a snapshot.
#[derive(Debug, Clone)]
pub struct NewFolderEntry {
    pub relative_path: String,
    pub parent_path: String,
    pub name: String,
    pub entry_kind: FolderEntryKind,
    pub extension: Option<String>,
    pub format_family: String,
    pub size_bytes: u64,
    pub child_count: u64,
    pub mtime: Option<DateTime<Utc>>,
    pub depth: u32,
    pub importance_rank: i32,
    pub sample_status: FolderSampleStatus,
    pub excerpt: Option<String>,
}

/// Query parameters for lazy directory tree and filtered file listing.
#[derive(Debug, Clone, Default)]
pub struct FolderEntryQuery<'a> {
    /// When `Some`, restricts to direct children of this relative parent (`""` = root).
    pub parent_path: Option<&'a str>,
    /// Case-insensitive substring filter against `name`, `relative_path` and the
    /// already-stored sampled `excerpt` (NULL excerpts never match).
    pub search: Option<&'a str>,
    /// Optional format family filter (e.g. `code`, `doc`, `pdf`, `image`, `data`, `media`, `other`).
    pub format_family: Option<&'a str>,
    /// Optional entry kind filter (`dir` or `file`).
    pub entry_kind: Option<FolderEntryKind>,
    /// Ordering applied after directories-first grouping (for `Name`).
    pub sort: FolderEntrySort,
    pub limit: u32,
    pub offset: u32,
}

/// One page of `folder_entries` rows plus total matching count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderEntryPage {
    pub entries: Vec<FolderEntryRecord>,
    pub total: u64,
}

const SNAPSHOT_COLUMNS: &str = "id, item_id, revision, root_path, fingerprint, folder_kind, \
    scan_status, total_files, total_dirs, total_bytes, indexed_files, sampled_files, \
    skipped_ignored, skipped_unreadable, max_depth_reached, latest_mtime, stats_json, \
    analysis_json, diff_json, scanned_at";

const ENTRY_COLUMNS: &str = "id, snapshot_id, item_id, relative_path, parent_path, name, \
    entry_kind, extension, format_family, size_bytes, child_count, mtime, depth, \
    importance_rank, sample_status, excerpt, linked_item_id";

fn to_u64(raw: i64, field: &str) -> Result<u64> {
    u64::try_from(raw).map_err(|_| IwError::storage(format!("negative stored counter in {field}")))
}

fn to_u32(raw: i64, field: &str) -> Result<u32> {
    u32::try_from(raw)
        .map_err(|_| IwError::storage(format!("out-of-range stored integer in {field}")))
}

fn to_i64(value: u64, field: &str) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| IwError::validation(field, format!("{field} exceeds SQLite integer range")))
}

fn map_snapshot_row(row: &Row<'_>) -> rusqlite::Result<RawSnapshotRow> {
    Ok(RawSnapshotRow {
        id: row.get(0)?,
        item_id: row.get(1)?,
        revision: row.get(2)?,
        root_path: row.get(3)?,
        fingerprint: row.get(4)?,
        folder_kind: row.get(5)?,
        scan_status: row.get(6)?,
        total_files: row.get(7)?,
        total_dirs: row.get(8)?,
        total_bytes: row.get(9)?,
        indexed_files: row.get(10)?,
        sampled_files: row.get(11)?,
        skipped_ignored: row.get(12)?,
        skipped_unreadable: row.get(13)?,
        max_depth_reached: row.get(14)?,
        latest_mtime: row.get(15)?,
        stats_json: row.get(16)?,
        analysis_json: row.get(17)?,
        diff_json: row.get(18)?,
        scanned_at: row.get(19)?,
    })
}

struct RawSnapshotRow {
    id: String,
    item_id: String,
    revision: i64,
    root_path: String,
    fingerprint: String,
    folder_kind: String,
    scan_status: String,
    total_files: i64,
    total_dirs: i64,
    total_bytes: i64,
    indexed_files: i64,
    sampled_files: i64,
    skipped_ignored: i64,
    skipped_unreadable: i64,
    max_depth_reached: i64,
    latest_mtime: Option<i64>,
    stats_json: String,
    analysis_json: Option<String>,
    diff_json: Option<String>,
    scanned_at: i64,
}

impl RawSnapshotRow {
    fn into_record(self) -> Result<FolderSnapshotRecord> {
        Ok(FolderSnapshotRecord {
            id: self.id,
            item_id: ItemId::parse(&self.item_id, "item_id")?,
            revision: to_u32(self.revision, "revision")?,
            root_path: self.root_path,
            fingerprint: self.fingerprint,
            folder_kind: FolderKind::parse(&self.folder_kind)?,
            scan_status: FolderScanStatus::parse(&self.scan_status)?,
            total_files: to_u64(self.total_files, "total_files")?,
            total_dirs: to_u64(self.total_dirs, "total_dirs")?,
            total_bytes: to_u64(self.total_bytes, "total_bytes")?,
            indexed_files: to_u64(self.indexed_files, "indexed_files")?,
            sampled_files: to_u64(self.sampled_files, "sampled_files")?,
            skipped_ignored: to_u64(self.skipped_ignored, "skipped_ignored")?,
            skipped_unreadable: to_u64(self.skipped_unreadable, "skipped_unreadable")?,
            max_depth_reached: to_u32(self.max_depth_reached, "max_depth_reached")?,
            latest_mtime: ts_from_micros_opt(self.latest_mtime)?,
            stats_json: self.stats_json,
            analysis_json: self.analysis_json,
            diff_json: self.diff_json,
            scanned_at: ts_from_micros(self.scanned_at)?,
        })
    }
}

fn map_entry_row(row: &Row<'_>) -> rusqlite::Result<RawEntryRow> {
    Ok(RawEntryRow {
        id: row.get(0)?,
        snapshot_id: row.get(1)?,
        item_id: row.get(2)?,
        relative_path: row.get(3)?,
        parent_path: row.get(4)?,
        name: row.get(5)?,
        entry_kind: row.get(6)?,
        extension: row.get(7)?,
        format_family: row.get(8)?,
        size_bytes: row.get(9)?,
        child_count: row.get(10)?,
        mtime: row.get(11)?,
        depth: row.get(12)?,
        importance_rank: row.get(13)?,
        sample_status: row.get(14)?,
        excerpt: row.get(15)?,
        linked_item_id: row.get(16)?,
    })
}

struct RawEntryRow {
    id: String,
    snapshot_id: String,
    item_id: String,
    relative_path: String,
    parent_path: String,
    name: String,
    entry_kind: String,
    extension: Option<String>,
    format_family: String,
    size_bytes: i64,
    child_count: i64,
    mtime: Option<i64>,
    depth: i64,
    importance_rank: i64,
    sample_status: String,
    excerpt: Option<String>,
    linked_item_id: Option<String>,
}

impl RawEntryRow {
    fn into_record(self) -> Result<FolderEntryRecord> {
        let linked_item_id = match self.linked_item_id {
            Some(raw) => Some(ItemId::parse(&raw, "linked_item_id")?),
            None => None,
        };
        Ok(FolderEntryRecord {
            id: self.id,
            snapshot_id: self.snapshot_id,
            item_id: ItemId::parse(&self.item_id, "item_id")?,
            relative_path: self.relative_path,
            parent_path: self.parent_path,
            name: self.name,
            entry_kind: FolderEntryKind::parse(&self.entry_kind)?,
            extension: self.extension,
            format_family: self.format_family,
            size_bytes: to_u64(self.size_bytes, "size_bytes")?,
            child_count: to_u64(self.child_count, "child_count")?,
            mtime: ts_from_micros_opt(self.mtime)?,
            depth: to_u32(self.depth, "depth")?,
            importance_rank: i32::try_from(self.importance_rank).unwrap_or(0),
            sample_status: FolderSampleStatus::parse(&self.sample_status)?,
            excerpt: self.excerpt,
            linked_item_id,
        })
    }
}

/// Find an active (non-deleted) folder item referencing `normalized_path`.
///
/// On Windows, filesystem paths are matched ASCII-case-insensitively (`COLLATE NOCASE`)
/// because drive letters and directory names refer to the same directory regardless of case.
pub fn find_active_folder_item_by_path(
    conn: &Connection,
    normalized_path: &str,
) -> Result<Option<ItemId>> {
    let sql = if cfg!(windows) {
        "SELECT i.id
         FROM sources s
         JOIN items i ON i.id = s.item_id
         WHERE s.kind = 'folder'
           AND i.deleted_at IS NULL
           AND s.uri_or_path = ?1 COLLATE NOCASE
         ORDER BY i.created_at ASC, i.id ASC
         LIMIT 1"
    } else {
        "SELECT i.id
         FROM sources s
         JOIN items i ON i.id = s.item_id
         WHERE s.kind = 'folder'
           AND i.deleted_at IS NULL
           AND s.uri_or_path = ?1
         ORDER BY i.created_at ASC, i.id ASC
         LIMIT 1"
    };
    let raw: Option<String> = conn
        .query_row(sql, [normalized_path], |row| row.get(0))
        .optional()
        .map_err(|error| storage_error("failed to look up folder item by path", &error))?;
    raw.map(|id| ItemId::parse(&id, "item_id")).transpose()
}

/// Update the stored `sources.uri_or_path` for a relocated folder item.
pub fn update_folder_source_path(
    tx: &Transaction<'_>,
    item_id: ItemId,
    new_path: &str,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE sources SET uri_or_path = ?1
             WHERE item_id = ?2 AND kind = 'folder'",
            params![new_path, item_id.to_string()],
        )
        .map_err(|error| storage_error("failed to update folder source path", &error))?;
    Ok(changed > 0)
}

/// Insert or replace a folder snapshot and all its indexed entries in one transaction.
///
/// Any active (non-deleted) `linked_item_id` recorded on previous snapshots of the
/// same folder item is carried forward automatically for matching `relative_path`s.
pub fn upsert_snapshot_with_entries(
    tx: &Transaction<'_>,
    snapshot: &NewFolderSnapshot,
    entries: &[NewFolderEntry],
) -> Result<FolderSnapshotRecord> {
    // Carry forward active promoted-file links from previous snapshots of this item.
    let mut existing_links: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = tx
            .prepare(
                "SELECT fe.relative_path, fe.linked_item_id
                 FROM folder_entries fe
                 JOIN items li ON li.id = fe.linked_item_id
                 WHERE fe.item_id = ?1
                   AND fe.linked_item_id IS NOT NULL
                   AND li.deleted_at IS NULL",
            )
            .map_err(|error| {
                storage_error("failed to query existing folder entry links", &error)
            })?;
        let rows = stmt
            .query_map([snapshot.item_id.to_string()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| storage_error("failed to read existing folder entry links", &error))?;
        for row in rows {
            let (rel, linked) =
                row.map_err(|error| storage_error("failed to read folder entry link row", &error))?;
            existing_links.insert(rel, linked);
        }
    }

    // Replace any existing snapshot for the same `(item_id, revision)` (CASCADE cleans entries).
    tx.execute(
        "DELETE FROM folder_snapshots WHERE item_id = ?1 AND revision = ?2",
        params![snapshot.item_id.to_string(), i64::from(snapshot.revision)],
    )
    .map_err(|error| storage_error("failed to replace existing folder snapshot", &error))?;

    let snapshot_id = Uuid::now_v7().hyphenated().to_string();
    let item_id_str = snapshot.item_id.to_string();
    tx.execute(
        "INSERT INTO folder_snapshots (
            id, item_id, revision, root_path, fingerprint, folder_kind, scan_status,
            total_files, total_dirs, total_bytes, indexed_files, sampled_files,
            skipped_ignored, skipped_unreadable, max_depth_reached, latest_mtime,
            stats_json, analysis_json, diff_json, scanned_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16,
            ?17, ?18, ?19, ?20
         )",
        params![
            snapshot_id,
            item_id_str,
            i64::from(snapshot.revision),
            snapshot.root_path,
            snapshot.fingerprint,
            snapshot.folder_kind.as_str(),
            snapshot.scan_status.as_str(),
            to_i64(snapshot.total_files, "total_files")?,
            to_i64(snapshot.total_dirs, "total_dirs")?,
            to_i64(snapshot.total_bytes, "total_bytes")?,
            to_i64(snapshot.indexed_files, "indexed_files")?,
            to_i64(snapshot.sampled_files, "sampled_files")?,
            to_i64(snapshot.skipped_ignored, "skipped_ignored")?,
            to_i64(snapshot.skipped_unreadable, "skipped_unreadable")?,
            i64::from(snapshot.max_depth_reached),
            ts_to_micros_opt(snapshot.latest_mtime),
            snapshot.stats_json,
            snapshot.analysis_json,
            snapshot.diff_json,
            ts_to_micros(snapshot.scanned_at),
        ],
    )
    .map_err(|error| storage_error("failed to insert folder snapshot", &error))?;

    {
        let mut insert_entry = tx
            .prepare(
                "INSERT INTO folder_entries (
                    id, snapshot_id, item_id, relative_path, parent_path, name,
                    entry_kind, extension, format_family, size_bytes, child_count,
                    mtime, depth, importance_rank, sample_status, excerpt, linked_item_id
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11,
                    ?12, ?13, ?14, ?15, ?16, ?17
                 )",
            )
            .map_err(|error| storage_error("failed to prepare folder entry insert", &error))?;

        for entry in entries {
            let entry_id = Uuid::now_v7().hyphenated().to_string();
            let linked = existing_links.get(&entry.relative_path).cloned();
            insert_entry
                .execute(params![
                    entry_id,
                    snapshot_id,
                    item_id_str,
                    entry.relative_path,
                    entry.parent_path,
                    entry.name,
                    entry.entry_kind.as_str(),
                    entry.extension,
                    entry.format_family,
                    to_i64(entry.size_bytes, "size_bytes")?,
                    to_i64(entry.child_count, "child_count")?,
                    ts_to_micros_opt(entry.mtime),
                    i64::from(entry.depth),
                    i64::from(entry.importance_rank),
                    entry.sample_status.as_str(),
                    entry.excerpt,
                    linked,
                ])
                .map_err(|error| storage_error("failed to insert folder entry", &error))?;
        }
    }

    Ok(FolderSnapshotRecord {
        id: snapshot_id,
        item_id: snapshot.item_id,
        revision: snapshot.revision,
        root_path: snapshot.root_path.clone(),
        fingerprint: snapshot.fingerprint.clone(),
        folder_kind: snapshot.folder_kind,
        scan_status: snapshot.scan_status,
        total_files: snapshot.total_files,
        total_dirs: snapshot.total_dirs,
        total_bytes: snapshot.total_bytes,
        indexed_files: snapshot.indexed_files,
        sampled_files: snapshot.sampled_files,
        skipped_ignored: snapshot.skipped_ignored,
        skipped_unreadable: snapshot.skipped_unreadable,
        max_depth_reached: snapshot.max_depth_reached,
        latest_mtime: snapshot.latest_mtime,
        stats_json: snapshot.stats_json.clone(),
        analysis_json: snapshot.analysis_json.clone(),
        diff_json: snapshot.diff_json.clone(),
        scanned_at: snapshot.scanned_at,
    })
}

/// Update only `scanned_at` (and `root_path` if relocated) when an incremental rescan
/// finds an identical directory fingerprint.
pub fn touch_snapshot_scanned_at(
    tx: &Transaction<'_>,
    snapshot_id: &str,
    root_path: &str,
    scanned_at: DateTime<Utc>,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE folder_snapshots SET scanned_at = ?1, root_path = ?2 WHERE id = ?3",
            params![ts_to_micros(scanned_at), root_path, snapshot_id],
        )
        .map_err(|error| storage_error("failed to update folder snapshot timestamp", &error))?;
    Ok(changed > 0)
}

/// Persist the structured L2 AI synthesis JSON onto a snapshot row.
pub fn update_snapshot_analysis(
    tx: &Transaction<'_>,
    snapshot_id: &str,
    analysis_json: &str,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE folder_snapshots SET analysis_json = ?1 WHERE id = ?2",
            params![analysis_json, snapshot_id],
        )
        .map_err(|error| storage_error("failed to update folder snapshot analysis", &error))?;
    Ok(changed > 0)
}

/// Read the latest snapshot for `item_id` (highest revision, then most recent scan).
pub fn latest_snapshot_for_item(
    conn: &Connection,
    item_id: ItemId,
) -> Result<Option<FolderSnapshotRecord>> {
    let sql = format!(
        "SELECT {SNAPSHOT_COLUMNS}
         FROM folder_snapshots
         WHERE item_id = ?1
         ORDER BY revision DESC, scanned_at DESC
         LIMIT 1"
    );
    let raw = conn
        .query_row(&sql, [item_id.to_string()], map_snapshot_row)
        .optional()
        .map_err(|error| storage_error("failed to read latest folder snapshot", &error))?;
    raw.map(RawSnapshotRow::into_record).transpose()
}

/// Read the snapshot for a specific `(item_id, revision)`.
pub fn snapshot_for_revision(
    conn: &Connection,
    item_id: ItemId,
    revision: u32,
) -> Result<Option<FolderSnapshotRecord>> {
    let sql = format!(
        "SELECT {SNAPSHOT_COLUMNS}
         FROM folder_snapshots
         WHERE item_id = ?1 AND revision = ?2"
    );
    let raw = conn
        .query_row(
            &sql,
            params![item_id.to_string(), i64::from(revision)],
            map_snapshot_row,
        )
        .optional()
        .map_err(|error| storage_error("failed to read folder snapshot for revision", &error))?;
    raw.map(RawSnapshotRow::into_record).transpose()
}

/// Read latest snapshot summaries for multiple folder items in one batch query.
pub fn latest_snapshots_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, FolderSnapshotRecord>> {
    if item_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut out = HashMap::new();
    for chunk in item_ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS}
             FROM folder_snapshots
             WHERE item_id IN ({placeholders})
             ORDER BY revision DESC, scanned_at DESC"
        );
        let values: Vec<SqlValue> = chunk
            .iter()
            .map(|id| SqlValue::Text(id.to_string()))
            .collect();
        let mut stmt = conn.prepare(&sql).map_err(|error| {
            storage_error("failed to prepare folder snapshots batch query", &error)
        })?;
        let rows = stmt
            .query_map(params_from_iter(values), map_snapshot_row)
            .map_err(|error| storage_error("failed to query folder snapshots batch", &error))?;
        for row in rows {
            let record = row
                .map_err(|error| storage_error("failed to read folder snapshot batch row", &error))?
                .into_record()?;
            out.entry(record.item_id).or_insert(record);
        }
    }
    Ok(out)
}

/// Query indexed folder entries with lazy parent expansion, search, format filtering and pagination.
pub fn list_entries(
    conn: &Connection,
    snapshot_id: &str,
    query: &FolderEntryQuery<'_>,
) -> Result<FolderEntryPage> {
    let mut where_parts = vec!["snapshot_id = ?".to_owned()];
    let mut params: Vec<SqlValue> = vec![SqlValue::Text(snapshot_id.to_owned())];

    if let Some(parent) = query.parent_path {
        where_parts.push("parent_path = ?".to_owned());
        params.push(SqlValue::Text(parent.to_owned()));
    }
    if let Some(search) = query.search.map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_like(search);
        let pattern = format!("%{escaped}%");
        where_parts.push(
            concat!(
                "(lower(name) LIKE lower(?) ESCAPE '\\'",
                " OR lower(relative_path) LIKE lower(?) ESCAPE '\\'",
                " OR lower(COALESCE(excerpt, '')) LIKE lower(?) ESCAPE '\\')"
            )
            .to_owned(),
        );
        params.push(SqlValue::Text(pattern.clone()));
        params.push(SqlValue::Text(pattern.clone()));
        params.push(SqlValue::Text(pattern));
    }
    if let Some(family) = query.format_family.map(str::trim).filter(|s| !s.is_empty()) {
        where_parts.push("format_family = ?".to_owned());
        params.push(SqlValue::Text(family.to_ascii_lowercase()));
    }
    if let Some(kind) = query.entry_kind {
        where_parts.push("entry_kind = ?".to_owned());
        params.push(SqlValue::Text(kind.as_str().to_owned()));
    }

    let where_clause = where_parts.join(" AND ");
    let count_sql = format!("SELECT COUNT(*) FROM folder_entries WHERE {where_clause}");
    let total_raw: i64 = conn
        .query_row(
            &count_sql,
            params_from_iter(params.iter().cloned()),
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to count folder entries", &error))?;
    let total = to_u64(total_raw, "total")?;

    let limit = if query.limit == 0 {
        DEFAULT_FOLDER_ENTRIES_LIMIT
    } else {
        query.limit.min(MAX_FOLDER_ENTRIES_LIMIT)
    };

    let order_by = match query.sort {
        FolderEntrySort::Name => {
            "CASE WHEN entry_kind = 'dir' THEN 0 ELSE 1 END ASC, lower(name) ASC, relative_path ASC"
        }
        FolderEntrySort::SizeDesc => {
            "size_bytes DESC, CASE WHEN entry_kind = 'dir' THEN 0 ELSE 1 END ASC, lower(name) ASC"
        }
        FolderEntrySort::MtimeDesc => {
            "COALESCE(mtime, 0) DESC, CASE WHEN entry_kind = 'dir' THEN 0 ELSE 1 END ASC, lower(name) ASC"
        }
        FolderEntrySort::Importance => {
            "importance_rank DESC, CASE WHEN entry_kind = 'dir' THEN 0 ELSE 1 END ASC, lower(name) ASC"
        }
    };

    let list_sql = format!(
        "SELECT {ENTRY_COLUMNS}
         FROM folder_entries
         WHERE {where_clause}
         ORDER BY {order_by}
         LIMIT ? OFFSET ?"
    );
    params.push(SqlValue::Integer(i64::from(limit)));
    params.push(SqlValue::Integer(i64::from(query.offset)));

    let mut stmt = conn
        .prepare(&list_sql)
        .map_err(|error| storage_error("failed to prepare folder entries query", &error))?;
    let rows = stmt
        .query_map(params_from_iter(params), map_entry_row)
        .map_err(|error| storage_error("failed to query folder entries", &error))?;

    let mut entries = Vec::new();
    for row in rows {
        entries.push(
            row.map_err(|error| storage_error("failed to read folder entry row", &error))?
                .into_record()?,
        );
    }

    Ok(FolderEntryPage { entries, total })
}

/// Fetch one folder entry by its UUID id.
pub fn get_entry_by_id(conn: &Connection, entry_id: &str) -> Result<Option<FolderEntryRecord>> {
    let sql = format!("SELECT {ENTRY_COLUMNS} FROM folder_entries WHERE id = ?1");
    let raw = conn
        .query_row(&sql, [entry_id], map_entry_row)
        .optional()
        .map_err(|error| storage_error("failed to read folder entry by id", &error))?;
    raw.map(RawEntryRow::into_record).transpose()
}

/// Fetch one folder entry by `(snapshot_id, relative_path)`.
pub fn get_entry_by_path(
    conn: &Connection,
    snapshot_id: &str,
    relative_path: &str,
) -> Result<Option<FolderEntryRecord>> {
    let sql = format!(
        "SELECT {ENTRY_COLUMNS}
         FROM folder_entries
         WHERE snapshot_id = ?1 AND relative_path = ?2"
    );
    let raw = conn
        .query_row(&sql, params![snapshot_id, relative_path], map_entry_row)
        .optional()
        .map_err(|error| storage_error("failed to read folder entry by path", &error))?;
    raw.map(RawEntryRow::into_record).transpose()
}

/// List top sampled file entries for a snapshot, ordered by importance then path.
pub fn list_sampled_entries(
    conn: &Connection,
    snapshot_id: &str,
    limit: u32,
) -> Result<Vec<FolderEntryRecord>> {
    let sql = format!(
        "SELECT {ENTRY_COLUMNS}
         FROM folder_entries
         WHERE snapshot_id = ?1
           AND entry_kind = 'file'
           AND sample_status = 'sampled'
         ORDER BY importance_rank DESC, depth ASC, lower(relative_path) ASC
         LIMIT ?2"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare sampled entries query", &error))?;
    let rows = stmt
        .query_map(params![snapshot_id, i64::from(limit)], map_entry_row)
        .map_err(|error| storage_error("failed to query sampled folder entries", &error))?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(
            row.map_err(|error| storage_error("failed to read sampled folder entry", &error))?
                .into_record()?,
        );
    }
    Ok(entries)
}

/// List up to `limit` representative previewable raster image entries for a snapshot.
///
/// Only safe raster image extensions (`png`, `jpg`, `jpeg`, `webp`, `gif`, `bmp`)
/// that are not marked `skipped_secret` are returned — SVG/HTML are excluded.
pub fn list_preview_image_entries(
    conn: &Connection,
    snapshot_id: &str,
    limit: u32,
) -> Result<Vec<FolderEntryRecord>> {
    let sql = format!(
        "SELECT {ENTRY_COLUMNS}
         FROM folder_entries
         WHERE snapshot_id = ?1
           AND entry_kind = 'file'
           AND sample_status <> 'skipped_secret'
           AND lower(COALESCE(extension, '')) IN ('png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp')
           AND size_bytes > 0
           AND size_bytes <= 33554432
         ORDER BY depth ASC, importance_rank DESC, COALESCE(mtime, 0) DESC, lower(relative_path) ASC
         LIMIT ?2"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare preview images query", &error))?;
    let rows = stmt
        .query_map(params![snapshot_id, i64::from(limit)], map_entry_row)
        .map_err(|error| storage_error("failed to query preview image entries", &error))?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(
            row.map_err(|error| storage_error("failed to read preview image entry", &error))?
                .into_record()?,
        );
    }
    Ok(entries)
}

/// Record that a folder child file has been promoted into a standalone item.
pub fn set_entry_linked_item(
    tx: &Transaction<'_>,
    snapshot_id: &str,
    relative_path: &str,
    linked_item_id: ItemId,
) -> Result<bool> {
    let changed = tx
        .execute(
            "UPDATE folder_entries
             SET linked_item_id = ?1
             WHERE snapshot_id = ?2 AND relative_path = ?3",
            params![linked_item_id.to_string(), snapshot_id, relative_path],
        )
        .map_err(|error| storage_error("failed to link promoted folder entry", &error))?;
    Ok(changed > 0)
}

/// Link a promoted child file on the latest folder snapshot and upsert an
/// undirected `related_to` edge between the folder item and promoted child item.
pub fn link_promoted_entry_and_relation(
    tx: &Transaction<'_>,
    snapshot_id: Option<&str>,
    relative_path: &str,
    folder_item_id: ItemId,
    promoted_item_id: ItemId,
    source_revision: u32,
    now: DateTime<Utc>,
) -> Result<()> {
    if let Some(snap_id) = snapshot_id {
        set_entry_linked_item(tx, snap_id, relative_path, promoted_item_id)?;
    }
    if folder_item_id != promoted_item_id {
        let (from_id, to_id) = if folder_item_id.to_string() < promoted_item_id.to_string() {
            (folder_item_id.to_string(), promoted_item_id.to_string())
        } else {
            (promoted_item_id.to_string(), folder_item_id.to_string())
        };
        let evidence = serde_json::json!({
            "reason": "folder_promoted_member",
            "relative_path": relative_path,
        })
        .to_string();
        let ts = ts_to_micros(now);
        tx.execute(
            "INSERT INTO item_relations (
                id, from_item_id, to_item_id, kind, origin, score,
                evidence_json, source_revision, created_at, updated_at
             ) VALUES (?1, ?2, ?3, 'related_to', 'pipeline', 0.92, ?4, ?5, ?6, ?6)
             ON CONFLICT(from_item_id, to_item_id, kind) DO NOTHING",
            params![
                Uuid::now_v7().hyphenated().to_string(),
                from_id,
                to_id,
                evidence,
                i64::from(source_revision.max(1)),
                ts,
            ],
        )
        .map_err(|error| storage_error("failed to link promoted folder relation", &error))?;
    }
    Ok(())
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use inflow_domain::enums::{CloudPolicy, ItemFormat, ItemType, SecurityLevel, SourceKind};
    use inflow_domain::ids::SourceId;
    use inflow_domain::models::{Item, Source};
    use inflow_domain::validate::utc_now;
    use inflow_testkit::TempDataDir;

    fn seed_folder_item(db: &Db, path: &str) -> ItemId {
        let now = utc_now();
        let item_id = ItemId::new_v7();
        let item = Item::from_parts(
            item_id,
            "inflow",
            ItemType::Folder,
            SecurityLevel::Normal,
            CloudPolicy::CloudAllowed,
            1,
            now,
            now,
            None,
            None,
            None,
            &[],
            Some(ItemFormat::Folder.as_str()),
        )
        .expect("build folder item");
        let source = Source::new(SourceId::new_v7(), item_id, SourceKind::Folder, path)
            .expect("source")
            .with_captured_at(now);
        db.write(|tx| {
            crate::repositories::insert_item(tx, &item)?;
            crate::repositories::add_source(tx, &source)?;
            Ok(())
        })
        .expect("seed folder item");
        item_id
    }

    #[test]
    fn snapshot_entries_lazy_tree_preview_and_link_carry_forward() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let item_id = seed_folder_item(&db, r"E:\Project\Demo");

        let found = db
            .read(|conn| find_active_folder_item_by_path(conn, r"E:\Project\Demo"))
            .expect("find");
        assert_eq!(found, Some(item_id));

        let promoted_id = ItemId::new_v7();
        let promoted = Item::new(promoted_id, "README.md").expect("promoted item");
        db.write(|tx| crate::repositories::insert_item(tx, &promoted))
            .expect("insert promoted item");

        let now = utc_now();
        let snap1 = db
            .write(|tx| {
                let s = upsert_snapshot_with_entries(
                    tx,
                    &NewFolderSnapshot {
                        item_id,
                        revision: 1,
                        root_path: r"E:\Project\Demo".to_owned(),
                        fingerprint: "a".repeat(64),
                        folder_kind: FolderKind::CodeRepo,
                        scan_status: FolderScanStatus::Complete,
                        total_files: 3,
                        total_dirs: 1,
                        total_bytes: 5000,
                        indexed_files: 3,
                        sampled_files: 1,
                        skipped_ignored: 1,
                        skipped_unreadable: 0,
                        max_depth_reached: 2,
                        latest_mtime: Some(now),
                        stats_json: "{}".to_owned(),
                        analysis_json: None,
                        diff_json: None,
                        scanned_at: now,
                    },
                    &[
                        NewFolderEntry {
                            relative_path: "docs".to_owned(),
                            parent_path: String::new(),
                            name: "docs".to_owned(),
                            entry_kind: FolderEntryKind::Dir,
                            extension: None,
                            format_family: "dir".to_owned(),
                            size_bytes: 2048,
                            child_count: 1,
                            mtime: Some(now),
                            depth: 1,
                            importance_rank: 5,
                            sample_status: FolderSampleStatus::NotSampled,
                            excerpt: None,
                        },
                        NewFolderEntry {
                            relative_path: "README.md".to_owned(),
                            parent_path: String::new(),
                            name: "README.md".to_owned(),
                            entry_kind: FolderEntryKind::File,
                            extension: Some("md".to_owned()),
                            format_family: "doc".to_owned(),
                            size_bytes: 1024,
                            child_count: 0,
                            mtime: Some(now),
                            depth: 1,
                            importance_rank: 100,
                            sample_status: FolderSampleStatus::Sampled,
                            excerpt: Some("# Demo project".to_owned()),
                        },
                        NewFolderEntry {
                            relative_path: "cover.png".to_owned(),
                            parent_path: String::new(),
                            name: "cover.png".to_owned(),
                            entry_kind: FolderEntryKind::File,
                            extension: Some("png".to_owned()),
                            format_family: "image".to_owned(),
                            size_bytes: 1928,
                            child_count: 0,
                            mtime: Some(now),
                            depth: 1,
                            importance_rank: 20,
                            sample_status: FolderSampleStatus::NotSampled,
                            excerpt: None,
                        },
                        NewFolderEntry {
                            relative_path: "docs/icon.svg".to_owned(),
                            parent_path: "docs".to_owned(),
                            name: "icon.svg".to_owned(),
                            entry_kind: FolderEntryKind::File,
                            extension: Some("svg".to_owned()),
                            format_family: "image".to_owned(),
                            size_bytes: 2048,
                            child_count: 0,
                            mtime: Some(now),
                            depth: 2,
                            importance_rank: 10,
                            sample_status: FolderSampleStatus::NotSampled,
                            excerpt: None,
                        },
                    ],
                )?;
                set_entry_linked_item(tx, &s.id, "README.md", promoted_id)?;
                Ok(s)
            })
            .expect("insert snapshot 1");

        // Lazy root query puts directories first.
        let root_page = db
            .read(|conn| {
                list_entries(
                    conn,
                    &snap1.id,
                    &FolderEntryQuery {
                        parent_path: Some(""),
                        ..FolderEntryQuery::default()
                    },
                )
            })
            .expect("root entries");
        assert_eq!(root_page.total, 3);
        assert_eq!(root_page.entries[0].name, "docs");
        assert_eq!(root_page.entries[1].name, "cover.png");
        assert_eq!(root_page.entries[2].name, "README.md");
        assert_eq!(root_page.entries[2].linked_item_id, Some(promoted_id));

        // Preview images exclude SVG!
        let previews = db
            .read(|conn| list_preview_image_entries(conn, &snap1.id, 6))
            .expect("preview images");
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].relative_path, "cover.png");

        // Revision 2 carries forward linked_item_id automatically!
        let snap2 = db
            .write(|tx| {
                upsert_snapshot_with_entries(
                    tx,
                    &NewFolderSnapshot {
                        item_id,
                        revision: 2,
                        root_path: r"E:\Project\Demo".to_owned(),
                        fingerprint: "b".repeat(64),
                        folder_kind: FolderKind::CodeRepo,
                        scan_status: FolderScanStatus::Complete,
                        total_files: 1,
                        total_dirs: 0,
                        total_bytes: 1024,
                        indexed_files: 1,
                        sampled_files: 1,
                        skipped_ignored: 0,
                        skipped_unreadable: 0,
                        max_depth_reached: 1,
                        latest_mtime: Some(now),
                        stats_json: "{}".to_owned(),
                        analysis_json: None,
                        diff_json: None,
                        scanned_at: now,
                    },
                    &[NewFolderEntry {
                        relative_path: "README.md".to_owned(),
                        parent_path: String::new(),
                        name: "README.md".to_owned(),
                        entry_kind: FolderEntryKind::File,
                        extension: Some("md".to_owned()),
                        format_family: "doc".to_owned(),
                        size_bytes: 1024,
                        child_count: 0,
                        mtime: Some(now),
                        depth: 1,
                        importance_rank: 100,
                        sample_status: FolderSampleStatus::Sampled,
                        excerpt: Some("# Updated".to_owned()),
                    }],
                )
            })
            .expect("insert snapshot 2");

        let readme = db
            .read(|conn| get_entry_by_path(conn, &snap2.id, "README.md"))
            .expect("read")
            .expect("present");
        assert_eq!(readme.linked_item_id, Some(promoted_id));
    }

    fn file_entry(relative_path: &str, parent_path: &str, excerpt: Option<&str>) -> NewFolderEntry {
        let name = relative_path
            .rsplit('/')
            .next()
            .expect("file name")
            .to_owned();
        let extension = name.rsplit_once('.').map(|(_, ext)| ext.to_owned());
        NewFolderEntry {
            relative_path: relative_path.to_owned(),
            parent_path: parent_path.to_owned(),
            name,
            entry_kind: FolderEntryKind::File,
            extension,
            format_family: "doc".to_owned(),
            size_bytes: 64,
            child_count: 0,
            mtime: None,
            depth: if parent_path.is_empty() { 1 } else { 2 },
            importance_rank: 10,
            sample_status: if excerpt.is_some() {
                FolderSampleStatus::Sampled
            } else {
                FolderSampleStatus::NotSampled
            },
            excerpt: excerpt.map(str::to_owned),
        }
    }

    #[test]
    fn list_entries_search_matches_stored_excerpt_without_widening_wildcards() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let item_id = seed_folder_item(&db, r"E:\Project\ExcerptSearch");
        let now = utc_now();
        let snapshot = db
            .write(|tx| {
                upsert_snapshot_with_entries(
                    tx,
                    &NewFolderSnapshot {
                        item_id,
                        revision: 1,
                        root_path: r"E:\Project\ExcerptSearch".to_owned(),
                        fingerprint: "c".repeat(64),
                        folder_kind: FolderKind::Mixed,
                        scan_status: FolderScanStatus::Complete,
                        total_files: 6,
                        total_dirs: 0,
                        total_bytes: 384,
                        indexed_files: 6,
                        sampled_files: 5,
                        skipped_ignored: 0,
                        skipped_unreadable: 0,
                        max_depth_reached: 2,
                        latest_mtime: None,
                        stats_json: "{}".to_owned(),
                        analysis_json: None,
                        diff_json: None,
                        scanned_at: now,
                    },
                    &[
                        file_entry("docs/notes.txt", "docs", Some("ALPHA release notes")),
                        file_entry("report-q4.txt", "", Some("coverage 50% done")),
                        file_entry("budget.txt", "", Some("coverage 50 points done")),
                        file_entry("cover.png", "", None),
                        file_entry("guide.md", "", Some("config_key value")),
                        file_entry("gadget.md", "", Some("configXkey value")),
                    ],
                )
            })
            .expect("insert snapshot");

        let run = |term: &str, parent: Option<&str>| -> FolderEntryPage {
            db.read(|conn| {
                list_entries(
                    conn,
                    &snapshot.id,
                    &FolderEntryQuery {
                        parent_path: parent,
                        search: Some(term),
                        ..FolderEntryQuery::default()
                    },
                )
            })
            .expect("list entries")
        };

        // Excerpt-only hit: neither name nor relative_path contains "alpha", and the
        // stored excerpt is upper-case, which also pins ASCII case-insensitive matching.
        let excerpt_hit = run("alpha", None);
        assert_eq!(excerpt_hit.total, 1);
        assert_eq!(excerpt_hit.entries.len(), 1);
        assert_eq!(excerpt_hit.entries[0].relative_path, "docs/notes.txt");
        assert!(!excerpt_hit.entries[0]
            .name
            .to_ascii_lowercase()
            .contains("alpha"));
        assert_eq!(
            excerpt_hit.entries[0].excerpt.as_deref(),
            Some("ALPHA release notes")
        );

        // A NULL excerpt neither errors nor produces a phantom row for a name match.
        let null_excerpt = run("png", None);
        assert_eq!(null_excerpt.total, 1);
        assert_eq!(null_excerpt.entries[0].relative_path, "cover.png");

        // `%` stays literal for the excerpt column: without escaping the pattern would
        // match every row and total would be 6.
        let literal_percent = run("%", None);
        assert_eq!(literal_percent.total, 1);
        assert_eq!(literal_percent.entries[0].relative_path, "report-q4.txt");

        // `_` likewise: only the literal underscore in guide.md may match.
        let literal_underscore = run("_", None);
        assert_eq!(literal_underscore.total, 1);
        assert_eq!(literal_underscore.entries[0].relative_path, "guide.md");

        // Existing filters keep ANDing with the widened search predicate.
        assert_eq!(run("alpha", Some("docs")).total, 1);
        assert_eq!(run("alpha", Some("")).total, 0);
    }
}
