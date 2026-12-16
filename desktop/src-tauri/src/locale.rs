//! Per-machine desktop interface locale preference (`<app_config_dir>/locale.json`).
//!
//! Loaded synchronously during `setup()` before `IwCore::open` so startup diagnostics,
//! native window titles, and subsequent shell surfaces know the resolved locale
//! immediately. Missing, corrupt, or version-mismatched files silently fall back to
//! [`LocalePreference::System`] without writing to disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use inflow_core::{match_locale_tag, resolve_locale, IwError, Locale, LocalePreference};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

/// Persisted config schema version.
pub(crate) const CONFIG_VERSION: u32 = 1;
/// Config file stored beneath Tauri's `app_config_dir`.
pub(crate) const CONFIG_FILE_NAME: &str = "locale.json";
/// Optional environment override for system locale detection (used by CLI/CI/E2E).
pub(crate) const LANG_ENV: &str = "INFOWORLD_LANG";
/// Tauri event emitted to all webview windows after `update_locale_settings` commits.
pub(crate) const EVENT_LOCALE_CHANGED: &str = "locale:changed";

const WINDOW_LABELS: [&str; 4] = ["main", "floating", "quick-search", "capture-overlay"];

/// On-disk JSON payload for `<app_config_dir>/locale.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocaleConfig {
    pub(crate) version: u32,
    pub(crate) preference: LocalePreference,
}

impl Default for LocaleConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            preference: LocalePreference::System,
        }
    }
}

/// Immutable point-in-time snapshot of the desktop shell's locale state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocaleSnapshot {
    pub(crate) preference: LocalePreference,
    pub(crate) resolved: Locale,
    pub(crate) system_locale: Locale,
}

/// Resolve the effective system locale from optional `INFOWORLD_LANG` override
/// and the OS preferred UI language list.
pub(crate) fn resolve_system_locale_from<S: AsRef<str>>(
    env_override: Option<&str>,
    os_languages: &[S],
) -> Locale {
    if let Some(raw) = env_override {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("system") {
            if let Some(matched) = match_locale_tag(trimmed) {
                return matched;
            }
        }
    }
    resolve_locale(LocalePreference::System, os_languages)
}

/// Resolve a concrete locale given a preference and an already-detected system locale.
#[must_use]
pub(crate) const fn resolve_with_system(
    preference: LocalePreference,
    system_locale: Locale,
) -> Locale {
    match preference {
        LocalePreference::System => system_locale,
        LocalePreference::ZhCn => Locale::ZhCn,
        LocalePreference::En => Locale::En,
    }
}

/// Detect the active system UI locale, honoring `INFOWORLD_LANG` when set.
#[must_use]
pub(crate) fn detect_system_locale() -> Locale {
    let env_override = std::env::var(LANG_ENV).ok();
    let os_languages = inflow_core::preferred_ui_languages();
    resolve_system_locale_from(env_override.as_deref(), &os_languages)
}

/// Load `<app_config_dir>/locale.json`; missing, corrupt, or version-mismatched
/// files fall back to [`LocaleConfig::default`] without writing to disk.
#[must_use]
pub(crate) fn load_config(path: &Path) -> LocaleConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return LocaleConfig::default();
    };
    match serde_json::from_str::<LocaleConfig>(&raw) {
        Ok(parsed) if parsed.version == CONFIG_VERSION => parsed,
        _ => LocaleConfig::default(),
    }
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => format!("{name}{suffix}"),
        None => format!("{CONFIG_FILE_NAME}{suffix}"),
    };
    path.with_file_name(name)
}

/// Replace `target` with `temp` without ever deleting `target` before the new
/// file is safely in place.
///
/// Tries a direct `rename(temp, target)` first (atomic on POSIX and modern
/// Windows when the destination is replaceable). If that fails while `target`
/// exists, moves `target` to `backup`, retries `rename(temp, target)`, and
/// restores `backup` back to `target` if the second rename fails (leaving
/// `backup` on disk if restoration itself fails so the only copy is preserved).
fn replace_file_with_backup<F>(
    temp: &Path,
    target: &Path,
    backup: &Path,
    mut rename_fn: F,
) -> std::io::Result<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let first_err = match rename_fn(temp, target) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    if fs::symlink_metadata(target).is_err() {
        return Err(first_err);
    }
    if fs::symlink_metadata(backup).is_ok() {
        let _ = fs::remove_file(backup);
    }
    rename_fn(target, backup)?;
    match rename_fn(temp, target) {
        Ok(()) => {
            let _ = fs::remove_file(backup);
            Ok(())
        }
        Err(second_err) => {
            // Keep `backup` intact if restoring back to `target` also fails.
            let _ = rename_fn(backup, target);
            Err(second_err)
        }
    }
}

fn save_config_with_rename<F>(
    path: &Path,
    config: &LocaleConfig,
    rename_fn: F,
) -> Result<(), IwError>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|_| {
                IwError::internal("无法创建语言配置目录。")
                    .with_detail("reason", "locale_config_dir_failed")
            })?;
        }
    }
    let payload = serde_json::to_string_pretty(config).map_err(|_| {
        IwError::internal("无法序列化语言配置。")
            .with_detail("reason", "locale_config_serialize_failed")
    })?;
    let temp = sibling_path(path, ".tmp");
    let backup = sibling_path(path, ".bak");
    if fs::write(&temp, payload).is_err() {
        let _ = fs::remove_file(&temp);
        return Err(IwError::internal("无法写入语言配置。")
            .with_detail("reason", "locale_config_write_failed"));
    }
    if replace_file_with_backup(&temp, path, &backup, rename_fn).is_err() {
        let _ = fs::remove_file(&temp);
        return Err(IwError::internal("无法保存语言配置。")
            .with_detail("reason", "locale_config_rename_failed"));
    }
    Ok(())
}

/// Persist `<app_config_dir>/locale.json` atomically via a sibling `.tmp` file,
/// preserving any prior file via `.bak` rollback if replacement fails.
pub(crate) fn save_config(path: &Path, config: &LocaleConfig) -> Result<(), IwError> {
    save_config_with_rename(path, config, |from, to| fs::rename(from, to))
}

/// Localized native window title for each of the four Tauri webview windows.
#[must_use]
pub(crate) fn window_title(label: &str, locale: Locale) -> Option<&'static str> {
    match (label, locale) {
        ("main", Locale::ZhCn) => Some("信息流"),
        ("main", Locale::En) => Some("inflow"),
        ("floating", Locale::ZhCn) => Some("信息流悬浮球"),
        ("floating", Locale::En) => Some("inflow Floating Tile"),
        ("quick-search", Locale::ZhCn) => Some("信息流快速搜索"),
        ("quick-search", Locale::En) => Some("inflow Quick Search"),
        ("capture-overlay", Locale::ZhCn) => Some("信息流采集提示"),
        ("capture-overlay", Locale::En) => Some("inflow Capture"),
        _ => None,
    }
}

/// Update native window titles for all currently created desktop windows.
pub(crate) fn apply_window_titles<R: Runtime>(app: &AppHandle<R>, locale: Locale) {
    for label in WINDOW_LABELS {
        if let Some(title) = window_title(label, locale) {
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.set_title(title);
            }
        }
    }
}

#[derive(Debug)]
struct LocaleState {
    config_path: Option<PathBuf>,
    preference: LocalePreference,
    system_locale: Locale,
    resolved: Locale,
}

/// Thread-safe desktop shell manager for the interface locale preference.
#[derive(Clone, Debug)]
pub(crate) struct LocaleManager {
    inner: Arc<Mutex<LocaleState>>,
}

impl LocaleManager {
    /// Load persisted preference from `<app_config_dir>/locale.json` (read-only)
    /// and detect the current system UI locale.
    pub(crate) fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        let config_path = app
            .path()
            .app_config_dir()
            .ok()
            .map(|dir| dir.join(CONFIG_FILE_NAME));
        Self::with_path(config_path, detect_system_locale())
    }

    /// Construct a manager backed by an explicit config path and system locale.
    pub(crate) fn with_path(config_path: Option<PathBuf>, system_locale: Locale) -> Self {
        let config = config_path.as_deref().map(load_config).unwrap_or_default();
        let resolved = resolve_with_system(config.preference, system_locale);
        Self {
            inner: Arc::new(Mutex::new(LocaleState {
                config_path,
                preference: config.preference,
                system_locale,
                resolved,
            })),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, LocaleState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Return the current locale snapshot.
    #[must_use]
    pub(crate) fn snapshot(&self) -> LocaleSnapshot {
        let state = self.lock_state();
        LocaleSnapshot {
            preference: state.preference,
            resolved: state.resolved,
            system_locale: state.system_locale,
        }
    }

    /// Return the currently resolved concrete locale.
    #[must_use]
    pub(crate) fn resolved(&self) -> Locale {
        self.lock_state().resolved
    }

    /// Persist a new preference and update in-memory state only if the write succeeds.
    pub(crate) fn set_preference(
        &self,
        preference: LocalePreference,
    ) -> Result<LocaleSnapshot, IwError> {
        let mut state = self.lock_state();
        let next_resolved = resolve_with_system(preference, state.system_locale);
        if let Some(path) = state.config_path.as_deref() {
            save_config(
                path,
                &LocaleConfig {
                    version: CONFIG_VERSION,
                    preference,
                },
            )?;
        }
        state.preference = preference;
        state.resolved = next_resolved;
        Ok(LocaleSnapshot {
            preference: state.preference,
            resolved: state.resolved,
            system_locale: state.system_locale,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_config_falls_back_to_system_on_missing_corrupt_or_wrong_version() {
        inflow_testkit::with_temp_dir(|dir| {
            let path = dir.join(CONFIG_FILE_NAME);
            assert_eq!(load_config(&path), LocaleConfig::default());
            assert!(!path.exists(), "reading must not create locale.json");

            fs::write(&path, "{not valid json").unwrap();
            assert_eq!(load_config(&path), LocaleConfig::default());

            fs::write(&path, r#"{"version":99,"preference":"en"}"#).unwrap();
            assert_eq!(load_config(&path), LocaleConfig::default());

            fs::write(&path, r#"{"version":1,"preference":"zh-CN"}"#).unwrap();
            assert_eq!(
                load_config(&path),
                LocaleConfig {
                    version: 1,
                    preference: LocalePreference::ZhCn,
                }
            );
        });
    }

    #[test]
    fn save_config_and_manager_round_trip_and_preserve_state_on_error() {
        inflow_testkit::with_temp_dir(|dir| {
            let path = dir.join("nested").join(CONFIG_FILE_NAME);
            let manager = LocaleManager::with_path(Some(path.clone()), Locale::En);
            assert_eq!(manager.resolved(), Locale::En);
            assert!(!path.exists());

            let updated = manager.set_preference(LocalePreference::ZhCn).unwrap();
            assert_eq!(updated.preference, LocalePreference::ZhCn);
            assert_eq!(updated.resolved, Locale::ZhCn);
            assert_eq!(updated.system_locale, Locale::En);
            assert!(path.is_file());

            let reloaded = LocaleManager::with_path(Some(path.clone()), Locale::En);
            assert_eq!(reloaded.resolved(), Locale::ZhCn);

            // Switch back to system.
            let back = reloaded.set_preference(LocalePreference::System).unwrap();
            assert_eq!(back.resolved, Locale::En);

            // Failing save (parent is a regular file) keeps prior state intact.
            let blocking_file = dir.join("not-a-dir");
            fs::write(&blocking_file, "x").unwrap();
            let failing =
                LocaleManager::with_path(Some(blocking_file.join(CONFIG_FILE_NAME)), Locale::ZhCn);
            assert_eq!(failing.resolved(), Locale::ZhCn);
            assert!(failing.set_preference(LocalePreference::En).is_err());
            assert_eq!(failing.snapshot().preference, LocalePreference::System);
            assert_eq!(failing.resolved(), Locale::ZhCn);
        });
    }

    #[test]
    fn save_config_restores_previous_file_when_second_rename_fails() {
        inflow_testkit::with_temp_dir(|dir| {
            let path = dir.join(CONFIG_FILE_NAME);
            let temp = sibling_path(&path, ".tmp");
            let backup = sibling_path(&path, ".bak");
            let original = LocaleConfig {
                version: CONFIG_VERSION,
                preference: LocalePreference::ZhCn,
            };
            let next = LocaleConfig {
                version: CONFIG_VERSION,
                preference: LocalePreference::En,
            };
            save_config(&path, &original).unwrap();
            let original_bytes = fs::read(&path).unwrap();

            // 1. Direct rename fails, backup succeeds, second rename fails, restore succeeds.
            let mut attempts = 0usize;
            let err = save_config_with_rename(&path, &next, |from, to| {
                if from == temp && to == path {
                    attempts += 1;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("simulated rename failure #{attempts}"),
                    ));
                }
                fs::rename(from, to)
            })
            .unwrap_err();
            assert_eq!(attempts, 2);
            assert_eq!(
                err.details().get("reason").and_then(|v| v.as_str()),
                Some("locale_config_rename_failed")
            );
            assert_eq!(fs::read(&path).unwrap(), original_bytes);
            assert_eq!(load_config(&path), original);
            assert!(!temp.exists());
            assert!(!backup.exists());

            // 2. Direct rename fails, backup rename itself fails -> target stays untouched.
            let err = save_config_with_rename(&path, &next, |from, to| {
                if from == temp && to == path {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "destination exists",
                    ));
                }
                if from == path && to == backup {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "cannot back up",
                    ));
                }
                fs::rename(from, to)
            })
            .unwrap_err();
            assert_eq!(
                err.details().get("reason").and_then(|v| v.as_str()),
                Some("locale_config_rename_failed")
            );
            assert_eq!(fs::read(&path).unwrap(), original_bytes);
            assert!(!temp.exists());
            assert!(!backup.exists());

            // 3. Direct rename fails, backup succeeds, second rename fails, restore also fails
            //    -> backup is retained on disk instead of deleting the only copy.
            let err = save_config_with_rename(&path, &next, |from, to| {
                if (from == temp && to == path) || (from == backup && to == path) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "rename blocked",
                    ));
                }
                fs::rename(from, to)
            })
            .unwrap_err();
            assert_eq!(
                err.details().get("reason").and_then(|v| v.as_str()),
                Some("locale_config_rename_failed")
            );
            assert!(!temp.exists());
            assert_eq!(fs::read(&backup).unwrap(), original_bytes);

            // Restore manually and verify backup-and-replace succeeds when only the first rename fails.
            fs::rename(&backup, &path).unwrap();
            let mut first_failed = false;
            save_config_with_rename(&path, &next, |from, to| {
                if from == temp && to == path && !first_failed {
                    first_failed = true;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "destination exists",
                    ));
                }
                fs::rename(from, to)
            })
            .unwrap();
            assert!(first_failed);
            assert_eq!(load_config(&path), next);
            assert!(!temp.exists());
            assert!(!backup.exists());
        });
    }

    #[test]
    fn resolve_system_locale_honors_env_override_and_ignores_system_keyword() {
        assert_eq!(
            resolve_system_locale_from(Some("zh-CN"), &["en-US"]),
            Locale::ZhCn
        );
        assert_eq!(
            resolve_system_locale_from(Some("en"), &["zh-CN"]),
            Locale::En
        );
        assert_eq!(
            resolve_system_locale_from(Some("system"), &["zh-TW"]),
            Locale::ZhCn
        );
        assert_eq!(
            resolve_system_locale_from(Some("  "), &["fr-FR"]),
            Locale::En
        );
        assert_eq!(
            resolve_system_locale_from(Some("ja-JP"), &["zh-HK"]),
            Locale::ZhCn
        );
    }

    #[test]
    fn window_titles_cover_all_four_windows() {
        for label in WINDOW_LABELS {
            assert!(window_title(label, Locale::ZhCn).is_some());
            assert!(window_title(label, Locale::En).is_some());
        }
        assert_eq!(window_title("main", Locale::En), Some("inflow"));
        assert_eq!(window_title("main", Locale::ZhCn), Some("信息流"));
        assert_eq!(window_title("unknown", Locale::En), None);
    }
}
