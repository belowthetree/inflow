//! Strictly read-only [`LocalMaildirConnector`] supporting Maildir (`new/`, `cur/`,
//! Maildir++ `.Subfolder/{new,cur}`) and plain `.eml` directories with bounded streaming reads.

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use inflow_domain::enums::SubscriptionKind;
use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::Value;

use crate::connector::{
    ConnectionProbeResult, FetchBatchOutcome, FetchedEntry, SubscriptionConnector,
    SubscriptionCredential, SyncCursor, SyncFetchOptions,
};
use crate::email::imap_wire::MAX_EMAIL_BATCH_BYTES;
use crate::email::mime::{parse_raw_email_with_options, EmailParseOptions, MAX_EMAIL_RAW_BYTES};
use crate::maildir::config::{LocalMaildirConfig, LocalMaildirCursor};
use crate::url::content_hash_sha256;

const MAX_DIR_DEPTH: usize = 12;

#[derive(Debug, Clone)]
struct DiscoveredMessageFile {
    abs_path: PathBuf,
    file_key: String,
    key_hash: String,
    mailbox: String,
    mtime: DateTime<Utc>,
    size_bytes: u64,
}

/// Strictly read-only connector reading local Maildir (`new/`, `cur/`) and `.eml` files.
///
/// Never modifies, moves, renames, or deletes any file in the configured directory.
#[derive(Debug, Default)]
pub struct LocalMaildirConnector;

impl LocalMaildirConnector {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl SubscriptionConnector for LocalMaildirConnector {
    fn kind(&self) -> SubscriptionKind {
        SubscriptionKind::LocalMaildir
    }

    fn test_connection(
        &self,
        config_json: &Value,
        credential: Option<&SubscriptionCredential>,
    ) -> Result<ConnectionProbeResult> {
        if credential.is_some() {
            return Err(IwError::validation(
                "credential",
                "local_maildir subscriptions do not accept credentials",
            ));
        }
        let config = LocalMaildirConfig::from_value(config_json)?;
        let root = Path::new(&config.root_path);
        let files = scan_maildir_files(root, config.include_subfolders)?;

        let mut mailboxes: BTreeSet<String> = BTreeSet::new();
        for f in &files {
            mailboxes.insert(f.mailbox.clone());
        }
        if mailboxes.is_empty() {
            mailboxes.insert("INBOX".to_owned());
        }
        let folder_name = root
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        Ok(ConnectionProbeResult {
            ok: true,
            resolved_title: folder_name,
            resolved_kind: SubscriptionKind::LocalMaildir,
            sample_count: u32::try_from(files.len()).unwrap_or(u32::MAX),
            mailboxes: mailboxes.into_iter().collect(),
        })
    }

    fn fetch_incremental(
        &self,
        config_json: &Value,
        cursor: &SyncCursor,
        credential: Option<&SubscriptionCredential>,
        options: &SyncFetchOptions,
    ) -> Result<FetchBatchOutcome> {
        if credential.is_some() {
            return Err(IwError::validation(
                "credential",
                "local_maildir subscriptions do not accept credentials",
            ));
        }
        let config = LocalMaildirConfig::from_value(config_json)?;
        let root = Path::new(&config.root_path);
        let files = scan_maildir_files(root, config.include_subfolders)?;

        let prev_cursor = cursor.as_maildir();
        let disk_hashes: HashSet<&str> = files.iter().map(|f| f.key_hash.as_str()).collect();
        let mut next_seen: BTreeSet<String> = prev_cursor
            .seen_hashes
            .iter()
            .filter(|h| disk_hashes.contains(h.as_str()))
            .cloned()
            .collect();

        let batch_limit = usize::try_from(options.batch_limit.max(1)).unwrap_or(1);
        let max_batch_bytes = options.max_batch_bytes.unwrap_or(MAX_EMAIL_BATCH_BYTES);
        let parse_opts = EmailParseOptions {
            attachment_policy: config.attachment_policy,
            save_inline_images: config.save_inline_images,
        };

        let mut entries: Vec<FetchedEntry> = Vec::new();
        let mut batch_raw_bytes: usize = 0;
        let mut batch_retained_bytes: usize = 0;
        let mut has_more = false;

        if options.is_initial_sync {
            let cutoff = if config.lookback_days > 0 {
                Some(Utc::now() - ChronoDuration::days(i64::from(config.lookback_days)))
            } else {
                None
            };
            let mut recent: Vec<&DiscoveredMessageFile> = Vec::new();
            for file in &files {
                if cutoff.is_some_and(|cut| file.mtime < cut) {
                    next_seen.insert(file.key_hash.clone());
                } else {
                    recent.push(file);
                }
            }
            let skip = recent.len().saturating_sub(batch_limit);
            for old_recent in &recent[..skip] {
                next_seen.insert(old_recent.key_hash.clone());
            }
            let selected = &recent[skip..];

            let mut cold_items: Vec<(usize, FetchedEntry)> = Vec::new();
            for (idx, file) in selected.iter().enumerate().rev() {
                if !cold_items.is_empty()
                    && (batch_raw_bytes >= max_batch_bytes
                        || batch_retained_bytes >= max_batch_bytes)
                {
                    // On cold start, establish frontier for remaining files too so old history
                    // isn't re-ingested on the next incremental sync.
                    next_seen.insert(file.key_hash.clone());
                    continue;
                }
                match read_and_parse_file(file, parse_opts)? {
                    ReadMailFileOutcome::Parsed { raw_len, entry } => {
                        next_seen.insert(file.key_hash.clone());
                        batch_raw_bytes = batch_raw_bytes.saturating_add(raw_len);
                        batch_retained_bytes =
                            batch_retained_bytes.saturating_add(entry_retained_bytes(&entry));
                        cold_items.push((idx, *entry));
                    }
                    ReadMailFileOutcome::SkipOversized => {
                        next_seen.insert(file.key_hash.clone());
                    }
                    ReadMailFileOutcome::Deferred => {
                        // Do not mark transiently unreadable/incomplete files as seen so the next
                        // incremental sync retries them cleanly.
                    }
                }
            }
            cold_items.sort_by_key(|(idx, _)| *idx);
            entries.extend(cold_items.into_iter().map(|(_, e)| e));
        } else {
            let pending: Vec<&DiscoveredMessageFile> = files
                .iter()
                .filter(|f| !prev_cursor.seen_hashes.contains(&f.key_hash))
                .collect();

            let mut committed_in_batch: usize = 0;
            for file in pending {
                if committed_in_batch >= batch_limit {
                    has_more = true;
                    break;
                }
                if !entries.is_empty()
                    && (batch_raw_bytes >= max_batch_bytes
                        || batch_retained_bytes >= max_batch_bytes)
                {
                    has_more = true;
                    break;
                }
                match read_and_parse_file(file, parse_opts)? {
                    ReadMailFileOutcome::Parsed { raw_len, entry } => {
                        committed_in_batch += 1;
                        next_seen.insert(file.key_hash.clone());
                        batch_raw_bytes = batch_raw_bytes.saturating_add(raw_len);
                        batch_retained_bytes =
                            batch_retained_bytes.saturating_add(entry_retained_bytes(&entry));
                        entries.push(*entry);
                    }
                    ReadMailFileOutcome::SkipOversized => {
                        committed_in_batch += 1;
                        next_seen.insert(file.key_hash.clone());
                    }
                    ReadMailFileOutcome::Deferred => {
                        // Leave out of `next_seen` and don't consume `batch_limit` so healthy
                        // files keep advancing while locked/incomplete files retry next sync.
                    }
                }
            }
        }

        // Enforce hard cursor bound if a huge directory somehow approaches `MAX_MAILDIR_CURSOR_SEEN_KEYS`.
        while next_seen.len() > limits::MAX_MAILDIR_CURSOR_SEEN_KEYS {
            if let Some(first) = next_seen.iter().next().cloned() {
                next_seen.remove(&first);
            } else {
                break;
            }
        }

        Ok(FetchBatchOutcome::Entries {
            entries,
            candidate_cursor: SyncCursor::from_maildir(&LocalMaildirCursor {
                seen_hashes: next_seen,
            }),
            permanent_redirect_url: None,
            has_more,
        })
    }
}

enum ReadMailFileOutcome {
    Parsed {
        raw_len: usize,
        entry: Box<FetchedEntry>,
    },
    SkipOversized,
    Deferred,
}

fn read_and_parse_file(
    file: &DiscoveredMessageFile,
    parse_opts: EmailParseOptions,
) -> Result<ReadMailFileOutcome> {
    if file.size_bytes > MAX_EMAIL_RAW_BYTES as u64 {
        return Ok(ReadMailFileOutcome::SkipOversized);
    }
    let Ok(f) = File::open(&file.abs_path) else {
        return Ok(ReadMailFileOutcome::Deferred);
    };
    let mut buf = Vec::with_capacity((file.size_bytes as usize).min(1024 * 1024));
    if f.take((MAX_EMAIL_RAW_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        return Ok(ReadMailFileOutcome::Deferred);
    }
    if buf.is_empty() {
        return Ok(ReadMailFileOutcome::Deferred);
    }
    if buf.len() > MAX_EMAIL_RAW_BYTES {
        return Ok(ReadMailFileOutcome::SkipOversized);
    }
    let raw_len = buf.len();
    let parsed =
        parse_raw_email_with_options(&buf, Some(file.mtime), &file.mailbox, 0, parse_opts)?;
    drop(buf);
    Ok(ReadMailFileOutcome::Parsed {
        raw_len,
        entry: Box::new(parsed.into_fetched_entry()),
    })
}

fn scan_maildir_files(root: &Path, include_subfolders: bool) -> Result<Vec<DiscoveredMessageFile>> {
    let root_meta = fs::metadata(root).map_err(|_| {
        IwError::new(
            ErrorCode::SubscriptionSyncError,
            "local maildir directory does not exist or is not accessible",
        )
    })?;
    if !root_meta.is_dir() {
        return Err(IwError::validation(
            "localMaildirConfig.rootPath",
            "local maildir path must point to an existing directory",
        ));
    }

    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, Vec<String>, usize)> = vec![(root.to_path_buf(), Vec::new(), 0)];

    while let Some((dir_path, rel_segments, depth)) = stack.pop() {
        if out.len() >= limits::MAX_MAILDIR_SCAN_FILES {
            break;
        }
        let rd = fs::read_dir(&dir_path).map_err(|_| {
            IwError::new(
                ErrorCode::SubscriptionSyncError,
                "failed to read local maildir directory",
            )
        })?;
        let mut child_dirs: Vec<(PathBuf, String)> = Vec::new();
        let mut has_new_dir = false;
        let mut has_cur_dir = false;
        let mut plain_eml_files: Vec<(PathBuf, String, DateTime<Utc>, u64)> = Vec::new();

        for entry_res in rd {
            if out.len() >= limits::MAX_MAILDIR_SCAN_FILES {
                break;
            }
            let Ok(entry) = entry_res else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "." || name == ".." {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                match name.as_str() {
                    "new" => has_new_dir = true,
                    "cur" => has_cur_dir = true,
                    "tmp" | ".git" | ".hg" | ".svn" => {}
                    _ => {
                        let is_maildir_dot_folder = !name.starts_with('.')
                            || path.join("new").is_dir()
                            || path.join("cur").is_dir();
                        if is_maildir_dot_folder {
                            child_dirs.push((path, name));
                        }
                    }
                }
            } else if meta.is_file() && is_eml_filename(&name) && !name.starts_with('.') {
                let mtime = meta_mtime(&meta);
                plain_eml_files.push((path, name, mtime, meta.len()));
            }
        }

        let mailbox = derive_mailbox_name(&rel_segments);
        if has_new_dir {
            scan_maildir_bucket(&dir_path.join("new"), &mailbox, &mut out);
        }
        if has_cur_dir {
            scan_maildir_bucket(&dir_path.join("cur"), &mailbox, &mut out);
        }
        for (file_path, file_name, mtime, size_bytes) in plain_eml_files {
            if out.len() >= limits::MAX_MAILDIR_SCAN_FILES {
                break;
            }
            let rel_path = if rel_segments.is_empty() {
                file_name
            } else {
                format!("{}/{file_name}", rel_segments.join("/"))
            };
            let file_key = format!("eml:{rel_path}");
            let key_hash = short_hash_24(&file_key);
            out.push(DiscoveredMessageFile {
                abs_path: file_path,
                file_key,
                key_hash,
                mailbox: mailbox.clone(),
                mtime,
                size_bytes,
            });
        }

        if include_subfolders && depth < MAX_DIR_DEPTH {
            child_dirs.sort_by(|a, b| a.1.cmp(&b.1));
            for (child_path, child_name) in child_dirs.into_iter().rev() {
                let mut next_segments = rel_segments.clone();
                next_segments.push(child_name);
                stack.push((child_path, next_segments, depth + 1));
            }
        }
    }

    out.sort_by(|a, b| {
        a.mtime
            .cmp(&b.mtime)
            .then_with(|| a.file_key.cmp(&b.file_key))
    });
    Ok(out)
}

fn scan_maildir_bucket(bucket_dir: &Path, mailbox: &str, out: &mut Vec<DiscoveredMessageFile>) {
    let Ok(rd) = fs::read_dir(bucket_dir) else {
        return;
    };
    for entry_res in rd {
        if out.len() >= limits::MAX_MAILDIR_SCAN_FILES {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let base_name = maildir_base_name(&name);
        let file_key = format!("maildir:{mailbox}/{base_name}");
        let key_hash = short_hash_24(&file_key);
        out.push(DiscoveredMessageFile {
            abs_path: path,
            file_key,
            key_hash,
            mailbox: mailbox.to_owned(),
            mtime: meta_mtime(&meta),
            size_bytes: meta.len(),
        });
    }
}

/// Strip standard Maildir `:2,<flags>` / `;2,<flags>` suffixes so moving a message
/// from `new/` to `cur/` or changing read flags preserves its cursor identity.
fn maildir_base_name(filename: &str) -> &str {
    filename
        .rsplit_once(":2,")
        .or_else(|| filename.rsplit_once(";2,"))
        .map(|(base, _)| base)
        .unwrap_or(filename)
}

fn derive_mailbox_name(segments: &[String]) -> String {
    if segments.is_empty() {
        return "INBOX".to_owned();
    }
    let mut parts: Vec<String> = Vec::new();
    for seg in segments {
        if let Some(after_dot) = seg.strip_prefix('.') {
            for sub in after_dot.split('.').filter(|s| !s.is_empty()) {
                parts.push(sub.to_owned());
            }
        } else if !seg.is_empty() {
            parts.push(seg.clone());
        }
    }
    if parts.is_empty() {
        "INBOX".to_owned()
    } else {
        parts.join("/")
    }
}

fn is_eml_filename(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() > 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".eml")
}

fn meta_mtime(meta: &fs::Metadata) -> DateTime<Utc> {
    meta.modified()
        .ok()
        .map(DateTime::<Utc>::from)
        .unwrap_or_else(Utc::now)
}

fn short_hash_24(key: &str) -> String {
    content_hash_sha256(key)[..24].to_owned()
}

fn entry_retained_bytes(entry: &FetchedEntry) -> usize {
    let attachment_bytes: usize = entry.attachments.iter().map(|a| a.bytes.len()).sum();
    entry
        .title
        .len()
        .saturating_add(entry.body_markdown.len())
        .saturating_add(attachment_bytes)
}

#[cfg(test)]
mod tests {
    use super::{is_eml_filename, maildir_base_name};

    #[test]
    fn maildir_base_name_strips_posix_and_windows_flag_suffixes() {
        assert_eq!(
            maildir_base_name("1700000001.M100.host:2,RS"),
            "1700000001.M100.host"
        );
        assert_eq!(
            maildir_base_name("1700000001.M100.host;2,S"),
            "1700000001.M100.host"
        );
        assert_eq!(
            maildir_base_name("1700000001.M100.host"),
            "1700000001.M100.host"
        );
    }

    #[test]
    fn is_eml_filename_handles_non_ascii_names_without_panicking() {
        assert!(!is_eml_filename("邮件"));
        assert!(!is_eml_filename("草稿"));
        assert!(!is_eml_filename("a"));
        assert!(!is_eml_filename(".eml"));
        assert!(!is_eml_filename("note.txt"));
        assert!(is_eml_filename("邮件.eml"));
        assert!(is_eml_filename("邮件.EML"));
    }
}
