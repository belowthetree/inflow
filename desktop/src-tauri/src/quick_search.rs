//! Global quick-search floating window controller.
//!
//! Manages the pre-warmed transparent `quick-search` WebviewWindow:
//! - Positions the search bar horizontally centered and upper-middle (18% down)
//!   on the monitor currently under the cursor;
//! - Keeps the top anchor fixed as the window expands downward to display local
//!   search results and Agent recommendations;
//! - Never activates or opens the `main` window unless the user explicitly
//!   triggers `handoff_quick_search_to_main`;
//! - Manages the global hotkey lifecycle and configuration persistence.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use inflow_core::IwError;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, Runtime};

use crate::hotkey::{
    load_config, save_config, HotkeyService, HotkeySlot, ParsedShortcut, QuickSearchConfig,
    CONFIG_FILE_NAME, DEFAULT_SHORTCUT,
};

pub(crate) const QUICK_SEARCH_WINDOW_LABEL: &str = "quick-search";
pub(crate) const EVENT_QUICK_SEARCH_SHOWN: &str = "quick-search:shown";
pub(crate) const EVENT_QUICK_SEARCH_HIDDEN: &str = "quick-search:hidden";
pub(crate) const EVENT_QUICK_SEARCH_HANDOFF: &str = "quick-search:handoff";

pub(crate) const QUICK_SEARCH_WIDTH_LOGICAL: f64 = 780.0;
pub(crate) const QUICK_SEARCH_MIN_HEIGHT_LOGICAL: f64 = 96.0;
pub(crate) const QUICK_SEARCH_IDLE_HEIGHT_LOGICAL: f64 = 104.0;
pub(crate) const QUICK_SEARCH_MAX_HEIGHT_CAP_LOGICAL: f64 = 720.0;
pub(crate) const QUICK_SEARCH_TOP_RATIO: f64 = 0.18;
pub(crate) const QUICK_SEARCH_MAX_WORK_HEIGHT_RATIO: f64 = 0.74;
const BLUR_GRACE_PERIOD: Duration = Duration::from_millis(180);

/// View returned by `get_quick_search_settings` and `update_quick_search_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickSearchSettingsView {
    pub enabled: bool,
    pub shortcut: String,
    pub hide_on_blur: bool,
    pub registered: bool,
    pub conflict_message: Option<String>,
    pub default_shortcut: String,
}

/// Partial patch accepted by `update_quick_search_settings`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickSearchSettingsInput {
    pub enabled: Option<bool>,
    pub shortcut: Option<String>,
    pub hide_on_blur: Option<bool>,
}

/// Filter snapshot forwarded to the main window when handing off a quick search.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickSearchHandoffFilters {
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
    pub format: Option<String>,
}

/// Context payload emitted to `main` when the user explicitly chooses
/// "在主窗口打开" from the quick-search overlay.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickSearchHandoff {
    pub query: Option<String>,
    pub search_mode: Option<String>,
    pub filters: Option<QuickSearchHandoffFilters>,
    pub session_id: Option<String>,
    pub item_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct QuickSearchShownPayload {
    seq: u64,
    max_height: f64,
}

/// Monitor work area in physical pixels (excludes the taskbar).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WorkArea {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

/// Top-anchored window placement computed for the active monitor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct QuickSearchAnchor {
    pub(crate) x_physical: i32,
    pub(crate) y_physical: i32,
    pub(crate) scale_factor: f64,
    pub(crate) width_logical: f64,
    pub(crate) max_height_logical: f64,
    pub(crate) current_height_logical: f64,
}

/// Compute horizontal-centered, upper-middle placement in physical pixels.
///
/// The top `y` anchor stays fixed while the overlay grows downward to show
/// search results and Agent recommendations, and is clamped so even at
/// `max_height_logical` the window stays inside the monitor work area.
pub(crate) fn compute_anchor(
    work: WorkArea,
    scale_factor: f64,
    width_logical: f64,
    requested_height_logical: f64,
) -> QuickSearchAnchor {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let work_w = work.width.max(320);
    let work_h = work.height.max(240);
    let work_w_logical = f64::from(work_w) / scale;
    let work_h_logical = f64::from(work_h) / scale;

    let eff_width_logical = width_logical
        .min((work_w_logical - 24.0).max(360.0))
        .max(360.0);
    let max_height_logical = (work_h_logical * QUICK_SEARCH_MAX_WORK_HEIGHT_RATIO).clamp(
        QUICK_SEARCH_MIN_HEIGHT_LOGICAL,
        QUICK_SEARCH_MAX_HEIGHT_CAP_LOGICAL,
    );
    let clamped_height = clamp_height(requested_height_logical, max_height_logical);

    let eff_width_phys = (eff_width_logical * scale).round() as i32;
    let max_height_phys = (max_height_logical * scale).round() as i32;
    let bottom_margin_phys = (16.0 * scale).round() as i32;

    let x_physical = work.left + ((work_w - eff_width_phys) / 2).max(0);
    let preferred_y = work.top + (f64::from(work_h) * QUICK_SEARCH_TOP_RATIO).round() as i32;
    let max_y = (work.top + work_h - max_height_phys - bottom_margin_phys).max(work.top);
    let y_physical = preferred_y.min(max_y).max(work.top);

    QuickSearchAnchor {
        x_physical,
        y_physical,
        scale_factor: scale,
        width_logical: eff_width_logical,
        max_height_logical,
        current_height_logical: clamped_height,
    }
}

pub(crate) fn clamp_height(requested: f64, max_height: f64) -> f64 {
    let upper = max_height.max(QUICK_SEARCH_MIN_HEIGHT_LOGICAL);
    if !requested.is_finite() {
        return QUICK_SEARCH_IDLE_HEIGHT_LOGICAL.clamp(QUICK_SEARCH_MIN_HEIGHT_LOGICAL, upper);
    }
    requested.clamp(QUICK_SEARCH_MIN_HEIGHT_LOGICAL, upper)
}

struct ManagerState {
    config: QuickSearchConfig,
    registered: bool,
    conflict_message: Option<String>,
    anchor: Option<QuickSearchAnchor>,
    last_shown_at: Option<Instant>,
}

/// Shared Tauri state owning the global hotkey thread and quick-search window
/// placement/visibility lifecycle.
pub struct QuickSearchManager {
    config_path: Option<PathBuf>,
    state: Mutex<ManagerState>,
    hotkey: Mutex<Option<Arc<HotkeyService>>>,
    show_seq: AtomicU64,
    blur_hide_suspend_count: AtomicUsize,
}

/// RAII 守卫：在原生文件/文件夹选择对话框激活期间暂停快速搜索浮窗失焦自动隐藏。
pub(crate) struct BlurHideGuard<'a> {
    manager: &'a QuickSearchManager,
}

impl Drop for BlurHideGuard<'_> {
    fn drop(&mut self) {
        let previous = self
            .manager
            .blur_hide_suspend_count
            .fetch_sub(1, Ordering::AcqRel);
        if previous == 1 {
            let mut guard = self.manager.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_shown_at = Some(Instant::now());
        }
    }
}

impl QuickSearchManager {
    /// Load persisted config and start the OS hotkey listener.
    ///
    /// A hotkey registration conflict (e.g. another launcher occupies
    /// `Alt+Space`) never aborts app startup: it records `registered=false` and
    /// surfaces the conflict message in Settings so the user can rebind.
    pub fn start<R: Runtime>(
        app: &AppHandle<R>,
        hotkey: Option<Arc<HotkeyService>>,
        spawn_error: Option<String>,
    ) -> Self {
        let config_path = app
            .path()
            .app_config_dir()
            .ok()
            .map(|dir| dir.join(CONFIG_FILE_NAME));
        let config = config_path.as_deref().map(load_config).unwrap_or_default();

        let initial_target = if config.enabled {
            ParsedShortcut::parse(&config.shortcut).ok()
        } else {
            None
        };

        let (registered, conflict_message) = match hotkey.as_ref() {
            Some(service) => {
                match service.rebind(HotkeySlot::QuickSearch, initial_target.clone()) {
                    Ok(()) => (initial_target.is_some(), None),
                    Err(conflict) => (false, Some(conflict)),
                }
            }
            None => (false, spawn_error),
        };

        if let Some(window) = app.get_webview_window(QUICK_SEARCH_WINDOW_LABEL) {
            configure_macos_overlay_window(&window);
        }

        Self {
            config_path,
            state: Mutex::new(ManagerState {
                config,
                registered,
                conflict_message,
                anchor: None,
                last_shown_at: None,
            }),
            hotkey: Mutex::new(hotkey),
            show_seq: AtomicU64::new(0),
            blur_hide_suspend_count: AtomicUsize::new(0),
        }
    }

    /// 暂停 `hide_on_blur` 自动隐藏（用于打开系统文件/文件夹选择器等子对话框期间）。
    pub(crate) fn suspend_blur_hide(&self) -> BlurHideGuard<'_> {
        self.blur_hide_suspend_count.fetch_add(1, Ordering::AcqRel);
        BlurHideGuard { manager: self }
    }

    pub(crate) fn is_blur_hide_suspended(&self) -> bool {
        self.blur_hide_suspend_count.load(Ordering::Acquire) > 0
    }

    pub(crate) fn should_hide_on_blur(&self, focused: bool) -> bool {
        if focused || self.is_blur_hide_suspended() {
            return false;
        }
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.config.hide_on_blur {
            return false;
        }
        guard
            .last_shown_at
            .map_or(true, |shown| shown.elapsed() >= BLUR_GRACE_PERIOD)
    }

    pub fn settings_view(&self) -> QuickSearchSettingsView {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        QuickSearchSettingsView {
            enabled: guard.config.enabled,
            shortcut: guard.config.shortcut.clone(),
            hide_on_blur: guard.config.hide_on_blur,
            registered: guard.registered,
            conflict_message: guard.conflict_message.clone(),
            default_shortcut: DEFAULT_SHORTCUT.to_owned(),
        }
    }

    pub fn update_settings<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        input: QuickSearchSettingsInput,
    ) -> Result<QuickSearchSettingsView, IwError> {
        if input.enabled.is_none() && input.shortcut.is_none() && input.hide_on_blur.is_none() {
            return Err(
                IwError::validation("settings", "至少需要修改一项快捷搜索设置。")
                    .with_detail("reason", "quick_search_empty_patch"),
            );
        }

        let current_config = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config.clone()
        };

        let next_enabled = input.enabled.unwrap_or(current_config.enabled);
        let next_hide_on_blur = input.hide_on_blur.unwrap_or(current_config.hide_on_blur);
        let parsed_shortcut = match input.shortcut {
            Some(raw) => ParsedShortcut::parse_iw(&raw, "shortcut")?,
            None => ParsedShortcut::parse(&current_config.shortcut).unwrap_or_else(|_| {
                ParsedShortcut::parse(DEFAULT_SHORTCUT).expect("default shortcut valid")
            }),
        };
        let next_shortcut_str = parsed_shortcut.canonical();

        let target = next_enabled.then_some(parsed_shortcut);
        let rebind_result = {
            let guard = self.hotkey.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(service) => service
                    .rebind_detailed(HotkeySlot::QuickSearch, target)
                    .map_err(|err| err.into_validation_error("shortcut")),
                None => Err(IwError::validation("shortcut", "全局快捷键服务未初始化。")
                    .with_detail("reason", "hotkey_service_unavailable")),
            }
        };

        rebind_result?;

        let next_config = QuickSearchConfig {
            version: current_config.version,
            enabled: next_enabled,
            shortcut: next_shortcut_str,
            hide_on_blur: next_hide_on_blur,
        };

        if let Some(path) = self.config_path.as_deref() {
            save_config(path, &next_config).map_err(|message| {
                IwError::internal(message).with_detail("reason", "quick_search_save_failed")
            })?;
        }

        let view = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config = next_config;
            guard.registered = next_enabled;
            guard.conflict_message = None;
            QuickSearchSettingsView {
                enabled: guard.config.enabled,
                shortcut: guard.config.shortcut.clone(),
                hide_on_blur: guard.config.hide_on_blur,
                registered: guard.registered,
                conflict_message: None,
                default_shortcut: DEFAULT_SHORTCUT.to_owned(),
            }
        };

        crate::tray::sync_quick_search_menu_label(app, &view.shortcut, view.enabled);
        Ok(view)
    }

    /// Toggle visibility: if already visible and focused, hide it; otherwise
    /// summon and focus it on the active cursor monitor.
    pub fn toggle<R: Runtime>(&self, app: &AppHandle<R>) {
        let Some(window) = app.get_webview_window(QUICK_SEARCH_WINDOW_LABEL) else {
            return;
        };
        let visible = window.is_visible().unwrap_or(false);
        let focused = window.is_focused().unwrap_or(false);
        if visible && focused {
            let _ = self.hide(app);
        } else {
            let _ = self.show(app);
        }
    }

    /// Position the quick-search bar at upper-middle of the cursor's monitor,
    /// reveal it, and bring keyboard focus to the search input without touching
    /// the main application window.
    pub fn show<R: Runtime>(&self, app: &AppHandle<R>) -> Result<(), String> {
        let window = app
            .get_webview_window(QUICK_SEARCH_WINDOW_LABEL)
            .ok_or_else(|| "快速搜索窗口不存在。".to_owned())?;

        let (work_area, scale_factor) = resolve_active_monitor(app, &window);
        let previous_height = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .anchor
                .map(|a| a.current_height_logical)
                .unwrap_or(QUICK_SEARCH_IDLE_HEIGHT_LOGICAL)
        };
        let anchor = compute_anchor(
            work_area,
            scale_factor,
            QUICK_SEARCH_WIDTH_LOGICAL,
            previous_height,
        );

        let _ = window.set_size(LogicalSize::new(
            anchor.width_logical,
            anchor.current_height_logical,
        ));
        set_window_anchor_position(&window, anchor);
        let _ = window.unminimize();
        window.show().map_err(|error| error.to_string())?;
        let _ = window.set_focus();
        force_window_foreground(&window);

        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.anchor = Some(anchor);
            guard.last_shown_at = Some(Instant::now());
        }

        let seq = self.show_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = app.emit_to(
            QUICK_SEARCH_WINDOW_LABEL,
            EVENT_QUICK_SEARCH_SHOWN,
            QuickSearchShownPayload {
                seq,
                max_height: anchor.max_height_logical,
            },
        );
        Ok(())
    }

    /// Hide the quick-search overlay and notify its frontend so sensitive state
    /// (such as revealed password plaintext) is purged immediately.
    pub fn hide<R: Runtime>(&self, app: &AppHandle<R>) -> Result<(), String> {
        let Some(window) = app.get_webview_window(QUICK_SEARCH_WINDOW_LABEL) else {
            return Ok(());
        };
        window.hide().map_err(|error| error.to_string())?;
        let _ = app.emit_to(QUICK_SEARCH_WINDOW_LABEL, EVENT_QUICK_SEARCH_HIDDEN, ());
        Ok(())
    }

    /// Dynamically adjust the overlay's logical height while keeping the top
    /// `(x, y)` anchor fixed so the search bar never jumps vertically.
    pub fn resize<R: Runtime>(&self, app: &AppHandle<R>, height: f64) -> Result<(), String> {
        let Some(window) = app.get_webview_window(QUICK_SEARCH_WINDOW_LABEL) else {
            return Ok(());
        };

        let (width_logical, next_height, anchor_snapshot) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let anchor = match guard.anchor.as_mut() {
                Some(existing) => existing,
                None => {
                    let (work, scale) = resolve_active_monitor(app, &window);
                    let computed = compute_anchor(work, scale, QUICK_SEARCH_WIDTH_LOGICAL, height);
                    guard.anchor = Some(computed);
                    guard.anchor.as_mut().expect("anchor just inserted")
                }
            };
            let clamped = clamp_height(height, anchor.max_height_logical);
            if (clamped - anchor.current_height_logical).abs() < 1.0 {
                return Ok(());
            }
            anchor.current_height_logical = clamped;
            (anchor.width_logical, clamped, *anchor)
        };

        window
            .set_size(LogicalSize::new(width_logical, next_height))
            .map_err(|error| error.to_string())?;
        set_window_anchor_position(&window, anchor_snapshot);
        Ok(())
    }

    /// Auto-hide on OS focus loss (after a short grace window to absorb
    /// Windows foreground-activation focus jitter).
    pub fn handle_focus_change<R: Runtime>(&self, app: &AppHandle<R>, focused: bool) {
        if !self.should_hide_on_blur(focused) {
            return;
        }
        let visible = app
            .get_webview_window(QUICK_SEARCH_WINDOW_LABEL)
            .and_then(|window| window.is_visible().ok())
            .unwrap_or(false);
        if visible {
            let _ = self.hide(app);
        }
    }

    /// Explicit user escalation: hide quick-search, reveal main window, and
    /// emit the search/session/item context so `App` can open it seamlessly.
    pub fn handoff_to_main<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        payload: QuickSearchHandoff,
    ) -> Result<(), String> {
        let _ = self.hide(app);
        crate::tray::show_main_window(app)?;
        let _ = app.emit_to(
            crate::tray::MAIN_WINDOW_LABEL,
            EVENT_QUICK_SEARCH_HANDOFF,
            payload,
        );
        Ok(())
    }

    /// Release the hotkey reference; the shared `HotkeyService` is shut down on exit.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.hotkey.lock() {
            guard.take();
        }
    }
}

fn set_window_anchor_position<R: Runtime>(
    window: &tauri::WebviewWindow<R>,
    anchor: QuickSearchAnchor,
) {
    #[cfg(target_os = "macos")]
    {
        let scale = if anchor.scale_factor.is_finite() && anchor.scale_factor > 0.0 {
            anchor.scale_factor
        } else {
            1.0
        };
        let _ = window.set_position(tauri::LogicalPosition::new(
            f64::from(anchor.x_physical) / scale,
            f64::from(anchor.y_physical) / scale,
        ));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let target_pos = tauri::PhysicalPosition::new(anchor.x_physical, anchor.y_physical);
        let _ = window.set_position(target_pos);
        if window.outer_position().ok() != Some(target_pos) {
            let _ = window.set_position(target_pos);
        }
    }
}

pub(crate) fn resolve_monitor_for_point<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    point_phys: (i32, i32),
) -> (WorkArea, f64) {
    #[cfg(windows)]
    if let Some((work, scale)) = monitor_work_area_for_point_windows(
        app,
        window,
        windows::Win32::Foundation::POINT {
            x: point_phys.0,
            y: point_phys.1,
        },
    ) {
        return (work, scale);
    }

    #[cfg(target_os = "macos")]
    if let Some((work, scale)) = monitor_work_area_for_point_macos(window, point_phys) {
        return (work, scale);
    }

    if let Ok(monitors) = app.available_monitors() {
        if let Some(monitor) = monitors.into_iter().find(|monitor| {
            let pos = monitor.position();
            let size = monitor.size();
            point_phys.0 >= pos.x
                && point_phys.0 < pos.x + size.width as i32
                && point_phys.1 >= pos.y
                && point_phys.1 < pos.y + size.height as i32
        }) {
            let area = monitor.work_area();
            return (
                WorkArea {
                    left: area.position.x,
                    top: area.position.y,
                    width: area.size.width as i32,
                    height: area.size.height as i32,
                },
                monitor.scale_factor(),
            );
        }
    }

    resolve_active_monitor(app, window)
}

pub(crate) fn resolve_active_monitor<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
) -> (WorkArea, f64) {
    #[cfg(windows)]
    if let Some((work, scale)) = cursor_monitor_work_area_windows(app, window) {
        return (work, scale);
    }

    #[cfg(target_os = "macos")]
    if let Some((work, scale)) = cursor_monitor_work_area_macos(window) {
        return (work, scale);
    }

    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        return (
            WorkArea {
                left: area.position.x,
                top: area.position.y,
                width: area.size.width as i32,
                height: area.size.height as i32,
            },
            monitor.scale_factor(),
        );
    }

    (
        WorkArea {
            left: 0,
            top: 0,
            width: 1920,
            height: 1040,
        },
        1.0,
    )
}

#[cfg(windows)]
fn cursor_monitor_work_area_windows<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
) -> Option<(WorkArea, f64)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }.ok()?;
    monitor_work_area_for_point_windows(app, window, pt)
}

#[cfg(windows)]
fn monitor_work_area_for_point_windows<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
    pt: windows::Win32::Foundation::POINT,
) -> Option<(WorkArea, f64)> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    let hmonitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if hmonitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(hmonitor, &mut info) }.as_bool() {
        return None;
    }
    let rect = info.rcWork;
    let work = WorkArea {
        left: rect.left,
        top: rect.top,
        width: (rect.right - rect.left).max(320),
        height: (rect.bottom - rect.top).max(240),
    };

    // Match the monitor in Tauri's monitor list to read its exact DPI scale.
    let scale = app
        .available_monitors()
        .ok()
        .and_then(|monitors| {
            monitors.into_iter().find(|monitor| {
                let pos = monitor.position();
                let size = monitor.size();
                pt.x >= pos.x
                    && pt.x < pos.x + size.width as i32
                    && pt.y >= pos.y
                    && pt.y < pos.y + size.height as i32
            })
        })
        .map(|monitor| monitor.scale_factor())
        .or_else(|| window.scale_factor().ok())
        .unwrap_or(1.0);

    Some((work, scale))
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn cocoa_visible_frame_to_work_area(
    primary_frame_height: f64,
    visible_x: f64,
    visible_y: f64,
    visible_w: f64,
    visible_h: f64,
    scale_factor: f64,
) -> WorkArea {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let top_logical = primary_frame_height - (visible_y + visible_h);
    WorkArea {
        left: (visible_x * scale).round() as i32,
        top: (top_logical * scale).round() as i32,
        width: (visible_w * scale).round().max(320.0) as i32,
        height: (visible_h * scale).round().max(240.0) as i32,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn cocoa_point_in_screen_phys(
    primary_frame_height: f64,
    frame_x: f64,
    frame_y: f64,
    frame_w: f64,
    frame_h: f64,
    scale_factor: f64,
    point_phys: (i32, i32),
) -> bool {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let left = (frame_x * scale).round() as i32;
    let top_logical = primary_frame_height - (frame_y + frame_h);
    let top = (top_logical * scale).round() as i32;
    let right = left + (frame_w * scale).round() as i32;
    let bottom = top + (frame_h * scale).round() as i32;
    point_phys.0 >= left && point_phys.0 < right && point_phys.1 >= top && point_phys.1 < bottom
}

#[cfg(target_os = "macos")]
fn work_area_from_ns_screen<R: Runtime>(
    screen: &objc2_app_kit::NSScreen,
    primary_frame_height: f64,
    window: &tauri::WebviewWindow<R>,
) -> (WorkArea, f64) {
    let visible = screen.visibleFrame();
    let raw_scale = screen.backingScaleFactor();
    let scale = if raw_scale.is_finite() && raw_scale > 0.0 {
        raw_scale
    } else {
        window.scale_factor().unwrap_or(1.0)
    };
    let work = cocoa_visible_frame_to_work_area(
        primary_frame_height,
        visible.origin.x,
        visible.origin.y,
        visible.size.width,
        visible.size.height,
        scale,
    );
    (work, scale)
}

#[cfg(target_os = "macos")]
fn cursor_monitor_work_area_macos<R: Runtime>(
    window: &tauri::WebviewWindow<R>,
) -> Option<(WorkArea, f64)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSScreen};

    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm).to_vec();
    let primary = screens.first()?;
    let primary_frame_height = primary.frame().size.height;
    let cursor = NSEvent::mouseLocation();

    let target = screens
        .iter()
        .find(|screen| {
            let frame = screen.frame();
            cursor.x >= frame.origin.x
                && cursor.x < frame.origin.x + frame.size.width
                && cursor.y >= frame.origin.y
                && cursor.y < frame.origin.y + frame.size.height
        })
        .unwrap_or(primary);

    Some(work_area_from_ns_screen(
        target,
        primary_frame_height,
        window,
    ))
}

#[cfg(target_os = "macos")]
fn monitor_work_area_for_point_macos<R: Runtime>(
    window: &tauri::WebviewWindow<R>,
    point_phys: (i32, i32),
) -> Option<(WorkArea, f64)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSScreen;

    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm).to_vec();
    let primary = screens.first()?;
    let primary_frame_height = primary.frame().size.height;

    let target = screens
        .iter()
        .find(|screen| {
            let frame = screen.frame();
            let raw_scale = screen.backingScaleFactor();
            cocoa_point_in_screen_phys(
                primary_frame_height,
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
                raw_scale,
                point_phys,
            )
        })
        .unwrap_or(primary);

    Some(work_area_from_ns_screen(
        target,
        primary_frame_height,
        window,
    ))
}

#[cfg(target_os = "macos")]
pub(crate) fn configure_macos_overlay_window<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};

    let Some(_mtm) = MainThreadMarker::new() else {
        return;
    };
    let Ok(raw) = window.ns_window() else {
        return;
    };
    if raw.is_null() {
        return;
    }
    // SAFETY: `ns_window()` returns the live AppKit `NSWindow *` for this window,
    // and `_mtm` confirms we are on the macOS main thread.
    let ns_window = unsafe { &*(raw.cast::<NSWindow>()) };
    let behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary;
    ns_window.setCollectionBehavior(behavior);
    ns_window.setHidesOnDeactivate(false);
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn configure_macos_overlay_window<R: Runtime>(_window: &tauri::WebviewWindow<R>) {}

#[cfg(windows)]
fn force_window_foreground<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;

    if let Ok(raw) = window.hwnd() {
        let hwnd = HWND(raw.0);
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(target_os = "macos")]
fn force_window_foreground<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWindow};

    if let Some(mtm) = MainThreadMarker::new() {
        let ns_app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        ns_app.activateIgnoringOtherApps(true);
    }
    if let Ok(raw) = window.ns_window() {
        if !raw.is_null() && MainThreadMarker::new().is_some() {
            // SAFETY: `ns_window()` returns a valid `NSWindow *` on the main thread.
            let ns_window = unsafe { &*(raw.cast::<NSWindow>()) };
            ns_window.orderFrontRegardless();
        }
    }
    let _ = window.set_focus();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn force_window_foreground<R: Runtime>(_window: &tauri::WebviewWindow<R>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_centers_horizontally_and_sits_upper_middle_on_1080p() {
        let work = WorkArea {
            left: 0,
            top: 0,
            width: 1920,
            height: 1040,
        };
        let anchor = compute_anchor(
            work,
            1.0,
            QUICK_SEARCH_WIDTH_LOGICAL,
            QUICK_SEARCH_IDLE_HEIGHT_LOGICAL,
        );
        assert_eq!(anchor.x_physical, (1920 - 780) / 2);
        assert_eq!(
            anchor.y_physical,
            (1040.0 * QUICK_SEARCH_TOP_RATIO).round() as i32
        );
        assert_eq!(anchor.width_logical, 780.0);
        assert_eq!(anchor.max_height_logical, 720.0);
        assert_eq!(
            anchor.current_height_logical,
            QUICK_SEARCH_IDLE_HEIGHT_LOGICAL
        );
    }

    #[test]
    fn anchor_respects_high_dpi_and_negative_secondary_monitor_origin() {
        let work = WorkArea {
            left: -2560,
            top: 0,
            width: 2560,
            height: 1400,
        };
        let anchor = compute_anchor(work, 1.5, 780.0, 420.0);
        // 780 * 1.5 = 1170 physical width -> centered inside [-2560, 0)
        assert_eq!(anchor.x_physical, -2560 + (2560 - 1170) / 2);
        assert!(anchor.y_physical >= 0);
        assert!(anchor.y_physical + (anchor.max_height_logical * 1.5).round() as i32 <= 1400);
        assert_eq!(anchor.current_height_logical, 420.0);
    }

    #[test]
    fn anchor_clamps_height_and_prevents_overflow_on_compact_screens() {
        let work = WorkArea {
            left: 0,
            top: 0,
            width: 1280,
            height: 680,
        };
        let anchor = compute_anchor(work, 1.0, 780.0, 9999.0);
        assert!(anchor.max_height_logical < 680.0);
        assert_eq!(anchor.current_height_logical, anchor.max_height_logical);
        assert!(
            anchor.y_physical + anchor.max_height_logical.round() as i32 <= work.height,
            "expanded overlay stays above the taskbar"
        );
    }

    #[test]
    fn clamp_height_handles_non_finite_and_out_of_bounds_values() {
        assert_eq!(
            clamp_height(f64::NAN, 600.0),
            QUICK_SEARCH_IDLE_HEIGHT_LOGICAL
        );
        assert_eq!(clamp_height(10.0, 600.0), QUICK_SEARCH_MIN_HEIGHT_LOGICAL);
        assert_eq!(clamp_height(900.0, 600.0), 600.0);
        assert_eq!(clamp_height(320.0, 600.0), 320.0);
    }

    #[test]
    fn blur_hide_guard_suspends_focus_loss_hide_until_all_guards_drop() {
        let manager = QuickSearchManager {
            config_path: None,
            state: Mutex::new(ManagerState {
                config: QuickSearchConfig::default(),
                registered: false,
                conflict_message: None,
                anchor: None,
                last_shown_at: Some(Instant::now() - Duration::from_secs(5)),
            }),
            hotkey: Mutex::new(None),
            show_seq: AtomicU64::new(0),
            blur_hide_suspend_count: AtomicUsize::new(0),
        };

        assert!(!manager.should_hide_on_blur(true));
        assert!(manager.should_hide_on_blur(false));

        let outer = manager.suspend_blur_hide();
        assert!(manager.is_blur_hide_suspended());
        assert!(!manager.should_hide_on_blur(false));

        let inner = manager.suspend_blur_hide();
        drop(outer);
        assert!(manager.is_blur_hide_suspended());
        assert!(!manager.should_hide_on_blur(false));

        drop(inner);
        assert!(!manager.is_blur_hide_suspended());
        // 守卫释放后立即刷新防抖时间戳，吸收窗口切换焦点抖动。
        assert!(!manager.should_hide_on_blur(false));
    }

    #[test]
    fn cocoa_visible_frame_converts_primary_and_secondary_retina_monitors() {
        // Primary Retina MacBook display: frame height 982pt, menu bar 38pt, dock 70pt.
        let primary = cocoa_visible_frame_to_work_area(982.0, 0.0, 70.0, 1512.0, 874.0, 2.0);
        assert_eq!(
            primary,
            WorkArea {
                left: 0,
                top: 76,
                width: 3024,
                height: 1748,
            }
        );

        // External display stacked above primary (Cocoa y > primary_frame_height => negative top_left y).
        let stacked_above =
            cocoa_visible_frame_to_work_area(982.0, 0.0, 982.0, 1920.0, 1055.0, 1.0);
        assert_eq!(
            stacked_above,
            WorkArea {
                left: 0,
                top: -1055,
                width: 1920,
                height: 1055,
            }
        );

        assert!(cocoa_point_in_screen_phys(
            982.0,
            0.0,
            0.0,
            1512.0,
            982.0,
            2.0,
            (1000, 1000)
        ));
        assert!(!cocoa_point_in_screen_phys(
            982.0,
            0.0,
            0.0,
            1512.0,
            982.0,
            2.0,
            (500, -100)
        ));
        assert!(cocoa_point_in_screen_phys(
            982.0,
            0.0,
            982.0,
            1920.0,
            1080.0,
            1.0,
            (500, -100)
        ));
    }
}
