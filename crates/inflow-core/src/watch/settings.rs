//! Validated persistent settings for power-aware external file/folder watching
//! (`app_metadata["watch_settings"]`, version 1).

use inflow_domain::enums::StorageMode;
use inflow_domain::limits;
use inflow_domain::{IwError, Result};
use inflow_storage::db::Db;
use inflow_storage::watch::{WatchMode, WatchTargetKind, WatchTargetWithStorage};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Metadata key inside `app_metadata`.
pub const WATCH_SETTINGS_KEY: &str = "watch_settings";
/// Current persisted JSON schema version.
pub const WATCH_SETTINGS_VERSION: u32 = 1;

/// Power-scheduling strategy for automatic external change re-analysis.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WatchPowerMode {
    /// Full speed on AC, throttled/deferred heavy work on Battery, paused in EcoSaver.
    #[default]
    Auto,
    /// Always use longer debounce windows and defer heavy tasks.
    Eco,
    /// Only run automatic re-analysis while connected to AC power (record dirty on battery).
    AcOnly,
    /// Short debounce windows on both AC and Battery (still respects low-battery safety cutoff).
    Performance,
}

impl WatchPowerMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Eco => "eco",
            Self::AcOnly => "ac_only",
            Self::Performance => "performance",
        }
    }
}

/// Policy controlling whether background watch refreshes automatically invoke
/// the remote/semantic LLM pipeline (`process_pipeline`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WatchAutoPipelineMode {
    /// Local parse/snapshot/FTS/vector always refresh; remote LLM runs only when
    /// canonical text changed and per-item cooldown has elapsed.
    #[default]
    OnMeaningfulChange,
    /// Never invoke `process_pipeline` automatically from watch refreshes; keep
    /// everything local to avoid unintended LLM quota consumption.
    LocalOnly,
    /// Always enqueue `process_pipeline` whenever content changes (still bound by
    /// `cloud_policy` and power gating).
    Always,
}

impl WatchAutoPipelineMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnMeaningfulChange => "on_meaningful_change",
            Self::LocalOnly => "local_only",
            Self::Always => "always",
        }
    }
}

/// Persisted user configuration for external file and folder monitoring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WatchSettings {
    #[serde(default = "default_true", alias = "enabled")]
    pub enabled: bool,
    #[serde(default = "default_true", alias = "watch_folders")]
    pub watch_folders: bool,
    #[serde(default = "default_true", alias = "watch_reference_files")]
    pub watch_reference_files: bool,
    /// Whether `managed` (copied into ObjectStore) file items also track their
    /// original external source path by default (Scheme A: false by default;
    /// users can opt in globally or per item).
    #[serde(default, alias = "watch_managed_files")]
    pub watch_managed_files: bool,
    #[serde(default, alias = "power_mode")]
    pub power_mode: WatchPowerMode,
    #[serde(
        default = "default_battery_pause_threshold",
        alias = "battery_pause_threshold_percent"
    )]
    pub battery_pause_threshold_percent: u8,
    #[serde(default = "default_true", alias = "defer_heavy_on_battery")]
    pub defer_heavy_on_battery: bool,
    #[serde(default = "default_debounce_seconds", alias = "debounce_seconds")]
    pub debounce_seconds: u32,
    #[serde(default, alias = "auto_pipeline_mode")]
    pub auto_pipeline_mode: WatchAutoPipelineMode,
    #[serde(default, alias = "watch_network_drives")]
    pub watch_network_drives: bool,
    #[serde(default, alias = "extra_ignore_patterns")]
    pub extra_ignore_patterns: Vec<String>,
}

const fn default_true() -> bool {
    true
}

const fn default_battery_pause_threshold() -> u8 {
    limits::DEFAULT_BATTERY_PAUSE_THRESHOLD
}

const fn default_debounce_seconds() -> u32 {
    limits::DEFAULT_WATCH_DEBOUNCE_SECONDS
}

impl Default for WatchSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            watch_folders: true,
            watch_reference_files: true,
            watch_managed_files: false,
            power_mode: WatchPowerMode::Auto,
            battery_pause_threshold_percent: limits::DEFAULT_BATTERY_PAUSE_THRESHOLD,
            defer_heavy_on_battery: true,
            debounce_seconds: limits::DEFAULT_WATCH_DEBOUNCE_SECONDS,
            auto_pipeline_mode: WatchAutoPipelineMode::OnMeaningfulChange,
            watch_network_drives: false,
            extra_ignore_patterns: Vec::new(),
        }
    }
}

impl WatchSettings {
    /// Validate and normalize every knob against centralized `inflow_domain::limits`.
    pub fn validate_and_normalize(&self) -> Result<Self> {
        if self.battery_pause_threshold_percent < limits::MIN_BATTERY_PAUSE_THRESHOLD
            || self.battery_pause_threshold_percent > limits::MAX_BATTERY_PAUSE_THRESHOLD
        {
            return Err(IwError::validation(
                "battery_pause_threshold_percent",
                format!(
                    "battery_pause_threshold_percent must be between {} and {}",
                    limits::MIN_BATTERY_PAUSE_THRESHOLD,
                    limits::MAX_BATTERY_PAUSE_THRESHOLD
                ),
            ));
        }
        if self.debounce_seconds < limits::MIN_WATCH_DEBOUNCE_SECONDS
            || self.debounce_seconds > limits::MAX_WATCH_DEBOUNCE_SECONDS
        {
            return Err(IwError::validation(
                "debounce_seconds",
                format!(
                    "debounce_seconds must be between {} and {}",
                    limits::MIN_WATCH_DEBOUNCE_SECONDS,
                    limits::MAX_WATCH_DEBOUNCE_SECONDS
                ),
            ));
        }
        if self.extra_ignore_patterns.len() > limits::MAX_WATCH_EXTRA_IGNORE_PATTERNS {
            return Err(IwError::validation(
                "extra_ignore_patterns",
                format!(
                    "at most {} ignore patterns are allowed",
                    limits::MAX_WATCH_EXTRA_IGNORE_PATTERNS
                ),
            ));
        }
        let mut normalized_patterns = Vec::with_capacity(self.extra_ignore_patterns.len());
        for raw in &self.extra_ignore_patterns {
            if raw.contains('\0') {
                return Err(IwError::validation(
                    "extra_ignore_patterns",
                    "ignore pattern must not contain NUL bytes",
                ));
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.chars().count() > limits::MAX_WATCH_IGNORE_PATTERN_CHARS {
                return Err(IwError::validation(
                    "extra_ignore_patterns",
                    format!(
                        "ignore pattern must be at most {} characters",
                        limits::MAX_WATCH_IGNORE_PATTERN_CHARS
                    ),
                ));
            }
            if !normalized_patterns
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
            {
                normalized_patterns.push(trimmed.to_owned());
            }
        }
        let mut out = self.clone();
        out.extra_ignore_patterns = normalized_patterns;
        Ok(out)
    }

    /// Whether one target row is eligible for live monitoring under these settings.
    #[must_use]
    pub fn is_target_enabled(&self, target: &WatchTargetWithStorage) -> bool {
        self.is_record_enabled(&target.record, target.storage_mode)
    }

    /// Whether one raw watch target record + item storage mode is effectively enabled.
    #[must_use]
    pub fn is_record_enabled(
        &self,
        record: &inflow_storage::watch::WatchTargetRecord,
        storage_mode: StorageMode,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        match record.watch_mode {
            WatchMode::Disabled => false,
            WatchMode::Enabled => true,
            WatchMode::Inherit => match record.target_kind {
                WatchTargetKind::Folder => self.watch_folders,
                WatchTargetKind::File => match storage_mode {
                    StorageMode::Reference => self.watch_reference_files,
                    StorageMode::Managed => self.watch_managed_files,
                    StorageMode::Inline => false,
                },
            },
        }
    }
}

/// On-disk JSON envelope stored in `app_metadata["watch_settings"]` using
/// snake_case keys so `inflow-parsing` can also read `auto_pipeline_mode` directly.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredWatchSettings {
    version: u32,
    enabled: bool,
    watch_folders: bool,
    watch_reference_files: bool,
    watch_managed_files: bool,
    power_mode: WatchPowerMode,
    battery_pause_threshold_percent: u8,
    defer_heavy_on_battery: bool,
    debounce_seconds: u32,
    auto_pipeline_mode: WatchAutoPipelineMode,
    watch_network_drives: bool,
    extra_ignore_patterns: Vec<String>,
}

impl From<&WatchSettings> for StoredWatchSettings {
    fn from(s: &WatchSettings) -> Self {
        Self {
            version: WATCH_SETTINGS_VERSION,
            enabled: s.enabled,
            watch_folders: s.watch_folders,
            watch_reference_files: s.watch_reference_files,
            watch_managed_files: s.watch_managed_files,
            power_mode: s.power_mode,
            battery_pause_threshold_percent: s.battery_pause_threshold_percent,
            defer_heavy_on_battery: s.defer_heavy_on_battery,
            debounce_seconds: s.debounce_seconds,
            auto_pipeline_mode: s.auto_pipeline_mode,
            watch_network_drives: s.watch_network_drives,
            extra_ignore_patterns: s.extra_ignore_patterns.clone(),
        }
    }
}

impl From<StoredWatchSettings> for WatchSettings {
    fn from(s: StoredWatchSettings) -> Self {
        Self {
            enabled: s.enabled,
            watch_folders: s.watch_folders,
            watch_reference_files: s.watch_reference_files,
            watch_managed_files: s.watch_managed_files,
            power_mode: s.power_mode,
            battery_pause_threshold_percent: s.battery_pause_threshold_percent,
            defer_heavy_on_battery: s.defer_heavy_on_battery,
            debounce_seconds: s.debounce_seconds,
            auto_pipeline_mode: s.auto_pipeline_mode,
            watch_network_drives: s.watch_network_drives,
            extra_ignore_patterns: s.extra_ignore_patterns,
        }
    }
}

/// Load persisted watch settings within an existing read connection or snapshot.
pub fn load_watch_settings_in(conn: &inflow_storage::db::Connection) -> Result<WatchSettings> {
    let raw = inflow_storage::db::read_metadata(conn, WATCH_SETTINGS_KEY)?;
    let Some(raw) = raw else {
        return Ok(WatchSettings::default());
    };
    let Ok(stored) = serde_json::from_str::<StoredWatchSettings>(&raw) else {
        return Ok(WatchSettings::default());
    };
    if stored.version != WATCH_SETTINGS_VERSION {
        return Ok(WatchSettings::default());
    }
    let parsed: WatchSettings = stored.into();
    Ok(parsed
        .validate_and_normalize()
        .unwrap_or_else(|_| WatchSettings::default()))
}

/// Load persisted watch settings, falling back to safe defaults on missing or
/// corrupt JSON payloads (storage errors propagate honestly).
pub fn load_watch_settings(db: &Db) -> Result<WatchSettings> {
    db.read(load_watch_settings_in)
}

/// Validate and persist watch settings in a single `Db::write` transaction.
pub fn save_watch_settings(db: &Db, settings: &WatchSettings) -> Result<WatchSettings> {
    let normalized = settings.validate_and_normalize()?;
    let stored = StoredWatchSettings::from(&normalized);
    let json = serde_json::to_string(&stored)
        .map_err(|_| IwError::internal("failed to serialize watch settings"))?;
    db.write(|tx| inflow_storage::db::write_metadata(tx, WATCH_SETTINGS_KEY, &json))?;
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use inflow_testkit::TempDataDir;

    use super::*;

    #[test]
    fn settings_defaults_validate_and_round_trip() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let initial = load_watch_settings(&db).expect("load default");
        assert_eq!(initial, WatchSettings::default());
        assert!(initial.enabled);
        assert!(initial.watch_folders);
        assert!(initial.watch_reference_files);
        assert!(!initial.watch_managed_files);

        let custom = WatchSettings {
            watch_managed_files: true,
            power_mode: WatchPowerMode::Eco,
            battery_pause_threshold_percent: 30,
            debounce_seconds: 12,
            auto_pipeline_mode: WatchAutoPipelineMode::LocalOnly,
            extra_ignore_patterns: vec![" *.bak ".to_owned(), "*.BAK".to_owned(), "".to_owned()],
            ..WatchSettings::default()
        };
        let saved = save_watch_settings(&db, &custom).expect("save custom");
        assert_eq!(saved.extra_ignore_patterns, vec!["*.bak".to_owned()]);
        let reloaded = load_watch_settings(&db).expect("reload");
        assert_eq!(reloaded, saved);
    }

    #[test]
    fn invalid_thresholds_and_debounce_are_rejected() {
        let bad_battery = WatchSettings {
            battery_pause_threshold_percent: 2,
            ..WatchSettings::default()
        };
        assert_eq!(
            bad_battery.validate_and_normalize().unwrap_err().code(),
            inflow_domain::ErrorCode::ValidationError
        );
        let bad_debounce = WatchSettings {
            debounce_seconds: 0,
            ..WatchSettings::default()
        };
        assert_eq!(
            bad_debounce.validate_and_normalize().unwrap_err().code(),
            inflow_domain::ErrorCode::ValidationError
        );
    }
}
