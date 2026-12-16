//! Persisted desktop configuration and wire DTOs for global selection capture.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::hotkey::ParsedShortcut;

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const CONFIG_FILE_NAME: &str = "selection-capture.json";
pub(crate) const DISABLE_SELECTION_CAPTURE_ENV: &str = "INFOWORLD_DISABLE_SELECTION_CAPTURE";
pub(crate) const DEFAULT_HOTKEY: &str = "Alt+Shift+S";
pub(crate) const DEFAULT_MIN_CHARS: usize = 1;
pub(crate) const MAX_MIN_CHARS: usize = 200;
pub(crate) const DEFAULT_AUTO_HIDE_MS: u64 = 5000;
pub(crate) const MIN_AUTO_HIDE_MS: u64 = 1500;
pub(crate) const MAX_AUTO_HIDE_MS: u64 = 30_000;
pub(crate) const MAX_EXCLUDED_APPS: usize = 256;

pub(crate) const DEFAULT_EXCLUDED_APPS: [&str; 9] = [
    "1password.exe",
    "keepass.exe",
    "keepassxc.exe",
    "bitwarden.exe",
    "enpass.exe",
    "lastpass.exe",
    "1password",
    "keepassxc",
    "bitwarden",
];

/// How global text selection capture triggers the overlay pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SelectionTriggerMode {
    #[default]
    Auto,
    ModifierAlt,
    HotkeyOnly,
}

/// Persisted desktop shell settings for global selection capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SelectionCaptureConfig {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) trigger_mode: SelectionTriggerMode,
    #[serde(default = "default_hotkey")]
    pub(crate) hotkey: String,
    #[serde(default = "default_true")]
    pub(crate) clipboard_fallback: bool,
    #[serde(default = "default_true")]
    pub(crate) ignore_fullscreen: bool,
    #[serde(default = "default_min_chars")]
    pub(crate) min_chars: usize,
    #[serde(default = "default_auto_hide_ms")]
    pub(crate) auto_hide_ms: u64,
    #[serde(default = "default_excluded_apps")]
    pub(crate) excluded_apps: Vec<String>,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_true() -> bool {
    true
}

fn default_hotkey() -> String {
    DEFAULT_HOTKEY.to_owned()
}

fn default_min_chars() -> usize {
    DEFAULT_MIN_CHARS
}

fn default_auto_hide_ms() -> u64 {
    DEFAULT_AUTO_HIDE_MS
}

pub(crate) fn default_excluded_apps() -> Vec<String> {
    DEFAULT_EXCLUDED_APPS
        .iter()
        .map(|entry| (*entry).to_owned())
        .collect()
}

impl Default for SelectionCaptureConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            enabled: true,
            trigger_mode: SelectionTriggerMode::Auto,
            hotkey: DEFAULT_HOTKEY.to_owned(),
            clipboard_fallback: true,
            ignore_fullscreen: true,
            min_chars: DEFAULT_MIN_CHARS,
            auto_hide_ms: DEFAULT_AUTO_HIDE_MS,
            excluded_apps: default_excluded_apps(),
        }
    }
}

/// Wire view returned by `get_selection_capture_settings`,
/// `update_selection_capture_settings`, and `exclude_selection_app`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionCaptureSettingsView {
    pub enabled: bool,
    pub trigger_mode: SelectionTriggerMode,
    pub hotkey: String,
    pub default_hotkey: String,
    pub hotkey_registered: bool,
    pub hotkey_conflict_message: Option<String>,
    pub clipboard_fallback: bool,
    pub ignore_fullscreen: bool,
    pub min_chars: usize,
    pub auto_hide_ms: u64,
    pub excluded_apps: Vec<String>,
    pub default_excluded_apps: Vec<String>,
    pub supported: bool,
    pub active: bool,
    pub skipped_in_dev: bool,
    pub accessibility_required: bool,
    pub accessibility_granted: bool,
    pub error_message: Option<String>,
}

/// Partial update payload accepted by `update_selection_capture_settings`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionCaptureSettingsInput {
    pub enabled: Option<bool>,
    pub trigger_mode: Option<SelectionTriggerMode>,
    pub hotkey: Option<String>,
    pub clipboard_fallback: Option<bool>,
    pub ignore_fullscreen: Option<bool>,
    pub min_chars: Option<usize>,
    pub auto_hide_ms: Option<u64>,
    pub excluded_apps: Option<Vec<String>>,
}

/// Normalizes a user- or OS-provided process name into a lowercase basename.
pub(crate) fn normalize_process_name(raw: &str) -> Option<String> {
    let base = raw.trim().rsplit(['/', '\\']).next().unwrap_or("").trim();
    let cleaned: String = base
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .trim()
        .to_ascii_lowercase();
    if cleaned.is_empty() || cleaned.chars().count() > 128 {
        return None;
    }
    Some(cleaned)
}

/// Normalizes, deduplicates (preserving order), and caps `excludedApps`.
pub(crate) fn normalize_excluded_apps(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for raw in items {
        let Some(entry) = normalize_process_name(raw) else {
            continue;
        };
        if seen.insert(entry.clone()) {
            normalized.push(entry);
            if normalized.len() >= MAX_EXCLUDED_APPS {
                break;
            }
        }
    }
    normalized
}

/// Loads selection-capture shell config; missing or corrupt JSON falls back to defaults.
pub(crate) fn load_config(path: &Path) -> SelectionCaptureConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return SelectionCaptureConfig::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<SelectionCaptureConfig>(&raw) else {
        return SelectionCaptureConfig::default();
    };
    parsed.version = CONFIG_VERSION;
    parsed.hotkey = match ParsedShortcut::parse(&parsed.hotkey) {
        Ok(valid) => valid.canonical(),
        Err(_) => DEFAULT_HOTKEY.to_owned(),
    };
    parsed.min_chars = parsed.min_chars.clamp(DEFAULT_MIN_CHARS, MAX_MIN_CHARS);
    parsed.auto_hide_ms = parsed
        .auto_hide_ms
        .clamp(MIN_AUTO_HIDE_MS, MAX_AUTO_HIDE_MS);
    parsed.excluded_apps = normalize_excluded_apps(&parsed.excluded_apps);
    parsed
}

/// Persists selection-capture shell config atomically via a sibling `.tmp` file.
pub(crate) fn save_config(path: &Path, config: &SelectionCaptureConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| format!("无法创建配置目录：{error}"))?;
        }
    }
    let payload = serde_json::to_string_pretty(config)
        .map_err(|error| format!("无法序列化划词采集配置：{error}"))?;
    let temp_name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => format!("{name}.tmp"),
        None => "selection-capture.json.tmp".to_owned(),
    };
    let temp = path.with_file_name(temp_name);
    fs::write(&temp, payload).map_err(|error| format!("无法写入划词采集配置：{error}"))?;
    if let Err(rename_err) = fs::rename(&temp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(retry_err) = fs::rename(&temp, path) {
                let _ = fs::remove_file(&temp);
                return Err(format!("无法保存划词采集配置：{retry_err}"));
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(format!("无法保存划词采集配置：{rename_err}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use inflow_testkit::TempDataDir;

    use super::*;

    #[test]
    fn config_defaults_roundtrip_and_recover_from_corrupt_json() {
        let dir = TempDataDir::new();
        let path = dir.path().join(CONFIG_FILE_NAME);

        let defaults = load_config(&path);
        assert_eq!(defaults, SelectionCaptureConfig::default());
        assert!(defaults.enabled);
        assert_eq!(defaults.trigger_mode, SelectionTriggerMode::Auto);
        assert_eq!(defaults.hotkey, DEFAULT_HOTKEY);
        assert!(defaults.clipboard_fallback);
        assert!(defaults.ignore_fullscreen);
        assert_eq!(defaults.min_chars, DEFAULT_MIN_CHARS);
        assert_eq!(defaults.auto_hide_ms, DEFAULT_AUTO_HIDE_MS);
        assert_eq!(defaults.excluded_apps, default_excluded_apps());

        let saved = SelectionCaptureConfig {
            version: CONFIG_VERSION,
            enabled: false,
            trigger_mode: SelectionTriggerMode::ModifierAlt,
            hotkey: "Ctrl+Shift+Y".to_owned(),
            clipboard_fallback: false,
            ignore_fullscreen: false,
            min_chars: 6,
            auto_hide_ms: 8500,
            excluded_apps: vec!["foo.exe".to_owned(), "bar.exe".to_owned()],
        };
        save_config(&path, &saved).expect("save selection config");
        assert_eq!(load_config(&path), saved);

        fs::write(&path, "{ invalid json").expect("write corrupt config");
        assert_eq!(load_config(&path), SelectionCaptureConfig::default());
    }

    #[test]
    fn load_config_clamps_bounds_normalizes_apps_and_falls_back_invalid_hotkey() {
        let dir = TempDataDir::new();
        let path = dir.path().join(CONFIG_FILE_NAME);

        let raw = r#"{
            "version": 99,
            "enabled": true,
            "triggerMode": "hotkey_only",
            "hotkey": "Shift+Only",
            "minChars": 0,
            "autoHideMs": 999999,
            "excludedApps": ["  C:\\Program Files\\App\\Foo.EXE ", "foo.exe", "", "BAR"]
        }"#;
        fs::write(&path, raw).expect("write edge config");

        let loaded = load_config(&path);
        assert_eq!(loaded.version, CONFIG_VERSION);
        assert_eq!(loaded.trigger_mode, SelectionTriggerMode::HotkeyOnly);
        assert_eq!(loaded.hotkey, DEFAULT_HOTKEY);
        assert_eq!(loaded.min_chars, DEFAULT_MIN_CHARS);
        assert_eq!(loaded.auto_hide_ms, MAX_AUTO_HIDE_MS);
        assert_eq!(
            loaded.excluded_apps,
            vec!["foo.exe".to_owned(), "bar".to_owned()]
        );
    }

    #[test]
    fn normalize_excluded_apps_strips_controls_deduplicates_and_caps() {
        assert_eq!(normalize_process_name("   \n\t  "), None);
        assert_eq!(
            normalize_process_name("C:\\Tools\\My\x07App.EXE"),
            Some("myapp.exe".to_owned())
        );
        let too_long = "a".repeat(129);
        assert_eq!(normalize_process_name(&too_long), None);

        let many: Vec<String> = (0..300).map(|i| format!("App-{i}.exe")).collect();
        let normalized = normalize_excluded_apps(&many);
        assert_eq!(normalized.len(), MAX_EXCLUDED_APPS);
        assert_eq!(normalized[0], "app-0.exe");
        assert_eq!(normalized[MAX_EXCLUDED_APPS - 1], "app-255.exe");
    }
}
