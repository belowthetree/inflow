//! Controlled local asset preview resolution and thumbnail generation.
//!
//! All desktop media previews (`<img>`, `<audio>`, `<video>`, PDF) resolve
//! through UUID pairs `(item_id, asset_id)` — never caller-supplied filesystem
//! paths — enforce soft-delete visibility and MIME allowlists, and reject active
//! document formats (`image/svg+xml`, `text/html`) to prevent WebView script
//! injection.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use iw_domain::enums::{SourceKind, StorageMode};
use iw_domain::ids::{AssetId, ItemId, SnapshotId};
use iw_domain::models::Asset;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::folders::{self, FolderEntryKind, FolderSampleStatus};
use iw_storage::objects::ObjectStore;
use iw_storage::repositories;
use iw_storage::snapshots::{self, ItemSnapshot, SnapshotRole};
use sha2::{Digest, Sha256};

use crate::core::IwCore;
use crate::dto::{AssetPreviewMeta, LibraryItem, Model3dSummary, SnapshotPreviewMeta};

/// Maximum pixel dimension (width or height) for cached image thumbnails.
pub const MAX_THUMBNAIL_EDGE: u32 = 480;
/// Maximum byte slice served in a single range chunk (4 MiB).
pub const MAX_RANGE_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum source image file size accepted for thumbnail decoding (32 MiB).
const MAX_THUMB_SOURCE_BYTES: u64 = 32 * 1024 * 1024;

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

/// Whether a MIME type is permitted on the `iw-asset://` media protocol.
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
                    .find(|source| source.kind() == iw_domain::enums::SourceKind::File)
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

        let decoded = image::ImageReader::open(&asset.path)
            .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to open image asset"))?
            .with_guessed_format()
            .map_err(|_| IwError::new(ErrorCode::ParseFailed, "failed to identify image format"))?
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
