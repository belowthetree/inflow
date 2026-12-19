//! Shared non-activating overlay controller (`capture-overlay`).
//!
//! Hosts lightweight bottom-right desktop capture toast feedback (and in Phase 4
//! the selection-capture action pill) without activating or stealing OS focus
//! from the user's current foreground application.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use inflow_core::Locale;
use serde::Serialize;
use tauri::{AppHandle, Emitter, LogicalSize, Manager, Runtime};

use crate::quick_search::{
    resolve_active_monitor, resolve_monitor_for_point, QuickSearchHandoff, WorkArea,
    EVENT_QUICK_SEARCH_HANDOFF,
};

pub(crate) const CAPTURE_OVERLAY_WINDOW_LABEL: &str = "capture-overlay";
pub(crate) const EVENT_CAPTURE_OVERLAY_UPDATE: &str = "capture-overlay:update";
pub(crate) const EVENT_CAPTURE_OVERLAY_HIDE: &str = "capture-overlay:hide";
pub(crate) const EVENT_EXTERNAL_CAPTURE_NOTICE: &str = "external-capture:notice";
pub(crate) const EVENT_LIBRARY_MUTATED: &str = "library:mutated";

pub(crate) const TOAST_WIDTH_LOGICAL: f64 = 360.0;
pub(crate) const TOAST_HEIGHT_LOGICAL: f64 = 88.0;
pub(crate) const SELECTION_WIDTH_LOGICAL: f64 = 264.0;
pub(crate) const SELECTION_WIDTH_EN_LOGICAL: f64 = 320.0;
pub(crate) const SELECTION_HEIGHT_LOGICAL: f64 = 48.0;

/// Logical width of the selection-capture action pill for `locale`.
#[must_use]
pub(crate) const fn selection_width_for_locale(locale: Locale) -> f64 {
    match locale {
        Locale::ZhCn => SELECTION_WIDTH_LOGICAL,
        Locale::En => SELECTION_WIDTH_EN_LOGICAL,
    }
}
const TOAST_EDGE_MARGIN_LOGICAL: f64 = 16.0;
const SELECTION_OFFSET_Y_LOGICAL: f64 = 12.0;
const SELECTION_EDGE_MARGIN_LOGICAL: f64 = 8.0;
const TOAST_SUCCESS_DURATION: Duration = Duration::from_millis(3600);
const TOAST_ERROR_DURATION: Duration = Duration::from_millis(5500);
const TOAST_UNHOVER_GRACE: Duration = Duration::from_millis(2000);
const COLD_START_REEMIT_WINDOW: Duration = Duration::from_secs(3);

/// Optional structured parameters attached to [`ExternalCaptureNotice`] so
/// webview surfaces can re-render localized messages without parsing Rust prose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalCaptureNoticeParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) files_captured: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) folders_captured: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) deduplicated_folders: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) failed: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) skipped: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) max_batch: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_reason: Option<String>,
}

/// Notification payload forwarded either to the active main window or the
/// non-activating desktop `capture-overlay` window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalCaptureNotice {
    pub(crate) tone: String,
    pub(crate) title: String,
    pub(crate) message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) notice_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) params: Option<ExternalCaptureNoticeParams>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureOverlayToastPayload {
    mode: &'static str,
    seq: u64,
    tone: String,
    title: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<ExternalCaptureNoticeParams>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureOverlaySelectionPayload {
    mode: &'static str,
    seq: u64,
    token: u64,
    preview_text: String,
    char_count: usize,
    detected_kind: &'static str,
    source_app_name: String,
    source_process: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverlayMode {
    Toast,
    Selection,
}

#[derive(Debug)]
struct OverlayState {
    seq: u64,
    visible: bool,
    hovered: bool,
    mode: Option<OverlayMode>,
    active_token: Option<u64>,
    active_source_pid: i32,
    hide_deadline: Option<Instant>,
    started_at: Instant,
    shutdown: bool,
}

impl OverlayState {
    fn clear_hidden_selection_flags(&mut self) -> (Option<u64>, i32) {
        self.visible = false;
        self.hovered = false;
        self.mode = None;
        self.hide_deadline = None;
        let stale_token = self.active_token.take();
        let source_pid = std::mem::take(&mut self.active_source_pid);
        crate::selection::set_selection_overlay_visible(false);
        crate::selection::set_selection_overlay_rect_pt(0, 0, 0, 0);
        (stale_token, source_pid)
    }

    fn apply_hover(&mut self, hovered: bool, seq: Option<u64>, now: Instant) -> bool {
        if !self.visible {
            return false;
        }
        if let Some(expected_seq) = seq {
            if self.seq != expected_seq {
                return false;
            }
        }
        self.hovered = hovered;
        if hovered {
            self.hide_deadline = None;
        } else {
            self.hide_deadline = Some(now + TOAST_UNHOVER_GRACE);
        }
        true
    }

    fn confirm_selection(&mut self, token: u64, now: Instant, duration: Duration) -> Option<i32> {
        if self.visible
            && self.mode == Some(OverlayMode::Selection)
            && self.active_token == Some(token)
        {
            self.hide_deadline = (!self.hovered).then(|| now + duration);
            let pid = std::mem::take(&mut self.active_source_pid);
            return Some(pid);
        }
        None
    }
}

/// Manages `capture-overlay` positioning, non-activating reveal, hover pause,
/// and auto-dismissal without idle polling.
pub struct CaptureOverlayManager {
    shared: Arc<(Mutex<OverlayState>, Condvar)>,
    timer_thread: Mutex<Option<JoinHandle<()>>>,
}

impl CaptureOverlayManager {
    /// Configure non-activating OS flags on `capture-overlay` and spawn the
    /// event-driven auto-hide timer thread.
    pub fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        if let Some(window) = app.get_webview_window(CAPTURE_OVERLAY_WINDOW_LABEL) {
            configure_overlay_window(&window);
        }

        let shared = Arc::new((
            Mutex::new(OverlayState {
                seq: 0,
                visible: false,
                hovered: false,
                mode: None,
                active_token: None,
                active_source_pid: 0,
                hide_deadline: None,
                started_at: Instant::now(),
                shutdown: false,
            }),
            Condvar::new(),
        ));

        let shared_for_thread = Arc::clone(&shared);
        let app_handle = app.clone();
        let handle = thread::Builder::new()
            .name("iw-overlay-timer".to_owned())
            .spawn(move || run_timer_loop(&app_handle, &shared_for_thread))
            .ok();

        Self {
            shared,
            timer_thread: Mutex::new(handle),
        }
    }

    /// Notify the desktop of an external capture: refresh `main` when mutated,
    /// route to `main`'s in-window toast when focused, or show `capture-overlay`.
    pub(crate) fn notify_external_capture<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        notice: ExternalCaptureNotice,
        mutated: bool,
    ) {
        if mutated {
            let _ = app.emit_to(crate::tray::MAIN_WINDOW_LABEL, EVENT_LIBRARY_MUTATED, ());
        }
        let main_focused = app
            .get_webview_window(crate::tray::MAIN_WINDOW_LABEL)
            .is_some_and(|window| {
                window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false)
            });
        if main_focused {
            let _ = app.emit_to(
                crate::tray::MAIN_WINDOW_LABEL,
                EVENT_EXTERNAL_CAPTURE_NOTICE,
                notice,
            );
            return;
        }
        self.show_toast(app, notice);
    }

    /// Show a non-activating bottom-right toast in `capture-overlay`.
    pub(crate) fn show_toast<R: Runtime>(&self, app: &AppHandle<R>, notice: ExternalCaptureNotice) {
        let duration = if notice.tone == "error" {
            TOAST_ERROR_DURATION
        } else {
            TOAST_SUCCESS_DURATION
        };
        let (seq, cold_start, stale_token) = {
            let (lock, condvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shutdown {
                return;
            }
            let stale_token = guard.active_token.take();
            guard.active_source_pid = 0;
            guard.seq = guard.seq.saturating_add(1);
            guard.visible = true;
            guard.hovered = false;
            guard.mode = Some(OverlayMode::Toast);
            guard.hide_deadline = Some(Instant::now() + duration);
            crate::selection::set_selection_overlay_visible(false);
            crate::selection::set_selection_overlay_rect_pt(0, 0, 0, 0);
            let cold_start = guard.started_at.elapsed() < COLD_START_REEMIT_WINDOW;
            condvar.notify_one();
            (guard.seq, cold_start, stale_token)
        };
        if let Some(token) = stale_token {
            clear_selection_token(app, token);
        }

        let payload = CaptureOverlayToastPayload {
            mode: "toast",
            seq,
            tone: notice.tone,
            title: notice.title,
            message: notice.message,
            item_id: notice.item_id,
            notice_kind: notice.notice_kind,
            params: notice.params,
        };

        let app_for_main = app.clone();
        let payload_for_main = payload.clone();
        let shared_for_main = Arc::clone(&self.shared);
        let _ = app.run_on_main_thread(move || {
            let still_current = {
                let (lock, _) = &*shared_for_main;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                !guard.shutdown && guard.visible && guard.seq == seq
            };
            if !still_current {
                return;
            }
            let Some(window) = app_for_main.get_webview_window(CAPTURE_OVERLAY_WINDOW_LABEL) else {
                return;
            };
            let (work, scale) = resolve_active_monitor(&app_for_main, &window);
            let (x_phys, y_phys) =
                compute_toast_position(work, scale, TOAST_WIDTH_LOGICAL, TOAST_HEIGHT_LOGICAL);
            set_overlay_position(&window, x_phys, y_phys, scale);
            let _ = window.set_size(LogicalSize::new(TOAST_WIDTH_LOGICAL, TOAST_HEIGHT_LOGICAL));
            set_overlay_position(&window, x_phys, y_phys, scale);
            let _ = window.set_ignore_cursor_events(false);
            show_window_noactivate(&window);
            let _ = app_for_main.emit_to(
                CAPTURE_OVERLAY_WINDOW_LABEL,
                EVENT_CAPTURE_OVERLAY_UPDATE,
                payload_for_main,
            );
        });

        if cold_start {
            spawn_cold_start_reemit(app, &self.shared, seq, payload);
        }
    }

    /// Show the non-activating selection-capture pill near the cursor.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show_selection<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        cursor_phys: (i32, i32),
        auto_hide_ms: u64,
        token: u64,
        source_pid: i32,
        preview_text: String,
        char_count: usize,
        detected_kind: &'static str,
        source_app_name: String,
        source_process: String,
    ) {
        let clamped_ms = auto_hide_ms.clamp(1500, 30_000);
        let (seq, cold_start, replaced_token) = {
            let (lock, condvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shutdown {
                return;
            }
            let replaced_token = guard
                .active_token
                .replace(token)
                .filter(|prev| *prev != token);
            guard.active_source_pid = source_pid;
            guard.seq = guard.seq.saturating_add(1);
            guard.visible = true;
            guard.hovered = false;
            guard.mode = Some(OverlayMode::Selection);
            guard.hide_deadline = Some(Instant::now() + Duration::from_millis(clamped_ms));
            crate::selection::set_selection_overlay_visible(true);
            let cold_start = guard.started_at.elapsed() < COLD_START_REEMIT_WINDOW;
            condvar.notify_one();
            (guard.seq, cold_start, replaced_token)
        };
        if let Some(prev) = replaced_token {
            clear_selection_token(app, prev);
        }

        let payload = CaptureOverlaySelectionPayload {
            mode: "selection",
            seq,
            token,
            preview_text,
            char_count,
            detected_kind,
            source_app_name,
            source_process,
        };

        let app_for_main = app.clone();
        let payload_for_main = payload.clone();
        let shared_for_main = Arc::clone(&self.shared);
        let _ = app.run_on_main_thread(move || {
            let still_current = {
                let (lock, _) = &*shared_for_main;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                !guard.shutdown && guard.visible && guard.seq == seq
            };
            if !still_current {
                return;
            }
            let Some(window) = app_for_main.get_webview_window(CAPTURE_OVERLAY_WINDOW_LABEL) else {
                return;
            };
            record_overlay_hwnd(&window);
            let (work, scale) = resolve_monitor_for_point(&app_for_main, &window, cursor_phys);
            let width = selection_width_for_locale(crate::locale::current_locale(&app_for_main));
            let (x_phys, y_phys) = compute_selection_position(
                work,
                scale,
                cursor_phys.0,
                cursor_phys.1,
                width,
                SELECTION_HEIGHT_LOGICAL,
            );
            #[cfg(target_os = "macos")]
            {
                let s = if scale.is_finite() && scale > 0.0 {
                    scale
                } else {
                    1.0
                };
                let left = (f64::from(x_phys) / s).round() as i32;
                let top = (f64::from(y_phys) / s).round() as i32;
                let right = left + width.round() as i32;
                let bottom = top + SELECTION_HEIGHT_LOGICAL.round() as i32;
                crate::selection::set_selection_overlay_rect_pt(left, top, right, bottom);
            }
            set_overlay_position(&window, x_phys, y_phys, scale);
            let _ = window.set_size(LogicalSize::new(width, SELECTION_HEIGHT_LOGICAL));
            set_overlay_position(&window, x_phys, y_phys, scale);
            let _ = window.set_ignore_cursor_events(false);
            show_window_noactivate(&window);
            let _ = app_for_main.emit_to(
                CAPTURE_OVERLAY_WINDOW_LABEL,
                EVENT_CAPTURE_OVERLAY_UPDATE,
                payload_for_main,
            );
        });

        if cold_start {
            spawn_cold_start_reemit(app, &self.shared, seq, payload);
        }
    }

    /// Hide `capture-overlay` immediately and reset pending auto-hide timers.
    pub fn dismiss<R: Runtime>(&self, app: &AppHandle<R>) -> Result<(), String> {
        self.dismiss_with_restore(app, true)
    }

    fn dismiss_with_restore<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        restore_focus: bool,
    ) -> Result<(), String> {
        let (stale_token, source_pid) = {
            let (lock, condvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let cleared = guard.clear_hidden_selection_flags();
            condvar.notify_one();
            cleared
        };
        if let Some(token) = stale_token {
            clear_selection_token(app, token);
        }
        if let Some(window) = app.get_webview_window(CAPTURE_OVERLAY_WINDOW_LABEL) {
            hide_window_clickthrough(&window).map_err(|error| error.to_string())?;
        }
        let _ = app.emit_to(CAPTURE_OVERLAY_WINDOW_LABEL, EVENT_CAPTURE_OVERLAY_HIDE, ());
        if restore_focus && source_pid > 0 {
            restore_previous_app_if_needed(app, source_pid);
        }
        Ok(())
    }

    /// Hide only when currently displaying the `selection` pill (never hides a toast).
    pub(crate) fn dismiss_if_selection<R: Runtime>(&self, app: &AppHandle<R>) {
        let dismissed = {
            let (lock, condvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if guard.visible && guard.mode == Some(OverlayMode::Selection) {
                let (stale_token, _) = guard.clear_hidden_selection_flags();
                condvar.notify_one();
                Some((guard.seq, stale_token))
            } else {
                None
            }
        };
        let Some((seq_dismissed, stale_token)) = dismissed else {
            return;
        };
        if let Some(token) = stale_token {
            clear_selection_token(app, token);
        }

        let app_for_main = app.clone();
        let shared_for_main = Arc::clone(&self.shared);
        let _ = app.run_on_main_thread(move || {
            let still_hidden = {
                let (lock, _) = &*shared_for_main;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                !guard.visible && guard.seq == seq_dismissed
            };
            if still_hidden {
                if let Some(window) = app_for_main.get_webview_window(CAPTURE_OVERLAY_WINDOW_LABEL)
                {
                    let _ = hide_window_clickthrough(&window);
                }
                let _ = app_for_main.emit_to(
                    CAPTURE_OVERLAY_WINDOW_LABEL,
                    EVENT_CAPTURE_OVERLAY_HIDE,
                    (),
                );
            }
        });
    }

    /// Keep the selection pill alive briefly after confirm so the inline
    /// "✓ 已添加 · 查看" confirmation can fade cleanly, and hand macOS focus
    /// back to the source application if the click temporarily activated us.
    pub(crate) fn mark_selection_confirmed<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        token: u64,
        duration: Duration,
    ) {
        let source_pid = {
            let (lock, condvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let pid = guard.confirm_selection(token, Instant::now(), duration);
            if pid.is_some() {
                condvar.notify_one();
            }
            pid
        };
        if let Some(pid) = source_pid.filter(|p| *p > 0) {
            restore_previous_app_if_needed(app, pid);
        }
    }

    /// Pause auto-hide while hovered; resume with a short grace window on leave.
    pub fn set_hover(&self, hovered: bool, seq: Option<u64>) {
        let (lock, condvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.apply_hover(hovered, seq, Instant::now()) {
            condvar.notify_one();
        }
    }

    /// Dismiss the overlay, reveal the main window, and optionally jump to an item.
    pub fn open_item_in_main<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        item_id: Option<String>,
    ) -> Result<(), String> {
        let _ = self.dismiss_with_restore(app, false);
        crate::tray::show_main_window(app)?;
        if let Some(id) = item_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            let _ = app.emit_to(
                crate::tray::MAIN_WINDOW_LABEL,
                EVENT_QUICK_SEARCH_HANDOFF,
                QuickSearchHandoff {
                    item_id: Some(id),
                    ..Default::default()
                },
            );
        }
        Ok(())
    }

    /// Stop the background timer thread cleanly on application exit.
    pub fn shutdown(&self) {
        {
            let (lock, condvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            let _ = guard.clear_hidden_selection_flags();
            condvar.notify_one();
        }
        if let Some(handle) = self
            .timer_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for CaptureOverlayManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_timer_loop<R: Runtime>(app: &AppHandle<R>, shared: &Arc<(Mutex<OverlayState>, Condvar)>) {
    let (lock, condvar) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if guard.shutdown {
            break;
        }
        let Some(deadline) = guard
            .hide_deadline
            .filter(|_| guard.visible && !guard.hovered)
        else {
            guard = condvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            continue;
        };
        let now = Instant::now();
        if now < deadline {
            let wait_for = deadline.saturating_duration_since(now);
            let (next_guard, _) = condvar
                .wait_timeout(guard, wait_for)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            continue;
        }

        let seq_expired = guard.seq;
        let (stale_token, _) = guard.clear_hidden_selection_flags();
        drop(guard);

        if let Some(token) = stale_token {
            clear_selection_token(app, token);
        }

        let app_for_main = app.clone();
        let shared_for_main = Arc::clone(shared);
        let _ = app.run_on_main_thread(move || {
            let still_same_hidden = {
                let (lock, _) = &*shared_for_main;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                !guard.visible && guard.seq == seq_expired
            };
            if still_same_hidden {
                if let Some(window) = app_for_main.get_webview_window(CAPTURE_OVERLAY_WINDOW_LABEL)
                {
                    let _ = hide_window_clickthrough(&window);
                }
                let _ = app_for_main.emit_to(
                    CAPTURE_OVERLAY_WINDOW_LABEL,
                    EVENT_CAPTURE_OVERLAY_HIDE,
                    (),
                );
            }
        });

        guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    }
}

fn spawn_cold_start_reemit<R: Runtime, P: Serialize + Clone + Send + 'static>(
    app: &AppHandle<R>,
    shared: &Arc<(Mutex<OverlayState>, Condvar)>,
    seq: u64,
    payload: P,
) {
    let app_reemit = app.clone();
    let shared_reemit = Arc::clone(shared);
    let _ = thread::Builder::new()
        .name("iw-overlay-cold-reemit".to_owned())
        .spawn(move || {
            for delay in [Duration::from_millis(300), Duration::from_millis(600)] {
                thread::sleep(delay);
                let active = {
                    let (lock, _) = &*shared_reemit;
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    !guard.shutdown && guard.visible && guard.seq == seq
                };
                if !active {
                    break;
                }
                let _ = app_reemit.emit_to(
                    CAPTURE_OVERLAY_WINDOW_LABEL,
                    EVENT_CAPTURE_OVERLAY_UPDATE,
                    payload.clone(),
                );
            }
        });
}

fn clear_selection_token<R: Runtime>(app: &AppHandle<R>, token: u64) {
    if let Some(selection) = app.try_state::<crate::selection::SelectionCaptureManager>() {
        selection.clear_pending_if(token);
    }
}

#[cfg(target_os = "macos")]
fn restore_previous_app_if_needed<R: Runtime>(app: &AppHandle<R>, source_pid: i32) {
    let own_pid = std::process::id() as i32;
    if source_pid <= 0 || source_pid == own_pid {
        return;
    }
    let main_focused = app
        .get_webview_window(crate::tray::MAIN_WINDOW_LABEL)
        .is_some_and(|window| {
            window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false)
        });
    if main_focused {
        return;
    }
    let app_for_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        let main_still_focused = app_for_main
            .get_webview_window(crate::tray::MAIN_WINDOW_LABEL)
            .is_some_and(|window| {
                window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false)
            });
        if main_still_focused {
            return;
        }
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
        let front_is_self = ws
            .frontmostApplication()
            .is_some_and(|front| front.processIdentifier() == own_pid);
        if !front_is_self {
            return;
        }
        if let Some(target) =
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(source_pid)
        {
            #[allow(deprecated)]
            let _ =
                target.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::empty());
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn restore_previous_app_if_needed<R: Runtime>(_app: &AppHandle<R>, _source_pid: i32) {}

/// Hide the native window and leave it click-through even if the platform hide
/// request fails after the WebView has already cleared its contents.
fn hide_window_clickthrough<R: Runtime>(window: &tauri::WebviewWindow<R>) -> tauri::Result<()> {
    let _ = window.set_ignore_cursor_events(true);
    window.hide()
}

fn set_overlay_position<R: Runtime>(
    window: &tauri::WebviewWindow<R>,
    x_phys: i32,
    y_phys: i32,
    scale_factor: f64,
) {
    #[cfg(target_os = "macos")]
    {
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let _ = window.set_position(tauri::LogicalPosition::new(
            f64::from(x_phys) / scale,
            f64::from(y_phys) / scale,
        ));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = scale_factor;
        let _ = window.set_position(tauri::PhysicalPosition::new(x_phys, y_phys));
    }
}

/// Compute non-activating selection pill placement (`12px` logical below
/// cursor, horizontally centered, flipping above if bottom work-area overflows).
pub(crate) fn compute_selection_position(
    work: WorkArea,
    scale_factor: f64,
    cursor_x_phys: i32,
    cursor_y_phys: i32,
    width_logical: f64,
    height_logical: f64,
) -> (i32, i32) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let width_phys = (width_logical * scale).round() as i32;
    let height_phys = (height_logical * scale).round() as i32;
    let offset_phys = (SELECTION_OFFSET_Y_LOGICAL * scale).round() as i32;
    let margin_phys = (SELECTION_EDGE_MARGIN_LOGICAL * scale).round() as i32;

    let preferred_x = cursor_x_phys - (width_phys / 2);
    let min_x = work.left + margin_phys;
    let max_x = work.left + work.width - width_phys - margin_phys;
    let x = if max_x >= min_x {
        preferred_x.clamp(min_x, max_x)
    } else {
        preferred_x
            .min(work.left + work.width - width_phys)
            .max(work.left)
    };

    let below_y = cursor_y_phys + offset_phys;
    let above_y = cursor_y_phys - offset_phys - height_phys;
    let bottom_limit = work.top + work.height - margin_phys;
    let preferred_y = if below_y + height_phys <= bottom_limit {
        below_y
    } else {
        above_y
    };

    let min_y = work.top + margin_phys;
    let max_y = work.top + work.height - height_phys - margin_phys;
    let y = if max_y >= min_y {
        preferred_y.clamp(min_y, max_y)
    } else {
        preferred_y
            .min(work.top + work.height - height_phys)
            .max(work.top)
    };

    (x, y)
}

/// Compute bottom-right physical screen coordinates inside `work` with `16px`
/// logical margin, clamped cleanly for small or multi-DPI monitors.
pub(crate) fn compute_toast_position(
    work: WorkArea,
    scale_factor: f64,
    width_logical: f64,
    height_logical: f64,
) -> (i32, i32) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let width_phys = (width_logical * scale).round() as i32;
    let height_phys = (height_logical * scale).round() as i32;
    let margin_phys = (TOAST_EDGE_MARGIN_LOGICAL * scale).round() as i32;

    let max_x = work.left + work.width - width_phys - margin_phys;
    let max_y = work.top + work.height - height_phys - margin_phys;
    let x = max_x
        .max(work.left + margin_phys)
        .min(work.left + work.width - width_phys)
        .max(work.left);
    let y = max_y
        .max(work.top + margin_phys)
        .min(work.top + work.height - height_phys)
        .max(work.top);
    (x, y)
}

#[cfg(windows)]
static PREV_OVERLAY_WNDPROC: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

#[cfg(windows)]
unsafe extern "system" fn overlay_wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, SetWindowLongPtrW, GWLP_WNDPROC, MA_NOACTIVATE,
        WM_MOUSEACTIVATE, WM_NCDESTROY, WNDPROC,
    };

    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    let prev = if msg == WM_NCDESTROY {
        let original = PREV_OVERLAY_WNDPROC.swap(0, Ordering::AcqRel);
        if original != 0 {
            let _ = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, original) };
        }
        crate::selection::set_selection_overlay_hwnd(0);
        original
    } else {
        PREV_OVERLAY_WNDPROC.load(Ordering::Acquire)
    };
    if prev != 0 {
        // SAFETY: `prev` was returned by `GetWindowLongPtrW(hwnd, GWLP_WNDPROC)`
        // before installing `overlay_wndproc`.
        let proc_fn: WNDPROC = unsafe { std::mem::transmute::<isize, WNDPROC>(prev) };
        unsafe { CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

#[cfg(windows)]
fn record_overlay_hwnd<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    if let Ok(raw) = window.hwnd() {
        crate::selection::set_selection_overlay_hwnd(raw.0 as isize);
    }
}

#[cfg(not(windows))]
fn record_overlay_hwnd<R: Runtime>(_window: &tauri::WebviewWindow<R>) {}

#[cfg(windows)]
fn configure_overlay_window<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    use std::sync::atomic::Ordering;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, GetWindowLongW, SetWindowLongPtrW, SetWindowLongW, GWLP_WNDPROC,
        GWL_EXSTYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    if let Ok(raw) = window.hwnd() {
        crate::selection::set_selection_overlay_hwnd(raw.0 as isize);
        let hwnd = HWND(raw.0);
        unsafe {
            let current = GetWindowLongW(hwnd, GWL_EXSTYLE);
            let next = current | (WS_EX_NOACTIVATE.0 as i32) | (WS_EX_TOOLWINDOW.0 as i32);
            if next != current {
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, next);
            }
            let new_proc = overlay_wndproc as *const () as isize;
            let current_proc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
            if current_proc != 0
                && current_proc != new_proc
                && PREV_OVERLAY_WNDPROC
                    .compare_exchange(0, current_proc, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let _ = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, new_proc);
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn configure_overlay_window<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    crate::quick_search::configure_macos_overlay_window(window);
    if objc2::MainThreadMarker::new().is_some() {
        if let Ok(raw) = window.ns_window() {
            if !raw.is_null() {
                use objc2_app_kit::{NSPopUpMenuWindowLevel, NSWindow, NSWindowCollectionBehavior};

                // Keep `TaoWindow`'s ObjC class intact (no `object_setClass` to
                // `NSPanel`) so `TaoWindowDelegate` ivar access stays UB-free;
                // non-activating behavior comes from `focusable: false` +
                // `acceptFirstMouse: true` + coordinated `source_pid` handback.
                //
                // SAFETY: `ns_window()` returns the live AppKit `NSWindow *`
                // on the main thread, verified by `MainThreadMarker::new()`.
                let ns_window = unsafe { &*(raw.cast::<NSWindow>()) };
                let behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary
                    | NSWindowCollectionBehavior::IgnoresCycle;
                ns_window.setCollectionBehavior(behavior);
                ns_window.setHidesOnDeactivate(false);
                ns_window.setLevel(NSPopUpMenuWindowLevel);
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn configure_overlay_window<R: Runtime>(_window: &tauri::WebviewWindow<R>) {}

#[cfg(windows)]
fn show_window_noactivate<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_SHOWNOACTIVATE,
    };

    if let Ok(raw) = window.hwnd() {
        let hwnd = HWND(raw.0);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    } else {
        let _ = window.show();
    }
}

#[cfg(target_os = "macos")]
fn show_window_noactivate<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    if objc2::MainThreadMarker::new().is_some() {
        if let Ok(raw) = window.ns_window() {
            if !raw.is_null() {
                // SAFETY: `ns_window()` returns a valid `NSWindow *` on the
                // macOS main thread. `orderFrontRegardless()` raises the panel
                // without calling `activateIgnoringOtherApps`.
                let ns_window = unsafe { &*(raw.cast::<objc2_app_kit::NSWindow>()) };
                ns_window.orderFrontRegardless();
                return;
            }
        }
    }
    let _ = window.show();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn show_window_noactivate<R: Runtime>(window: &tauri::WebviewWindow<R>) {
    let _ = window.show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_toast_position_places_bottom_right_on_1080p_and_high_dpi_secondary() {
        let work_1080p = WorkArea {
            left: 0,
            top: 0,
            width: 1920,
            height: 1040,
        };
        let (x, y) = compute_toast_position(work_1080p, 1.0, 360.0, 88.0);
        assert_eq!(x, 1920 - 360 - 16);
        assert_eq!(y, 1040 - 88 - 16);

        let secondary_neg = WorkArea {
            left: -2560,
            top: 0,
            width: 2560,
            height: 1400,
        };
        let (sx, sy) = compute_toast_position(secondary_neg, 1.5, 360.0, 88.0);
        assert_eq!(sx, -2560 + 2560 - 540 - 24);
        assert_eq!(sy, 1400 - 132 - 24);

        let tiny = WorkArea {
            left: 0,
            top: 0,
            width: 320,
            height: 240,
        };
        let (tx, ty) = compute_toast_position(tiny, 1.0, 360.0, 88.0);
        assert_eq!(tx, 0);
        assert_eq!(ty, 240 - 88 - 16);
    }

    #[test]
    fn compute_selection_position_places_below_flips_above_near_taskbar_and_clamps_high_dpi() {
        let work_1080p = WorkArea {
            left: 0,
            top: 0,
            width: 1920,
            height: 1040,
        };
        // Normal center placement: 12px below cursor, horizontally centered.
        let (x, y) = compute_selection_position(work_1080p, 1.0, 960, 500, 264.0, 48.0);
        assert_eq!(x, 960 - 132);
        assert_eq!(y, 500 + 12);

        // Near bottom taskbar: flips above cursor.
        let (fx, fy) = compute_selection_position(work_1080p, 1.0, 960, 1015, 264.0, 48.0);
        assert_eq!(fx, 960 - 132);
        assert_eq!(fy, 1015 - 12 - 48);

        // Secondary monitor with negative origin & 1.5x DPI clamped near right edge.
        let secondary_neg = WorkArea {
            left: -2560,
            top: 0,
            width: 2560,
            height: 1400,
        };
        let (sx, sy) = compute_selection_position(secondary_neg, 1.5, -20, 400, 264.0, 48.0);
        assert_eq!(sx, -2560 + 2560 - 396 - 12);
        assert_eq!(sy, 400 + 18);

        // Tiny screen clamp without panicking.
        let tiny = WorkArea {
            left: 0,
            top: 0,
            width: 240,
            height: 160,
        };
        let (tx, ty) = compute_selection_position(tiny, 1.0, 10, 10, 264.0, 48.0);
        assert!(tx >= 0);
        assert!(ty >= 0);
    }

    #[test]
    fn overlay_state_guards_stale_hover_seq_and_stale_confirmation_token() {
        let now = Instant::now();
        let initial_deadline = now + Duration::from_secs(4);
        let mut state = OverlayState {
            seq: 2,
            visible: true,
            hovered: false,
            mode: Some(OverlayMode::Selection),
            active_token: Some(42),
            active_source_pid: 1234,
            hide_deadline: Some(initial_deadline),
            started_at: now,
            shutdown: false,
        };

        // Stale seq hover from previous pill/toast must be ignored.
        assert!(!state.apply_hover(true, Some(1), now));
        assert!(!state.hovered);
        assert_eq!(state.hide_deadline, Some(initial_deadline));

        // Matching seq pauses deadline; unhover sets grace deadline.
        assert!(state.apply_hover(true, Some(2), now));
        assert!(state.hovered);
        assert!(state.hide_deadline.is_none());
        assert!(state.apply_hover(false, Some(2), now));
        assert!(!state.hovered);
        assert_eq!(state.hide_deadline, Some(now + TOAST_UNHOVER_GRACE));

        // Stale token confirmation must be ignored; active token confirms once and
        // consumes active_source_pid so later auto-dismiss doesn't yank focus again.
        assert!(state
            .confirm_selection(41, now, Duration::from_millis(1500))
            .is_none());
        assert_eq!(
            state.confirm_selection(42, now, Duration::from_millis(1500)),
            Some(1234)
        );
        assert_eq!(state.active_source_pid, 0);
        assert_eq!(state.hide_deadline, Some(now + Duration::from_millis(1500)));
    }

    #[test]
    fn selection_width_expands_for_english_and_notice_serializes_optional_fields() {
        assert_eq!(
            selection_width_for_locale(Locale::ZhCn),
            SELECTION_WIDTH_LOGICAL
        );
        assert_eq!(
            selection_width_for_locale(Locale::En),
            SELECTION_WIDTH_EN_LOGICAL
        );
        assert_eq!(SELECTION_WIDTH_EN_LOGICAL, 320.0);

        let plain = ExternalCaptureNotice {
            tone: "success".to_owned(),
            title: "Saved".to_owned(),
            message: "Saved note".to_owned(),
            item_id: None,
            notice_kind: None,
            params: None,
        };
        let plain_json = serde_json::to_value(&plain).unwrap();
        assert!(plain_json.get("noticeKind").is_none());
        assert!(plain_json.get("params").is_none());

        let structured = ExternalCaptureNotice {
            notice_kind: Some("text_captured".to_owned()),
            params: Some(ExternalCaptureNoticeParams {
                title: Some("Note".to_owned()),
                ..ExternalCaptureNoticeParams::default()
            }),
            ..plain
        };
        let structured_json = serde_json::to_value(&structured).unwrap();
        assert_eq!(structured_json["noticeKind"], "text_captured");
        assert_eq!(structured_json["params"]["title"], "Note");
        assert!(structured_json["params"].get("errorCode").is_none());
    }
}
