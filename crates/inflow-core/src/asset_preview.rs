//! Controlled local asset preview resolution and thumbnail generation.
//!
//! All desktop media previews (`<img>`, `<audio>`, `<video>`, PDF) resolve
//! through UUID pairs `(item_id, asset_id)` — never caller-supplied filesystem
//! paths — enforce soft-delete visibility and MIME allowlists, and reject active
//! document formats (`image/svg+xml`, `text/html`) to prevent WebView script
//! injection.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel, SourceKind, StorageMode};
use inflow_domain::ids::{AssetId, ItemId, SnapshotId};
use inflow_domain::limits;
use inflow_domain::models::{Asset, Item, Source};
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::Db;
use inflow_storage::folders::{
    self, FolderEntryKind, FolderEntryQuery, FolderEntryRecord, FolderEntrySort,
    FolderSampleStatus, FolderSnapshotRecord,
};
use inflow_storage::objects::ObjectStore;
use inflow_storage::snapshots::{self, ItemSnapshot, SnapshotRole};
use inflow_storage::{repositories, vault};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::core::IwCore;
use crate::dto::{AssetPreviewMeta, LibraryItem, Model3dSummary, SnapshotPreviewMeta};

/// Maximum pixel dimension (width or height) for cached image thumbnails.
pub const MAX_THUMBNAIL_EDGE: u32 = 480;
/// Maximum byte slice served in a single range chunk (4 MiB).
pub const MAX_RANGE_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum source image file size accepted for thumbnail decoding (32 MiB).
const MAX_THUMB_SOURCE_BYTES: u64 = 32 * 1024 * 1024;
/// Low-detail JPEG ceiling for model visual inspection (80 KiB).
const VISION_LOW_MAX_BYTES: usize = 80 * 1024;
/// High-detail JPEG ceiling for model visual inspection (240 KiB).
const VISION_HIGH_MAX_BYTES: usize = 240 * 1024;

/// Bounded JPEG image preview encoded for multimodal AI/MCP inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisionPreviewResult {
    pub item_id: String,
    pub entry_id: Option<String>,
    pub detail: String,
    pub media_type: String,
    pub base64_data: String,
    pub byte_len: usize,
    pub width: u32,
    pub height: u32,
    pub label: String,
}

/// A verified local asset ready for streaming or thumbnail generation.
#[derive(Debug, Clone)]
pub struct ResolvedLocalAsset {
    pub item_id: String,
    pub asset_id: String,
    pub path: PathBuf,
    pub mime_type: String,
    pub size_bytes: u64,
    pub original_name: String,
    pub sha256: String,
    pub preview_kind: String,
}

/// Classify a normalized MIME type into a desktop preview kind.
///
/// Explicitly denies `image/svg+xml` and `text/html` as renderable media so
/// active documents cannot execute inside WebView media elements.
#[must_use]
pub fn preview_kind_for_mime(mime_type: &str) -> &'static str {
    let lower = mime_type.trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif" | "image/bmp" => {
            "image"
        }
        "application/pdf" => "pdf",
        "application/vnd.ms-package.3dmanufacturing-3dmodel+xml" => "model3d",
        _ if lower.starts_with("model/") => "model3d",
        _ if lower.starts_with("audio/") => "audio",
        _ if lower.starts_with("video/") => "video",
        _ => "file",
    }
}

/// Whether a MIME type is permitted on the `inflow-asset://` media protocol.
#[must_use]
pub fn is_allowed_preview_mime(mime_type: &str) -> bool {
    matches!(
        preview_kind_for_mime(mime_type),
        "image" | "audio" | "video" | "pdf"
    )
}

/// Build the wire preview summary for one stored asset.
#[must_use]
pub fn asset_preview_from_asset(asset: &Asset) -> AssetPreviewMeta {
    AssetPreviewMeta {
        asset_id: asset.id().to_string(),
        mime_type: asset.mime_type().to_owned(),
        original_name: asset.original_name().to_owned(),
        size_bytes: asset.size_bytes(),
        preview_kind: preview_kind_for_mime(asset.mime_type()).to_owned(),
    }
}

/// Pick the best previewable asset for an item (preferring the latest image/video/audio/pdf over generic files).
#[must_use]
pub fn best_asset_preview(assets: &[Asset]) -> Option<AssetPreviewMeta> {
    let chosen = assets
        .iter()
        .rev()
        .find(|asset| is_allowed_preview_mime(asset.mime_type()))
        .or_else(|| assets.last())?;
    Some(asset_preview_from_asset(chosen))
}

/// Pick the best previewable asset for `primary_type`.
///
/// Captured webpages store their images first and `snapshot.html` last, so
/// picking the first allowed image asset yields the cover thumbnail (and `None`
/// when a webpage has no archived images, avoiding exposing `snapshot.html`).
#[must_use]
pub fn best_asset_preview_for_item(
    primary_type: ItemType,
    assets: &[Asset],
) -> Option<AssetPreviewMeta> {
    if primary_type == ItemType::Webpage {
        let chosen = assets.iter().find(|asset| {
            preview_kind_for_mime(asset.mime_type()) == "image"
                && is_allowed_preview_mime(asset.mime_type())
        })?;
        return Some(asset_preview_from_asset(chosen));
    }
    best_asset_preview(assets)
}

/// Collect all previewable image assets attached to an item in capture order.
#[must_use]
pub fn media_assets_for_item(assets: &[Asset]) -> Option<Vec<AssetPreviewMeta>> {
    let images: Vec<AssetPreviewMeta> = assets
        .iter()
        .filter(|asset| {
            preview_kind_for_mime(asset.mime_type()) == "image"
                && is_allowed_preview_mime(asset.mime_type())
        })
        .map(asset_preview_from_asset)
        .collect();
    if images.is_empty() {
        None
    } else {
        Some(images)
    }
}

/// Convert one persisted `item_snapshots` row into the desktop wire preview DTO.
#[must_use]
pub fn snapshot_preview_from_row(snapshot: &ItemSnapshot) -> SnapshotPreviewMeta {
    SnapshotPreviewMeta {
        snapshot_id: snapshot.id.to_string(),
        role: snapshot.role.as_str().to_owned(),
        kind: snapshot.kind.as_str().to_owned(),
        mime_type: snapshot.mime_type.clone(),
        width: snapshot.width,
        height: snapshot.height,
        size_bytes: snapshot.size_bytes,
    }
}

/// Extract structured `Model3dSummary` metadata from a snapshot row's `meta_json`.
#[must_use]
pub fn model_summary_from_snapshot(snapshot: &ItemSnapshot) -> Option<Model3dSummary> {
    if snapshot.meta_json.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<Model3dSummary>(&snapshot.meta_json).ok()
}

/// Batch-apply parsed visual snapshots and 3D summaries onto projected `LibraryItem`s.
pub(crate) fn apply_item_snapshots(
    items: &mut [LibraryItem],
    snaps_by_item: &HashMap<ItemId, Vec<ItemSnapshot>>,
) {
    if snaps_by_item.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        let Ok(item_id) = ItemId::parse(&item.id, "item_id") else {
            continue;
        };
        let Some(snaps) = snaps_by_item.get(&item_id) else {
            continue;
        };
        if snaps.is_empty() {
            continue;
        }
        let primary = snaps
            .iter()
            .find(|snap| snap.role == SnapshotRole::Primary)
            .unwrap_or(&snaps[0]);
        item.snapshot_preview = Some(snapshot_preview_from_row(primary));
        item.snapshots = Some(snaps.iter().map(snapshot_preview_from_row).collect());
        item.model_summary = snaps.iter().find_map(model_summary_from_snapshot);
    }
}

impl IwCore {
    /// Resolve `(item_id, asset_id)` to a verified on-disk file inside a single
    /// consistent read snapshot.
    ///
    /// Rejects invalid UUIDs (`validation_error`), soft-deleted or unknown items
    /// (`item_not_found`), mismatched `asset.item_id`, disallowed MIME types
    /// such as SVG/HTML (`security_violation`), and invalid object keys.
    pub fn resolve_local_asset(
        &self,
        raw_item_id: &str,
        raw_asset_id: &str,
    ) -> Result<ResolvedLocalAsset> {
        let item_id = ItemId::parse(raw_item_id, "item_id")?;
        let asset_id = AssetId::parse(raw_asset_id, "asset_id")?;
        let db = self.db_handle();
        let (asset, reference_path) = db.snapshot(|conn| {
            let item = repositories::get_item(conn, item_id, false)?;
            if item.is_none() {
                return Err(IwError::item_not_found(item_id));
            }
            let asset = repositories::asset_by_id(conn, asset_id)?
                .ok_or_else(|| IwError::new(ErrorCode::ItemNotFound, "asset not found"))?;
            if asset.item_id() != item_id {
                return Err(IwError::new(ErrorCode::ItemNotFound, "asset not found"));
            }
            let reference_path = if asset.storage_mode() == StorageMode::Reference {
                let sources = repositories::sources_for_item(conn, item_id)?;
                sources
                    .into_iter()
                    .find(|source| source.kind() == inflow_domain::enums::SourceKind::File)
                    .map(|source| PathBuf::from(source.uri()))
            } else {
                None
            };
            Ok((asset, reference_path))
        })?;

        if !is_allowed_preview_mime(asset.mime_type()) {
            return Err(IwError::new(
                ErrorCode::SecurityViolation,
                "asset mime type is not allowed for direct preview",
            )
            .with_detail("mime_type", asset.mime_type()));
        }

        let path = match asset.storage_mode() {
            StorageMode::Managed => {
                let key = asset
                    .object_key()
                    .ok_or_else(|| IwError::object_store("managed asset is missing object key"))?;
                if !ObjectStore::is_valid_key(key) {
                    return Err(IwError::new(
                        ErrorCode::SecurityViolation,
                        "invalid object store key",
                    ));
                }
                let objects_root = self.data_dir().join("objects");
                let candidate = objects_root.join(key);
                if !candidate.is_file() {
                    return Err(IwError::object_store("managed asset bytes are missing"));
                }
                candidate
            }
            StorageMode::Reference => {
                let Some(path) = reference_path else {
                    return Err(IwError::new(
                        ErrorCode::FilesystemError,
                        "referenced file source is missing",
                    ));
                };
                if !path.is_file() {
                    return Err(IwError::new(
                        ErrorCode::FilesystemError,
                        "referenced file is unavailable",
                    ));
                }
                path
            }
            StorageMode::Inline => {
                return Err(IwError::validation(
                    "asset_id",
                    "inline assets do not have binary preview streams",
                ));
            }
        };

        let size_bytes = fs::metadata(&path)
            .map(|meta| meta.len())
            .unwrap_or_else(|_| asset.size_bytes());

        Ok(ResolvedLocalAsset {
            item_id: item_id.to_string(),
            asset_id: asset_id.to_string(),
            path,
            mime_type: asset.mime_type().to_owned(),
            size_bytes,
            original_name: asset.original_name().to_owned(),
            sha256: asset.sha256().to_owned(),
            preview_kind: preview_kind_for_mime(asset.mime_type()).to_owned(),
        })
    }

    /// Resolve a previewable raster image inside a captured folder strictly by
    /// `(item_id, entry_id)` UUIDs — never caller-supplied filesystem paths.
    ///
    /// Rejects non-images (including SVG/HTML), secret-flagged files, symlinks,
    /// path traversal outside the captured folder root, and soft-deleted items.
    pub fn resolve_folder_entry_asset(
        &self,
        raw_item_id: &str,
        raw_entry_id: &str,
    ) -> Result<ResolvedLocalAsset> {
        let item_id = ItemId::parse(raw_item_id, "item_id")?;
        let entry_uuid = uuid::Uuid::parse_str(raw_entry_id.trim())
            .map_err(|_| IwError::validation("entry_id", "entry_id must be a canonical UUID"))?;
        let entry_id = entry_uuid.hyphenated().to_string();

        let db = self.db_handle();
        let (entry, root_path) = db.snapshot(|conn| {
            let Some(_item) = repositories::get_item(conn, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            let entry = folders::get_entry_by_id(conn, &entry_id)?
                .ok_or_else(|| IwError::new(ErrorCode::ItemNotFound, "folder entry not found"))?;
            if entry.item_id != item_id {
                return Err(IwError::new(
                    ErrorCode::ItemNotFound,
                    "folder entry not found",
                ));
            }
            let sources = repositories::sources_for_item(conn, item_id)?;
            let root = sources
                .into_iter()
                .find(|source| source.kind() == SourceKind::Folder)
                .map(|source| source.uri().to_owned())
                .ok_or_else(|| {
                    IwError::new(ErrorCode::FilesystemError, "folder source path is missing")
                })?;
            Ok((entry, root))
        })?;

        if entry.entry_kind != FolderEntryKind::File
            || entry.sample_status == FolderSampleStatus::SkippedSecret
        {
            return Err(IwError::security_violation(
                "folder entry is not eligible for media preview",
            ));
        }

        let mime_type = match entry
            .extension
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            Some("gif") => "image/gif",
            Some("bmp") => "image/bmp",
            _ => {
                return Err(IwError::security_violation(
                    "folder entry file type is not allowed for direct preview",
                ));
            }
        };

        let target = crate::folder::resolve_validated_child_path(
            Path::new(&root_path),
            &entry.relative_path,
        )?;
        let meta = fs::symlink_metadata(&target).map_err(|_| {
            IwError::new(ErrorCode::FilesystemError, "referenced file is unavailable")
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(IwError::security_violation(
                "folder entry target must be a regular file",
            ));
        }
        let size_bytes = meta.len();
        let mtime_micros = entry.mtime.map_or(0, |ts| ts.timestamp_micros());
        let cache_key = format!(
            "{:x}",
            Sha256::digest(format!("folder:{entry_id}:{size_bytes}:{mtime_micros}").as_bytes())
        );

        Ok(ResolvedLocalAsset {
            item_id: item_id.to_string(),
            asset_id: entry_id,
            path: target,
            mime_type: mime_type.to_owned(),
            size_bytes,
            original_name: entry.name,
            sha256: cache_key,
            preview_kind: "image".to_owned(),
        })
    }

    /// Resolve a parsed visual snapshot (e.g. 3D model render) strictly by
    /// `(item_id, snapshot_id)` UUIDs — never caller-supplied filesystem paths.
    ///
    /// Enforces soft-delete visibility, item ownership, raster image MIME
    /// allowlist (no SVG/HTML), and `ObjectStore::is_valid_key`.
    pub fn resolve_item_snapshot(
        &self,
        raw_item_id: &str,
        raw_snapshot_id: &str,
    ) -> Result<ResolvedLocalAsset> {
        let item_id = ItemId::parse(raw_item_id, "item_id")?;
        let snapshot_id = SnapshotId::parse(raw_snapshot_id, "snapshot_id")?;

        let db = self.db_handle();
        let snapshot = db.snapshot(|conn| {
            if repositories::get_item(conn, item_id, false)?.is_none() {
                return Err(IwError::item_not_found(item_id));
            }
            let snap = snapshots::snapshot_by_id(conn, snapshot_id)?
                .ok_or_else(|| IwError::new(ErrorCode::ItemNotFound, "snapshot not found"))?;
            if snap.item_id != item_id {
                return Err(IwError::new(ErrorCode::ItemNotFound, "snapshot not found"));
            }
            Ok(snap)
        })?;

        if preview_kind_for_mime(&snapshot.mime_type) != "image" {
            return Err(IwError::new(
                ErrorCode::SecurityViolation,
                "snapshot mime type is not an allowed raster image",
            )
            .with_detail("mime_type", snapshot.mime_type.as_str()));
        }

        if !ObjectStore::is_valid_key(&snapshot.object_key) {
            return Err(IwError::new(
                ErrorCode::SecurityViolation,
                "invalid snapshot object store key",
            ));
        }
        let objects_root = self.data_dir().join("objects");
        let path = objects_root.join(&snapshot.object_key);
        if !path.is_file() {
            return Err(IwError::object_store("snapshot bytes are missing"));
        }

        let size_bytes = fs::metadata(&path)
            .map(|meta| meta.len())
            .unwrap_or(snapshot.size_bytes);
        let ext = match snapshot.mime_type.as_str() {
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            _ => "png",
        };

        Ok(ResolvedLocalAsset {
            item_id: item_id.to_string(),
            asset_id: snapshot_id.to_string(),
            path,
            mime_type: snapshot.mime_type,
            size_bytes,
            original_name: format!("{}.{ext}", snapshot.role.as_str()),
            sha256: snapshot.sha256,
            preview_kind: "image".to_owned(),
        })
    }

    /// Generate (or read from `<data>/cache/thumbs/<sha256>.jpg`) a bounded
    /// thumbnail for an image asset.
    pub fn read_asset_thumbnail(
        &self,
        asset: &ResolvedLocalAsset,
    ) -> Result<(Vec<u8>, &'static str)> {
        if asset.preview_kind != "image" {
            return Err(IwError::validation(
                "thumb",
                "thumbnails are only available for image assets",
            ));
        }
        if asset.size_bytes > MAX_THUMB_SOURCE_BYTES {
            return Err(IwError::new(
                ErrorCode::InputTooLarge,
                "image asset exceeds thumbnail decode ceiling",
            ));
        }
        let thumbs_dir = self.data_dir().join("cache").join("thumbs");
        let cache_path = thumbs_dir.join(format!("{}.jpg", asset.sha256));
        if cache_path.is_file() {
            if let Ok(bytes) = fs::read(&cache_path) {
                if !bytes.is_empty() {
                    return Ok((bytes, "image/jpeg"));
                }
            }
        }

        let mut reader = image::ImageReader::open(&asset.path)
            .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to open image asset"))?
            .with_guessed_format()
            .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to identify image format"))?;
        reader.limits(captured_image_decode_limits());
        let decoded = reader
            .decode()
            .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to decode image asset"))?;
        let resized = decoded.thumbnail(MAX_THUMBNAIL_EDGE, MAX_THUMBNAIL_EDGE);
        let rgb = resized.to_rgb8();
        let mut out = Cursor::new(Vec::new());
        rgb.write_to(&mut out, image::ImageFormat::Jpeg)
            .map_err(|_| IwError::internal("failed to encode thumbnail"))?;
        let bytes = out.into_inner();

        if fs::create_dir_all(&thumbs_dir).is_ok() {
            let tmp = thumbs_dir.join(format!("{}.{}.tmp", asset.sha256, uuid::Uuid::now_v7()));
            if let Ok(mut file) = File::create(&tmp) {
                if file.write_all(&bytes).is_ok() {
                    let _ = fs::rename(&tmp, &cache_path);
                } else {
                    let _ = fs::remove_file(&tmp);
                }
            }
        }

        Ok((bytes, "image/jpeg"))
    }

    /// Encode a privacy-checked, bounded JPEG preview of an image item, snapshot,
    /// or folder image entry for multimodal Agent/MCP consumption.
    pub fn view_item_image_preview(
        &self,
        item_id: &str,
        entry_id: Option<&str>,
        detail: &str,
        allow_local_only: bool,
    ) -> Result<VisionPreviewResult> {
        let db = self.db_handle();
        view_item_image_preview_with_db(
            &db,
            self.data_dir(),
            item_id,
            entry_id,
            detail,
            allow_local_only,
        )
    }

    /// Batch-enrich item metadata for search tools (`kind`, `source`, compact
    /// `folder` child matches, and lightweight visual preview handles).
    pub fn enrich_search_hits(
        &self,
        item_ids: &[String],
        query: &str,
        allow_local_only: bool,
    ) -> Result<Value> {
        let db = self.db_handle();
        enrich_search_hits_with_db(&db, item_ids, query, allow_local_only)
    }

    /// Search or paginate files and directories inside a scanned folder item.
    pub fn list_folder_entries_compact(
        &self,
        item_id: &str,
        query: Option<&str>,
        entry_type: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Value> {
        let db = self.db_handle();
        list_folder_entries_with_db(&db, item_id, query, entry_type, limit, offset)
    }
}

pub(crate) fn safe_source_label(item: &Item, sources: &[Source]) -> Option<String> {
    if item.primary_type() == ItemType::Folder {
        return Some(format!("folder:{}", item.title()));
    }
    let first = sources.first()?;
    match first.kind() {
        SourceKind::Url => Some(first.uri().to_owned()),
        SourceKind::Folder => Some(format!("folder:{}", item.title())),
        SourceKind::File => Path::new(first.uri())
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty()),
        SourceKind::Text => None,
    }
}

fn extension_mime_type(ext: Option<&str>) -> Option<&'static str> {
    match ext.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        Some("bmp") => Some("image/bmp"),
        _ => None,
    }
}

fn clean_preview_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "image".to_owned();
    }
    Path::new(trimmed)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "image".to_owned())
}

pub(crate) fn preview_handles_for_item(
    conn: &inflow_storage::db::Connection,
    item: &Item,
    assets: &[Asset],
    snapshot: Option<&ItemSnapshot>,
    folder_snapshot: Option<&FolderSnapshotRecord>,
    has_secret: bool,
    allow_local_only: bool,
) -> Result<(Vec<Value>, Option<&'static str>)> {
    if item.security_level() == SecurityLevel::Secret || has_secret {
        return Ok((Vec::new(), Some("secret")));
    }

    let mut handles: Vec<Value> = Vec::new();
    for asset in assets {
        if preview_kind_for_mime(asset.mime_type()) == "image"
            && is_allowed_preview_mime(asset.mime_type())
        {
            handles.push(json!({
                "label": clean_preview_label(asset.original_name()),
                "media_type": asset.mime_type(),
            }));
            break;
        }
    }
    if let Some(snap) = snapshot {
        if preview_kind_for_mime(&snap.mime_type) == "image"
            && is_allowed_preview_mime(&snap.mime_type)
        {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "label".to_owned(),
                Value::String(format!("{} snapshot", item.title())),
            );
            obj.insert(
                "media_type".to_owned(),
                Value::String(snap.mime_type.clone()),
            );
            if snap.width > 0 {
                obj.insert("width".to_owned(), Value::from(snap.width));
            }
            if snap.height > 0 {
                obj.insert("height".to_owned(), Value::from(snap.height));
            }
            handles.push(Value::Object(obj));
        }
    }
    if let Some(fsnap) = folder_snapshot {
        let entries = folders::list_preview_image_entries(conn, &fsnap.id, 3)?;
        for entry in entries {
            if handles.len() >= 3 {
                break;
            }
            let Some(mime) = extension_mime_type(entry.extension.as_deref()) else {
                continue;
            };
            handles.push(json!({
                "entry_id": entry.id,
                "label": clean_preview_label(&entry.name),
                "media_type": mime,
            }));
        }
    }

    if handles.is_empty() {
        return Ok((Vec::new(), None));
    }

    let restricted = !allow_local_only
        && (item.security_level() == SecurityLevel::Private
            || item.cloud_policy() == CloudPolicy::LocalOnly);
    if restricted {
        return Ok((Vec::new(), Some("local_only")));
    }
    Ok((handles, None))
}

pub(crate) fn enrich_search_hits_with_db(
    db: &Db,
    item_ids: &[String],
    query: &str,
    allow_local_only: bool,
) -> Result<Value> {
    let mut parsed_ids = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in item_ids {
        if let Ok(id) = ItemId::parse(raw, "item_id") {
            if seen.insert(id) {
                parsed_ids.push(id);
            }
        }
        if parsed_ids.len() >= 24 {
            break;
        }
    }
    if parsed_ids.is_empty() {
        return Ok(json!({ "items": {} }));
    }

    let trimmed_query = query.trim().to_owned();
    db.snapshot(|conn| {
        let items = repositories::items_by_ids(conn, &parsed_ids, false)?;
        let active_ids: Vec<ItemId> = items.iter().map(Item::id).collect();
        let sources_map = repositories::sources_for_items(conn, &active_ids)?;
        let assets_map = repositories::assets_for_items(conn, &active_ids)?;
        let secret_ids = vault::items_with_secret(conn, &active_ids)?;
        let item_snaps = snapshots::latest_primary_snapshots_for_items(conn, &active_ids)?;

        let mut enriched = serde_json::Map::new();
        for item in items {
            let id = item.id();
            let id_str = id.to_string();
            let has_secret = secret_ids.contains(&id);
            let is_secret = item.security_level() == SecurityLevel::Secret || has_secret;
            let sources = sources_map.get(&id).map(Vec::as_slice).unwrap_or(&[]);
            let assets = assets_map.get(&id).map(Vec::as_slice).unwrap_or(&[]);
            let snapshot = item_snaps.get(&id);
            let folder_snapshot = if item.primary_type() == ItemType::Folder && !is_secret {
                folders::latest_snapshot_for_item(conn, id)?
            } else {
                None
            };
            let (previews, preview_reason) = preview_handles_for_item(
                conn,
                &item,
                assets,
                snapshot,
                folder_snapshot.as_ref(),
                has_secret,
                allow_local_only,
            )?;

            let mut entry = serde_json::Map::new();
            entry.insert(
                "kind".to_owned(),
                Value::String(item.primary_type().as_str().to_owned()),
            );
            if let Some(source) = safe_source_label(&item, sources) {
                entry.insert("source".to_owned(), Value::String(source));
            }
            if let Some(fsnap) = folder_snapshot {
                let mut folder_obj = serde_json::Map::new();
                folder_obj.insert(
                    "folder_kind".to_owned(),
                    Value::String(fsnap.folder_kind.as_str().to_owned()),
                );
                folder_obj.insert("total_files".to_owned(), Value::from(fsnap.total_files));
                folder_obj.insert("total_dirs".to_owned(), Value::from(fsnap.total_dirs));
                folder_obj.insert("total_bytes".to_owned(), Value::from(fsnap.total_bytes));
                let sample_paths: Vec<Value> = folders::list_sampled_entries(conn, &fsnap.id, 3)?
                    .into_iter()
                    .map(|row| Value::String(row.relative_path))
                    .collect();
                if !sample_paths.is_empty() {
                    folder_obj.insert("sample_paths".to_owned(), Value::Array(sample_paths));
                }
                if !trimmed_query.is_empty() {
                    let matched = folders::list_entries(
                        conn,
                        &fsnap.id,
                        &FolderEntryQuery {
                            parent_path: None,
                            search: Some(trimmed_query.as_str()),
                            format_family: None,
                            entry_kind: None,
                            sort: FolderEntrySort::Importance,
                            limit: 5,
                            offset: 0,
                        },
                    )?;
                    let matched_children: Vec<Value> = matched
                        .entries
                        .into_iter()
                        .map(|child| compact_folder_child_json(&child))
                        .collect();
                    if !matched_children.is_empty() {
                        if matched.total > matched_children.len() as u64 {
                            folder_obj.insert(
                                "matched_children_total".to_owned(),
                                Value::from(matched.total),
                            );
                        }
                        folder_obj.insert(
                            "matched_children".to_owned(),
                            Value::Array(matched_children),
                        );
                    }
                }
                entry.insert("folder".to_owned(), Value::Object(folder_obj));
            }
            if !previews.is_empty() {
                entry.insert("previews".to_owned(), Value::Array(previews));
            } else if let Some(reason) = preview_reason {
                entry.insert(
                    "preview_unavailable_reason".to_owned(),
                    Value::String(reason.to_owned()),
                );
            }
            enriched.insert(id_str, Value::Object(entry));
        }
        Ok(json!({ "items": Value::Object(enriched) }))
    })
}

fn compact_folder_child_json(record: &FolderEntryRecord) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("entry_id".to_owned(), Value::String(record.id.clone()));
    obj.insert(
        "path".to_owned(),
        Value::String(record.relative_path.clone()),
    );
    obj.insert("name".to_owned(), Value::String(record.name.clone()));
    let kind = if record.entry_kind == FolderEntryKind::Dir {
        "directory"
    } else {
        record.format_family.as_str()
    };
    obj.insert("kind".to_owned(), Value::String(kind.to_owned()));
    if let Some(ext) = record.extension.as_deref().filter(|e| !e.is_empty()) {
        obj.insert("extension".to_owned(), Value::String(ext.to_owned()));
    }
    if record.entry_kind == FolderEntryKind::File {
        obj.insert("size_bytes".to_owned(), Value::from(record.size_bytes));
    }
    if record.sample_status != FolderSampleStatus::SkippedSecret {
        if let Some(excerpt) = record.excerpt.as_deref() {
            let trimmed = excerpt.trim();
            if !trimmed.is_empty() {
                let clipped: String = trimmed.chars().take(160).collect();
                obj.insert("excerpt".to_owned(), Value::String(clipped));
            }
        }
        if extension_mime_type(record.extension.as_deref()).is_some() {
            obj.insert("has_preview".to_owned(), Value::Bool(true));
        }
    }
    Value::Object(obj)
}

pub(crate) fn list_folder_entries_with_db(
    db: &Db,
    raw_item_id: &str,
    query: Option<&str>,
    entry_type: Option<&str>,
    limit: u32,
    offset: u32,
) -> Result<Value> {
    let item_id = ItemId::parse(raw_item_id, "item_id")?;
    let clamped_limit = limit.clamp(1, 50);
    let cleaned_query = query.map(str::trim).filter(|q| !q.is_empty());
    let (entry_kind, format_family_owned) = match entry_type
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("") => (None, None),
        Some("dir" | "directory" | "folder") => (Some(FolderEntryKind::Dir), None),
        Some("file") => (Some(FolderEntryKind::File), None),
        Some("markdown" | "text" | "document" | "doc") => (None, Some("doc".to_owned())),
        Some("video" | "audio" | "media") => (None, Some("media".to_owned())),
        Some(other) => (None, Some(other.to_owned())),
    };

    db.snapshot(|conn| {
        let Some(item) = repositories::get_item(conn, item_id, false)? else {
            return Err(IwError::item_not_found(item_id));
        };
        let has_secret = !vault::items_with_secret(conn, &[item_id])?.is_empty();
        if item.security_level() == SecurityLevel::Secret || has_secret {
            return Err(IwError::security_violation(
                "secret items cannot be listed via folder entries",
            ));
        }
        if item.primary_type() != ItemType::Folder {
            return Err(IwError::validation("item_id", "item is not a folder"));
        }
        let Some(snap) = folders::latest_snapshot_for_item(conn, item_id)? else {
            return Ok(json!({
                "item_id": item_id.to_string(),
                "total": 0,
                "entries": [],
            }));
        };
        let page = folders::list_entries(
            conn,
            &snap.id,
            &FolderEntryQuery {
                parent_path: None,
                search: cleaned_query,
                format_family: format_family_owned.as_deref(),
                entry_kind,
                sort: FolderEntrySort::Importance,
                limit: clamped_limit,
                offset,
            },
        )?;
        let entries: Vec<Value> = page
            .entries
            .into_iter()
            .map(|row| compact_folder_child_json(&row))
            .collect();
        Ok(json!({
            "item_id": item_id.to_string(),
            "total": page.total,
            "entries": entries,
        }))
    })
}

pub(crate) fn view_item_image_preview_with_db(
    db: &Db,
    data_dir: &Path,
    raw_item_id: &str,
    raw_entry_id: Option<&str>,
    raw_detail: &str,
    allow_local_only: bool,
) -> Result<VisionPreviewResult> {
    let item_id = ItemId::parse(raw_item_id, "item_id")?;
    let detail = match raw_detail.trim().to_ascii_lowercase().as_str() {
        "" | "low" => "low",
        "high" => "high",
        _ => return Err(IwError::validation("detail", "detail must be low or high")),
    };
    let entry_id_clean = match raw_entry_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(raw) => {
            let uuid = uuid::Uuid::parse_str(raw).map_err(|_| {
                IwError::validation("entry_id", "entry_id must be a canonical UUID")
            })?;
            Some(uuid.hyphenated().to_string())
        }
        None => None,
    };

    enum VisionSource {
        FolderEntry {
            entry: FolderEntryRecord,
            root_path: String,
        },
        Asset {
            asset: Asset,
            reference_path: Option<PathBuf>,
        },
        Snapshot {
            snapshot: ItemSnapshot,
            label: String,
        },
    }

    let source = db.snapshot(|conn| {
        let Some(item) = repositories::get_item(conn, item_id, false)? else {
            return Err(IwError::item_not_found(item_id));
        };
        let has_secret = !vault::items_with_secret(conn, &[item_id])?.is_empty();
        if item.security_level() == SecurityLevel::Secret || has_secret {
            return Err(IwError::security_violation(
                "secret items cannot be viewed as images",
            ));
        }
        if !allow_local_only
            && (item.security_level() == SecurityLevel::Private
                || item.cloud_policy() == CloudPolicy::LocalOnly)
        {
            return Err(IwError::security_violation(
                "local_only or private images cannot be sent to a remote model or MCP client",
            ));
        }

        if let Some(ref eid) = entry_id_clean {
            let entry = folders::get_entry_by_id(conn, eid)?
                .ok_or_else(|| IwError::new(ErrorCode::ItemNotFound, "folder entry not found"))?;
            if entry.item_id != item_id {
                return Err(IwError::new(
                    ErrorCode::ItemNotFound,
                    "folder entry not found",
                ));
            }
            let sources = repositories::sources_for_item(conn, item_id)?;
            let root = sources
                .into_iter()
                .find(|s| s.kind() == SourceKind::Folder)
                .map(|s| s.uri().to_owned())
                .ok_or_else(|| {
                    IwError::new(ErrorCode::FilesystemError, "folder source path is missing")
                })?;
            return Ok(VisionSource::FolderEntry {
                entry,
                root_path: root,
            });
        }

        let assets = repositories::assets_for_item(conn, item_id)?;
        if let Some(asset) = assets.into_iter().find(|asset| {
            preview_kind_for_mime(asset.mime_type()) == "image"
                && is_allowed_preview_mime(asset.mime_type())
        }) {
            let reference_path = if asset.storage_mode() == StorageMode::Reference {
                repositories::sources_for_item(conn, item_id)?
                    .into_iter()
                    .find(|s| s.kind() == SourceKind::File)
                    .map(|s| PathBuf::from(s.uri()))
            } else {
                None
            };
            return Ok(VisionSource::Asset {
                asset,
                reference_path,
            });
        }

        let mut snaps = snapshots::latest_primary_snapshots_for_items(conn, &[item_id])?;
        if let Some(snap) = snaps.remove(&item_id) {
            if preview_kind_for_mime(&snap.mime_type) == "image"
                && is_allowed_preview_mime(&snap.mime_type)
            {
                return Ok(VisionSource::Snapshot {
                    snapshot: snap,
                    label: clean_preview_label(item.title()),
                });
            }
        }

        Err(IwError::validation(
            "item_id",
            "item has no visual image preview; pass entry_id for a folder image",
        ))
    })?;

    let (disk_path, size_bytes, label) = match source {
        VisionSource::FolderEntry { entry, root_path } => {
            if entry.entry_kind != FolderEntryKind::File
                || entry.sample_status == FolderSampleStatus::SkippedSecret
                || extension_mime_type(entry.extension.as_deref()).is_none()
            {
                return Err(IwError::security_violation(
                    "folder entry is not a viewable image",
                ));
            }
            let target = crate::folder::resolve_validated_child_path(
                Path::new(&root_path),
                &entry.relative_path,
            )?;
            let meta = fs::symlink_metadata(&target).map_err(|_| {
                IwError::new(
                    ErrorCode::FilesystemError,
                    "referenced image is unavailable",
                )
            })?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(IwError::security_violation(
                    "folder entry image target is invalid",
                ));
            }
            (target, meta.len(), clean_preview_label(&entry.name))
        }
        VisionSource::Asset {
            asset,
            reference_path,
        } => {
            let target = match asset.storage_mode() {
                StorageMode::Managed => {
                    let key = asset.object_key().ok_or_else(|| {
                        IwError::object_store("managed asset is missing object key")
                    })?;
                    if !ObjectStore::is_valid_key(key) {
                        return Err(IwError::security_violation("invalid object store key"));
                    }
                    let path = data_dir.join("objects").join(key);
                    if !path.is_file() {
                        return Err(IwError::object_store("managed asset bytes are missing"));
                    }
                    path
                }
                StorageMode::Reference => {
                    let Some(path) = reference_path else {
                        return Err(IwError::new(
                            ErrorCode::FilesystemError,
                            "referenced image source is missing",
                        ));
                    };
                    let meta = fs::symlink_metadata(&path).map_err(|_| {
                        IwError::new(
                            ErrorCode::FilesystemError,
                            "referenced image is unavailable",
                        )
                    })?;
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(IwError::security_violation(
                            "referenced image symlink is not followed",
                        ));
                    }
                    path
                }
                StorageMode::Inline => {
                    return Err(IwError::validation(
                        "item_id",
                        "inline assets do not have image previews",
                    ));
                }
            };
            let size = fs::metadata(&target)
                .map(|m| m.len())
                .unwrap_or_else(|_| asset.size_bytes());
            (target, size, clean_preview_label(asset.original_name()))
        }
        VisionSource::Snapshot { snapshot, label } => {
            if !ObjectStore::is_valid_key(&snapshot.object_key) {
                return Err(IwError::security_violation(
                    "invalid snapshot object store key",
                ));
            }
            let target = data_dir.join("objects").join(&snapshot.object_key);
            if !target.is_file() {
                return Err(IwError::object_store("snapshot bytes are missing"));
            }
            let size = fs::metadata(&target)
                .map(|m| m.len())
                .unwrap_or(snapshot.size_bytes);
            (target, size, label)
        }
    };

    if size_bytes > MAX_THUMB_SOURCE_BYTES {
        return Err(IwError::new(
            ErrorCode::InputTooLarge,
            "image exceeds vision decode size ceiling",
        ));
    }

    let (base64_data, byte_len, width, height) = encode_vision_jpeg(&disk_path, detail)?;
    Ok(VisionPreviewResult {
        item_id: item_id.to_string(),
        entry_id: entry_id_clean,
        detail: detail.to_owned(),
        media_type: "image/jpeg".to_owned(),
        base64_data,
        byte_len,
        width,
        height,
        label,
    })
}

fn encode_vision_jpeg(path: &Path, detail: &str) -> Result<(String, usize, u32, u32)> {
    let mut reader = image::ImageReader::open(path)
        .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to open image asset"))?
        .with_guessed_format()
        .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to identify image format"))?;
    reader.limits(captured_image_decode_limits());
    let decoded = reader
        .decode()
        .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to decode image asset"))?;

    let (primary_edge, max_bytes, qualities, fallback_edge) = if detail == "high" {
        (1024u32, VISION_HIGH_MAX_BYTES, [84u8, 72, 58], 768u32)
    } else {
        (512u32, VISION_LOW_MAX_BYTES, [80u8, 65, 50], 384u32)
    };

    let primary = decoded.thumbnail(primary_edge, primary_edge);
    let primary_rgb = primary.to_rgb8();
    let (pw, ph) = primary_rgb.dimensions();
    let mut best_bytes: Option<Vec<u8>> = None;
    let mut best_dims = (pw, ph);

    for quality in qualities {
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        primary_rgb
            .write_with_encoder(encoder)
            .map_err(|_| IwError::internal("failed to encode vision preview jpeg"))?;
        best_bytes = Some(out);
        if best_bytes.as_ref().is_some_and(|b| b.len() <= max_bytes) {
            break;
        }
    }

    if best_bytes.as_ref().is_some_and(|b| b.len() > max_bytes) {
        let fallback = decoded.thumbnail(fallback_edge, fallback_edge);
        let fallback_rgb = fallback.to_rgb8();
        let (fw, fh) = fallback_rgb.dimensions();
        let mut out = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 50);
        fallback_rgb
            .write_with_encoder(encoder)
            .map_err(|_| IwError::internal("failed to encode vision preview jpeg"))?;
        best_bytes = Some(out);
        best_dims = (fw, fh);
        if best_bytes.as_ref().is_some_and(|b| b.len() > max_bytes) {
            let tiny = decoded.thumbnail(256, 256);
            let tiny_rgb = tiny.to_rgb8();
            let (tw, th) = tiny_rgb.dimensions();
            let mut out = Vec::new();
            let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 45);
            tiny_rgb
                .write_with_encoder(encoder)
                .map_err(|_| IwError::internal("failed to encode vision preview jpeg"))?;
            best_bytes = Some(out);
            best_dims = (tw, th);
        }
    }

    let bytes = best_bytes.unwrap_or_default();
    let byte_len = bytes.len();
    let base64_data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok((base64_data, byte_len, best_dims.0, best_dims.1))
}

/// Read an inclusive byte range `[start, end]` from a verified file path.
pub fn read_file_range(path: &Path, start: u64, end_inclusive: u64) -> Result<Vec<u8>> {
    if end_inclusive < start {
        return Err(IwError::validation("range", "invalid byte range"));
    }
    let length = end_inclusive - start + 1;
    let clamped = length.min(MAX_RANGE_CHUNK_BYTES);
    let mut file = File::open(path).map_err(|_| {
        IwError::new(
            ErrorCode::FilesystemError,
            "failed to open asset for preview",
        )
    })?;
    file.seek(SeekFrom::Start(start)).map_err(|_| {
        IwError::new(
            ErrorCode::FilesystemError,
            "failed to seek asset for preview",
        )
    })?;
    let mut buffer = vec![0u8; usize::try_from(clamped).unwrap_or(0)];
    let mut total_read = 0usize;
    while total_read < buffer.len() {
        let read = file
            .read(&mut buffer[total_read..])
            .map_err(|_| IwError::new(ErrorCode::FilesystemError, "failed to read asset bytes"))?;
        if read == 0 {
            break;
        }
        total_read += read;
    }
    buffer.truncate(total_read);
    Ok(buffer)
}

/// Parse an HTTP `Range: bytes=START-[END]` header into `(start, end_inclusive)`.
#[must_use]
pub fn parse_byte_range(header: &str, total_size: u64) -> Option<(u64, u64)> {
    if total_size == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (raw_start, raw_end) = first.split_once('-')?;
    if raw_start.is_empty() {
        let suffix: u64 = raw_end.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_size.saturating_sub(suffix);
        return Some((start, total_size - 1));
    }
    let start: u64 = raw_start.trim().parse().ok()?;
    if start >= total_size {
        return None;
    }
    let end = if raw_end.trim().is_empty() {
        (start.saturating_add(MAX_RANGE_CHUNK_BYTES - 1)).min(total_size - 1)
    } else {
        let parsed_end: u64 = raw_end.trim().parse().ok()?;
        if parsed_end < start {
            return None;
        }
        parsed_end
            .min(total_size - 1)
            .min(start.saturating_add(MAX_RANGE_CHUNK_BYTES - 1))
    };
    Some((start, end))
}

/// Bounded decoder limits shared across captured/archived raster images to
/// reject decompression bombs before pixel buffers are allocated.
pub(crate) fn captured_image_decode_limits() -> image::Limits {
    let mut decode_limits = image::Limits::default();
    decode_limits.max_image_width = Some(limits::MAX_CAPTURED_IMAGE_DIMENSION);
    decode_limits.max_image_height = Some(limits::MAX_CAPTURED_IMAGE_DIMENSION);
    decode_limits.max_alloc = Some(limits::MAX_CAPTURED_IMAGE_PIXELS.saturating_mul(8));
    decode_limits
}

/// Inspect raw raster bytes strictly by magic header and dimensions.
///
/// Only `PNG`, `JPEG`, `WebP`, `GIF` and `BMP` are accepted; `SVG`, `HTML` and
/// mismatched MIME/extension tricks are rejected.
pub(crate) fn inspect_raster_image(
    bytes: &[u8],
    min_dim: u32,
) -> Option<(&'static str, &'static str, u32, u32)> {
    let format = image::guess_format(bytes).ok()?;
    let (mime, ext) = match format {
        image::ImageFormat::Png => ("image/png", "png"),
        image::ImageFormat::Jpeg => ("image/jpeg", "jpg"),
        image::ImageFormat::WebP => ("image/webp", "webp"),
        image::ImageFormat::Gif => ("image/gif", "gif"),
        image::ImageFormat::Bmp => ("image/bmp", "bmp"),
        _ => return None,
    };
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(captured_image_decode_limits());
    let (width, height) = reader.into_dimensions().ok()?;
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width < min_dim
        || height < min_dim
        || width > limits::MAX_CAPTURED_IMAGE_DIMENSION
        || height > limits::MAX_CAPTURED_IMAGE_DIMENSION
        || pixels > limits::MAX_CAPTURED_IMAGE_PIXELS
    {
        return None;
    }
    Some((mime, ext, width, height))
}

/// Validate captured raster image bytes against magic allowlist and
/// decompression-bomb dimension/pixel ceilings.
pub(crate) fn inspect_captured_raster_image(
    bytes: &[u8],
) -> Result<(&'static str, &'static str, u32, u32)> {
    let Some((mime, ext, width, height)) = inspect_raster_image(bytes, 1) else {
        return Err(IwError::validation(
            "bytes",
            "仅支持 PNG、JPEG、WebP、GIF 或 BMP 静态栅格图片",
        )
        .with_detail("reason", "image_unsupported_format"));
    };
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width > limits::MAX_CAPTURED_IMAGE_DIMENSION
        || height > limits::MAX_CAPTURED_IMAGE_DIMENSION
        || pixels > limits::MAX_CAPTURED_IMAGE_PIXELS
    {
        return Err(IwError::validation("bytes", "图片分辨率超出允许上限")
            .with_detail("reason", "image_dimensions_exceeded"));
    }
    Ok((mime, ext, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_allowlist_blocks_svg_and_html_script_vectors() {
        assert_eq!(preview_kind_for_mime("image/png"), "image");
        assert_eq!(preview_kind_for_mime("image/webp"), "image");
        assert_eq!(preview_kind_for_mime("audio/mpeg"), "audio");
        assert_eq!(preview_kind_for_mime("video/mp4"), "video");
        assert_eq!(preview_kind_for_mime("application/pdf"), "pdf");
        assert!(!is_allowed_preview_mime("image/svg+xml"));
        assert!(!is_allowed_preview_mime("text/html"));
        assert!(!is_allowed_preview_mime("application/javascript"));
    }

    #[test]
    fn byte_range_parser_clamps_and_rejects_inverted_ranges() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_byte_range("bytes=900-", 1000), Some((900, 999)));
        assert_eq!(parse_byte_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_byte_range("bytes=500-400", 1000), None);
        assert_eq!(parse_byte_range("bytes=1000-1200", 1000), None);
    }
}
