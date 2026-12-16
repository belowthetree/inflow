//! First-class folder capture, health inspection, lazy tree browsing,
//! rescan/relocate lifecycle, child-file promotion and safe location lookup.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use serde_json::Value;

use inflow_domain::enums::{
    ActorKind, ItemFormat, ItemType, JobStatus, JobType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::ids::{ItemId, RevisionId, SourceId};
use inflow_domain::limits;
use inflow_domain::models::{Item, ItemDetail, JsonMap, Revision, Source};
use inflow_domain::validate::{normalize_title, utc_now};
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::models::JobListQuery;
use inflow_jobs::queue::JobQueue;
use inflow_jobs::repository as job_repo;
use inflow_parsing::{is_secret_file_name, FolderDiffSummary, FolderStatsPayload, CATEGORY_FOLDER};
use inflow_storage::folders::{
    self, FolderEntryKind, FolderEntryQuery, FolderEntryRecord, FolderEntrySort,
    FolderSampleStatus, FolderSnapshotRecord,
};
use inflow_storage::repositories;
use inflow_storage::watch::{
    self as watch_store, UpsertWatchTarget, WatchDriveKind, WatchMode, WatchStatus,
    WatchTargetKind, WatchTargetRecord,
};

use crate::core::{ensure_private_stays_local, project_item_watch_status, IwCore};
use crate::dto::{
    CaptureFileInput, CaptureFolderInput, CaptureFolderResult, CapturePathResult,
    FolderAnalysisDto, FolderCardSummary, FolderDiffDto, FolderEntryDto, FolderEntryPageDto,
    FolderExtensionStatDto, FolderFormatBreakdownDto, FolderHealth, FolderLargestFileDto,
    FolderPreviewImageDto, FolderSnapshotView, FolderSubdirStatDto, LibraryItem,
    ListFolderEntriesInput, OpenItemLocationInput, PromoteFolderFileInput, PromoteFolderFileResult,
    RelocateFolderInput, RescanFolderResult,
};
use crate::watch::{detect_drive_kind, load_watch_settings};

/// Safe on-disk location resolved strictly from persisted DB state for OS reveal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedItemLocation {
    /// Open a directory window in the OS file manager.
    Directory(PathBuf),
    /// Open the parent folder and highlight this specific file/directory.
    SelectTarget(PathBuf),
}

/// Whether a file extension is eligible for safe raster image previews.
#[must_use]
pub fn is_previewable_raster_extension(ext: Option<&str>) -> bool {
    matches!(
        ext.map(str::to_ascii_lowercase).as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")
    )
}

/// Strip Windows verbatim `\\?\` prefix after `canonicalize`.
pub(crate) fn strip_verbatim_prefix(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    text.into_owned()
}

/// Expand leading `~` against user home directory.
fn expand_home(raw: &str) -> PathBuf {
    let is_tilde = raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\");
    if !is_tilde {
        return PathBuf::from(raw);
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let rest = raw[1..].trim_start_matches(['/', '\\']);
        let mut path = PathBuf::from(home);
        if !rest.is_empty() {
            path.push(rest);
        }
        return path;
    }
    PathBuf::from(raw)
}

/// Validate and canonicalize a candidate folder path, refusing disk roots and OS system directories.
pub fn resolve_capture_folder_path(raw: &str) -> Result<(PathBuf, String, String)> {
    if raw.trim().is_empty() {
        return Err(IwError::validation("path", "path must be non-empty text"));
    }
    if raw.contains('\0') {
        return Err(IwError::validation(
            "path",
            "path must be text without NUL bytes",
        ));
    }
    let candidate = expand_home(raw.trim());
    let absolute = if candidate.is_absolute() {
        candidate
    } else {
        std::env::current_dir()
            .map_err(|_| IwError::validation("path", "folder path cannot be resolved"))?
            .join(&candidate)
    };
    let meta = fs::metadata(&absolute).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => IwError::validation("path", "folder does not exist"),
        _ => IwError::validation("path", "folder path cannot be inspected"),
    })?;
    if !meta.is_dir() {
        return Err(IwError::validation(
            "path",
            "path must point to a directory",
        ));
    }
    let canonical = fs::canonicalize(&absolute)
        .map_err(|_| IwError::validation("path", "folder path cannot be resolved"))?;
    let recorded = strip_verbatim_prefix(&canonical);
    let clean_path = PathBuf::from(&recorded);

    if is_disallowed_root_or_system_dir(&clean_path) {
        return Err(IwError::validation(
            "path",
            "请选择具体的项目或资料子文件夹（不支持直接收入磁盘根目录或系统目录）",
        )
        .with_detail("reason", "disallowed_root_or_system_folder"));
    }

    let folder_name = clean_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| {
            IwError::validation("path", "请选择具体的项目或资料子文件夹（目录缺少名称）")
                .with_detail("reason", "folder_missing_name")
        })?;

    Ok((canonical, recorded, folder_name))
}

fn is_disallowed_root_or_system_dir(path: &Path) -> bool {
    if path.parent().is_none() {
        return true;
    }

    #[cfg(windows)]
    {
        let normalized = path
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        // Reject drive roots like "c:" or "\\server\share"
        if normalized.len() <= 2 && normalized.ends_with(':') {
            return true;
        }
        // Reject Windows system roots (on any drive letter)
        let after_drive = normalized.get(2..).unwrap_or(normalized.as_str());
        if matches!(
            after_drive,
            "\\windows"
                | "\\program files"
                | "\\program files (x86)"
                | "\\programdata"
                | "\\$recycle.bin"
                | "\\system volume information"
                | "\\recovery"
        ) {
            return true;
        }
        if let Some(windir) = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot"))
        {
            let sys_norm = windir
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
            if !sys_norm.is_empty() && normalized == sys_norm {
                return true;
            }
        }
        false
    }

    #[cfg(not(windows))]
    {
        let unix_norm = path
            .to_string_lossy()
            .trim_end_matches('/')
            .to_ascii_lowercase();
        matches!(
            unix_norm.as_str(),
            "" | "/"
                | "/bin"
                | "/sbin"
                | "/usr"
                | "/etc"
                | "/var"
                | "/dev"
                | "/proc"
                | "/sys"
                | "/system"
                | "/library"
                | "/applications"
                | "/private"
                | "/private/var"
                | "/private/etc"
                | "/private/tmp"
                | "/volumes"
                | "/cores"
        )
    }
}

/// Validate a stored relative path and verify its canonical filesystem target stays within `root`.
pub(crate) fn resolve_validated_child_path(root: &Path, raw_relative: &str) -> Result<PathBuf> {
    let trimmed = raw_relative.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(IwError::validation(
            "relative_path",
            "relative_path must be non-empty text without NUL bytes",
        ));
    }
    let normalized_rel = trimmed.replace('\\', "/");
    let rel_path = Path::new(&normalized_rel);
    let mut clean_rel = PathBuf::new();
    for component in rel_path.components() {
        match component {
            Component::Normal(part) => clean_rel.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(IwError::security_violation(
                    "relative_path must stay within the captured folder",
                ));
            }
        }
    }
    if clean_rel.as_os_str().is_empty() {
        return Err(IwError::validation(
            "relative_path",
            "relative_path must point to an entry inside the folder",
        ));
    }

    let canonical_root = fs::canonicalize(root).map_err(|_| {
        IwError::new(
            ErrorCode::FilesystemError,
            "captured folder is unavailable on disk",
        )
    })?;
    let joined = canonical_root.join(&clean_rel);
    let symlink_meta = fs::symlink_metadata(&joined).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => IwError::new(
            ErrorCode::FilesystemError,
            "referenced entry no longer exists",
        ),
        _ => IwError::new(
            ErrorCode::FilesystemError,
            "referenced entry cannot be inspected",
        ),
    })?;
    if symlink_meta.file_type().is_symlink() {
        return Err(IwError::security_violation(
            "symbolic links inside captured folders are not followed",
        ));
    }
    let canonical_target = fs::canonicalize(&joined).map_err(|_| {
        IwError::new(
            ErrorCode::FilesystemError,
            "referenced entry cannot be resolved",
        )
    })?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err(IwError::security_violation(
            "resolved path escapes the captured folder boundary",
        ));
    }
    Ok(canonical_target)
}

/// Convert a storage `FolderSnapshotRecord` + optional `Item.summary` into a compact card summary.
pub(crate) fn folder_card_summary_from_snapshot(
    snapshot: &FolderSnapshotRecord,
    item_summary: Option<&str>,
) -> FolderCardSummary {
    let stats: FolderStatsPayload = serde_json::from_str(&snapshot.stats_json).unwrap_or_default();
    let analysis_overview = snapshot
        .analysis_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<FolderAnalysisDto>(raw).ok())
        .map(|analysis| analysis.overview)
        .filter(|text| !text.trim().is_empty());

    FolderCardSummary {
        folder_kind: snapshot.folder_kind.as_str().to_owned(),
        scan_status: snapshot.scan_status.as_str().to_owned(),
        total_files: snapshot.total_files,
        total_dirs: snapshot.total_dirs,
        total_bytes: snapshot.total_bytes,
        sampled_files: snapshot.sampled_files,
        overview: analysis_overview.or_else(|| item_summary.map(str::to_owned)),
        format_breakdown: stats
            .format_breakdown
            .into_iter()
            .map(|bucket| FolderFormatBreakdownDto {
                family: bucket.family,
                file_count: bucket.file_count,
                total_bytes: bucket.total_bytes,
                ratio: bucket.ratio,
            })
            .collect(),
    }
}

fn entry_dto_from_record(record: FolderEntryRecord) -> FolderEntryDto {
    let is_previewable_image = record.entry_kind == FolderEntryKind::File
        && record.sample_status != FolderSampleStatus::SkippedSecret
        && is_previewable_raster_extension(record.extension.as_deref());
    FolderEntryDto {
        id: record.id,
        relative_path: record.relative_path,
        parent_path: record.parent_path,
        name: record.name,
        entry_kind: record.entry_kind.as_str().to_owned(),
        extension: record.extension,
        format_family: record.format_family,
        size_bytes: record.size_bytes,
        child_count: record.child_count,
        mtime: record.mtime,
        depth: record.depth,
        importance_rank: record.importance_rank,
        sample_status: record.sample_status.as_str().to_owned(),
        excerpt: record.excerpt,
        linked_item_id: record.linked_item_id.map(|id| id.to_string()),
        is_previewable_image,
    }
}

fn check_folder_health(root_path: &str, snapshot: Option<&FolderSnapshotRecord>) -> FolderHealth {
    let path = Path::new(root_path);
    let Ok(meta) = fs::metadata(path) else {
        return FolderHealth::Missing;
    };
    if !meta.is_dir() {
        return FolderHealth::Missing;
    }
    if let Some(snap) = snapshot {
        if let Ok(modified) = meta.modified() {
            let mtime: DateTime<Utc> = modified.into();
            if mtime > snap.scanned_at + chrono::Duration::seconds(2) {
                return FolderHealth::StaleHint;
            }
        }
    }
    FolderHealth::Ok
}

fn active_analyze_job_in(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    item_id: ItemId,
) -> Result<Option<String>> {
    let query = JobListQuery {
        status: None,
        item_id: Some(item_id),
        job_type: Some(JobType::AnalyzeFolder),
        subject_type: None,
        limit: 20,
        offset: 0,
    };
    let jobs = job_repo::list(tx, &query)?;
    let active = jobs.into_iter().find(|job| {
        matches!(
            job.status(),
            JobStatus::Queued | JobStatus::Running | JobStatus::RetryWait
        )
    });
    Ok(active.map(|job| job.id().to_string()))
}

fn enqueue_rescan_job_in(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    item_id: ItemId,
    revision: u32,
    now: DateTime<Utc>,
) -> Result<String> {
    if let Some(existing_id) = active_analyze_job_in(tx, item_id)? {
        return Ok(existing_id);
    }
    let key = format!(
        "analyze_folder:rescan:{item_id}:r{revision}:{}",
        uuid::Uuid::now_v7()
    );
    let enqueued = JobQueue::enqueue_in(
        tx,
        item_id,
        JobType::AnalyzeFolder,
        0,
        limits::DEFAULT_MAX_ATTEMPTS,
        Some(&key),
        now,
    )?;
    Ok(enqueued.job.id().to_string())
}

impl IwCore {
    /// Capture a local folder as a first-class reference item (L0 sync write tx).
    ///
    /// - Re-dropping/capturing the same canonical folder path deduplicates to the
    ///   existing active item and enqueues an incremental fingerprint rescan.
    /// - Defaults `cloud_policy` to `cloud_allowed` for normal folders so AI folder
    ///   synthesis runs out-of-the-box (while strictly guarding secret files and
    ///   never transmitting absolute root path prefixes).
    pub fn capture_folder(&self, input: CaptureFolderInput) -> Result<CaptureFolderResult> {
        let CaptureFolderInput {
            path,
            title,
            security_level,
            cloud_policy,
            source_app,
            metadata,
            enqueue_analyze,
        } = input;

        let security_level = security_level.unwrap_or(SecurityLevel::Normal);
        if security_level == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "secret content must not be stored in the main database",
            )
            .with_detail("field", "security_level"));
        }
        let cloud_policy =
            cloud_policy.unwrap_or_else(|| crate::core::default_cloud_policy(security_level));
        ensure_private_stays_local(security_level, cloud_policy)?;

        let source_app = source_app
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let metadata = metadata.unwrap_or_default();

        let (canonical, recorded, folder_name) = resolve_capture_folder_path(&path)?;
        let resolved_title = match title {
            Some(explicit) => normalize_title(&explicit)?,
            None => normalize_title(&folder_name)?,
        };

        // Check deduplication against active folder items with the same canonical path.
        let existing_id = self
            .db_handle()
            .read(|conn| folders::find_active_folder_item_by_path(conn, &recorded))?;

        if let Some(item_id) = existing_id {
            let now = utc_now();
            let job_id = if enqueue_analyze {
                let job_id = self.db_handle().write(|tx| {
                    let Some(item) = repositories::get_item(tx, item_id, false)? else {
                        return Err(IwError::item_not_found(item_id));
                    };
                    enqueue_rescan_job_in(tx, item_id, item.current_revision(), now)
                })?;
                self.notify_worker();
                Some(job_id)
            } else {
                None
            };
            let item = self
                .get_item(&item_id.to_string())?
                .ok_or_else(|| IwError::item_not_found(item_id))?;
            return Ok(CaptureFolderResult {
                item,
                job_id,
                deduplicated: true,
            });
        }

        let now = utc_now();
        let item_id = ItemId::new_v7();
        let drive_kind = detect_drive_kind(&canonical);
        let initial_watch_status = if drive_kind == WatchDriveKind::Network {
            WatchStatus::UnsupportedDrive
        } else {
            WatchStatus::Active
        };
        let watch_target = UpsertWatchTarget {
            item_id,
            target_kind: WatchTargetKind::Folder,
            canonical_path: recorded.clone(),
            watch_mode: WatchMode::Inherit,
            drive_kind,
            status: initial_watch_status,
            last_size_bytes: None,
            last_mtime_us: None,
            last_sha256: None,
            last_fingerprint: None,
            updated_at: now,
        };
        let item = Item::from_parts(
            item_id,
            &resolved_title,
            ItemType::Folder,
            security_level,
            cloud_policy,
            1,
            now,
            now,
            None,
            None,
            Some(CATEGORY_FOLDER),
            &[],
            Some(ItemFormat::Folder.as_str()),
        )?;
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            SourceKind::Folder,
            &recorded,
            now,
            source_app.as_deref(),
            metadata,
        )?;
        let mut details = JsonMap::new();
        details.insert(
            "storage_mode".to_owned(),
            Value::String(StorageMode::Reference.as_str().to_owned()),
        );
        details.insert("folder_name".to_owned(), Value::String(folder_name));
        let mut patch = JsonMap::new();
        patch.insert(
            "operation".to_owned(),
            Value::String("capture_folder".to_owned()),
        );
        patch.insert("details".to_owned(), Value::Object(details));
        let revision = Revision::from_parts(
            RevisionId::new_v7(),
            item_id,
            1,
            patch,
            ActorKind::User,
            now,
        )?;

        let job_id = self.db_handle().write(|tx| {
            repositories::insert_item(tx, &item)?;
            repositories::add_source(tx, &source)?;
            repositories::add_revision(tx, &revision)?;
            watch_store::upsert_watch_target(tx, &watch_target)?;
            if enqueue_analyze {
                let enqueued = JobQueue::enqueue_in(
                    tx,
                    item_id,
                    JobType::AnalyzeFolder,
                    0,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    None,
                    now,
                )?;
                Ok(Some(enqueued.job.id().to_string()))
            } else {
                Ok(None)
            }
        })?;

        if job_id.is_some() {
            self.notify_worker();
        }
        self.refresh_watch_targets();
        self.record_capture_event(&item_id.to_string());

        let detail = ItemDetail::new(item, vec![source], Vec::new(), Vec::new(), vec![revision]);
        let mut item_dto = crate::core::project_library_item(&detail);
        if let Ok(settings) = load_watch_settings(self.db()) {
            let record = WatchTargetRecord {
                item_id,
                target_kind: WatchTargetKind::Folder,
                canonical_path: watch_target.canonical_path,
                watch_mode: WatchMode::Inherit,
                drive_kind,
                status: initial_watch_status,
                last_size_bytes: None,
                last_mtime_us: None,
                last_sha256: None,
                last_fingerprint: None,
                last_event_at: None,
                last_synced_at: Some(now),
                last_pipeline_at: None,
                consecutive_triggers: 0,
                cooldown_until: None,
                dirty_while_running: false,
                deferred_reason: None,
                last_error_code: None,
                updated_at: now,
            };
            item_dto.watch_status = Some(project_item_watch_status(
                &record,
                StorageMode::Reference,
                &settings,
            ));
        }
        Ok(CaptureFolderResult {
            item: item_dto,
            job_id,
            deduplicated: false,
        })
    }

    /// Unified path capture for mixed drag-and-drop batches: automatically routes
    /// directories to `capture_folder` and regular files to `capture_file`.
    pub fn capture_path(
        &self,
        raw_path: &str,
        source_app: Option<String>,
    ) -> Result<CapturePathResult> {
        if raw_path.trim().is_empty() {
            return Err(IwError::validation("path", "path must be non-empty text"));
        }
        if raw_path.contains('\0') {
            return Err(IwError::validation(
                "path",
                "path must be text without NUL bytes",
            ));
        }
        let candidate = expand_home(raw_path.trim());
        let absolute = if candidate.is_absolute() {
            candidate
        } else {
            std::env::current_dir()
                .map_err(|_| IwError::validation("path", "path cannot be resolved"))?
                .join(&candidate)
        };
        let meta = fs::metadata(&absolute).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => IwError::validation("path", "path does not exist"),
            _ => IwError::validation("path", "path cannot be inspected"),
        })?;

        if meta.is_dir() {
            let captured = self.capture_folder(CaptureFolderInput {
                path: raw_path.to_owned(),
                source_app,
                enqueue_analyze: true,
                ..CaptureFolderInput::default()
            })?;
            Ok(CapturePathResult {
                kind: "folder".to_owned(),
                item: captured.item,
                job_id: captured.job_id,
                deduplicated: captured.deduplicated,
            })
        } else {
            let captured = self.capture_file(CaptureFileInput {
                path: raw_path.to_owned(),
                source_app,
                enqueue_parse: true,
                ..CaptureFileInput::default()
            })?;
            Ok(CapturePathResult {
                kind: "file".to_owned(),
                item: captured.item,
                job_id: captured.job_id,
                deduplicated: false,
            })
        }
    }

    /// Read the latest folder snapshot, statistics, AI/rule analysis, preview images
    /// and live filesystem health for one folder item.
    pub fn get_folder_snapshot(&self, raw_item_id: &str) -> Result<FolderSnapshotView> {
        let item_id = ItemId::parse(raw_item_id, "item_id")?;
        let (item, root_path, snapshot, preview_entries, sampled_entries) =
            self.db_handle().snapshot(|conn| {
                let Some(item) = repositories::get_item(conn, item_id, false)? else {
                    return Err(IwError::item_not_found(item_id));
                };
                let sources = repositories::sources_for_item(conn, item_id)?;
                let root_path = sources
                    .into_iter()
                    .find(|s| s.kind() == SourceKind::Folder)
                    .map(|s| s.uri().to_owned())
                    .ok_or_else(|| {
                        IwError::validation("item_id", "item is not a captured folder")
                    })?;
                let snapshot = folders::latest_snapshot_for_item(conn, item_id)?;
                let (previews, sampled) = if let Some(ref snap) = snapshot {
                    (
                        folders::list_preview_image_entries(
                            conn,
                            &snap.id,
                            limits::MAX_FOLDER_PREVIEW_IMAGES as u32,
                        )?,
                        folders::list_sampled_entries(
                            conn,
                            &snap.id,
                            limits::MAX_FOLDER_SAMPLED_FILES as u32,
                        )?,
                    )
                } else {
                    (Vec::new(), Vec::new())
                };
                Ok((item, root_path, snapshot, previews, sampled))
            })?;

        let health = check_folder_health(&root_path, snapshot.as_ref());

        let Some(snap) = snapshot else {
            return Ok(FolderSnapshotView {
                item_id: item_id.to_string(),
                root_path,
                health,
                has_snapshot: false,
                snapshot_id: None,
                revision: None,
                fingerprint: None,
                folder_kind: None,
                scan_status: None,
                total_files: 0,
                total_dirs: 0,
                total_bytes: 0,
                indexed_files: 0,
                sampled_files: 0,
                skipped_ignored: 0,
                skipped_unreadable: 0,
                max_depth_reached: 0,
                latest_mtime: None,
                scanned_at: None,
                git_branch: None,
                tech_signals: Vec::new(),
                ignored_dir_names: Vec::new(),
                truncated_reason: None,
                recent_7d_files: 0,
                recent_30d_files: 0,
                secret_files_skipped: 0,
                format_breakdown: Vec::new(),
                top_extensions: Vec::new(),
                top_subdirs: Vec::new(),
                largest_files: Vec::new(),
                analysis: None,
                rule_summary: item.summary().map(str::to_owned),
                diff: None,
                preview_images: Vec::new(),
                sampled_entries: Vec::new(),
            });
        };

        let stats: FolderStatsPayload = serde_json::from_str(&snap.stats_json).unwrap_or_default();
        let analysis: Option<FolderAnalysisDto> = snap
            .analysis_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok());
        let diff: Option<FolderDiffDto> = snap
            .diff_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<FolderDiffSummary>(raw).ok())
            .map(|d| FolderDiffDto {
                added_count: d.added_count,
                removed_count: d.removed_count,
                modified_count: d.modified_count,
                sample_added: d.sample_added,
                sample_removed: d.sample_removed,
                sample_modified: d.sample_modified,
            });

        let preview_images = preview_entries
            .into_iter()
            .map(|entry| FolderPreviewImageDto {
                entry_id: entry.id,
                relative_path: entry.relative_path,
                name: entry.name,
                size_bytes: entry.size_bytes,
                extension: entry.extension,
            })
            .collect();
        let sampled_dtos = sampled_entries
            .into_iter()
            .map(entry_dto_from_record)
            .collect();

        Ok(FolderSnapshotView {
            item_id: item_id.to_string(),
            root_path,
            health,
            has_snapshot: true,
            snapshot_id: Some(snap.id),
            revision: Some(snap.revision),
            fingerprint: Some(snap.fingerprint),
            folder_kind: Some(snap.folder_kind.as_str().to_owned()),
            scan_status: Some(snap.scan_status.as_str().to_owned()),
            total_files: snap.total_files,
            total_dirs: snap.total_dirs,
            total_bytes: snap.total_bytes,
            indexed_files: snap.indexed_files,
            sampled_files: snap.sampled_files,
            skipped_ignored: snap.skipped_ignored,
            skipped_unreadable: snap.skipped_unreadable,
            max_depth_reached: snap.max_depth_reached,
            latest_mtime: snap.latest_mtime,
            scanned_at: Some(snap.scanned_at),
            git_branch: stats.git_branch,
            tech_signals: stats.tech_signals,
            ignored_dir_names: stats.ignored_dir_names,
            truncated_reason: stats.truncated_reason,
            recent_7d_files: stats.recent_7d_files,
            recent_30d_files: stats.recent_30d_files,
            secret_files_skipped: stats.secret_files_skipped,
            format_breakdown: stats
                .format_breakdown
                .into_iter()
                .map(|b| FolderFormatBreakdownDto {
                    family: b.family,
                    file_count: b.file_count,
                    total_bytes: b.total_bytes,
                    ratio: b.ratio,
                })
                .collect(),
            top_extensions: stats
                .top_extensions
                .into_iter()
                .map(|e| FolderExtensionStatDto {
                    extension: e.extension,
                    file_count: e.file_count,
                    total_bytes: e.total_bytes,
                })
                .collect(),
            top_subdirs: stats
                .top_subdirs
                .into_iter()
                .map(|s| FolderSubdirStatDto {
                    path: s.path,
                    name: s.name,
                    file_count: s.file_count,
                    total_bytes: s.total_bytes,
                })
                .collect(),
            largest_files: stats
                .largest_files
                .into_iter()
                .map(|f| FolderLargestFileDto {
                    relative_path: f.relative_path,
                    name: f.name,
                    size_bytes: f.size_bytes,
                    format_family: f.format_family,
                })
                .collect(),
            analysis,
            rule_summary: item.summary().map(str::to_owned),
            diff,
            preview_images,
            sampled_entries: sampled_dtos,
        })
    }

    /// Lazy-load directory tree nodes or search within the latest folder snapshot.
    pub fn list_folder_entries(
        &self,
        input: &ListFolderEntriesInput,
    ) -> Result<FolderEntryPageDto> {
        let item_id = ItemId::parse(&input.item_id, "item_id")?;
        let entry_kind = input
            .entry_kind
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(FolderEntryKind::parse)
            .transpose()?;
        let sort = FolderEntrySort::parse(input.sort.as_deref())?;

        self.db_handle().snapshot(|conn| {
            let Some(_item) = repositories::get_item(conn, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            let Some(snap) = folders::latest_snapshot_for_item(conn, item_id)? else {
                return Ok(FolderEntryPageDto {
                    snapshot_id: String::new(),
                    entries: Vec::new(),
                    total: 0,
                });
            };
            let page = folders::list_entries(
                conn,
                &snap.id,
                &FolderEntryQuery {
                    parent_path: input.parent_path.as_deref(),
                    search: input.search.as_deref(),
                    format_family: input.format_family.as_deref(),
                    entry_kind,
                    sort,
                    limit: input.limit.unwrap_or(folders::DEFAULT_FOLDER_ENTRIES_LIMIT),
                    offset: input.offset.unwrap_or(0),
                },
            )?;
            Ok(FolderEntryPageDto {
                snapshot_id: snap.id,
                entries: page
                    .entries
                    .into_iter()
                    .map(entry_dto_from_record)
                    .collect(),
                total: page.total,
            })
        })
    }

    /// Enqueue an incremental rescan for an existing folder item.
    pub fn rescan_folder(&self, raw_item_id: &str) -> Result<RescanFolderResult> {
        let item_id = ItemId::parse(raw_item_id, "item_id")?;
        let now = utc_now();
        let job_id = self.db_handle().write(|tx| {
            let Some(item) = repositories::get_item(tx, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            let sources = repositories::sources_for_item(tx, item_id)?;
            if !sources.iter().any(|s| s.kind() == SourceKind::Folder) {
                return Err(IwError::validation(
                    "item_id",
                    "item is not a captured folder",
                ));
            }
            enqueue_rescan_job_in(tx, item_id, item.current_revision(), now)
        })?;
        self.notify_worker();
        let item = self
            .get_item(&item_id.to_string())?
            .ok_or_else(|| IwError::item_not_found(item_id))?;
        Ok(RescanFolderResult { item, job_id })
    }

    /// Rebind a moved/renamed folder item to a new local directory without losing
    /// its `item_id`, relations, narratives or manual metadata.
    pub fn relocate_folder(&self, input: &RelocateFolderInput) -> Result<RescanFolderResult> {
        let item_id = ItemId::parse(&input.item_id, "item_id")?;
        let (canonical, recorded, _folder_name) = resolve_capture_folder_path(&input.path)?;
        let drive_kind = detect_drive_kind(&canonical);
        let now = utc_now();

        let job_id = self.db_handle().write(|tx| {
            let Some(item) = repositories::get_item(tx, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            if let Some(other_id) = folders::find_active_folder_item_by_path(tx, &recorded)? {
                if other_id != item_id {
                    return Err(IwError::validation(
                        "path",
                        "目标路径已被信息库中的另一个文件夹条目占用",
                    )
                    .with_detail("reason", "folder_path_occupied")
                    .with_detail("existing_item_id", other_id.to_string()));
                }
            }
            if !folders::update_folder_source_path(tx, item_id, &recorded)? {
                return Err(IwError::validation(
                    "item_id",
                    "item is not a captured folder",
                ));
            }
            watch_store::update_watch_target_path(tx, item_id, &recorded, drive_kind, now)?;
            enqueue_rescan_job_in(tx, item_id, item.current_revision(), now)
        })?;

        self.notify_worker();
        self.refresh_watch_targets();

        let item = self
            .get_item(&item_id.to_string())?
            .ok_or_else(|| IwError::item_not_found(item_id))?;
        Ok(RescanFolderResult { item, job_id })
    }

    /// Promote a single child file inside a captured folder into a standalone library item,
    /// recording the link on `folder_entries.linked_item_id` and creating a relation edge.
    pub fn promote_folder_file(
        &self,
        input: &PromoteFolderFileInput,
    ) -> Result<PromoteFolderFileResult> {
        let folder_item_id = ItemId::parse(&input.item_id, "item_id")?;
        let normalized_rel = input.relative_path.trim().replace('\\', "/");
        if normalized_rel.is_empty() {
            return Err(IwError::validation(
                "relative_path",
                "relative_path must not be empty",
            ));
        }

        let (folder_item, root_path, snapshot_id, existing_linked) =
            self.db_handle().snapshot(|conn| {
                let Some(item) = repositories::get_item(conn, folder_item_id, false)? else {
                    return Err(IwError::item_not_found(folder_item_id));
                };
                let sources = repositories::sources_for_item(conn, folder_item_id)?;
                let root = sources
                    .into_iter()
                    .find(|s| s.kind() == SourceKind::Folder)
                    .map(|s| s.uri().to_owned())
                    .ok_or_else(|| {
                        IwError::validation("item_id", "item is not a captured folder")
                    })?;
                let snap = folders::latest_snapshot_for_item(conn, folder_item_id)?;
                let existing_linked = if let Some(ref s) = snap {
                    if let Some(entry) = folders::get_entry_by_path(conn, &s.id, &normalized_rel)? {
                        if let Some(linked_id) = entry.linked_item_id {
                            if repositories::get_item(conn, linked_id, false)?.is_some() {
                                Some(linked_id)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok((item, root, snap.map(|s| s.id), existing_linked))
            })?;

        if let Some(linked_id) = existing_linked {
            let existing = self
                .get_item(&linked_id.to_string())?
                .ok_or_else(|| IwError::item_not_found(linked_id))?;
            return Ok(PromoteFolderFileResult {
                item: existing,
                job_id: None,
                already_promoted: true,
            });
        }

        let target = resolve_validated_child_path(Path::new(&root_path), &normalized_rel)?;
        let file_name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_secret_file_name(&file_name) {
            return Err(IwError::security_violation(
                "敏感凭据文件受保护，不支持从文件夹直接收入正文库",
            )
            .with_detail("reason", "folder_credential_protected"));
        }
        let meta = fs::metadata(&target)
            .map_err(|_| IwError::new(ErrorCode::FilesystemError, "target file is unavailable"))?;
        if !meta.is_file() {
            return Err(IwError::validation(
                "relative_path",
                "only regular files can be promoted into standalone items",
            ));
        }

        let mut metadata = JsonMap::new();
        metadata.insert(
            "promoted_from_folder_id".to_owned(),
            Value::String(folder_item_id.to_string()),
        );
        metadata.insert(
            "promoted_relative_path".to_owned(),
            Value::String(normalized_rel.clone()),
        );

        let captured = self.capture_file(CaptureFileInput {
            path: strip_verbatim_prefix(&target),
            storage_mode: Some(input.storage_mode.unwrap_or(StorageMode::Managed)),
            title: None,
            mime_type: None,
            item_type: None,
            security_level: Some(folder_item.security_level()),
            cloud_policy: Some(folder_item.cloud_policy()),
            source_app: Some("folder_promote".to_owned()),
            metadata: Some(metadata),
            enqueue_parse: true,
        })?;

        let promoted_id = ItemId::parse(&captured.item.id, "promoted_item_id")?;
        let now = utc_now();
        self.db_handle().write(|tx| {
            folders::link_promoted_entry_and_relation(
                tx,
                snapshot_id.as_deref(),
                &normalized_rel,
                folder_item_id,
                promoted_id,
                folder_item.current_revision(),
                now,
            )
        })?;

        Ok(PromoteFolderFileResult {
            item: captured.item,
            job_id: captured.job_id,
            already_promoted: false,
        })
    }

    /// Resolve an authorized on-disk location for an item (or child inside a folder item)
    /// so the Tauri shell can open/select it via Win32 Shell APIs without trusting caller paths.
    pub fn resolve_item_location(
        &self,
        input: &OpenItemLocationInput,
    ) -> Result<ResolvedItemLocation> {
        let item_id = ItemId::parse(&input.item_id, "item_id")?;
        let (sources, assets) = self.db_handle().snapshot(|conn| {
            let Some(_item) = repositories::get_item(conn, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            Ok((
                repositories::sources_for_item(conn, item_id)?,
                repositories::assets_for_item(conn, item_id)?,
            ))
        })?;

        if let Some(folder_source) = sources.iter().find(|s| s.kind() == SourceKind::Folder) {
            let root = PathBuf::from(folder_source.uri());
            if let Some(rel) = input
                .relative_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let child = resolve_validated_child_path(&root, rel)?;
                return Ok(ResolvedItemLocation::SelectTarget(child));
            }
            if !root.is_dir() {
                return Err(IwError::new(
                    ErrorCode::FilesystemError,
                    "captured folder is unavailable on disk",
                ));
            }
            return Ok(ResolvedItemLocation::Directory(root));
        }

        if let Some(file_source) = sources.iter().find(|s| s.kind() == SourceKind::File) {
            let path = PathBuf::from(file_source.uri());
            if path.exists() {
                return Ok(ResolvedItemLocation::SelectTarget(path));
            }
        }

        if let Some(asset) = assets.iter().rev().find(|a| a.object_key().is_some()) {
            if let Some(key) = asset.object_key() {
                let candidate = self.data_dir().join("objects").join(key);
                if candidate.is_file() {
                    return Ok(ResolvedItemLocation::SelectTarget(candidate));
                }
            }
        }

        Err(IwError::new(
            ErrorCode::FilesystemError,
            "item has no accessible local filesystem location",
        ))
    }
}

/// Project preloaded folder snapshots onto `LibraryItem` cards without N+1 queries.
pub(crate) fn apply_folder_summaries(
    items: &mut [LibraryItem],
    snapshots: &HashMap<ItemId, FolderSnapshotRecord>,
    summaries_by_id: &HashMap<ItemId, Option<String>>,
) {
    for item in items.iter_mut() {
        if item.primary_type != ItemType::Folder {
            continue;
        }
        let Ok(id) = ItemId::parse(&item.id, "item_id") else {
            continue;
        };
        if let Some(snap) = snapshots.get(&id) {
            let item_summary = summaries_by_id.get(&id).and_then(|opt| opt.as_deref());
            item.folder_summary = Some(folder_card_summary_from_snapshot(snap, item_summary));
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::is_disallowed_root_or_system_dir;
    use std::path::Path;

    #[test]
    fn macos_and_unix_system_dirs_are_disallowed() {
        for blocked in [
            "/",
            "/Applications",
            "/System",
            "/Library",
            "/private",
            "/private/var",
            "/private/etc",
            "/private/tmp",
            "/Volumes",
            "/cores",
        ] {
            assert!(
                is_disallowed_root_or_system_dir(Path::new(blocked)),
                "{blocked} should be disallowed"
            );
        }
        assert!(!is_disallowed_root_or_system_dir(Path::new(
            "/Users/demo/Documents"
        )));
    }
}
