//! L1 microsecond path & noise filter (zero disk I/O).
//!
//! Runs directly on raw OS notification paths before any debounce timers or
//! filesystem `stat` calls are created.

use std::path::Path;

use inflow_parsing::{is_ignored_dir_name, is_opaque_package_bundle_dir_name, is_secret_file_name};

/// Normalize a path string for prefix comparison (Windows folds ASCII case;
/// macOS preserves path case for case-sensitive APFS compatibility and maps
/// `/var`, `/tmp`, `/etc` -> `/private/*`).
#[must_use]
pub fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };
    let unified = stripped.replace('\\', "/");
    let trimmed = unified.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(target_os = "macos")]
    {
        for prefix in ["/var", "/tmp", "/etc"] {
            if trimmed == prefix
                || trimmed
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
            {
                return format!("/private{trimmed}");
            }
        }
        trimmed.to_owned()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        trimmed.to_owned()
    }
}

/// Whether a slash-separated path **relative to a watched folder root** traverses
/// an ignored build/VCS/cache directory (with a narrow `.git/HEAD` exception so
/// branch switches refresh folder metadata).
///
/// Crucially, this is evaluated ONLY against components *inside* a watched
/// folder — never against ancestor directories above the watched root or above
/// an explicitly captured standalone file.
#[must_use]
pub fn is_ignored_folder_relative_path(relative_slash_path: &str) -> bool {
    let trimmed = relative_slash_path.trim_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.eq_ignore_ascii_case(".git/head") {
        return false;
    }
    let components: Vec<&str> = trimmed.split('/').collect();
    if components.iter().any(|part| is_ignored_dir_name(part)) {
        return true;
    }
    components.len() > 1
        && components[..components.len() - 1]
            .iter()
            .any(|part| is_opaque_package_bundle_dir_name(part))
}

/// Whether a raw filesystem event path should be dropped immediately at L1
/// before routing (self-writes, temp/swap/partial files, secret-redline files,
/// and user extra ignore patterns).
#[must_use]
pub fn should_ignore_event_path(
    path: &Path,
    data_dir_key: &str,
    extra_patterns: &[String],
) -> bool {
    let normalized = normalize_path_key(path);
    if normalized.is_empty() {
        return true;
    }

    // 1. Self-write immunity: never watch inflow's own data directory.
    if !data_dir_key.is_empty()
        && (normalized == data_dir_key
            || normalized
                .strip_prefix(data_dir_key)
                .is_some_and(|rest| rest.starts_with('/')))
    {
        return true;
    }

    // 2. Temp, swap, partial-download, SQLite journal and OS metadata noise.
    if let Some(file_name) = path.file_name().map(|n| n.to_string_lossy()) {
        if is_temp_or_noise_filename(&file_name) {
            return true;
        }
        // 3. Secret-redline files are never read or content-synced automatically.
        if is_secret_file_name(&file_name) {
            return true;
        }
        // 4. User-supplied extra ignore patterns (glob-lite `*` support).
        if !extra_patterns.is_empty()
            && extra_patterns
                .iter()
                .any(|pattern| matches_ignore_pattern(pattern, &file_name, &normalized))
        {
            return true;
        }
    }

    false
}

/// Detect common editor swap files, Office lock/atomic temp files, browser
/// partial downloads and OS thumbnail clutter.
#[must_use]
pub fn is_temp_or_noise_filename(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    if lower.starts_with("~$")
        || lower.starts_with(".~")
        || lower.starts_with(".#")
        || lower.starts_with("._")
        || lower.ends_with('~')
    {
        return true;
    }
    if matches!(
        lower.as_str(),
        ".ds_store"
            | "thumbs.db"
            | "desktop.ini"
            | "ehthumbs.db"
            | "icon\r"
            | ".spotlight-v100"
            | ".trashes"
            | ".fseventsd"
            | ".temporaryitems"
            | ".documentrevisions-v100"
            | "__macosx"
    ) {
        return true;
    }
    for suffix in [
        ".tmp",
        ".temp",
        ".swp",
        ".swx",
        ".swo",
        ".crdownload",
        ".part",
        ".download",
        ".partial",
        ".lock",
        ".lck",
        "-wal",
        "-shm",
        "-journal",
        ".db-wal",
        ".db-shm",
        ".db-journal",
    ] {
        if lower.ends_with(suffix) {
            return true;
        }
    }
    // Microsoft Office atomic save temporary files: 8 hex chars with no extension (e.g. `A1B2C3D4`).
    lower.len() == 8 && lower.bytes().all(|b| b.is_ascii_hexdigit())
}

fn matches_ignore_pattern(pattern: &str, file_name: &str, normalized_path: &str) -> bool {
    let pat = pattern.trim().replace('\\', "/").to_ascii_lowercase();
    if pat.is_empty() {
        return false;
    }
    let target = if pat.contains('/') {
        normalized_path.to_ascii_lowercase()
    } else {
        file_name.to_ascii_lowercase()
    };
    wildcard_match(&pat, &target)
}

/// Simple bounded `*` wildcard matcher (case-normalized by caller).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    if !pattern.contains('*') {
        return text == pattern || text.contains(pattern);
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut remainder = text;
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 {
            let Some(rest) = remainder.strip_prefix(part) else {
                return false;
            };
            remainder = rest;
        } else if idx + 1 == parts.len() {
            return remainder.ends_with(part);
        } else if let Some(pos) = remainder.find(part) {
            remainder = &remainder[pos + part.len()..];
        } else {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture_path(drive: &str, parts: &[&str]) -> PathBuf {
        let mut path = if cfg!(windows) {
            PathBuf::from(format!("{drive}:\\"))
        } else {
            PathBuf::from(format!("/{drive}"))
        };
        for part in parts {
            path.push(part);
        }
        path
    }

    #[test]
    fn filters_data_dir_temp_files_build_dirs_and_secrets_with_git_head_exception() {
        let data_key = normalize_path_key(&fixture_path("C", &["Users", "demo", ".infoworld"]));

        assert!(should_ignore_event_path(
            &fixture_path("C", &["Users", "demo", ".infoworld", "infoworld.db-wal"]),
            &data_key,
            &[]
        ));
        assert!(is_ignored_folder_relative_path(
            "node_modules/lodash/index.js"
        ));
        assert!(is_ignored_folder_relative_path("target/debug/app.exe"));
        assert!(is_ignored_folder_relative_path(".git/objects/ab/1234"));
        assert!(!is_ignored_folder_relative_path(".git/HEAD"));
        // Ancestor directory names (e.g. `target`) never block standalone files at L1.
        assert!(!should_ignore_event_path(
            &fixture_path("E", &["target", "debug", "live_watch.txt"]),
            &data_key,
            &[]
        ));
        assert!(should_ignore_event_path(
            &fixture_path("E", &["docs", "~$budget.xlsx"]),
            &data_key,
            &[]
        ));
        assert!(should_ignore_event_path(
            &fixture_path("E", &["docs", "A1B2C3D4"]),
            &data_key,
            &[]
        ));
        assert!(should_ignore_event_path(
            &fixture_path("E", &["proj", ".env.local"]),
            &data_key,
            &[]
        ));
        assert!(!should_ignore_event_path(
            &fixture_path("E", &["docs", "report.fbx"]),
            &data_key,
            &[]
        ));
        assert!(should_ignore_event_path(
            &fixture_path("E", &["docs", "draft.bak"]),
            &data_key,
            &["*.bak".to_owned()]
        ));
        assert!(should_ignore_event_path(
            &fixture_path("E", &["docs", "._report.pdf"]),
            &data_key,
            &[]
        ));
        assert!(should_ignore_event_path(
            &fixture_path("E", &["proj", ".Spotlight-V100"]),
            &data_key,
            &[]
        ));
        assert!(should_ignore_event_path(
            &fixture_path("E", &["proj", "__MACOSX"]),
            &data_key,
            &[]
        ));
        assert!(is_ignored_folder_relative_path(
            "Sample.app/Contents/Info.plist"
        ));
        assert!(!is_ignored_folder_relative_path("Sample.app"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_path_key_normalizes_private_symlinks_and_preserves_case() {
        assert_eq!(
            normalize_path_key(Path::new("/tmp/Demo/File.txt/")),
            "/private/tmp/Demo/File.txt"
        );
        assert_eq!(
            normalize_path_key(Path::new("/var/folders/AbC")),
            "/private/var/folders/AbC"
        );
        assert_eq!(
            normalize_path_key(Path::new("/etc/hosts")),
            "/private/etc/hosts"
        );
        let upper = normalize_path_key(Path::new("/Users/demo/Docs"));
        let lower = normalize_path_key(Path::new("/Users/demo/docs"));
        assert_eq!(upper, "/Users/demo/Docs");
        assert_eq!(lower, "/Users/demo/docs");
        assert_ne!(upper, lower);
    }
}
