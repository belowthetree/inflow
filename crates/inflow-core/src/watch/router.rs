//! OS watch handle coalescing and prefix-based event router.
//!
//! Minimizes OS directory watch handles (respecting `MAX_WATCH_OS_HANDLES`):
//! - Nested watched folders share a single `Recursive` handle on the outermost root.
//! - Watched files inside an active watched folder share that folder's handle (0 extra handles).
//! - Standalone watched files in the same parent directory coalesce into ONE `NonRecursive` handle.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use inflow_domain::ids::ItemId;
use inflow_domain::limits;
use inflow_storage::watch::{WatchDriveKind, WatchTargetKind, WatchTargetWithStorage};

use super::filter::{is_ignored_folder_relative_path, normalize_path_key};
use super::settings::WatchSettings;

/// One physical OS directory handle to register with `notify`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OsWatchRoot {
    pub path: PathBuf,
    pub key: String,
    pub recursive: bool,
}

/// Active routing entry for one monitored item.
#[derive(Debug, Clone)]
pub struct RoutedTarget {
    pub item_id: ItemId,
    pub target_kind: WatchTargetKind,
    pub path: PathBuf,
    pub key: String,
}

/// Deterministic routing plan + minimal OS watch root set.
#[derive(Debug, Clone, Default)]
pub struct WatchRouter {
    os_roots: Vec<OsWatchRoot>,
    file_routes: HashMap<String, Vec<ItemId>>,
    folder_routes: Vec<RoutedTarget>,
    targets_by_id: HashMap<ItemId, RoutedTarget>,
    truncated_targets: usize,
}

impl WatchRouter {
    /// Build a minimal OS watch plan from active database targets and settings.
    #[must_use]
    pub fn build(targets: &[WatchTargetWithStorage], settings: &WatchSettings) -> Self {
        let mut eligible: Vec<&WatchTargetWithStorage> = targets
            .iter()
            .filter(|t| settings.is_target_enabled(t))
            .filter(|t| {
                settings.watch_network_drives || t.record.drive_kind != WatchDriveKind::Network
            })
            .collect();

        let mut truncated_targets = 0usize;
        if eligible.len() > limits::MAX_WATCHED_ITEMS {
            truncated_targets += eligible.len() - limits::MAX_WATCHED_ITEMS;
            eligible.truncate(limits::MAX_WATCHED_ITEMS);
        }

        let mut folders: Vec<RoutedTarget> = Vec::new();
        let mut files: Vec<RoutedTarget> = Vec::new();
        for t in eligible {
            let path = PathBuf::from(&t.record.canonical_path);
            let key = normalize_path_key(&path);
            if key.is_empty() {
                continue;
            }
            let routed = RoutedTarget {
                item_id: t.record.item_id,
                target_kind: t.record.target_kind,
                path,
                key,
            };
            match t.record.target_kind {
                WatchTargetKind::Folder => folders.push(routed),
                WatchTargetKind::File => files.push(routed),
            }
        }

        // Sort folders shallowest-first so ancestor roots always win OS handle slots.
        folders.sort_by(|a, b| {
            a.key
                .len()
                .cmp(&b.key.len())
                .then_with(|| a.key.cmp(&b.key))
        });

        let mut os_roots: Vec<OsWatchRoot> = Vec::new();
        let mut recursive_keys: Vec<String> = Vec::new();
        let mut accepted_folders: Vec<RoutedTarget> = Vec::new();

        for folder in folders {
            let covered_by_ancestor = recursive_keys
                .iter()
                .any(|root_key| is_same_or_descendant(&folder.key, root_key));
            if covered_by_ancestor {
                accepted_folders.push(folder);
                continue;
            }
            if os_roots.len() >= limits::MAX_WATCH_OS_HANDLES {
                truncated_targets += 1;
                continue;
            }
            recursive_keys.push(folder.key.clone());
            os_roots.push(OsWatchRoot {
                path: folder.path.clone(),
                key: folder.key.clone(),
                recursive: true,
            });
            accepted_folders.push(folder);
        }

        // Group standalone files by parent directory; skip creating a new handle
        // if an active recursive folder root already covers the parent.
        let mut file_routes: HashMap<String, Vec<ItemId>> = HashMap::new();
        let mut parent_handles: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut accepted_files: Vec<RoutedTarget> = Vec::new();

        for file in files {
            let Some(parent) = file.path.parent() else {
                continue;
            };
            let parent_key = normalize_path_key(parent);
            if parent_key.is_empty() {
                continue;
            }
            let covered_by_recursive = recursive_keys
                .iter()
                .any(|root_key| is_same_or_descendant(&parent_key, root_key));
            if covered_by_recursive {
                file_routes
                    .entry(file.key.clone())
                    .or_default()
                    .push(file.item_id);
                accepted_files.push(file);
                continue;
            }
            if parent_handles.contains_key(&parent_key) {
                file_routes
                    .entry(file.key.clone())
                    .or_default()
                    .push(file.item_id);
                accepted_files.push(file);
                continue;
            }
            if os_roots.len() + parent_handles.len() >= limits::MAX_WATCH_OS_HANDLES {
                truncated_targets += 1;
                continue;
            }
            parent_handles.insert(parent_key, parent.to_path_buf());
            file_routes
                .entry(file.key.clone())
                .or_default()
                .push(file.item_id);
            accepted_files.push(file);
        }

        for (key, path) in parent_handles {
            os_roots.push(OsWatchRoot {
                path,
                key,
                recursive: false,
            });
        }

        let mut targets_by_id =
            HashMap::with_capacity(accepted_folders.len() + accepted_files.len());
        for f in &accepted_folders {
            targets_by_id.insert(f.item_id, f.clone());
        }
        for f in &accepted_files {
            targets_by_id.insert(f.item_id, f.clone());
        }

        Self {
            os_roots,
            file_routes,
            folder_routes: accepted_folders,
            targets_by_id,
            truncated_targets,
        }
    }

    /// Minimal list of physical OS roots to register with `notify`.
    #[must_use]
    pub fn os_roots(&self) -> &[OsWatchRoot] {
        &self.os_roots
    }

    /// Number of targets dropped due to `MAX_WATCH_OS_HANDLES` / `MAX_WATCHED_ITEMS`.
    #[must_use]
    pub fn truncated_targets(&self) -> usize {
        self.truncated_targets
    }

    /// Number of active routed items.
    #[must_use]
    pub fn active_item_count(&self) -> usize {
        self.targets_by_id.len()
    }

    /// Look up one routed target by item ID.
    #[must_use]
    pub fn target(&self, item_id: ItemId) -> Option<&RoutedTarget> {
        self.targets_by_id.get(&item_id)
    }

    /// Dispatch a single incoming filesystem event path to every matching target.
    #[must_use]
    pub fn dispatch(&self, event_path: &Path) -> Vec<ItemId> {
        let key = normalize_path_key(event_path);
        if key.is_empty() {
            return Vec::new();
        }
        let mut matched: Vec<ItemId> = Vec::new();
        let mut seen: HashSet<ItemId> = HashSet::new();

        if let Some(ids) = self.file_routes.get(&key) {
            for &id in ids {
                if seen.insert(id) {
                    matched.push(id);
                }
            }
        }
        for folder in &self.folder_routes {
            if key == folder.key {
                if seen.insert(folder.item_id) {
                    matched.push(folder.item_id);
                }
            } else if let Some(rel) = key
                .strip_prefix(&folder.key)
                .and_then(|rest| rest.strip_prefix('/'))
            {
                if !is_ignored_folder_relative_path(rel) && seen.insert(folder.item_id) {
                    matched.push(folder.item_id);
                }
            }
        }
        matched
    }

    /// Dispatch a kernel buffer-overflow rescan hint for every target under `hint_path`.
    #[must_use]
    pub fn dispatch_rescan(&self, hint_path: Option<&Path>) -> Vec<ItemId> {
        let Some(path) = hint_path else {
            return self.targets_by_id.keys().copied().collect();
        };
        let key = normalize_path_key(path);
        if key.is_empty() {
            return self.targets_by_id.keys().copied().collect();
        }
        self.targets_by_id
            .values()
            .filter(|t| is_same_or_descendant(&t.key, &key) || is_same_or_descendant(&key, &t.key))
            .map(|t| t.item_id)
            .collect()
    }
}

fn is_same_or_descendant(candidate: &str, ancestor: &str) -> bool {
    if candidate == ancestor {
        return true;
    }
    candidate
        .strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use inflow_domain::enums::StorageMode;
    use inflow_storage::watch::{WatchMode, WatchStatus, WatchTargetRecord};

    use super::*;

    fn mk_target(
        kind: WatchTargetKind,
        path: &str,
        storage_mode: StorageMode,
    ) -> WatchTargetWithStorage {
        WatchTargetWithStorage {
            record: WatchTargetRecord {
                item_id: ItemId::new_v7(),
                target_kind: kind,
                watch_mode: WatchMode::Inherit,
                canonical_path: path.to_owned(),
                drive_kind: WatchDriveKind::Fixed,
                status: WatchStatus::Active,
                last_size_bytes: None,
                last_mtime_us: None,
                last_sha256: None,
                last_fingerprint: None,
                last_event_at: None,
                last_synced_at: None,
                last_pipeline_at: None,
                consecutive_triggers: 0,
                cooldown_until: None,
                dirty_while_running: false,
                deferred_reason: None,
                last_error_code: None,
                updated_at: Utc::now(),
            },
            storage_mode,
        }
    }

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

    fn fixture_str(drive: &str, parts: &[&str]) -> String {
        fixture_path(drive, parts).to_string_lossy().into_owned()
    }

    #[test]
    fn coalesces_nested_folders_and_same_directory_files_into_minimal_os_handles() {
        let mut targets = vec![
            mk_target(
                WatchTargetKind::Folder,
                &fixture_str("E", &["work", "proj"]),
                StorageMode::Reference,
            ),
            mk_target(
                WatchTargetKind::Folder,
                &fixture_str("E", &["work", "proj", "sub", "nested"]),
                StorageMode::Reference,
            ),
            mk_target(
                WatchTargetKind::File,
                &fixture_str("E", &["work", "proj", "sub", "nested", "hero.fbx"]),
                StorageMode::Reference,
            ),
        ];
        // Add 100 standalone files in one external directory.
        for i in 0..100 {
            let name = format!("doc_{i}.md");
            targets.push(mk_target(
                WatchTargetKind::File,
                &fixture_str("E", &["standalone", &name]),
                StorageMode::Reference,
            ));
        }
        let router = WatchRouter::build(&targets, &WatchSettings::default());
        assert_eq!(router.active_item_count(), 103);
        assert_eq!(router.truncated_targets(), 0);
        // Only 2 OS handles total: `work/proj` (recursive) + `standalone` (non-recursive).
        assert_eq!(router.os_roots().len(), 2);

        // An event on `hero.fbx` dispatches to the file item AND both enclosing folders.
        let hits = router.dispatch(&fixture_path(
            "E",
            &["work", "proj", "sub", "nested", "hero.fbx"],
        ));
        assert_eq!(hits.len(), 3);
        // An event on `doc_7.md` dispatches strictly to `doc_7.md`.
        let file_hits = router.dispatch(&fixture_path("E", &["standalone", "doc_7.md"]));
        assert_eq!(file_hits.len(), 1);
        assert_eq!(file_hits[0], targets[3 + 7].record.item_id);
        // Ignored build/VCS subtrees inside a watched folder are filtered out,
        // while `.git/HEAD` still passes through.
        assert!(router
            .dispatch(&fixture_path(
                "E",
                &["work", "proj", "node_modules", "pkg", "index.js"]
            ))
            .is_empty());
        assert!(router
            .dispatch(&fixture_path(
                "E",
                &["work", "proj", ".git", "objects", "ab", "1234"]
            ))
            .is_empty());
        assert_eq!(
            router.dispatch(&fixture_path("E", &["work", "proj", ".git", "HEAD"])),
            vec![targets[0].record.item_id]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn distinct_case_paths_stay_separate_on_posix_and_macos() {
        let docs_upper = mk_target(
            WatchTargetKind::Folder,
            "/Users/demo/Docs",
            StorageMode::Reference,
        );
        let docs_lower = mk_target(
            WatchTargetKind::Folder,
            "/Users/demo/docs",
            StorageMode::Reference,
        );
        let upper_id = docs_upper.record.item_id;
        let lower_id = docs_lower.record.item_id;

        let router = WatchRouter::build(&[docs_upper, docs_lower], &WatchSettings::default());
        assert_eq!(router.os_roots().len(), 2);
        assert_eq!(
            router.dispatch(Path::new("/Users/demo/Docs/note.md")),
            vec![upper_id]
        );
        assert_eq!(
            router.dispatch(Path::new("/Users/demo/docs/note.md")),
            vec![lower_id]
        );
    }
}
