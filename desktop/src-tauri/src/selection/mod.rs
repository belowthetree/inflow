//! Global text selection capture controller and transient in-memory token store.

pub(crate) mod config;
pub(crate) mod rules;

#[cfg(not(windows))]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(not(windows))]
use self::macos as platform;
#[cfg(windows)]
use self::windows as platform;

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::AtomicIsize;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use inflow_core::IwError;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::hotkey::{HotkeyService, HotkeySlot, ParsedShortcut};

use self::config::{
    default_excluded_apps, load_config, normalize_excluded_apps, normalize_process_name,
    save_config, SelectionCaptureConfig, CONFIG_FILE_NAME, DEFAULT_HOTKEY, DEFAULT_MIN_CHARS,
    DISABLE_SELECTION_CAPTURE_ENV, MAX_AUTO_HIDE_MS, MAX_MIN_CHARS, MIN_AUTO_HIDE_MS,
};
pub use self::config::{
    SelectionCaptureSettingsInput, SelectionCaptureSettingsView, SelectionTriggerMode,
};
pub(crate) use self::rules::PendingSelection;
use self::rules::PendingSelectionStore;

pub(crate) const EVENT_SELECTION_SETTINGS_CHANGED: &str = "selection-capture:settings-changed";

static OVERLAY_VISIBLE: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_RECT_LEFT: AtomicI32 = AtomicI32::new(0);
static OVERLAY_RECT_TOP: AtomicI32 = AtomicI32::new(0);
static OVERLAY_RECT_RIGHT: AtomicI32 = AtomicI32::new(0);
static OVERLAY_RECT_BOTTOM: AtomicI32 = AtomicI32::new(0);

pub(crate) fn set_selection_overlay_visible(visible: bool) {
    OVERLAY_VISIBLE.store(visible, Ordering::Release);
}

pub(crate) fn is_selection_overlay_visible() -> bool {
    OVERLAY_VISIBLE.load(Ordering::Acquire)
}

pub(crate) fn set_selection_overlay_rect_pt(left: i32, top: i32, right: i32, bottom: i32) {
    OVERLAY_RECT_LEFT.store(left, Ordering::Relaxed);
    OVERLAY_RECT_TOP.store(top, Ordering::Relaxed);
    OVERLAY_RECT_RIGHT.store(right, Ordering::Relaxed);
    OVERLAY_RECT_BOTTOM.store(bottom, Ordering::Release);
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn point_in_selection_overlay_pt(x_pt: f64, y_pt: f64) -> bool {
    if !is_selection_overlay_visible() {
        return false;
    }
    let bottom = OVERLAY_RECT_BOTTOM.load(Ordering::Acquire);
    let left = OVERLAY_RECT_LEFT.load(Ordering::Relaxed);
    let top = OVERLAY_RECT_TOP.load(Ordering::Relaxed);
    let right = OVERLAY_RECT_RIGHT.load(Ordering::Relaxed);
    right > left
        && bottom > top
        && x_pt >= f64::from(left)
        && x_pt < f64::from(right)
        && y_pt >= f64::from(top)
        && y_pt < f64::from(bottom)
}

#[cfg(windows)]
pub(crate) fn set_selection_overlay_hwnd(hwnd: isize) {
    OVERLAY_HWND.store(hwnd, Ordering::Release);
}

#[cfg(windows)]
pub(crate) fn selection_overlay_hwnd() -> isize {
    OVERLAY_HWND.load(Ordering::Acquire)
}

pub(crate) type MainThreadRunner =
    Arc<dyn Fn(Box<dyn FnOnce() + Send>) -> Result<(), String> + Send + Sync>;

#[derive(Debug, Clone)]
pub(crate) struct SelectionRuntimeConfig {
    pub(crate) enabled: bool,
    pub(crate) trigger_mode: SelectionTriggerMode,
    pub(crate) clipboard_fallback: bool,
    pub(crate) ignore_fullscreen: bool,
    pub(crate) min_chars: usize,
    pub(crate) auto_hide_ms: u64,
    pub(crate) excluded_apps: Vec<String>,
}

impl Default for SelectionRuntimeConfig {
    fn default() -> Self {
        Self::from_config(&SelectionCaptureConfig::default())
    }
}

impl SelectionRuntimeConfig {
    fn from_config(config: &SelectionCaptureConfig) -> Self {
        Self {
            enabled: config.enabled,
            trigger_mode: config.trigger_mode,
            clipboard_fallback: config.clipboard_fallback,
            ignore_fullscreen: config.ignore_fullscreen,
            min_chars: config.min_chars,
            auto_hide_ms: config.auto_hide_ms,
            excluded_apps: config.excluded_apps.clone(),
        }
    }
}

pub(crate) struct SelectionDetected {
    pub(crate) token_text: String,
    pub(crate) char_count: usize,
    pub(crate) detected_kind: &'static str,
    pub(crate) preview_text: String,
    pub(crate) source_pid: i32,
    pub(crate) source_process: String,
    pub(crate) source_app_name: String,
    pub(crate) cursor_phys: (i32, i32),
    pub(crate) auto_hide_ms: u64,
}

pub(crate) enum SelectionEvent {
    Detected(SelectionDetected),
    DismissOverlay,
}

struct ManagerState {
    config: SelectionCaptureConfig,
    hotkey_registered: bool,
    hotkey_conflict_message: Option<String>,
    skipped_in_dev: bool,
    disabled_by_env: bool,
    error_message: Option<String>,
}

/// Manages persisted selection-capture preferences, optional global hotkey +
/// low-level listener lifecycle, and single-use in-memory selected text tokens.
pub struct SelectionCaptureManager {
    config_path: Option<PathBuf>,
    run_main: Option<MainThreadRunner>,
    state: Mutex<ManagerState>,
    hotkey: Mutex<Option<Arc<HotkeyService>>>,
    listener: Mutex<Option<platform::NativeSelectionListener>>,
    pending: Arc<Mutex<PendingSelectionStore>>,
    event_sink: Option<Arc<dyn Fn(SelectionEvent) + Send + Sync>>,
}

impl SelectionCaptureManager {
    /// Load persisted config and initialize the selection listener unless
    /// running under `InstallKind::Dev` or `INFOWORLD_DISABLE_SELECTION_CAPTURE=1`.
    pub fn start<R: Runtime>(app: &AppHandle<R>, hotkey: Option<Arc<HotkeyService>>) -> Self {
        let config_path = app
            .path()
            .app_config_dir()
            .ok()
            .map(|dir| dir.join(CONFIG_FILE_NAME));
        let existed = config_path.as_deref().is_some_and(Path::exists);
        let config = config_path.as_deref().map(load_config).unwrap_or_default();

        let exe_path = std::env::current_exe().ok();
        let disabled_by_env = std::env::var(DISABLE_SELECTION_CAPTURE_ENV)
            .ok()
            .is_some_and(|val| val == "1" || val.eq_ignore_ascii_case("true"));
        let is_dev =
            crate::updater::detect_install_kind(exe_path.as_deref(), cfg!(debug_assertions))
                == inflow_updater::manifest::InstallKind::Dev;

        let pending = Arc::new(Mutex::new(PendingSelectionStore::default()));
        let app_handle = app.clone();
        let pending_for_emit = Arc::clone(&pending);
        let event_sink: Arc<dyn Fn(SelectionEvent) + Send + Sync> =
            Arc::new(move |event| match event {
                SelectionEvent::Detected(detected) => {
                    let token = {
                        let mut guard = pending_for_emit.lock().unwrap_or_else(|e| e.into_inner());
                        guard.store(
                            detected.token_text,
                            detected.source_process.clone(),
                            detected.source_app_name.clone(),
                        )
                    };
                    if let Some(overlay) =
                        app_handle.try_state::<crate::capture_overlay::CaptureOverlayManager>()
                    {
                        overlay.show_selection(
                            &app_handle,
                            detected.cursor_phys,
                            detected.auto_hide_ms,
                            token,
                            detected.source_pid,
                            detected.preview_text,
                            detected.char_count,
                            detected.detected_kind,
                            detected.source_app_name,
                            detected.source_process,
                        );
                    }
                }
                SelectionEvent::DismissOverlay => {
                    if let Some(overlay) =
                        app_handle.try_state::<crate::capture_overlay::CaptureOverlayManager>()
                    {
                        overlay.dismiss_if_selection(&app_handle);
                    }
                }
            });

        let (hotkey_registered, hotkey_conflict_message, listener, error_message) =
            if disabled_by_env || is_dev {
                (false, None, None, None)
            } else {
                if !existed {
                    if let Some(path) = config_path.as_deref() {
                        let _ = save_config(path, &config);
                    }
                }
                let (hotkey_registered, hotkey_conflict_message) =
                    reconcile_hotkey(hotkey.as_ref(), &config);
                let app_for_listener = app.clone();
                let runner: MainThreadRunner = Arc::new(move |task| {
                    app_for_listener
                        .run_on_main_thread(task)
                        .map_err(|error| error.to_string())
                });
                let (listener, error_message) =
                    start_listener_if_ready(&config, &event_sink, Some(&runner));
                return Self {
                    config_path,
                    run_main: Some(runner),
                    state: Mutex::new(ManagerState {
                        config,
                        hotkey_registered,
                        hotkey_conflict_message,
                        skipped_in_dev: false,
                        disabled_by_env: false,
                        error_message,
                    }),
                    hotkey: Mutex::new(hotkey),
                    listener: Mutex::new(listener),
                    pending,
                    event_sink: Some(event_sink),
                };
            };

        let app_for_listener = app.clone();
        let runner: MainThreadRunner = Arc::new(move |task| {
            app_for_listener
                .run_on_main_thread(task)
                .map_err(|error| error.to_string())
        });

        Self {
            config_path,
            run_main: Some(runner),
            state: Mutex::new(ManagerState {
                config,
                hotkey_registered,
                hotkey_conflict_message,
                skipped_in_dev: is_dev && !disabled_by_env,
                disabled_by_env,
                error_message,
            }),
            hotkey: Mutex::new(hotkey),
            listener: Mutex::new(listener),
            pending,
            event_sink: Some(event_sink),
        }
    }

    #[cfg(test)]
    fn new_for_test(config_path: Option<PathBuf>, is_dev: bool, disabled_by_env: bool) -> Self {
        let config = config_path.as_deref().map(load_config).unwrap_or_default();
        Self {
            config_path,
            run_main: None,
            state: Mutex::new(ManagerState {
                config,
                hotkey_registered: false,
                hotkey_conflict_message: None,
                skipped_in_dev: is_dev && !disabled_by_env,
                disabled_by_env,
                error_message: None,
            }),
            hotkey: Mutex::new(None),
            listener: Mutex::new(None),
            pending: Arc::new(Mutex::new(PendingSelectionStore::default())),
            event_sink: None,
        }
    }

    pub fn settings_view(&self) -> SelectionCaptureSettingsView {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let listener_active = self
            .listener
            .lock()
            .ok()
            .is_some_and(|guard| guard.is_some());
        build_settings_view(&state, listener_active)
    }

    /// Reconciles the native listener on macOS when Accessibility permission is
    /// newly granted while Settings polls, and syncs tray menu labels.
    pub fn refresh_settings_view<R: Runtime>(
        &self,
        app: &AppHandle<R>,
    ) -> SelectionCaptureSettingsView {
        let maybe_config = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let listener_active = self
                .listener
                .lock()
                .ok()
                .is_some_and(|guard| guard.is_some());
            if !listener_active
                && state.config.enabled
                && !state.skipped_in_dev
                && !state.disabled_by_env
                && platform::is_supported()
                && platform::is_accessibility_granted()
            {
                Some(state.config.clone())
            } else {
                None
            }
        };
        if let Some(config) = maybe_config {
            let err = self.reconcile_listener(&config);
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.error_message = err;
        }
        let view = self.settings_view();
        crate::tray::sync_selection_capture_menu_label(
            app,
            view.enabled && view.accessibility_required && !view.accessibility_granted,
        );
        view
    }

    pub fn open_accessibility_settings() -> Result<(), IwError> {
        platform::open_accessibility_settings()
    }

    pub fn update_settings<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        input: SelectionCaptureSettingsInput,
    ) -> Result<SelectionCaptureSettingsView, IwError> {
        let view = self.apply_settings_update(input, true)?;
        if !view.enabled {
            if let Some(overlay) = app.try_state::<crate::capture_overlay::CaptureOverlayManager>()
            {
                overlay.dismiss_if_selection(app);
            }
        }
        crate::tray::sync_selection_capture_menu_checked(app, view.enabled);
        crate::tray::sync_selection_capture_menu_label(
            app,
            view.enabled && view.accessibility_required && !view.accessibility_granted,
        );
        let _ = app.emit_to(
            crate::tray::MAIN_WINDOW_LABEL,
            EVENT_SELECTION_SETTINGS_CHANGED,
            view.clone(),
        );
        Ok(view)
    }

    fn apply_settings_update(
        &self,
        input: SelectionCaptureSettingsInput,
        allow_native_hooks: bool,
    ) -> Result<SelectionCaptureSettingsView, IwError> {
        if input.enabled.is_none()
            && input.trigger_mode.is_none()
            && input.hotkey.is_none()
            && input.clipboard_fallback.is_none()
            && input.ignore_fullscreen.is_none()
            && input.min_chars.is_none()
            && input.auto_hide_ms.is_none()
            && input.excluded_apps.is_none()
        {
            return Err(
                IwError::validation("settings", "至少需要修改一项划词采集设置。")
                    .with_detail("reason", "selection_empty_patch"),
            );
        }

        let current_config = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config.clone()
        };

        let next_enabled = input.enabled.unwrap_or(current_config.enabled);
        let next_trigger_mode = input.trigger_mode.unwrap_or(current_config.trigger_mode);
        let next_clipboard_fallback = input
            .clipboard_fallback
            .unwrap_or(current_config.clipboard_fallback);
        let next_ignore_fullscreen = input
            .ignore_fullscreen
            .unwrap_or(current_config.ignore_fullscreen);

        let next_min_chars = match input.min_chars {
            Some(val) if (DEFAULT_MIN_CHARS..=MAX_MIN_CHARS).contains(&val) => val,
            Some(_) => {
                return Err(IwError::validation(
                    "minChars",
                    format!("最小字数应在 {DEFAULT_MIN_CHARS} 到 {MAX_MIN_CHARS} 之间。"),
                )
                .with_detail("reason", "selection_min_chars_range")
                .with_detail("min", DEFAULT_MIN_CHARS)
                .with_detail("max", MAX_MIN_CHARS));
            }
            None => current_config.min_chars,
        };
        let next_auto_hide_ms = match input.auto_hide_ms {
            Some(val) if (MIN_AUTO_HIDE_MS..=MAX_AUTO_HIDE_MS).contains(&val) => val,
            Some(_) => {
                return Err(IwError::validation(
                    "autoHideMs",
                    format!("自动隐藏时间应在 {MIN_AUTO_HIDE_MS} 到 {MAX_AUTO_HIDE_MS} 毫秒之间。"),
                )
                .with_detail("reason", "selection_auto_hide_range")
                .with_detail("min", MIN_AUTO_HIDE_MS)
                .with_detail("max", MAX_AUTO_HIDE_MS));
            }
            None => current_config.auto_hide_ms,
        };

        let explicit_hotkey = input.hotkey.is_some();
        let parsed_hotkey = match input.hotkey {
            Some(raw) => ParsedShortcut::parse_iw(&raw, "hotkey")?,
            None => ParsedShortcut::parse(&current_config.hotkey).unwrap_or_else(|_| {
                ParsedShortcut::parse(DEFAULT_HOTKEY).expect("default selection hotkey valid")
            }),
        };
        let next_hotkey_str = parsed_hotkey.canonical();
        let next_excluded_apps = match input.excluded_apps {
            Some(list) => normalize_excluded_apps(&list),
            None => current_config.excluded_apps.clone(),
        };

        let next_config = SelectionCaptureConfig {
            version: current_config.version,
            enabled: next_enabled,
            trigger_mode: next_trigger_mode,
            hotkey: next_hotkey_str,
            clipboard_fallback: next_clipboard_fallback,
            ignore_fullscreen: next_ignore_fullscreen,
            min_chars: next_min_chars,
            auto_hide_ms: next_auto_hide_ms,
            excluded_apps: next_excluded_apps,
        };

        let (hotkey_registered, hotkey_conflict_message) = if allow_native_hooks {
            let guard = self.hotkey.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(service) = guard.as_ref() {
                let target = next_config.enabled.then_some(parsed_hotkey);
                match service.rebind_detailed(HotkeySlot::SelectionCapture, target.clone()) {
                    Ok(()) => (target.is_some(), None),
                    Err(conflict) => {
                        if explicit_hotkey {
                            return Err(conflict.into_validation_error("hotkey"));
                        }
                        (false, Some(conflict.into_message()))
                    }
                }
            } else {
                (false, None)
            }
        } else {
            (false, None)
        };

        let error_message = if allow_native_hooks {
            self.reconcile_listener(&next_config)
        } else {
            None
        };

        if !next_config.enabled {
            self.clear_pending();
        }

        if let Some(path) = self.config_path.as_deref() {
            save_config(path, &next_config).map_err(|message| {
                IwError::internal(message).with_detail("reason", "selection_save_failed")
            })?;
        }

        let listener_active = self
            .listener
            .lock()
            .ok()
            .is_some_and(|guard| guard.is_some());
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.config = next_config;
        guard.hotkey_registered = hotkey_registered;
        guard.hotkey_conflict_message = hotkey_conflict_message;
        guard.skipped_in_dev = false;
        guard.error_message = error_message;
        Ok(build_settings_view(&guard, listener_active))
    }

    fn reconcile_listener(&self, next_config: &SelectionCaptureConfig) -> Option<String> {
        let should_run =
            next_config.enabled && platform::is_supported() && platform::is_accessibility_granted();
        let want_mouse = next_config.trigger_mode != SelectionTriggerMode::HotkeyOnly;

        let mut guard = self.listener.lock().unwrap_or_else(|e| e.into_inner());
        if !should_run {
            if let Some(mut old) = guard.take() {
                old.shutdown();
            }
            return None;
        }

        if let Some(existing) = guard.as_ref() {
            if existing.watches_mouse() == want_mouse {
                existing.update_config(SelectionRuntimeConfig::from_config(next_config));
                return None;
            }
        }

        if let Some(mut old) = guard.take() {
            old.shutdown();
        }
        let sink = self.event_sink.as_ref()?;
        let (started, err) = start_listener_if_ready(next_config, sink, self.run_main.as_ref());
        *guard = started;
        err
    }

    pub fn toggle_enabled<R: Runtime>(
        &self,
        app: &AppHandle<R>,
    ) -> Result<SelectionCaptureSettingsView, IwError> {
        let current_enabled = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config.enabled
        };
        let result = self.update_settings(
            app,
            SelectionCaptureSettingsInput {
                enabled: Some(!current_enabled),
                ..Default::default()
            },
        );
        if result.is_err() {
            crate::tray::sync_selection_capture_menu_checked(app, current_enabled);
        }
        result
    }

    pub fn exclude_app<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        process_name: &str,
    ) -> Result<SelectionCaptureSettingsView, IwError> {
        let next_list = self.build_excluded_list_with(process_name)?;
        self.clear_pending();
        self.update_settings(
            app,
            SelectionCaptureSettingsInput {
                excluded_apps: Some(next_list),
                ..Default::default()
            },
        )
    }

    fn build_excluded_list_with(&self, process_name: &str) -> Result<Vec<String>, IwError> {
        let normalized = normalize_process_name(process_name).ok_or_else(|| {
            IwError::validation("processName", "应用名称无效。")
                .with_detail("reason", "selection_invalid_process_name")
        })?;
        let mut next = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config.excluded_apps.clone()
        };
        if !next.iter().any(|existing| existing == &normalized) {
            next.push(normalized);
        }
        Ok(next)
    }

    pub(crate) fn take_pending(&self, token: u64) -> Result<PendingSelection, IwError> {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.take(token).ok_or_else(|| {
            IwError::validation("token", "该划词内容已失效，请重新选中。")
                .with_detail("reason", "selection_token_expired")
        })
    }

    pub(crate) fn clear_pending(&self) {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    pub(crate) fn clear_pending_if(&self, token: u64) {
        let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear_if_token(token);
    }

    pub(crate) fn trigger_hotkey_capture(&self) {
        let enabled = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config.enabled
        };
        if !enabled {
            return;
        }
        if let Ok(guard) = self.listener.lock() {
            if let Some(listener) = guard.as_ref() {
                listener.trigger_hotkey();
            }
        }
    }

    pub fn shutdown(&self) {
        set_selection_overlay_visible(false);
        self.clear_pending();
        if let Ok(mut guard) = self.listener.lock() {
            if let Some(mut listener) = guard.take() {
                listener.shutdown();
            }
        }
        if let Ok(mut guard) = self.hotkey.lock() {
            guard.take();
        }
    }
}

fn reconcile_hotkey(
    hotkey: Option<&Arc<HotkeyService>>,
    config: &SelectionCaptureConfig,
) -> (bool, Option<String>) {
    let target = if config.enabled {
        ParsedShortcut::parse(&config.hotkey).ok()
    } else {
        None
    };
    let Some(service) = hotkey else {
        return (false, None);
    };
    match service.rebind(HotkeySlot::SelectionCapture, target.clone()) {
        Ok(()) => (target.is_some(), None),
        Err(conflict) => (false, Some(conflict)),
    }
}

fn start_listener_if_ready(
    config: &SelectionCaptureConfig,
    emit: &Arc<dyn Fn(SelectionEvent) + Send + Sync>,
    run_main: Option<&MainThreadRunner>,
) -> (Option<platform::NativeSelectionListener>, Option<String>) {
    if !config.enabled || !platform::is_supported() || !platform::is_accessibility_granted() {
        return (None, None);
    }
    match platform::NativeSelectionListener::start(
        SelectionRuntimeConfig::from_config(config),
        Arc::clone(emit),
        run_main.cloned(),
    ) {
        Ok(listener) => (Some(listener), None),
        Err(message) => (None, Some(message)),
    }
}

fn build_settings_view(
    state: &ManagerState,
    listener_active: bool,
) -> SelectionCaptureSettingsView {
    let supported = platform::is_supported();
    let accessibility_required = platform::is_accessibility_required();
    let accessibility_granted = platform::is_accessibility_granted();
    let active = supported
        && state.config.enabled
        && !state.skipped_in_dev
        && !state.disabled_by_env
        && accessibility_granted
        && (listener_active || state.hotkey_registered);

    SelectionCaptureSettingsView {
        enabled: state.config.enabled,
        trigger_mode: state.config.trigger_mode,
        hotkey: state.config.hotkey.clone(),
        default_hotkey: DEFAULT_HOTKEY.to_owned(),
        hotkey_registered: state.hotkey_registered,
        hotkey_conflict_message: state.hotkey_conflict_message.clone(),
        clipboard_fallback: state.config.clipboard_fallback,
        ignore_fullscreen: state.config.ignore_fullscreen,
        min_chars: state.config.min_chars,
        auto_hide_ms: state.config.auto_hide_ms,
        excluded_apps: state.config.excluded_apps.clone(),
        default_excluded_apps: default_excluded_apps(),
        supported,
        active,
        skipped_in_dev: state.skipped_in_dev,
        accessibility_required,
        accessibility_granted,
        error_message: state.error_message.clone(),
    }
}

#[cfg(test)]
mod tests {
    use inflow_testkit::TempDataDir;

    use super::*;

    #[test]
    fn dev_mode_and_env_guard_skip_hooks_without_overwriting_missing_config() {
        let dir = TempDataDir::new();
        let path_dev = dir.path().join("dev").join(CONFIG_FILE_NAME);
        let mgr_dev = SelectionCaptureManager::new_for_test(Some(path_dev.clone()), true, false);
        let view_dev = mgr_dev.settings_view();
        assert!(view_dev.enabled);
        assert!(view_dev.skipped_in_dev);
        assert!(!view_dev.active);
        assert!(!path_dev.exists());

        let path_env = dir.path().join("env").join(CONFIG_FILE_NAME);
        let mgr_env = SelectionCaptureManager::new_for_test(Some(path_env.clone()), false, true);
        let view_env = mgr_env.settings_view();
        assert!(view_env.enabled);
        assert!(!view_env.skipped_in_dev);
        assert!(!view_env.active);
        assert!(!path_env.exists());
    }

    #[test]
    fn take_pending_consumes_once_rejects_stale_and_clears() {
        let manager = SelectionCaptureManager::new_for_test(None, true, false);
        let token = {
            let mut guard = manager.pending.lock().expect("pending lock");
            guard.store(
                "hello".to_owned(),
                "notepad.exe".to_owned(),
                "notepad".to_owned(),
            )
        };
        assert!(manager.take_pending(token + 1).is_err());
        let consumed = manager.take_pending(token).expect("valid token consumes");
        assert_eq!(consumed.text, "hello");
        assert!(manager.take_pending(token).is_err());

        let token2 = {
            let mut guard = manager.pending.lock().expect("pending lock");
            guard.store("world".to_owned(), "code.exe".to_owned(), "code".to_owned())
        };
        manager.clear_pending_if(token2.saturating_sub(1));
        manager.clear_pending();
        assert!(manager.take_pending(token2).is_err());

        set_selection_overlay_visible(true);
        set_selection_overlay_rect_pt(100, 200, 364, 248);
        assert!(point_in_selection_overlay_pt(150.0, 220.0));
        assert!(!point_in_selection_overlay_pt(50.0, 220.0));
        set_selection_overlay_rect_pt(0, 0, 0, 0);
        set_selection_overlay_visible(false);
        assert!(!point_in_selection_overlay_pt(150.0, 220.0));
    }

    #[test]
    fn exclude_app_normalizes_deduplicates_and_persists() {
        let dir = TempDataDir::new();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let manager = SelectionCaptureManager::new_for_test(Some(config_path.clone()), true, false);

        assert!(manager.build_excluded_list_with("   ").is_err());

        let list1 = manager
            .build_excluded_list_with("C:\\Program Files\\Demo\\WeChat.EXE")
            .expect("normalize process path");
        let updated1 = manager
            .apply_settings_update(
                SelectionCaptureSettingsInput {
                    excluded_apps: Some(list1),
                    ..Default::default()
                },
                false,
            )
            .expect("persist excluded app");
        assert!(updated1.excluded_apps.contains(&"wechat.exe".to_owned()));
        assert!(!updated1.skipped_in_dev);

        let count_after_first = updated1.excluded_apps.len();
        let list2 = manager
            .build_excluded_list_with("wechat.exe")
            .expect("dedup process name");
        let updated2 = manager
            .apply_settings_update(
                SelectionCaptureSettingsInput {
                    excluded_apps: Some(list2),
                    ..Default::default()
                },
                false,
            )
            .expect("persist dedup");
        assert_eq!(updated2.excluded_apps.len(), count_after_first);
        assert!(load_config(&config_path)
            .excluded_apps
            .contains(&"wechat.exe".to_owned()));
    }
}
