//! L1 deterministic local folder scanner, profiler, key-file sampler and
//! `analyze_folder` background job handler.
//!
//! ## Safety & Privacy Guarantees
//!
//! * **Bounded BFS walk**: explores shallow levels first so top-level folder
//!   structure is preserved even when a huge directory hits entry/walk/time
//!   ceilings.
//! * **No symlink traversal**: child symlinks/junctions are skipped via
//!   `symlink_metadata`, preventing loops and escape outside the captured root.
//! * **Secret file guard**: `.env`, `.env.*`, private keys (`*.pem`, `*.key`,
//!   `id_rsa*`, etc.) and credential manifests are recorded in the local tree
//!   as `skipped_secret` only — their bytes are never read, never indexed and
//!   never sent to any model.
//! * **Path redaction**: canonical Markdown and error diagnostics never embed
//!   the root folder's absolute filesystem prefix.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use inflow_domain::enums::{ActorKind, ItemFormat, JobStatus, JobType, SecurityLevel, SourceKind};
use inflow_domain::ids::{DocumentId, RevisionId};
use inflow_domain::limits;
use inflow_domain::models::{Document, Item, JsonMap, Revision};
use inflow_domain::validate::utc_now;
use inflow_domain::{ErrorCode, IwError, Locale, Result};
use inflow_jobs::models::Job;
use inflow_jobs::queue::JobQueue;
use inflow_jobs::repository;
use inflow_jobs::worker::{JobFailure, JobHandler, JobResult};
use inflow_storage::db::Db;
use inflow_storage::folders::{
    self, FolderEntryKind, FolderKind, FolderSampleStatus, FolderScanStatus, NewFolderEntry,
    NewFolderSnapshot,
};
use inflow_storage::index;
use inflow_storage::repositories;

use crate::chunking::TextChunker;
use crate::classification::{classify_item, CATEGORY_FOLDER};
use crate::contracts::ParseInput;
use crate::docx::DocxParser;
use crate::html::HtmlParser;
use crate::json::JsonParser;
use crate::markdown::MarkdownParser;
use crate::ocr::NullOcrEngine;
use crate::pdf::PdfParser;
use crate::pdf_render::{PdfiumLibrary, PdfiumRenderer};
use crate::pptx::PptxParser;
use crate::registry::ParserRegistry;
use crate::text::TextParser;
use crate::xlsx::XlsxParser;

/// Parser id recorded on folder archive documents.
pub const FOLDER_PARSER_ID: &str = "core.folder";
/// Parser version recorded on folder archive documents.
pub const FOLDER_PARSER_VERSION: &str = "1";
/// Idempotency-key prefix for explicit user-triggered folder re-analysis jobs.
///
/// Even when the directory metadata fingerprint has not changed on disk,
/// a manual re-analysis still enqueues fresh embedding and pipeline jobs so
/// updated models, cloud policies or pipeline settings take effect.
pub const REANALYZE_FOLDER_KEY_PREFIX: &str = "analyze_folder:reanalyze:";

/// Maximum per-file byte budget when sampling a key file inside a folder (2 MiB).
const MAX_SINGLE_SAMPLE_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum lines rendered in the canonical Markdown directory tree preview.
const MAX_TREE_LINES: usize = 160;
/// Maximum remaining filenames appended to the canonical Markdown manifest section.
const MAX_MANIFEST_LINES: usize = 400;

/// Directory names skipped during traversal (recorded as signals, not descended).
const IGNORED_DIR_NAMES: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".turbo",
    ".cache",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vscode",
    ".gradle",
    ".cargo",
    "vendor",
    "$recycle.bin",
    "system volume information",
    ".spotlight-v100",
    ".trashes",
    ".fseventsd",
    ".temporaryitems",
    ".documentrevisions-v100",
    "__macosx",
];

/// Configurable scan budgets (defaults match `inflow_domain::limits`).
#[derive(Debug, Clone, Copy)]
pub struct FolderScanBudgets {
    pub max_depth: usize,
    pub max_indexed_entries: usize,
    pub max_walk_entries: usize,
    pub max_scan_seconds: u64,
    pub max_sampled_files: usize,
    pub max_sample_total_bytes: u64,
    pub max_sample_chars_per_file: usize,
}

impl Default for FolderScanBudgets {
    fn default() -> Self {
        Self {
            max_depth: limits::MAX_FOLDER_DEPTH,
            max_indexed_entries: limits::MAX_FOLDER_INDEXED_ENTRIES,
            max_walk_entries: limits::MAX_FOLDER_WALK_ENTRIES,
            max_scan_seconds: limits::MAX_FOLDER_SCAN_SECONDS,
            max_sampled_files: limits::MAX_FOLDER_SAMPLED_FILES,
            max_sample_total_bytes: limits::MAX_FOLDER_SAMPLE_TOTAL_BYTES,
            max_sample_chars_per_file: limits::MAX_FOLDER_SAMPLE_CHARS_PER_FILE,
        }
    }
}

/// Format family breakdown row stored inside `folder_snapshots.stats_json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FolderFormatBucket {
    pub family: String,
    pub file_count: u64,
    pub total_bytes: u64,
    pub ratio: f64,
}

/// Extension breakdown row stored inside `folder_snapshots.stats_json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderExtensionBucket {
    pub extension: String,
    pub file_count: u64,
    pub total_bytes: u64,
}

/// Top-level subdirectory summary stored inside `folder_snapshots.stats_json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderSubdirStat {
    pub path: String,
    pub name: String,
    pub file_count: u64,
    pub total_bytes: u64,
}

/// Largest file entry stored inside `folder_snapshots.stats_json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderLargestFileStat {
    pub relative_path: String,
    pub name: String,
    pub size_bytes: u64,
    pub format_family: String,
}

/// Structured deterministic statistics stored in `folder_snapshots.stats_json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FolderStatsPayload {
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub tech_signals: Vec<String>,
    #[serde(default)]
    pub ignored_dir_names: Vec<String>,
    #[serde(default)]
    pub truncated_reason: Option<String>,
    #[serde(default)]
    pub format_breakdown: Vec<FolderFormatBucket>,
    #[serde(default)]
    pub top_extensions: Vec<FolderExtensionBucket>,
    #[serde(default)]
    pub top_subdirs: Vec<FolderSubdirStat>,
    #[serde(default)]
    pub largest_files: Vec<FolderLargestFileStat>,
    #[serde(default)]
    pub recent_7d_files: u64,
    #[serde(default)]
    pub recent_30d_files: u64,
    #[serde(default)]
    pub secret_files_skipped: u64,
}

/// Incremental diff summary recorded when a rescan detects changes.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderDiffSummary {
    pub added_count: u64,
    pub removed_count: u64,
    pub modified_count: u64,
    pub sample_added: Vec<String>,
    pub sample_removed: Vec<String>,
    pub sample_modified: Vec<String>,
}

/// Complete output of one L1 deterministic folder scan.
#[derive(Debug, Clone)]
pub struct FolderScanOutcome {
    pub folder_name: String,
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
    pub stats: FolderStatsPayload,
    pub entries: Vec<NewFolderEntry>,
    pub canonical_markdown: String,
    pub rule_summary: String,
}

/// Result of an incremental folder scan that short-circuits before sampling
/// file bodies whenever the directory metadata fingerprint is unchanged.
#[derive(Debug, Clone)]
pub enum IncrementalFolderScan {
    /// Directory metadata fingerprint matched the previous snapshot; zero
    /// sampled files were opened or parsed.
    Unchanged { fingerprint: String },
    /// Directory changed (or had no previous snapshot); full outcome produced
    /// with unchanged sampled-file excerpts reused where possible.
    Changed(Box<FolderScanOutcome>),
}

/// Whether a directory name is an ignored noise directory (build/dependency/VCS).
#[must_use]
pub fn is_ignored_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IGNORED_DIR_NAMES
        .iter()
        .any(|candidate| *candidate == lower)
}

/// Whether a directory name represents an opaque macOS package bundle that
/// should be recorded as one directory entry without traversing inside it.
#[must_use]
pub fn is_opaque_package_bundle_dir_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    [".app", ".framework", ".photoslibrary", ".fcpbundle"]
        .into_iter()
        .any(|suffix| lower.len() > suffix.len() && lower.ends_with(suffix))
}

/// Whether a file name matches the local secret-file redline.
///
/// Matching files are recorded in the local tree as `skipped_secret` only;
/// their contents are never read, indexed or transmitted.
#[must_use]
pub fn is_secret_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".env" || lower.starts_with(".env.") {
        return true;
    }
    if matches!(
        lower.as_str(),
        "id_rsa"
            | "id_ed25519"
            | "id_dsa"
            | "id_ecdsa"
            | "secrets.json"
            | "secrets.yaml"
            | "secrets.yml"
            | "credentials.json"
            | "credentials.yaml"
            | "credentials.yml"
            | ".npmrc"
            | ".pypirc"
            | ".netrc"
    ) {
        return true;
    }
    if lower.starts_with("id_rsa.")
        || lower.starts_with("id_ed25519.")
        || (lower.starts_with("service-account") && lower.ends_with(".json"))
    {
        return true;
    }
    matches!(
        extension_lowercase(&lower).as_deref(),
        Some("pem" | "key" | "p12" | "pfx" | "jks" | "keystore" | "kdbx")
    )
}

/// Map a lower-case file extension (without leading dot) to a format family bucket.
#[must_use]
pub fn format_family_for_extension(ext: Option<&str>) -> &'static str {
    let Some(ext) = ext else {
        return "other";
    };
    match ext {
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt" | "c"
        | "cc" | "cpp" | "h" | "hpp" | "cs" | "rb" | "php" | "swift" | "scala" | "sh" | "ps1"
        | "bat" | "cmd" | "css" | "scss" | "less" | "vue" | "svelte" | "toml" | "yaml" | "yml"
        | "ini" | "cfg" | "xml" | "gradle" => "code",
        "pdf" => "pdf",
        "md" | "markdown" | "txt" | "rtf" | "doc" | "docx" | "odt" | "ppt" | "pptx" | "odp"
        | "html" | "htm" | "tex" | "rst" | "log" => "doc",
        "csv" | "tsv" | "xls" | "xlsx" | "ods" | "json" | "jsonl" | "parquet" | "sql"
        | "sqlite" | "db" | "avro" => "data",
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" | "tif" | "tiff"
        | "heic" | "psd" => "image",
        "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "mp4" | "mkv" | "mov" | "avi" | "webm"
        | "wmv" => "media",
        "fbx" | "glb" | "gltf" | "obj" | "stl" | "3mf" | "ply" | "dae" | "usdz" | "usd"
        | "blend" => "model3d",
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => "archive",
        _ => "other",
    }
}

/// Build the lightweight parser registry used for folder key-file sampling.
///
/// Disables heavy OCR and ASR engines so folder analysis finishes in seconds
/// while still supporting PDF text layers, Office formats, HTML, JSON, Markdown
/// and UTF-8 source/text files.
pub fn build_folder_sample_registry() -> Result<ParserRegistry> {
    let mut registry = ParserRegistry::new();
    let library = PdfiumLibrary::discover();
    let renderer: Arc<dyn crate::engines::PdfRenderer> =
        Arc::new(PdfiumRenderer::with_library(library.clone()));
    let null_ocr: Arc<dyn crate::engines::OcrEngine> = Arc::new(NullOcrEngine);
    registry.register(Arc::new(TextParser::try_new()?))?;
    registry.register(Arc::new(MarkdownParser::try_new()?))?;
    registry.register(Arc::new(JsonParser::try_new()?))?;
    registry.register(Arc::new(HtmlParser::try_new()?))?;
    registry.register(Arc::new(PdfParser::with_library(
        null_ocr, renderer, library,
    )?))?;
    registry.register(Arc::new(DocxParser::try_new()?))?;
    registry.register(Arc::new(XlsxParser::try_new()?))?;
    registry.register(Arc::new(PptxParser::try_new()?))?;
    Ok(registry)
}

/// Scan a local directory deterministically (bounded BFS + profiling + key-file sampling).
pub fn scan_folder(
    root: &Path,
    folder_name: &str,
    budgets: FolderScanBudgets,
    sample_registry: Option<&ParserRegistry>,
) -> Result<FolderScanOutcome> {
    scan_folder_for_locale(root, folder_name, budgets, sample_registry, Locale::ZhCn)
}

/// Scan a local directory deterministically and render its overview/summary in `locale`.
pub fn scan_folder_for_locale(
    root: &Path,
    folder_name: &str,
    budgets: FolderScanBudgets,
    sample_registry: Option<&ParserRegistry>,
    locale: Locale,
) -> Result<FolderScanOutcome> {
    match scan_folder_incremental_for_locale(
        root,
        folder_name,
        budgets,
        sample_registry,
        None,
        &[],
        locale,
    )? {
        IncrementalFolderScan::Changed(outcome) => Ok(*outcome),
        IncrementalFolderScan::Unchanged { .. } => {
            unreachable!("scan without a previous fingerprint always yields Changed")
        }
    }
}

/// Perform an incremental L1 scan that computes the deterministic metadata
/// fingerprint **before** opening or parsing any sampled files.
///
/// * If `previous_fingerprint` matches the newly computed fingerprint, returns
///   [`IncrementalFolderScan::Unchanged`] immediately with **zero** file-body I/O.
/// * Otherwise reuses cached `excerpt` values from `previous_entries` for any
///   sampled candidate whose `(relative_path, size_bytes, mtime)` is unchanged.
pub fn scan_folder_incremental(
    root: &Path,
    folder_name: &str,
    budgets: FolderScanBudgets,
    sample_registry: Option<&ParserRegistry>,
    previous_fingerprint: Option<&str>,
    previous_entries: &[folders::FolderEntryRecord],
) -> Result<IncrementalFolderScan> {
    scan_folder_incremental_for_locale(
        root,
        folder_name,
        budgets,
        sample_registry,
        previous_fingerprint,
        previous_entries,
        Locale::ZhCn,
    )
}

/// Variant of [`scan_folder_incremental`] rendering overview Markdown and rule summary in `locale`.
pub fn scan_folder_incremental_for_locale(
    root: &Path,
    folder_name: &str,
    budgets: FolderScanBudgets,
    sample_registry: Option<&ParserRegistry>,
    previous_fingerprint: Option<&str>,
    previous_entries: &[folders::FolderEntryRecord],
    locale: Locale,
) -> Result<IncrementalFolderScan> {
    let root_meta = fs::metadata(root).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => IwError::new(
            ErrorCode::FilesystemError,
            "captured folder no longer exists",
        )
        .with_detail("reason", "folder_not_found"),
        _ => IwError::new(
            ErrorCode::FilesystemError,
            "captured folder cannot be inspected",
        )
        .with_detail("reason", "folder_unavailable"),
    })?;
    if !root_meta.is_dir() {
        return Err(IwError::new(
            ErrorCode::FilesystemError,
            "captured folder path is not a directory",
        )
        .with_detail("reason", "not_a_directory"));
    }

    let started = Instant::now();
    let deadline = Duration::from_secs(budgets.max_scan_seconds.max(1));
    let now = utc_now();
    let seven_days_ago = now - chrono::Duration::days(7);
    let thirty_days_ago = now - chrono::Duration::days(30);

    let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), String::new(), 0));

    let mut entries: Vec<NewFolderEntry> = Vec::new();
    let mut entry_abs_paths: Vec<PathBuf> = Vec::new();
    let mut total_files: u64 = 0;
    let mut total_dirs: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut walked_entries: usize = 0;
    let mut skipped_ignored: u64 = 0;
    let mut skipped_unreadable: u64 = 0;
    let mut secret_files_skipped: u64 = 0;
    let mut max_depth_reached: u32 = 0;
    let mut latest_mtime: Option<DateTime<Utc>> = None;
    let mut recent_7d_files: u64 = 0;
    let mut recent_30d_files: u64 = 0;

    let mut ignored_dir_set: BTreeSet<String> = BTreeSet::new();
    let mut tech_signal_set: BTreeSet<String> = BTreeSet::new();
    let mut git_branch: Option<String> = None;
    let mut truncated_reason: Option<String> = None;

    let mut family_stats: BTreeMap<&'static str, (u64, u64)> = BTreeMap::new();
    let mut ext_stats: BTreeMap<String, (u64, u64)> = BTreeMap::new();

    while let Some((abs_dir, rel_dir, depth)) = queue.pop_front() {
        if started.elapsed() >= deadline {
            truncated_reason.get_or_insert_with(|| "timeout".to_owned());
            break;
        }
        let read_dir = match fs::read_dir(&abs_dir) {
            Ok(iter) => iter,
            Err(_) => {
                skipped_unreadable = skipped_unreadable.saturating_add(1);
                continue;
            }
        };

        let mut children: Vec<(String, PathBuf)> = Vec::new();
        for item in read_dir {
            let Ok(dir_entry) = item else {
                skipped_unreadable = skipped_unreadable.saturating_add(1);
                continue;
            };
            let name = dir_entry.file_name().to_string_lossy().into_owned();
            if name.is_empty() {
                continue;
            }
            children.push((name, dir_entry.path()));
        }
        // Deterministic ordering so BFS truncation and fingerprints are reproducible.
        children.sort_by(|a, b| {
            a.0.to_lowercase()
                .cmp(&b.0.to_lowercase())
                .then_with(|| a.0.cmp(&b.0))
        });

        let next_depth = depth + 1;
        for (name, child_path) in children {
            if walked_entries >= budgets.max_walk_entries {
                truncated_reason.get_or_insert_with(|| "max_walk".to_owned());
                break;
            }
            if started.elapsed() >= deadline {
                truncated_reason.get_or_insert_with(|| "timeout".to_owned());
                break;
            }
            let Ok(meta) = fs::symlink_metadata(&child_path) else {
                skipped_unreadable = skipped_unreadable.saturating_add(1);
                continue;
            };
            let ftype = meta.file_type();
            // Never traverse symlinks or Windows junctions/reparse points.
            if ftype.is_symlink() {
                continue;
            }

            walked_entries += 1;
            let rel_path = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            let mtime = meta.modified().ok().and_then(system_time_to_utc);
            if let Some(ts) = mtime {
                if latest_mtime.is_none_or(|prev| ts > prev) {
                    latest_mtime = Some(ts);
                }
            }

            if ftype.is_dir() {
                if is_ignored_dir_name(&name) {
                    skipped_ignored = skipped_ignored.saturating_add(1);
                    ignored_dir_set.insert(name.clone());
                    if depth == 0 && name.eq_ignore_ascii_case(".git") {
                        tech_signal_set.insert("Git".to_owned());
                        git_branch = read_git_branch(&child_path);
                    }
                    continue;
                }

                total_dirs = total_dirs.saturating_add(1);
                max_depth_reached = max_depth_reached.max(next_depth as u32);

                if entries.len() < budgets.max_indexed_entries {
                    entries.push(NewFolderEntry {
                        relative_path: rel_path.clone(),
                        parent_path: rel_dir.clone(),
                        name: name.clone(),
                        entry_kind: FolderEntryKind::Dir,
                        extension: None,
                        format_family: "dir".to_owned(),
                        size_bytes: 0,
                        child_count: 0,
                        mtime,
                        depth: next_depth as u32,
                        importance_rank: score_directory(&name, next_depth),
                        sample_status: FolderSampleStatus::NotSampled,
                        excerpt: None,
                    });
                    entry_abs_paths.push(child_path.clone());
                } else {
                    truncated_reason.get_or_insert_with(|| "max_entries".to_owned());
                }

                if !is_opaque_package_bundle_dir_name(&name) {
                    if next_depth < budgets.max_depth {
                        queue.push_back((child_path, rel_path, next_depth));
                    } else {
                        truncated_reason.get_or_insert_with(|| "max_depth".to_owned());
                    }
                }
            } else if ftype.is_file() {
                let size_bytes = meta.len();
                total_files = total_files.saturating_add(1);
                total_bytes = total_bytes.saturating_add(size_bytes);
                max_depth_reached = max_depth_reached.max(next_depth as u32);

                if let Some(ts) = mtime {
                    if ts >= seven_days_ago {
                        recent_7d_files = recent_7d_files.saturating_add(1);
                    }
                    if ts >= thirty_days_ago {
                        recent_30d_files = recent_30d_files.saturating_add(1);
                    }
                }

                detect_tech_signal(&name, next_depth, &mut tech_signal_set);

                let ext = extension_lowercase(&name);
                let family = format_family_for_extension(ext.as_deref());
                let fam_entry = family_stats.entry(family).or_insert((0, 0));
                fam_entry.0 = fam_entry.0.saturating_add(1);
                fam_entry.1 = fam_entry.1.saturating_add(size_bytes);

                if let Some(ref ext_val) = ext {
                    let ext_entry = ext_stats.entry(ext_val.clone()).or_insert((0, 0));
                    ext_entry.0 = ext_entry.0.saturating_add(1);
                    ext_entry.1 = ext_entry.1.saturating_add(size_bytes);
                }

                let is_secret = is_secret_file_name(&name);
                if is_secret {
                    secret_files_skipped = secret_files_skipped.saturating_add(1);
                }

                if entries.len() < budgets.max_indexed_entries {
                    let sample_status = if is_secret {
                        FolderSampleStatus::SkippedSecret
                    } else if is_sampleable_file(&name, ext.as_deref()) {
                        FolderSampleStatus::NotSampled
                    } else {
                        FolderSampleStatus::SkippedBinary
                    };
                    let importance_rank = if is_secret {
                        -100
                    } else {
                        score_file(
                            &rel_path,
                            &name,
                            ext.as_deref(),
                            family,
                            next_depth,
                            mtime,
                            now,
                        )
                    };
                    entries.push(NewFolderEntry {
                        relative_path: rel_path,
                        parent_path: rel_dir.clone(),
                        name,
                        entry_kind: FolderEntryKind::File,
                        extension: ext,
                        format_family: family.to_owned(),
                        size_bytes,
                        child_count: 0,
                        mtime,
                        depth: next_depth as u32,
                        importance_rank,
                        sample_status,
                        excerpt: None,
                    });
                    entry_abs_paths.push(child_path);
                } else {
                    truncated_reason.get_or_insert_with(|| "max_entries".to_owned());
                }
            }
        }
        if truncated_reason.as_deref() == Some("max_walk")
            || truncated_reason.as_deref() == Some("timeout")
        {
            break;
        }
    }

    // Aggregate recursive child file counts and total bytes into indexed directories.
    accumulate_directory_totals(&mut entries);

    // Compute deterministic directory fingerprint BEFORE sampling any file
    // bodies so unchanged rescans do zero file-content I/O.
    let fingerprint = compute_fingerprint(&entries, total_files, total_dirs, total_bytes);
    if previous_fingerprint == Some(fingerprint.as_str()) {
        return Ok(IncrementalFolderScan::Unchanged { fingerprint });
    }

    // Determine folder profile kind.
    let folder_kind = classify_folder_kind(total_files, &family_stats, &tech_signal_set);

    // Sample top-K representative files (reusing cached excerpts for unchanged
    // sampled files, never reading secrets or exceeding budgets).
    let mut sampled_files: u64 = 0;
    if let Some(registry) = sample_registry {
        sampled_files = sample_key_files(
            &mut entries,
            &entry_abs_paths,
            budgets,
            registry,
            previous_entries,
        );
    }

    // Build structured stats payload.
    let stats = build_stats_payload(
        total_files,
        git_branch,
        tech_signal_set,
        ignored_dir_set,
        truncated_reason.clone(),
        &family_stats,
        &ext_stats,
        &entries,
        recent_7d_files,
        recent_30d_files,
        secret_files_skipped,
    );

    let scan_status = if truncated_reason.is_some() {
        FolderScanStatus::Truncated
    } else if skipped_unreadable > 0 {
        FolderScanStatus::PartialError
    } else {
        FolderScanStatus::Complete
    };

    let indexed_files = entries
        .iter()
        .filter(|entry| entry.entry_kind == FolderEntryKind::File)
        .count() as u64;

    let rule_summary = build_rule_summary(
        folder_kind,
        total_files,
        total_dirs,
        total_bytes,
        &stats,
        locale,
    );

    let canonical_markdown = assemble_canonical_markdown(
        folder_name,
        folder_kind,
        total_files,
        total_dirs,
        total_bytes,
        skipped_ignored,
        skipped_unreadable,
        &stats,
        &entries,
        locale,
    );

    Ok(IncrementalFolderScan::Changed(Box::new(
        FolderScanOutcome {
            folder_name: folder_name.to_owned(),
            fingerprint,
            folder_kind,
            scan_status,
            total_files,
            total_dirs,
            total_bytes,
            indexed_files,
            sampled_files,
            skipped_ignored,
            skipped_unreadable,
            max_depth_reached,
            latest_mtime,
            stats,
            entries,
            canonical_markdown,
            rule_summary,
        },
    )))
}

fn system_time_to_utc(value: SystemTime) -> Option<DateTime<Utc>> {
    let dt: DateTime<Utc> = value.into();
    // Truncate to microsecond precision to match SQLite storage.
    let micros = dt.timestamp_micros();
    chrono::DateTime::<Utc>::from_timestamp_micros(micros)
}

fn extension_lowercase(name: &str) -> Option<String> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    Some(name[dot + 1..].to_ascii_lowercase())
}

fn read_git_branch(git_dir: &Path) -> Option<String> {
    let head_path = git_dir.join("HEAD");
    let meta = fs::symlink_metadata(&head_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 1024 {
        return None;
    }
    let mut file = fs::File::open(&head_path).ok()?;
    let mut buf = [0u8; 256];
    let n = file.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    let trimmed = text.trim();
    if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/") {
        let clean = branch.trim();
        if !clean.is_empty() && clean.len() <= 80 {
            return Some(clean.to_owned());
        }
    }
    None
}

fn detect_tech_signal(name: &str, depth: usize, signals: &mut BTreeSet<String>) {
    if depth > 2 {
        return;
    }
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "cargo.toml" => {
            signals.insert("Rust".to_owned());
        }
        "package.json" => {
            signals.insert("Node.js".to_owned());
        }
        "tsconfig.json" => {
            signals.insert("TypeScript".to_owned());
        }
        "pyproject.toml" | "requirements.txt" | "setup.py" => {
            signals.insert("Python".to_owned());
        }
        "go.mod" => {
            signals.insert("Go".to_owned());
        }
        "pom.xml" | "build.gradle" | "build.gradle.kts" => {
            signals.insert("Java".to_owned());
        }
        "tauri.conf.json" => {
            signals.insert("Tauri".to_owned());
        }
        "dockerfile" | "docker-compose.yml" | "docker-compose.yaml" => {
            signals.insert("Docker".to_owned());
        }
        "vite.config.ts" | "vite.config.js" => {
            signals.insert("Vite".to_owned());
        }
        _ => {}
    }
}

fn score_directory(name: &str, depth: usize) -> i32 {
    let lower = name.to_ascii_lowercase();
    let base = match lower.as_str() {
        "docs" | "doc" | "资料" | "设计" | "文档" | "src" | "crates" | "app" | "packages" => {
            80
        }
        _ => 20,
    };
    base - (depth as i32 * 5)
}

fn score_file(
    rel_path: &str,
    name: &str,
    ext: Option<&str>,
    family: &str,
    depth: usize,
    mtime: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> i32 {
    let lower_name = name.to_ascii_lowercase();
    let lower_rel = rel_path.to_ascii_lowercase();
    let mut score: i32 = 0;

    // Tier 1: Root-level README / index / manifest files.
    if depth == 1 {
        if lower_name.starts_with("readme")
            || lower_name.starts_with("index")
            || lower_name.starts_with("目录")
            || lower_name.starts_with("说明")
            || lower_name.starts_with("changelog")
            || lower_name.starts_with("overview")
            || lower_name.starts_with("architecture")
        {
            score += 1000;
        } else if matches!(
            lower_name.as_str(),
            "cargo.toml"
                | "package.json"
                | "pyproject.toml"
                | "go.mod"
                | "pom.xml"
                | "tauri.conf.json"
        ) {
            score += 800;
        }
    } else if depth == 2
        && (lower_name.starts_with("readme")
            || lower_name == "cargo.toml"
            || lower_name == "package.json")
    {
        score += 450;
    }

    // Tier 2: Documents, PDFs and structured datasets.
    match family {
        "doc" | "pdf" => score += 500 - (depth as i32 * 40),
        "data" => score += 320 - (depth as i32 * 35),
        "code" => score += 180 - (depth as i32 * 25),
        "image" => {
            if matches!(ext, Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")) {
                score += 120 - (depth as i32 * 20);
            }
        }
        _ => score += 40 - (depth as i32 * 10),
    }

    // Bonus for documentation directories.
    if lower_rel.starts_with("docs/")
        || lower_rel.starts_with("doc/")
        || lower_rel.starts_with("资料/")
        || lower_rel.starts_with("设计/")
        || lower_rel.starts_with("文档/")
    {
        score += 160;
    }

    // Bonus for main source entry points.
    if matches!(
        lower_name.as_str(),
        "main.rs" | "lib.rs" | "app.tsx" | "index.ts" | "main.py" | "main.go"
    ) {
        score += 140;
    }

    // Mild recency boost.
    if let Some(ts) = mtime {
        let age_days = (now - ts).num_days();
        if age_days <= 7 {
            score += 80;
        } else if age_days <= 30 {
            score += 40;
        }
    }

    score
}

fn is_sampleable_file(name: &str, ext: Option<&str>) -> bool {
    if is_secret_file_name(name) {
        return false;
    }
    let Some(ext) = ext else {
        let lower = name.to_ascii_lowercase();
        return matches!(
            lower.as_str(),
            "readme" | "license" | "makefile" | "dockerfile"
        );
    };
    matches!(
        ext,
        "md" | "markdown"
            | "txt"
            | "log"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "ini"
            | "cfg"
            | "csv"
            | "tsv"
            | "html"
            | "htm"
            | "xml"
            | "pdf"
            | "docx"
            | "xlsx"
            | "pptx"
            | "rs"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "py"
            | "go"
            | "java"
            | "kt"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "cs"
            | "rb"
            | "php"
            | "swift"
            | "sh"
            | "ps1"
            | "sql"
            | "css"
            | "scss"
            | "vue"
            | "svelte"
    )
}

fn sample_mime_for_extension(ext: Option<&str>) -> &'static str {
    match ext {
        Some("pdf") => "application/pdf",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("html" | "htm") => "text/html",
        Some("md" | "markdown") => "text/markdown",
        Some("json") => "application/json",
        _ => "text/plain",
    }
}

fn accumulate_directory_totals(entries: &mut [NewFolderEntry]) {
    let mut index_by_path: HashMap<String, usize> = HashMap::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        if entry.entry_kind == FolderEntryKind::Dir {
            index_by_path.insert(entry.relative_path.clone(), idx);
        }
    }

    // Sort indices by descending depth so children roll up into parents bottom-up.
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by(|a, b| entries[*b].depth.cmp(&entries[*a].depth));

    for idx in order {
        let (parent_path, add_bytes, add_files) = {
            let entry = &entries[idx];
            if entry.parent_path.is_empty() {
                continue;
            }
            let files = if entry.entry_kind == FolderEntryKind::File {
                1
            } else {
                entry.child_count
            };
            (entry.parent_path.clone(), entry.size_bytes, files)
        };
        if let Some(&parent_idx) = index_by_path.get(&parent_path) {
            entries[parent_idx].size_bytes =
                entries[parent_idx].size_bytes.saturating_add(add_bytes);
            entries[parent_idx].child_count =
                entries[parent_idx].child_count.saturating_add(add_files);
        }
    }
}

fn classify_folder_kind(
    total_files: u64,
    family_stats: &BTreeMap<&'static str, (u64, u64)>,
    tech_signals: &BTreeSet<String>,
) -> FolderKind {
    if total_files == 0 {
        return FolderKind::Empty;
    }
    let count_of = |family: &str| family_stats.get(family).map_or(0, |(count, _)| *count);
    let code_count = count_of("code");
    let doc_count = count_of("doc") + count_of("pdf");
    let media_count = count_of("image") + count_of("media");
    let data_count = count_of("data");

    if !tech_signals.is_empty() || code_count * 100 >= total_files * 40 {
        return FolderKind::CodeRepo;
    }
    if media_count * 100 >= total_files * 50 {
        return FolderKind::MediaLibrary;
    }
    if doc_count * 100 >= total_files * 50 {
        return FolderKind::DocsCollection;
    }
    if data_count * 100 >= total_files * 50 {
        return FolderKind::DataWorkspace;
    }
    FolderKind::Mixed
}

fn sample_key_files(
    entries: &mut [NewFolderEntry],
    entry_abs_paths: &[PathBuf],
    budgets: FolderScanBudgets,
    registry: &ParserRegistry,
    previous_entries: &[folders::FolderEntryRecord],
) -> u64 {
    let cached_excerpts: HashMap<(&str, u64, Option<DateTime<Utc>>), &str> = previous_entries
        .iter()
        .filter(|entry| {
            entry.entry_kind == FolderEntryKind::File
                && entry.sample_status == FolderSampleStatus::Sampled
        })
        .filter_map(|entry| {
            entry.excerpt.as_deref().map(|excerpt| {
                (
                    (entry.relative_path.as_str(), entry.size_bytes, entry.mtime),
                    excerpt,
                )
            })
        })
        .collect();

    let mut candidate_indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            entry.entry_kind == FolderEntryKind::File
                && entry.sample_status == FolderSampleStatus::NotSampled
                && entry.size_bytes > 0
        })
        .map(|(idx, _)| idx)
        .collect();

    candidate_indices.sort_by(|a, b| {
        entries[*b]
            .importance_rank
            .cmp(&entries[*a].importance_rank)
            .then_with(|| entries[*a].depth.cmp(&entries[*b].depth))
            .then_with(|| entries[*a].relative_path.cmp(&entries[*b].relative_path))
    });

    let mut sampled_count: u64 = 0;
    let mut bytes_read_total: u64 = 0;

    for idx in candidate_indices {
        if sampled_count as usize >= budgets.max_sampled_files {
            break;
        }
        let size = entries[idx].size_bytes;
        if size > MAX_SINGLE_SAMPLE_FILE_BYTES {
            entries[idx].sample_status = FolderSampleStatus::SkippedTooLarge;
            continue;
        }
        if let Some(&cached) = cached_excerpts.get(&(
            entries[idx].relative_path.as_str(),
            entries[idx].size_bytes,
            entries[idx].mtime,
        )) {
            entries[idx].excerpt = Some(cached.to_owned());
            entries[idx].sample_status = FolderSampleStatus::Sampled;
            sampled_count = sampled_count.saturating_add(1);
            continue;
        }
        if bytes_read_total.saturating_add(size) > budgets.max_sample_total_bytes {
            continue;
        }
        let path = &entry_abs_paths[idx];
        // Re-verify symlink guard immediately before opening.
        let Ok(meta) = fs::symlink_metadata(path) else {
            entries[idx].sample_status = FolderSampleStatus::ParseFailed;
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Ok(bytes) = read_bounded_bytes(path, MAX_SINGLE_SAMPLE_FILE_BYTES as usize) else {
            entries[idx].sample_status = FolderSampleStatus::ParseFailed;
            continue;
        };
        bytes_read_total = bytes_read_total.saturating_add(bytes.len() as u64);

        let mime = sample_mime_for_extension(entries[idx].extension.as_deref());
        let name = entries[idx].name.clone();
        let rel = entries[idx].relative_path.clone();

        // For plain-text/code files, use UTF-8 lossy decode directly if the strict text parser rejects
        // unusual encodings or unknown extensions; for PDF/Office/HTML/JSON/Markdown, route via registry.
        let extracted = if matches!(
            entries[idx].extension.as_deref(),
            Some("pdf" | "docx" | "xlsx" | "pptx" | "html" | "htm" | "md" | "markdown" | "json")
        ) {
            ParseInput::new("00000000-0000-4000-8000-000000000000", bytes, mime, &name)
                .ok()
                .and_then(|input| registry.parse(&input).ok())
                .map(|doc| doc.text().to_owned())
        } else {
            decode_text_excerpt(&bytes)
        };

        let Some(text) = extracted else {
            entries[idx].sample_status = FolderSampleStatus::ParseFailed;
            continue;
        };
        let cleaned = clean_excerpt(&text, budgets.max_sample_chars_per_file);
        if cleaned.is_empty() {
            entries[idx].sample_status = FolderSampleStatus::ParseFailed;
            continue;
        }
        let _ = rel;
        entries[idx].excerpt = Some(cleaned);
        entries[idx].sample_status = FolderSampleStatus::Sampled;
        sampled_count = sampled_count.saturating_add(1);
    }

    sampled_count
}

fn read_bounded_bytes(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let mut out = Vec::new();
    let mut handle = file.by_ref().take((limit + 1) as u64);
    handle.read_to_end(&mut out)?;
    if out.len() > limit {
        out.truncate(limit);
    }
    Ok(out)
}

fn decode_text_excerpt(bytes: &[u8]) -> Option<String> {
    // Reject obvious binary files containing NUL bytes.
    let probe_len = bytes.len().min(4096);
    if bytes[..probe_len].contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_owned()),
        Err(_) => {
            let (decoded, _, _) = encoding_rs::UTF_8.decode(bytes);
            Some(decoded.into_owned())
        }
    }
}

fn clean_excerpt(raw: &str, max_chars: usize) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", prefix.trim_end())
}

fn compute_fingerprint(
    entries: &[NewFolderEntry],
    total_files: u64,
    total_dirs: u64,
    total_bytes: u64,
) -> String {
    let mut sorted: Vec<&NewFolderEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

    let mut hasher = Sha256::new();
    hasher.update(format!("v1:{total_files}:{total_dirs}:{total_bytes}\n").as_bytes());
    for entry in sorted {
        let mtime = entry.mtime.map_or(0, |ts| ts.timestamp_micros());
        hasher.update(
            format!(
                "{}|{}|{}|{}\n",
                entry.relative_path,
                entry.entry_kind.as_str(),
                entry.size_bytes,
                mtime
            )
            .as_bytes(),
        );
    }
    hex_digest(&hasher.finalize())
}

#[allow(clippy::too_many_arguments)]
fn build_stats_payload(
    total_files: u64,
    git_branch: Option<String>,
    tech_signal_set: BTreeSet<String>,
    ignored_dir_set: BTreeSet<String>,
    truncated_reason: Option<String>,
    family_stats: &BTreeMap<&'static str, (u64, u64)>,
    ext_stats: &BTreeMap<String, (u64, u64)>,
    entries: &[NewFolderEntry],
    recent_7d_files: u64,
    recent_30d_files: u64,
    secret_files_skipped: u64,
) -> FolderStatsPayload {
    let mut format_breakdown: Vec<FolderFormatBucket> = family_stats
        .iter()
        .map(|(family, (count, bytes))| FolderFormatBucket {
            family: (*family).to_owned(),
            file_count: *count,
            total_bytes: *bytes,
            ratio: if total_files > 0 {
                (*count as f64) / (total_files as f64)
            } else {
                0.0
            },
        })
        .collect();
    format_breakdown.sort_by(|a, b| {
        b.file_count
            .cmp(&a.file_count)
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.family.cmp(&b.family))
    });

    let mut top_extensions: Vec<FolderExtensionBucket> = ext_stats
        .iter()
        .map(|(extension, (count, bytes))| FolderExtensionBucket {
            extension: extension.clone(),
            file_count: *count,
            total_bytes: *bytes,
        })
        .collect();
    top_extensions.sort_by(|a, b| {
        b.file_count
            .cmp(&a.file_count)
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.extension.cmp(&b.extension))
    });
    top_extensions.truncate(10);

    let mut top_subdirs: Vec<FolderSubdirStat> = entries
        .iter()
        .filter(|entry| entry.entry_kind == FolderEntryKind::Dir && entry.depth == 1)
        .map(|entry| FolderSubdirStat {
            path: entry.relative_path.clone(),
            name: entry.name.clone(),
            file_count: entry.child_count,
            total_bytes: entry.size_bytes,
        })
        .collect();
    top_subdirs.sort_by(|a, b| {
        b.file_count
            .cmp(&a.file_count)
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.name.cmp(&b.name))
    });
    top_subdirs.truncate(6);

    let mut largest_files: Vec<FolderLargestFileStat> = entries
        .iter()
        .filter(|entry| {
            entry.entry_kind == FolderEntryKind::File
                && entry.sample_status != FolderSampleStatus::SkippedSecret
        })
        .map(|entry| FolderLargestFileStat {
            relative_path: entry.relative_path.clone(),
            name: entry.name.clone(),
            size_bytes: entry.size_bytes,
            format_family: entry.format_family.clone(),
        })
        .collect();
    largest_files.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    largest_files.truncate(5);

    FolderStatsPayload {
        git_branch,
        tech_signals: tech_signal_set.into_iter().collect(),
        ignored_dir_names: ignored_dir_set.into_iter().collect(),
        truncated_reason,
        format_breakdown,
        top_extensions,
        top_subdirs,
        largest_files,
        recent_7d_files,
        recent_30d_files,
        secret_files_skipped,
    }
}

fn folder_kind_label(kind: FolderKind, locale: Locale) -> &'static str {
    match (kind, locale) {
        (FolderKind::CodeRepo, Locale::ZhCn) => "代码项目",
        (FolderKind::DocsCollection, Locale::ZhCn) => "文档资料集",
        (FolderKind::MediaLibrary, Locale::ZhCn) => "媒体素材库",
        (FolderKind::DataWorkspace, Locale::ZhCn) => "数据工作区",
        (FolderKind::Mixed, Locale::ZhCn) => "综合文件夹",
        (FolderKind::Empty, Locale::ZhCn) => "空文件夹",
        (FolderKind::CodeRepo, Locale::En) => "Code repository",
        (FolderKind::DocsCollection, Locale::En) => "Documentation collection",
        (FolderKind::MediaLibrary, Locale::En) => "Media library",
        (FolderKind::DataWorkspace, Locale::En) => "Data workspace",
        (FolderKind::Mixed, Locale::En) => "Mixed folder",
        (FolderKind::Empty, Locale::En) => "Empty folder",
    }
}

fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn en_count(n: u64, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("{n} {singular}")
    } else {
        format!("{n} {plural}")
    }
}

fn build_rule_summary(
    kind: FolderKind,
    total_files: u64,
    total_dirs: u64,
    total_bytes: u64,
    stats: &FolderStatsPayload,
    locale: Locale,
) -> String {
    if kind == FolderKind::Empty {
        return match locale {
            Locale::ZhCn => "空文件夹，当前不包含任何文件。",
            Locale::En => "Empty folder containing no files.",
        }
        .to_owned();
    }
    let kind_text = folder_kind_label(kind, locale);
    let tech_suffix = if stats.tech_signals.is_empty() {
        String::new()
    } else {
        let joined: Vec<&str> = stats
            .tech_signals
            .iter()
            .take(4)
            .map(String::as_str)
            .collect();
        match locale {
            Locale::ZhCn => format!("（{}）", joined.join(" / ")),
            Locale::En => format!(" ({})", joined.join(" / ")),
        }
    };
    let subdirs_suffix = if stats.top_subdirs.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = stats
            .top_subdirs
            .iter()
            .take(3)
            .map(|dir| format!("{}/", dir.name))
            .collect();
        match locale {
            Locale::ZhCn => format!("，主要目录包括 {}", names.join("、")),
            Locale::En => format!("; top directories: {}", names.join(", ")),
        }
    };
    match locale {
        Locale::ZhCn => format!(
            "{kind_text}{tech_suffix}，包含 {total_files} 个文件、{total_dirs} 个目录（{}）{subdirs_suffix}。",
            format_bytes_human(total_bytes)
        ),
        Locale::En => format!(
            "{kind_text}{tech_suffix} with {} and {} ({}){subdirs_suffix}.",
            en_count(total_files, "file", "files"),
            en_count(total_dirs, "directory", "directories"),
            format_bytes_human(total_bytes)
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn assemble_canonical_markdown(
    folder_name: &str,
    folder_kind: FolderKind,
    total_files: u64,
    total_dirs: u64,
    total_bytes: u64,
    skipped_ignored: u64,
    skipped_unreadable: u64,
    stats: &FolderStatsPayload,
    entries: &[NewFolderEntry],
    locale: Locale,
) -> String {
    let is_en = locale == Locale::En;
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(folder_name);
    out.push_str(if is_en {
        "\n\n## Directory Overview\n\n"
    } else {
        "\n\n## 目录概览\n\n"
    });
    out.push_str(&format!(
        "{}{}\n",
        if is_en {
            "- Profile: "
        } else {
            "- 目录画像："
        },
        folder_kind_label(folder_kind, locale)
    ));
    if is_en {
        out.push_str(&format!(
            "- Scale: {}, {}, {} total\n",
            en_count(total_files, "file", "files"),
            en_count(total_dirs, "subdirectory", "subdirectories"),
            format_bytes_human(total_bytes)
        ));
    } else {
        out.push_str(&format!(
            "- 规模统计：{total_files} 个文件，{total_dirs} 个子目录，总计 {}\n",
            format_bytes_human(total_bytes)
        ));
    }
    if !stats.tech_signals.is_empty() {
        out.push_str(&format!(
            "{}{}\n",
            if is_en {
                "- Stack & signals: "
            } else {
                "- 技术栈与特征："
            },
            stats.tech_signals.join(if is_en { ", " } else { "、" })
        ));
    }
    if let Some(ref branch) = stats.git_branch {
        out.push_str(&format!(
            "{}{branch}\n",
            if is_en {
                "- Git branch: "
            } else {
                "- Git 分支："
            }
        ));
    }
    if !stats.format_breakdown.is_empty() {
        let parts: Vec<String> = stats
            .format_breakdown
            .iter()
            .take(5)
            .map(|bucket| {
                format!(
                    "{} {} ({:.0}%)",
                    bucket.family,
                    bucket.file_count,
                    bucket.ratio * 100.0
                )
            })
            .collect();
        out.push_str(&format!(
            "{}{}\n",
            if is_en {
                "- Formats: "
            } else {
                "- 格式构成："
            },
            parts.join(" · ")
        ));
    }
    if skipped_ignored > 0 {
        if is_en {
            out.push_str(&format!(
                "- Automatically ignored {} ({})\n",
                en_count(
                    skipped_ignored,
                    "build/project directory",
                    "build/project directories"
                ),
                stats.ignored_dir_names.join(", ")
            ));
        } else {
            out.push_str(&format!(
                "- 已自动忽略 {skipped_ignored} 个工程/构建目录（{}）\n",
                stats.ignored_dir_names.join("、")
            ));
        }
    }
    if stats.secret_files_skipped > 0 {
        if is_en {
            out.push_str(&format!(
                "- Isolated {} locally (content not read)\n",
                en_count(
                    stats.secret_files_skipped,
                    "sensitive config file",
                    "sensitive config files"
                )
            ));
        } else {
            out.push_str(&format!(
                "- 已本地隔离 {} 个敏感配置文件（未读取内容）\n",
                stats.secret_files_skipped
            ));
        }
    }
    if skipped_unreadable > 0 {
        if is_en {
            out.push_str(&format!(
                "- Skipped {} due to permissions\n",
                en_count(skipped_unreadable, "unreadable entry", "unreadable entries")
            ));
        } else {
            out.push_str(&format!(
                "- 有 {skipped_unreadable} 个子项因权限限制未读取\n"
            ));
        }
    }

    // Bounded top-level / shallow directory tree.
    out.push_str(if is_en {
        "\n## Directory Structure\n\n"
    } else {
        "\n## 目录结构\n\n"
    });
    let mut tree_entries: Vec<&NewFolderEntry> =
        entries.iter().filter(|entry| entry.depth <= 3).collect();
    tree_entries.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    for entry in tree_entries.into_iter().take(MAX_TREE_LINES) {
        let indent = "  ".repeat(entry.depth.saturating_sub(1) as usize);
        if entry.entry_kind == FolderEntryKind::Dir {
            if is_en {
                out.push_str(&format!(
                    "{indent}- {}/ ({}, {})\n",
                    entry.name,
                    en_count(entry.child_count, "file", "files"),
                    format_bytes_human(entry.size_bytes)
                ));
            } else {
                out.push_str(&format!(
                    "{indent}- {}/ ({} 文件, {})\n",
                    entry.name,
                    entry.child_count,
                    format_bytes_human(entry.size_bytes)
                ));
            }
        } else {
            out.push_str(&format!(
                "{indent}- {} ({})\n",
                entry.name,
                format_bytes_human(entry.size_bytes)
            ));
        }
    }

    // Sampled key file sections — each gets a dedicated H2 heading so TextChunker
    // naturally preserves the file path in chunk headings for search citations.
    let mut sampled: Vec<&NewFolderEntry> = entries
        .iter()
        .filter(|entry| {
            entry.sample_status == FolderSampleStatus::Sampled && entry.excerpt.is_some()
        })
        .collect();
    sampled.sort_by(|a, b| {
        b.importance_rank
            .cmp(&a.importance_rank)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    for entry in sampled {
        if let Some(ref excerpt) = entry.excerpt {
            out.push_str(&format!(
                "\n## [{}] {}\n\n",
                if is_en { "File" } else { "文件" },
                entry.relative_path
            ));
            out.push_str(excerpt);
            out.push('\n');
        }
    }

    // Remaining indexed filenames manifest for filename full-text search.
    let unsampled_files: Vec<&str> = entries
        .iter()
        .filter(|entry| {
            entry.entry_kind == FolderEntryKind::File
                && entry.sample_status != FolderSampleStatus::Sampled
        })
        .map(|entry| entry.relative_path.as_str())
        .take(MAX_MANIFEST_LINES)
        .collect();
    if !unsampled_files.is_empty() {
        out.push_str(if is_en {
            "\n## Indexed File Manifest\n\n"
        } else {
            "\n## 索引文件清单\n\n"
        });
        for rel in unsampled_files {
            out.push_str("- ");
            out.push_str(rel);
            out.push('\n');
        }
    }

    crate::text::clamp_text(&out, Vec::new()).0
}

fn compute_diff(
    previous_entries: &[folders::FolderEntryRecord],
    new_entries: &[NewFolderEntry],
) -> FolderDiffSummary {
    let prev_map: HashMap<&str, (u64, Option<DateTime<Utc>>)> = previous_entries
        .iter()
        .filter(|entry| entry.entry_kind == FolderEntryKind::File)
        .map(|entry| {
            (
                entry.relative_path.as_str(),
                (entry.size_bytes, entry.mtime),
            )
        })
        .collect();
    let new_map: HashMap<&str, (u64, Option<DateTime<Utc>>)> = new_entries
        .iter()
        .filter(|entry| entry.entry_kind == FolderEntryKind::File)
        .map(|entry| {
            (
                entry.relative_path.as_str(),
                (entry.size_bytes, entry.mtime),
            )
        })
        .collect();

    let mut added: Vec<String> = Vec::new();
    let mut modified: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();

    for (path, &(size, mtime)) in &new_map {
        match prev_map.get(path) {
            None => added.push((*path).to_owned()),
            Some(&(old_size, old_mtime)) if old_size != size || old_mtime != mtime => {
                modified.push((*path).to_owned());
            }
            _ => {}
        }
    }
    for path in prev_map.keys() {
        if !new_map.contains_key(path) {
            removed.push((*path).to_owned());
        }
    }
    added.sort();
    modified.sort();
    removed.sort();

    FolderDiffSummary {
        added_count: added.len() as u64,
        removed_count: removed.len() as u64,
        modified_count: modified.len() as u64,
        sample_added: added.into_iter().take(5).collect(),
        sample_removed: removed.into_iter().take(5).collect(),
        sample_modified: modified.into_iter().take(5).collect(),
    }
}

/// Real `analyze_folder` background job handler.
pub struct AnalyzeFolderHandler {
    db: Arc<Db>,
    sample_registry: Arc<ParserRegistry>,
    chunker: TextChunker,
    budgets: FolderScanBudgets,
    locale: Locale,
}

impl AnalyzeFolderHandler {
    /// Build the handler over the shared database and lightweight sample registry.
    pub fn try_new(db: Arc<Db>) -> Result<Self> {
        let chunker = TextChunker::new();
        index::ensure_current(&db, &chunker)?;
        let sample_registry = Arc::new(build_folder_sample_registry()?);
        Ok(Self {
            db,
            sample_registry,
            chunker,
            budgets: FolderScanBudgets::default(),
            locale: Locale::ZhCn,
        })
    }

    /// Override default scan budgets (used in tests).
    #[must_use]
    pub fn with_budgets(mut self, budgets: FolderScanBudgets) -> Self {
        self.budgets = budgets;
        self
    }

    /// Set the locale used for generated folder overview Markdown and rule summaries.
    #[must_use]
    pub fn with_locale(mut self, locale: Locale) -> Self {
        self.locale = locale;
        self
    }

    fn execute_analyze(&self, job: &Job) -> JobResult {
        let Some(item_id) = job.item_id() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "analyze_folder job does not name an item subject",
                )
                .with_detail("reason", "missing_item_subject"),
            ));
        };
        let Some(expected_revision) = job.item_revision() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "analyze_folder job does not pin an item revision",
                )
                .with_detail("reason", "missing_item_revision"),
            ));
        };

        let read_state = self
            .db
            .snapshot(|conn| {
                let item = repositories::get_item(conn, item_id, false)?;
                let sources = repositories::sources_for_item(conn, item_id)?;
                let documents = repositories::documents_for_item(conn, item_id)?;
                let prev_snapshot = folders::latest_snapshot_for_item(conn, item_id)?;
                let prev_entries = if let Some(ref snap) = prev_snapshot {
                    folders::list_entries(
                        conn,
                        &snap.id,
                        &folders::FolderEntryQuery {
                            limit: folders::MAX_FOLDER_ENTRIES_LIMIT,
                            ..folders::FolderEntryQuery::default()
                        },
                    )?
                    .entries
                } else {
                    Vec::new()
                };
                Ok((item, sources, documents, prev_snapshot, prev_entries))
            })
            .map_err(JobFailure::transient)?;

        let (item_opt, sources, documents, prev_snapshot, prev_entries) = read_state;
        let Some(item) = item_opt else {
            return Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_missing"),
            ));
        };
        if item.security_level() == SecurityLevel::Secret {
            return Err(JobFailure::fatal(
                IwError::secret_not_supported("secret items are not analyzed in the background")
                    .with_detail("reason", "secret_item"),
            ));
        }
        let Some(folder_source) = sources.iter().find(|s| s.kind() == SourceKind::Folder) else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "item does not have a folder source path",
                )
                .with_detail("reason", "missing_folder_source"),
            ));
        };
        let root_path = folder_source.uri().to_owned();
        let has_current_doc = documents
            .iter()
            .any(|doc| doc.revision() == item.current_revision());
        let prev_fp = if has_current_doc {
            prev_snapshot.as_ref().map(|snap| snap.fingerprint.as_str())
        } else {
            None
        };
        let incremental = scan_folder_incremental_for_locale(
            Path::new(&root_path),
            item.title(),
            self.budgets,
            Some(&self.sample_registry),
            prev_fp,
            &prev_entries,
            self.locale,
        )
        .map_err(|error| match error.code() {
            ErrorCode::FilesystemError => JobFailure::fatal(error),
            _ => JobFailure::transient(error),
        })?;

        let force_reanalyze = job
            .idempotency_key()
            .starts_with(REANALYZE_FOLDER_KEY_PREFIX);
        let now = utc_now();
        let scan = match incremental {
            IncrementalFolderScan::Unchanged { .. } => {
                let outcome = self
                    .db
                    .write(|tx| {
                        let Some(current_job) = repository::get(tx, job.id())? else {
                            return Ok(FolderCommitOutcome::JobNotRunning);
                        };
                        if current_job.status() != JobStatus::Running {
                            return Ok(FolderCommitOutcome::JobNotRunning);
                        }
                        let Some(stored_item) = repositories::get_item(tx, item_id, false)? else {
                            return Ok(FolderCommitOutcome::ItemMissing);
                        };
                        if stored_item.current_revision() != expected_revision {
                            return Ok(FolderCommitOutcome::RevisionChanged);
                        }
                        if let Some(ref prev) = prev_snapshot {
                            folders::touch_snapshot_scanned_at(tx, &prev.id, &root_path, now)?;
                        }
                        if force_reanalyze {
                            crate::handler::enqueue_reanalyze_derived_in(
                                tx,
                                item_id,
                                expected_revision,
                                now,
                            )?;
                        }
                        Ok(FolderCommitOutcome::UnchangedSkipped)
                    })
                    .map_err(|error| match error.code() {
                        ErrorCode::StorageError | ErrorCode::InternalError => {
                            JobFailure::transient(error)
                        }
                        _ => JobFailure::fatal(error),
                    })?;
                return match outcome {
                    FolderCommitOutcome::UnchangedSkipped | FolderCommitOutcome::JobNotRunning => {
                        Ok(())
                    }
                    FolderCommitOutcome::ItemMissing => Err(JobFailure::fatal(
                        IwError::item_not_found(item_id).with_detail("reason", "item_deleted"),
                    )),
                    FolderCommitOutcome::RevisionChanged => Err(JobFailure::fatal(
                        IwError::new(
                            ErrorCode::RevisionConflict,
                            format!(
                                "item revision changed before folder analysis committed (expected {expected_revision})"
                            ),
                        )
                        .with_detail("item_id", item_id.to_string())
                        .with_detail("expected_revision", expected_revision),
                    )),
                    FolderCommitOutcome::Written => Ok(()),
                };
            }
            IncrementalFolderScan::Changed(outcome) => *outcome,
        };

        let stats_json = serde_json::to_string(&scan.stats).map_err(|error| {
            JobFailure::fatal(IwError::internal(format!(
                "failed to encode folder stats: {error}"
            )))
        })?;

        let unchanged = prev_snapshot
            .as_ref()
            .is_some_and(|prev| prev.fingerprint == scan.fingerprint && has_current_doc);

        let diff_json = if let Some(ref _prev) = prev_snapshot {
            if !unchanged {
                let diff = compute_diff(&prev_entries, &scan.entries);
                serde_json::to_string(&diff).ok()
            } else {
                None
            }
        } else {
            None
        };

        let content_hash = hex_digest(&Sha256::digest(scan.canonical_markdown.as_bytes()));
        let outcome = self
            .db
            .write(|tx| {
                let Some(current_job) = repository::get(tx, job.id())? else {
                    return Ok(FolderCommitOutcome::JobNotRunning);
                };
                if current_job.status() != JobStatus::Running {
                    return Ok(FolderCommitOutcome::JobNotRunning);
                }
                let Some(stored_item) = repositories::get_item(tx, item_id, false)? else {
                    return Ok(FolderCommitOutcome::ItemMissing);
                };
                if stored_item.current_revision() != expected_revision {
                    return Ok(FolderCommitOutcome::RevisionChanged);
                }

                if unchanged {
                    if let Some(ref prev) = prev_snapshot {
                        folders::touch_snapshot_scanned_at(tx, &prev.id, &root_path, now)?;
                    }
                    if force_reanalyze {
                        crate::handler::enqueue_reanalyze_derived_in(
                            tx,
                            item_id,
                            expected_revision,
                            now,
                        )?;
                    }
                    return Ok(FolderCommitOutcome::UnchangedSkipped);
                }

                let existing_docs = repositories::documents_for_item(tx, item_id)?;
                let has_doc_for_expected = existing_docs
                    .iter()
                    .any(|doc| doc.revision() == expected_revision);

                let target_revision = if has_doc_for_expected {
                    expected_revision
                        .checked_add(1)
                        .ok_or_else(|| IwError::internal("item revision overflow"))?
                } else {
                    expected_revision
                };

                let classification = classify_item(
                    Some(stored_item.title()),
                    stored_item.primary_type(),
                    "",
                    None,
                    Some(&scan.canonical_markdown),
                    Some(SourceKind::Folder),
                );

                // Keep user-edited category/tags/title intact when rescanning an existing item;
                // populate rule-based category/tags on the initial analysis when tags are empty.
                let next_category = if has_doc_for_expected && stored_item.category().is_some() {
                    stored_item.category()
                } else {
                    Some(CATEGORY_FOLDER)
                };
                let next_tags: Vec<String> =
                    if has_doc_for_expected && !stored_item.tags().is_empty() {
                        stored_item.tags().to_vec()
                    } else {
                        classification.tags
                    };
                let next_updated_at = if has_doc_for_expected {
                    now
                } else {
                    stored_item.updated_at()
                };
                let updated_item = Item::from_parts(
                    stored_item.id(),
                    stored_item.title(),
                    stored_item.primary_type(),
                    stored_item.security_level(),
                    stored_item.cloud_policy(),
                    target_revision,
                    stored_item.created_at(),
                    next_updated_at,
                    Some(&scan.rule_summary),
                    stored_item.deleted_at(),
                    next_category,
                    &next_tags,
                    Some(ItemFormat::Folder.as_str()),
                )?;
                repositories::update_item(tx, &updated_item)?;

                if has_doc_for_expected {
                    let mut details = JsonMap::new();
                    details.insert(
                        "fingerprint".to_owned(),
                        serde_json::Value::String(scan.fingerprint.clone()),
                    );
                    details.insert(
                        "total_files".to_owned(),
                        serde_json::Value::from(scan.total_files),
                    );
                    let mut patch = JsonMap::new();
                    patch.insert(
                        "operation".to_owned(),
                        serde_json::Value::String("folder_rescan".to_owned()),
                    );
                    patch.insert("details".to_owned(), serde_json::Value::Object(details));
                    let rev = Revision::from_parts(
                        RevisionId::new_v7(),
                        item_id,
                        target_revision,
                        patch,
                        ActorKind::System,
                        now,
                    )?;
                    repositories::add_revision(tx, &rev)?;
                }

                folders::upsert_snapshot_with_entries(
                    tx,
                    &NewFolderSnapshot {
                        item_id,
                        revision: target_revision,
                        root_path: root_path.clone(),
                        fingerprint: scan.fingerprint.clone(),
                        folder_kind: scan.folder_kind,
                        scan_status: scan.scan_status,
                        total_files: scan.total_files,
                        total_dirs: scan.total_dirs,
                        total_bytes: scan.total_bytes,
                        indexed_files: scan.indexed_files,
                        sampled_files: scan.sampled_files,
                        skipped_ignored: scan.skipped_ignored,
                        skipped_unreadable: scan.skipped_unreadable,
                        max_depth_reached: scan.max_depth_reached,
                        latest_mtime: scan.latest_mtime,
                        stats_json,
                        analysis_json: None,
                        diff_json,
                        scanned_at: now,
                    },
                    &scan.entries,
                )?;

                let document = Document::from_parts(
                    DocumentId::new_v7(),
                    item_id,
                    target_revision,
                    &scan.canonical_markdown,
                    FOLDER_PARSER_ID,
                    FOLDER_PARSER_VERSION,
                    &content_hash,
                    now,
                    Some(&format!("folder:{}", stored_item.title())),
                )?;
                repositories::add_document(tx, &document, stored_item.title())?;

                let generation = index::active_generation(tx)?;
                if generation < 1 {
                    return Err(IwError::internal(
                        "no ready index generation is available for folder chunks",
                    ));
                }
                index::index_document_in_transaction(tx, &self.chunker, &document, generation)?;

                // Outbox-enqueue embedding and semantic pipeline in the same transaction,
                // honoring watch-job cost gating when triggered by external monitoring.
                let previous_doc_hash = existing_docs
                    .iter()
                    .max_by_key(|doc| doc.revision())
                    .map(|doc| doc.content_hash().to_owned());
                let content_changed = previous_doc_hash.as_deref() != Some(content_hash.as_str());
                crate::handler::enqueue_derived_for_job_in(
                    tx,
                    item_id,
                    job.priority(),
                    content_changed,
                    now,
                )?;

                Ok(FolderCommitOutcome::Written)
            })
            .map_err(|error| match error.code() {
                ErrorCode::StorageError | ErrorCode::InternalError => JobFailure::transient(error),
                _ => JobFailure::fatal(error),
            })?;

        match outcome {
            FolderCommitOutcome::Written
            | FolderCommitOutcome::UnchangedSkipped
            | FolderCommitOutcome::JobNotRunning => Ok(()),
            FolderCommitOutcome::ItemMissing => Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_deleted"),
            )),
            FolderCommitOutcome::RevisionChanged => Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::RevisionConflict,
                    format!(
                        "item revision changed before folder analysis committed (expected {expected_revision})"
                    ),
                )
                .with_detail("item_id", item_id.to_string())
                .with_detail("expected_revision", expected_revision),
            )),
        }
    }
}

impl JobHandler for AnalyzeFolderHandler {
    fn job_type(&self) -> JobType {
        JobType::AnalyzeFolder
    }

    fn execute(&self, job: &Job, _queue: &JobQueue) -> JobResult {
        if job.job_type() != JobType::AnalyzeFolder {
            return Err(JobFailure::fatal(
                IwError::unsupported_operation(format!(
                    "the folder handler only executes analyze_folder jobs, not '{}'",
                    job.job_type()
                ))
                .with_detail("job_type", job.job_type().as_str()),
            ));
        }
        self.execute_analyze(job)
    }
}

enum FolderCommitOutcome {
    Written,
    UnchangedSkipped,
    JobNotRunning,
    ItemMissing,
    RevisionChanged,
}

fn hex_digest(digest: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_testkit::TempDataDir;

    #[test]
    fn secret_guard_blocks_env_keys_and_credentials_without_reading() {
        let dir = TempDataDir::new();
        let root = dir.path().join("demo-repo");
        fs::create_dir_all(root.join("src")).expect("mkdir src");
        fs::create_dir_all(root.join("node_modules/pkg")).expect("mkdir node_modules");
        fs::create_dir_all(root.join(".git")).expect("mkdir .git");
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").expect("write head");
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").expect("write cargo");
        fs::write(
            root.join("README.md"),
            "# Demo Repo\nLocal-first knowledge base.\n",
        )
        .expect("write readme");
        fs::write(
            root.join("src/main.rs"),
            "fn main() { println!(\"hello\"); }\n",
        )
        .expect("write main");
        fs::write(
            root.join(".env"),
            "SUPER_SECRET_API_KEY=sk-live-1234567890\n",
        )
        .expect("write env");
        fs::write(
            root.join("private.pem"),
            "-----BEGIN PRIVATE KEY-----\nSECRET\n",
        )
        .expect("write pem");
        fs::write(
            root.join("node_modules/pkg/index.js"),
            "module.exports = 1;\n",
        )
        .expect("write dep");

        let registry = build_folder_sample_registry().expect("registry");
        let outcome = scan_folder(
            &root,
            "demo-repo",
            FolderScanBudgets::default(),
            Some(&registry),
        )
        .expect("scan");

        assert_eq!(outcome.folder_kind, FolderKind::CodeRepo);
        assert_eq!(outcome.scan_status, FolderScanStatus::Complete);
        assert_eq!(outcome.stats.git_branch.as_deref(), Some("main"));
        assert!(outcome.stats.tech_signals.contains(&"Rust".to_owned()));
        assert!(outcome.stats.tech_signals.contains(&"Git".to_owned()));
        assert_eq!(outcome.skipped_ignored, 2); // .git + node_modules
        assert_eq!(outcome.stats.secret_files_skipped, 2);

        // Secret contents MUST NOT appear anywhere in excerpts or canonical markdown.
        assert!(!outcome.canonical_markdown.contains("sk-live-1234567890"));
        assert!(!outcome.canonical_markdown.contains("BEGIN PRIVATE KEY"));
        // Absolute root path MUST NOT appear in canonical markdown.
        assert!(!outcome
            .canonical_markdown
            .contains(&root.display().to_string()));
        // README content MUST be sampled under a dedicated file section.
        assert!(outcome.canonical_markdown.contains("## [文件] README.md"));
        let outcome_en = scan_folder_for_locale(
            &root,
            "demo",
            FolderScanBudgets::default(),
            Some(&registry),
            Locale::En,
        )
        .expect("en scan");
        assert!(outcome_en
            .canonical_markdown
            .contains("## Directory Overview"));
        assert!(outcome_en
            .canonical_markdown
            .contains("## [File] README.md"));
        assert!(outcome
            .canonical_markdown
            .contains("Local-first knowledge base"));

        let env_entry = outcome
            .entries
            .iter()
            .find(|entry| entry.relative_path == ".env")
            .expect("env entry present in tree");
        assert_eq!(env_entry.sample_status, FolderSampleStatus::SkippedSecret);
        assert!(env_entry.excerpt.is_none());
    }

    #[test]
    fn bounded_bfs_truncates_gracefully_keeping_top_level_dirs() {
        let dir = TempDataDir::new();
        let root = dir.path().join("huge");
        fs::create_dir_all(root.join("alpha/deep/deeper")).expect("mkdir alpha");
        fs::create_dir_all(root.join("beta")).expect("mkdir beta");
        for i in 0..20 {
            fs::write(root.join(format!("alpha/deep/deeper/f{i}.txt")), "x").expect("write");
        }
        fs::write(root.join("beta/top.txt"), "top").expect("write");

        let budgets = FolderScanBudgets {
            max_indexed_entries: 4,
            ..FolderScanBudgets::default()
        };
        let outcome = scan_folder(&root, "huge", budgets, None).expect("scan");
        assert_eq!(outcome.scan_status, FolderScanStatus::Truncated);
        assert_eq!(outcome.entries.len(), 4);
        // BFS guarantees both top-level directories alpha & beta appear before deep children.
        assert!(outcome.entries.iter().any(|e| e.relative_path == "alpha"));
        assert!(outcome.entries.iter().any(|e| e.relative_path == "beta"));
    }

    #[test]
    fn opaque_macos_package_bundles_are_recorded_as_single_entry_without_descending() {
        let dir = TempDataDir::new();
        let root = dir.path().join("apps");
        fs::create_dir_all(root.join("Sample.app/Contents/MacOS")).expect("mkdir bundle");
        fs::write(root.join("Sample.app/Contents/MacOS/Sample"), b"bin").expect("write bin");
        fs::create_dir_all(root.join("src")).expect("mkdir src");
        fs::write(root.join("src/main.rs"), "fn main() {}\n").expect("write main");

        let outcome = scan_folder(&root, "apps", FolderScanBudgets::default(), None).expect("scan");
        assert!(outcome
            .entries
            .iter()
            .any(|entry| entry.relative_path == "Sample.app"));
        assert!(!outcome
            .entries
            .iter()
            .any(|entry| entry.relative_path.starts_with("Sample.app/")));
    }
}
