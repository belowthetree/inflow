//! Power-aware external file and folder watch subsystem.

pub mod debounce;
pub mod filter;
pub mod platform;
pub mod router;
pub mod service;
pub mod settings;

pub use platform::{
    detect_drive_kind, is_cloud_placeholder, stat_file_meta, EcoQosGuard, FileStatOutcome,
    PowerEvent, PowerListenerHandle, PowerMonitor, PowerProfile, PowerState, SystemPowerMonitor,
};
pub use service::{
    now_epoch_millis, reconcile_targets_once, WatchJobHook, WatchReconcileStats,
    WatchRuntimeSnapshot, WatchService,
};
pub use settings::{
    load_watch_settings, load_watch_settings_in, save_watch_settings, WatchAutoPipelineMode,
    WatchPowerMode, WatchSettings, WATCH_SETTINGS_KEY, WATCH_SETTINGS_VERSION,
};
