//! Derived visual snapshots persisted for parsed items (`item_snapshots`, schema v9).
//!
//! Snapshot image bytes are stored content-addressed in [`crate::objects::ObjectStore`],
//! keeping `assets` strictly reserved for the user's original captured bytes.
//! Each `(item_id, revision, role)` triple is unique and cascades cleanly on
//! item deletion.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use inflow_domain::ids::{ItemId, SnapshotId};
use inflow_domain::validate::{normalize_object_key, normalize_sha256};
use inflow_domain::{IwError, Result};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};

use crate::db::{storage_error, ts_from_micros, ts_to_micros};

/// Maximum item ids per `IN (...)` batch query (well below SQLite's parameter limit).
const BATCH_SIZE: usize = 500;

/// Allowed raster image MIME types for derived snapshots.
const ALLOWED_SNAPSHOT_MIMES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// Role of one derived snapshot within an item revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotRole {
    /// Main hero preview image shown on cards and in detail headers.
    Primary,
    /// Secondary multi-angle contact sheet (e.g. 2x2 turntable).
    ContactSheet,
}

impl SnapshotRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::ContactSheet => "contact_sheet",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "primary" => Ok(Self::Primary),
            "contact_sheet" => Ok(Self::ContactSheet),
            other => Err(IwError::validation(
                "role",
                format!("unknown snapshot role: {other}"),
            )),
        }
    }
}

/// Source domain that produced a derived snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    /// Rendered 3D model snapshot.
    Model3d,
}

impl SnapshotKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Model3d => "model_3d",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "model_3d" => Ok(Self::Model3d),
            other => Err(IwError::validation(
                "kind",
                format!("unknown snapshot kind: {other}"),
            )),
        }
    }
}

/// One persisted row in `item_snapshots`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSnapshot {
    pub id: SnapshotId,
    pub item_id: ItemId,
    pub revision: u32,
    pub role: SnapshotRole,
    pub kind: SnapshotKind,
    pub object_key: String,
    pub sha256: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub meta_json: String,
    pub created_at: DateTime<Utc>,
}

impl ItemSnapshot {
    /// Construct a validated snapshot record ready for persistence.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        id: SnapshotId,
        item_id: ItemId,
        revision: u32,
        role: SnapshotRole,
        kind: SnapshotKind,
        object_key: &str,
        sha256: &str,
        mime_type: &str,
        width: u32,
        height: u32,
        size_bytes: u64,
        meta_json: &str,
        created_at: DateTime<Utc>,
    ) -> Result<Self> {
        if revision < 1 {
            return Err(IwError::validation(
                "revision",
                "revision must be a positive integer",
            ));
        }
        let sha256 = normalize_sha256(sha256)?;
        let object_key = normalize_object_key(object_key)?;
        if !object_key.ends_with(&sha256) {
            return Err(IwError::validation(
                "object_key",
                "snapshot object_key must end with its sha256",
            ));
        }
        let mime = mime_type.trim().to_ascii_lowercase();
        if !ALLOWED_SNAPSHOT_MIMES.contains(&mime.as_str()) {
            return Err(IwError::validation(
                "mime_type",
                "snapshot mime_type must be one of: image/png, image/jpeg, image/webp",
            ));
        }
        if width == 0 || height == 0 {
            return Err(IwError::validation(
                "dimensions",
                "snapshot width and height must be positive",
            ));
        }
        if size_bytes == 0 {
            return Err(IwError::validation(
                "size_bytes",
                "snapshot size_bytes must be positive",
            ));
        }
        let meta_trimmed = meta_json.trim();
        let meta_json = if meta_trimmed.is_empty() {
            "{}".to_owned()
        } else {
            serde_json::from_str::<serde_json::Value>(meta_trimmed).map_err(|_| {
                IwError::validation("meta_json", "snapshot meta_json must be valid JSON")
            })?;
            meta_trimmed.to_owned()
        };
        Ok(Self {
            id,
            item_id,
            revision,
            role,
            kind,
            object_key,
            sha256,
            mime_type: mime,
            width,
            height,
            size_bytes,
            meta_json,
            created_at,
        })
    }
}

const SNAPSHOT_COLUMNS: &str = "id, item_id, revision, role, kind, object_key, sha256, \
                                mime_type, width, height, size_bytes, meta_json, created_at";

/// Insert or replace derived snapshots for an item revision inside a caller transaction.
pub fn upsert_item_snapshots(tx: &Transaction<'_>, snapshots: &[ItemSnapshot]) -> Result<()> {
    for snapshot in snapshots {
        let size_bytes = i64::try_from(snapshot.size_bytes).map_err(|_| {
            IwError::validation("size_bytes", "snapshot size_bytes exceeds integer range")
        })?;
        tx.execute(
            "INSERT INTO item_snapshots (
                id, item_id, revision, role, kind, object_key, sha256,
                mime_type, width, height, size_bytes, meta_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(item_id, revision, role) DO UPDATE SET
                id = excluded.id,
                kind = excluded.kind,
                object_key = excluded.object_key,
                sha256 = excluded.sha256,
                mime_type = excluded.mime_type,
                width = excluded.width,
                height = excluded.height,
                size_bytes = excluded.size_bytes,
                meta_json = excluded.meta_json,
                created_at = excluded.created_at",
            params![
                snapshot.id.to_string(),
                snapshot.item_id.to_string(),
                i64::from(snapshot.revision),
                snapshot.role.as_str(),
                snapshot.kind.as_str(),
                snapshot.object_key,
                snapshot.sha256,
                snapshot.mime_type,
                i64::from(snapshot.width),
                i64::from(snapshot.height),
                size_bytes,
                snapshot.meta_json,
                ts_to_micros(snapshot.created_at),
            ],
        )
        .map_err(|error| storage_error("failed to upsert item snapshot", &error))?;
    }
    Ok(())
}

/// Read one snapshot by its UUID.
pub fn snapshot_by_id(conn: &Connection, id: SnapshotId) -> Result<Option<ItemSnapshot>> {
    let sql = format!("SELECT {SNAPSHOT_COLUMNS} FROM item_snapshots WHERE id = ?1");
    let raw = conn
        .query_row(&sql, [id.to_string()], read_snapshot_row)
        .optional()
        .map_err(|error| storage_error("failed to load item snapshot", &error))?;
    raw.transpose()
}

/// Read all snapshots of the latest revision that owns snapshots for `item_id`.
///
/// Ordered with `primary` first, then secondary roles (`contact_sheet`).
pub fn snapshots_for_item_latest(conn: &Connection, item_id: ItemId) -> Result<Vec<ItemSnapshot>> {
    let latest_revision: Option<i64> = conn
        .query_row(
            "SELECT MAX(revision) FROM item_snapshots WHERE item_id = ?1",
            [item_id.to_string()],
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to read latest snapshot revision", &error))?;
    let Some(revision) = latest_revision else {
        return Ok(Vec::new());
    };
    let revision = u32::try_from(revision)
        .map_err(|_| IwError::storage("stored snapshot revision out of range"))?;
    snapshots_for_item_revision(conn, item_id, revision)
}

/// Read all snapshots for one specific `(item_id, revision)`.
pub fn snapshots_for_item_revision(
    conn: &Connection,
    item_id: ItemId,
    revision: u32,
) -> Result<Vec<ItemSnapshot>> {
    let sql = format!(
        "SELECT {SNAPSHOT_COLUMNS} FROM item_snapshots \
         WHERE item_id = ?1 AND revision = ?2 \
         ORDER BY CASE role WHEN 'primary' THEN 0 ELSE 1 END, role ASC"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare item snapshots query", &error))?;
    let rows = stmt
        .query_map(
            params![item_id.to_string(), i64::from(revision)],
            read_snapshot_row,
        )
        .map_err(|error| storage_error("failed to query item snapshots", &error))?;
    let mut out = Vec::new();
    for row in rows {
        let parsed =
            row.map_err(|error| storage_error("failed to read item snapshot row", &error))?;
        out.push(parsed?);
    }
    Ok(out)
}

/// Batch-load the latest `primary` snapshot for each item in `item_ids` (no N+1).
pub fn latest_primary_snapshots_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, ItemSnapshot>> {
    if item_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut map: HashMap<ItemId, ItemSnapshot> = HashMap::new();
    for chunk in item_ids.chunks(BATCH_SIZE) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM item_snapshots \
             WHERE role = 'primary' AND item_id IN ({placeholders}) \
             ORDER BY item_id ASC, revision DESC, created_at DESC"
        );
        let values: Vec<SqlValue> = chunk
            .iter()
            .map(|id| SqlValue::Text(id.to_string()))
            .collect();
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|error| storage_error("failed to prepare snapshots batch query", &error))?;
        let rows = stmt
            .query_map(params_from_iter(values), read_snapshot_row)
            .map_err(|error| storage_error("failed to query snapshots batch", &error))?;
        for row in rows {
            let snapshot =
                row.map_err(|error| storage_error("failed to read snapshot batch row", &error))??;
            map.entry(snapshot.item_id).or_insert(snapshot);
        }
    }
    Ok(map)
}

/// Batch-load all snapshots of the latest snapshotted revision for each item.
pub fn latest_snapshots_for_items(
    conn: &Connection,
    item_ids: &[ItemId],
) -> Result<HashMap<ItemId, Vec<ItemSnapshot>>> {
    if item_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut grouped: HashMap<ItemId, (u32, Vec<ItemSnapshot>)> = HashMap::new();
    for chunk in item_ids.chunks(BATCH_SIZE) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM item_snapshots \
             WHERE item_id IN ({placeholders}) \
             ORDER BY item_id ASC, revision DESC, CASE role WHEN 'primary' THEN 0 ELSE 1 END, role ASC"
        );
        let values: Vec<SqlValue> = chunk
            .iter()
            .map(|id| SqlValue::Text(id.to_string()))
            .collect();
        let mut stmt = conn.prepare(&sql).map_err(|error| {
            storage_error("failed to prepare latest snapshots batch query", &error)
        })?;
        let rows = stmt
            .query_map(params_from_iter(values), read_snapshot_row)
            .map_err(|error| storage_error("failed to query latest snapshots batch", &error))?;
        for row in rows {
            let snapshot =
                row.map_err(|error| storage_error("failed to read latest snapshot row", &error))??;
            match grouped.get_mut(&snapshot.item_id) {
                Some((latest_rev, list)) => {
                    if snapshot.revision == *latest_rev {
                        list.push(snapshot);
                    }
                }
                None => {
                    grouped.insert(snapshot.item_id, (snapshot.revision, vec![snapshot]));
                }
            }
        }
    }
    Ok(grouped
        .into_iter()
        .map(|(item_id, (_rev, list))| (item_id, list))
        .collect())
}

fn read_snapshot_row(row: &Row<'_>) -> rusqlite::Result<Result<ItemSnapshot>> {
    let raw_id: String = row.get(0)?;
    let raw_item_id: String = row.get(1)?;
    let raw_revision: i64 = row.get(2)?;
    let raw_role: String = row.get(3)?;
    let raw_kind: String = row.get(4)?;
    let object_key: String = row.get(5)?;
    let sha256: String = row.get(6)?;
    let mime_type: String = row.get(7)?;
    let raw_width: i64 = row.get(8)?;
    let raw_height: i64 = row.get(9)?;
    let raw_size: i64 = row.get(10)?;
    let meta_json: String = row.get(11)?;
    let raw_created_at: i64 = row.get(12)?;

    let parsed = (|| -> Result<ItemSnapshot> {
        let id = SnapshotId::parse(&raw_id, "id")?;
        let item_id = ItemId::parse(&raw_item_id, "item_id")?;
        let revision = u32::try_from(raw_revision)
            .map_err(|_| IwError::storage("stored snapshot revision out of range"))?;
        let role = SnapshotRole::parse(&raw_role)?;
        let kind = SnapshotKind::parse(&raw_kind)?;
        let width = u32::try_from(raw_width)
            .map_err(|_| IwError::storage("stored snapshot width out of range"))?;
        let height = u32::try_from(raw_height)
            .map_err(|_| IwError::storage("stored snapshot height out of range"))?;
        let size_bytes = u64::try_from(raw_size)
            .map_err(|_| IwError::storage("stored snapshot size_bytes out of range"))?;
        let created_at = ts_from_micros(raw_created_at)?;
        ItemSnapshot::from_parts(
            id,
            item_id,
            revision,
            role,
            kind,
            &object_key,
            &sha256,
            &mime_type,
            width,
            height,
            size_bytes,
            &meta_json,
            created_at,
        )
    })();
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use crate::objects::ObjectStore;
    use crate::repositories;
    use inflow_domain::enums::ItemType;
    use inflow_domain::models::Item;
    use inflow_domain::validate::utc_now;
    use inflow_testkit::TempDataDir;

    fn sample_snapshot(
        item_id: ItemId,
        revision: u32,
        role: SnapshotRole,
        seed: char,
    ) -> ItemSnapshot {
        let sha256 = std::iter::repeat_n(seed, 64).collect::<String>();
        let key = ObjectStore::key_for_sha256(&sha256).expect("key");
        ItemSnapshot::from_parts(
            SnapshotId::new_v7(),
            item_id,
            revision,
            role,
            SnapshotKind::Model3d,
            &key,
            &sha256,
            "image/png",
            640,
            640,
            12_345,
            r#"{"modelFormat":"FBX 7.4 Binary","meshCount":2}"#,
            utc_now(),
        )
        .expect("valid snapshot")
    }

    #[test]
    fn upsert_query_and_batch_prefer_latest_revision_and_primary_order() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open");
        let item_a = Item::new(ItemId::new_v7(), "Knight.fbx")
            .expect("item")
            .with_primary_type(ItemType::Model3d);
        let item_b = Item::new(ItemId::new_v7(), "Sword.glb")
            .expect("item")
            .with_primary_type(ItemType::Model3d);

        let snap_a_r1 = sample_snapshot(item_a.id(), 1, SnapshotRole::Primary, 'a');
        let snap_a_r2_primary = sample_snapshot(item_a.id(), 2, SnapshotRole::Primary, 'b');
        let snap_a_r2_sheet = sample_snapshot(item_a.id(), 2, SnapshotRole::ContactSheet, 'c');
        let snap_b_r1 = sample_snapshot(item_b.id(), 1, SnapshotRole::Primary, 'd');

        db.write(|tx| {
            repositories::insert_item(tx, &item_a)?;
            repositories::insert_item(tx, &item_b)?;
            upsert_item_snapshots(
                tx,
                &[
                    snap_a_r1.clone(),
                    snap_a_r2_sheet.clone(),
                    snap_a_r2_primary.clone(),
                    snap_b_r1.clone(),
                ],
            )?;
            Ok(())
        })
        .expect("seed");

        let latest_a = db
            .read(|conn| snapshots_for_item_latest(conn, item_a.id()))
            .expect("latest a");
        assert_eq!(latest_a.len(), 2);
        assert_eq!(latest_a[0].role, SnapshotRole::Primary);
        assert_eq!(latest_a[0].sha256, snap_a_r2_primary.sha256);
        assert_eq!(latest_a[1].role, SnapshotRole::ContactSheet);

        let batch = db
            .read(|conn| latest_primary_snapshots_for_items(conn, &[item_a.id(), item_b.id()]))
            .expect("batch");
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[&item_a.id()].sha256, snap_a_r2_primary.sha256);
        assert_eq!(batch[&item_b.id()].sha256, snap_b_r1.sha256);

        let by_id = db
            .read(|conn| snapshot_by_id(conn, snap_a_r2_primary.id))
            .expect("by id");
        assert_eq!(by_id, Some(snap_a_r2_primary));

        // Upsert on the same (item_id, revision, role) replaces cleanly.
        let replacement = sample_snapshot(item_a.id(), 2, SnapshotRole::Primary, 'e');
        db.write(|tx| upsert_item_snapshots(tx, std::slice::from_ref(&replacement)))
            .expect("replace");
        let after = db
            .read(|conn| snapshots_for_item_latest(conn, item_a.id()))
            .expect("after replace");
        assert_eq!(after.len(), 2);
        assert_eq!(after[0].sha256, replacement.sha256);
    }

    #[test]
    fn validation_rejects_svg_or_mismatched_object_key() {
        let sha256 = "a".repeat(64);
        let bad_key = ObjectStore::key_for_sha256(&"b".repeat(64)).expect("key");
        let good_key = ObjectStore::key_for_sha256(&sha256).expect("key");

        assert!(ItemSnapshot::from_parts(
            SnapshotId::new_v7(),
            ItemId::new_v7(),
            1,
            SnapshotRole::Primary,
            SnapshotKind::Model3d,
            &bad_key,
            &sha256,
            "image/png",
            640,
            640,
            100,
            "{}",
            utc_now(),
        )
        .is_err());

        assert!(ItemSnapshot::from_parts(
            SnapshotId::new_v7(),
            ItemId::new_v7(),
            1,
            SnapshotRole::Primary,
            SnapshotKind::Model3d,
            &good_key,
            &sha256,
            "image/svg+xml",
            640,
            640,
            100,
            "{}",
            utc_now(),
        )
        .is_err());
    }
}
