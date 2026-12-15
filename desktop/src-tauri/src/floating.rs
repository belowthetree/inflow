//! Persistent position memory for the always-on-top `floating` window.
//!
//! Stores the last non-minimized outer physical coordinates in
//! `<app_config_dir>/floating-window.json`, restores and clamps them onto the
//! nearest connected monitor's work area before revealing the window on startup,
//! and debounces drag move writes on a background writer thread with an explicit
//! flush on exit.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, PhysicalPosition, Runtime};

use crate::quick_search::WorkArea;
use crate::tray::{ExitState, FLOATING_WINDOW_LABEL, MAIN_WINDOW_LABEL};

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const CONFIG_FILE_NAME: &str = "floating-window.json";
pub(crate) const FLOATING_WINDOW_SIZE_LOGICAL: f64 = 96.0;
pub(crate) const FLOATING_TILE_INSET_LOGICAL: f64 = 10.0;

const SAVE_DEBOUNCE: Duration = Duration::from_millis(250);
const MINIMIZED_SENTINEL_THRESHOLD: i32 = -30_000;

/// Outer window position in physical screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FloatingWindowPosition {
    pub(crate) x: i32,
    pub(crate) y: i32,
}

/// Persisted desktop shell config for the floating ball window position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FloatingWindowConfig {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

/// Connected monitor work area and DPI scale used for clamping restored coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MonitorWorkArea {
    pub(crate) work_area: WorkArea,
    pub(crate) scale_factor: f64,
    pub(crate) is_primary: bool,
}

/// Reject Windows minimized/iconic sentinel coordinates (such as `-32000, -32000`).
pub(crate) fn is_sentinel_position(pos: FloatingWindowPosition) -> bool {
    pos.x <= MINIMIZED_SENTINEL_THRESHOLD && pos.y <= MINIMIZED_SENTINEL_THRESHOLD
}

/// Read persisted floating window coordinates; missing, corrupt, or sentinel
/// configs return `None` so the OS default placement is used.
pub(crate) fn load_position(path: &Path) -> Option<FloatingWindowPosition> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed = serde_json::from_str::<FloatingWindowConfig>(&raw).ok()?;
    let pos = FloatingWindowPosition {
        x: parsed.x,
        y: parsed.y,
    };
    if is_sentinel_position(pos) {
        return None;
    }
    Some(pos)
}

/// Persist floating window coordinates atomically via a sibling `.tmp` file.
pub(crate) fn save_position(path: &Path, pos: FloatingWindowPosition) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| format!("无法创建浮窗配置目录：{error}"))?;
        }
    }
    let config = FloatingWindowConfig {
        version: CONFIG_VERSION,
        x: pos.x,
        y: pos.y,
    };
    let payload = serde_json::to_string_pretty(&config)
        .map_err(|error| format!("无法序列化浮窗位置配置：{error}"))?;
    let temp_name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => format!("{name}.tmp"),
        None => "floating-window.json.tmp".to_owned(),
    };
    let temp = path.with_file_name(temp_name);
    fs::write(&temp, payload).map_err(|error| format!("无法写入浮窗位置配置：{error}"))?;
    if let Err(rename_err) = fs::rename(&temp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(retry_err) = fs::rename(&temp, path) {
                let _ = fs::remove_file(&temp);
                return Err(format!("无法保存浮窗位置配置：{retry_err}"));
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(format!("无法保存浮窗位置配置：{rename_err}"));
        }
    }
    Ok(())
}

/// Clamp `pos` so the entire visible 76×76 tile inside the 96×96 window stays
/// inside `monitor.work_area` while allowing flush-to-edge placement.
pub(crate) fn clamp_to_monitor(
    pos: FloatingWindowPosition,
    monitor: MonitorWorkArea,
) -> FloatingWindowPosition {
    let scale = if monitor.scale_factor.is_finite() && monitor.scale_factor > 0.0 {
        monitor.scale_factor
    } else {
        1.0
    };
    let win_size = (FLOATING_WINDOW_SIZE_LOGICAL * scale).round() as i32;
    let inset = (FLOATING_TILE_INSET_LOGICAL * scale).round() as i32;

    let min_x = monitor.work_area.left.saturating_sub(inset);
    let max_x = monitor
        .work_area
        .left
        .saturating_add(monitor.work_area.width)
        .saturating_sub(win_size)
        .saturating_add(inset)
        .max(min_x);

    let min_y = monitor.work_area.top.saturating_sub(inset);
    let max_y = monitor
        .work_area
        .top
        .saturating_add(monitor.work_area.height)
        .saturating_sub(win_size)
        .saturating_add(inset)
        .max(min_y);

    FloatingWindowPosition {
        x: pos.x.clamp(min_x, max_x),
        y: pos.y.clamp(min_y, max_y),
    }
}

/// Resolve `saved` onto the nearest connected monitor's clamped work area,
/// breaking exact distance ties in favor of the primary monitor.
pub(crate) fn resolve_position(
    saved: FloatingWindowPosition,
    monitors: &[MonitorWorkArea],
) -> FloatingWindowPosition {
    let mut best: Option<(u128, bool, FloatingWindowPosition)> = None;
    for monitor in monitors {
        let clamped = clamp_to_monitor(saved, *monitor);
        let dx = i128::from(clamped.x).abs_diff(i128::from(saved.x));
        let dy = i128::from(clamped.y).abs_diff(i128::from(saved.y));
        let dist_sq = dx * dx + dy * dy;
        let candidate_key = (dist_sq, !monitor.is_primary);
        let replace = match best {
            Some((best_dist, best_primary, _)) => candidate_key < (best_dist, !best_primary),
            None => true,
        };
        if replace {
            best = Some((dist_sq, monitor.is_primary, clamped));
        }
    }
    best.map_or(saved, |(_, _, pos)| pos)
}

#[derive(Debug)]
struct DebounceState {
    last_known: Option<FloatingWindowPosition>,
    last_persisted: Option<FloatingWindowPosition>,
    pending: Option<FloatingWindowPosition>,
    flush_at: Option<Instant>,
    shutdown: bool,
}

/// Shared Tauri state owning the floating window's startup restore and
/// debounced position persistence.
pub struct FloatingWindowManager {
    config_path: Option<PathBuf>,
    debounce: Duration,
    shared: Arc<(Mutex<DebounceState>, Condvar)>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl FloatingWindowManager {
    /// Restore any saved floating window position before revealing the window,
    /// keep startup focus on `main` if visible, and start the background writer.
    pub fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        let config_path = app
            .path()
            .app_config_dir()
            .ok()
            .map(|dir| dir.join(CONFIG_FILE_NAME));
        let saved = config_path.as_deref().and_then(load_position);
        let mut initial_known = saved;

        if let Some(window) = app.get_webview_window(FLOATING_WINDOW_LABEL) {
            crate::quick_search::configure_macos_overlay_window(&window);
            if let Some(saved_pos) = saved {
                let monitors = collect_monitors(app, &window);
                let resolved = resolve_position(saved_pos, &monitors);
                let target = PhysicalPosition::new(resolved.x, resolved.y);
                let _ = window.set_position(target);
                if window.outer_position().ok() != Some(target) {
                    let _ = window.set_position(target);
                }
            }
            let _ = window.show();
            if let Ok(actual) = window.outer_position() {
                let pos = FloatingWindowPosition {
                    x: actual.x,
                    y: actual.y,
                };
                if !is_sentinel_position(pos) {
                    initial_known = Some(pos);
                }
            }
            if let Some(main_window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
                if main_window.is_visible().unwrap_or(false) {
                    let _ = main_window.set_focus();
                }
            }
        }

        Self::with_path_and_debounce(config_path, initial_known, saved, SAVE_DEBOUNCE)
    }

    pub(crate) fn with_path_and_debounce(
        config_path: Option<PathBuf>,
        initial_known: Option<FloatingWindowPosition>,
        last_persisted: Option<FloatingWindowPosition>,
        debounce: Duration,
    ) -> Self {
        let shared = Arc::new((
            Mutex::new(DebounceState {
                last_known: initial_known,
                last_persisted,
                pending: None,
                flush_at: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));

        let writer_handle = config_path.as_ref().and_then(|path| {
            let shared_for_thread = Arc::clone(&shared);
            let path_for_thread = path.clone();
            thread::Builder::new()
                .name("iw-floating-pos".to_owned())
                .spawn(move || run_writer_loop(shared_for_thread, path_for_thread))
                .ok()
        });

        Self {
            config_path,
            debounce,
            shared,
            writer: Mutex::new(writer_handle),
        }
    }

    /// Handle a `WindowEvent::Moved` event for the `floating` window.
    pub fn handle_moved<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        event_position: PhysicalPosition<i32>,
    ) {
        if app
            .try_state::<ExitState>()
            .is_some_and(|state| state.is_quitting())
        {
            return;
        }
        let Some(window) = app.get_webview_window(FLOATING_WINDOW_LABEL) else {
            return;
        };
        if !window.is_visible().unwrap_or(false) || window.is_minimized().unwrap_or(false) {
            return;
        }
        let actual = window.outer_position().unwrap_or(event_position);
        self.record_position(FloatingWindowPosition {
            x: actual.x,
            y: actual.y,
        });
    }

    pub(crate) fn record_position(&self, pos: FloatingWindowPosition) {
        if is_sentinel_position(pos) {
            return;
        }
        let (lock, condvar) = &*self.shared;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.shutdown || guard.last_known == Some(pos) {
            return;
        }
        guard.last_known = Some(pos);
        guard.pending = Some(pos);
        guard.flush_at = Some(Instant::now() + self.debounce);
        condvar.notify_one();
    }

    /// Flush any pending floating window position synchronously and join the writer thread.
    pub fn shutdown(&self) {
        {
            let (lock, condvar) = &*self.shared;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            condvar.notify_one();
        }

        let handle = self.writer.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(join) = handle {
            let _ = join.join();
        }

        if let Some(path) = self.config_path.as_deref() {
            let remaining = {
                let (lock, _) = &*self.shared;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .pending
                    .take()
                    .filter(|pos| guard.last_persisted != Some(*pos))
            };
            if let Some(pos) = remaining {
                if save_position(path, pos).is_ok() {
                    let (lock, _) = &*self.shared;
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    guard.last_persisted = Some(pos);
                }
            }
        }
    }
}

impl Drop for FloatingWindowManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_writer_loop(shared: Arc<(Mutex<DebounceState>, Condvar)>, path: PathBuf) {
    let (lock, condvar) = &*shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if guard.pending.is_none() {
            if guard.shutdown {
                break;
            }
            guard = condvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            continue;
        }

        let now = Instant::now();
        let ready = guard.shutdown || guard.flush_at.map_or(true, |deadline| now >= deadline);
        if !ready {
            let wait_for = guard.flush_at.map_or(Duration::ZERO, |deadline| {
                deadline.saturating_duration_since(now)
            });
            let (next_guard, _) = condvar
                .wait_timeout(guard, wait_for)
                .unwrap_or_else(|e| e.into_inner());
            guard = next_guard;
            continue;
        }

        let Some(pos) = guard.pending.take() else {
            continue;
        };
        guard.flush_at = None;
        if guard.last_persisted == Some(pos) {
            continue;
        }
        drop(guard);

        let write_result = save_position(&path, pos);
        guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if write_result.is_ok() {
            guard.last_persisted = Some(pos);
        }
    }
}

fn collect_monitors<R: Runtime>(
    app: &AppHandle<R>,
    window: &tauri::WebviewWindow<R>,
) -> Vec<MonitorWorkArea> {
    let primary = app.primary_monitor().ok().flatten();
    let primary_key = primary.as_ref().map(|m| (*m.position(), *m.size()));

    let mut monitors: Vec<MonitorWorkArea> = app
        .available_monitors()
        .ok()
        .unwrap_or_default()
        .into_iter()
        .map(|monitor| {
            let is_primary = primary_key
                .is_some_and(|(pos, size)| *monitor.position() == pos && *monitor.size() == size);
            monitor_to_work_area(&monitor, is_primary)
        })
        .collect();

    if monitors.is_empty() {
        if let Some(monitor) = primary.or_else(|| window.current_monitor().ok().flatten()) {
            monitors.push(monitor_to_work_area(&monitor, true));
        }
    }

    monitors
}

fn monitor_to_work_area(monitor: &tauri::Monitor, is_primary: bool) -> MonitorWorkArea {
    let area = monitor.work_area();
    MonitorWorkArea {
        work_area: WorkArea {
            left: area.position.x,
            top: area.position.y,
            width: area.size.width as i32,
            height: area.size.height as i32,
        },
        scale_factor: monitor.scale_factor(),
        is_primary,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_config_dir(name: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "iw-floating-pos-test-{}-{}-{id}",
            name,
            std::process::id()
        ))
    }

    fn monitor(
        left: i32,
        top: i32,
        width: i32,
        height: i32,
        scale: f64,
        primary: bool,
    ) -> MonitorWorkArea {
        MonitorWorkArea {
            work_area: WorkArea {
                left,
                top,
                width,
                height,
            },
            scale_factor: scale,
            is_primary: primary,
        }
    }

    #[test]
    fn position_config_roundtrip_corrupt_and_sentinel_fallback() {
        let dir = temp_config_dir("roundtrip");
        let path = dir.join(CONFIG_FILE_NAME);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(load_position(&path), None);

        let saved = FloatingWindowPosition { x: 1420, y: 680 };
        save_position(&path, saved).expect("save position");
        assert_eq!(load_position(&path), Some(saved));
        assert!(
            !path.with_file_name("floating-window.json.tmp").exists(),
            "temp file should be renamed away after atomic write"
        );

        let updated = FloatingWindowPosition { x: -320, y: 120 };
        save_position(&path, updated).expect("overwrite position");
        assert_eq!(load_position(&path), Some(updated));

        fs::write(&path, "{ invalid json").expect("write corrupt json");
        assert_eq!(load_position(&path), None);

        save_position(
            &path,
            FloatingWindowPosition {
                x: -32000,
                y: -32000,
            },
        )
        .expect("save sentinel json directly");
        assert_eq!(load_position(&path), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_position_preserves_valid_single_and_flush_edge_positions() {
        let primary = monitor(0, 0, 1920, 1040, 1.0, true);
        let center = FloatingWindowPosition { x: 900, y: 500 };
        assert_eq!(resolve_position(center, &[primary]), center);

        // 10px inset allows the visible 76x76 tile to sit flush at top-left (0,0)
        // and bottom-right (1920, 1040) without clamping away the flush edge.
        let flush_top_left = FloatingWindowPosition { x: -10, y: -10 };
        assert_eq!(resolve_position(flush_top_left, &[primary]), flush_top_left);

        let flush_bottom_right = FloatingWindowPosition {
            x: 1920 - 96 + 10,
            y: 1040 - 96 + 10,
        };
        assert_eq!(
            resolve_position(flush_bottom_right, &[primary]),
            flush_bottom_right
        );
    }

    #[test]
    fn resolve_position_preserves_secondary_monitor_and_handles_negative_high_dpi() {
        let primary = monitor(0, 0, 1920, 1040, 1.0, true);
        let secondary = monitor(-2560, 0, 2560, 1400, 1.5, false);
        let monitors = [primary, secondary];

        let on_secondary = FloatingWindowPosition { x: -1800, y: 400 };
        assert_eq!(resolve_position(on_secondary, &monitors), on_secondary);

        // At 1.5x scale, 10px logical inset = 15px physical inset.
        let flush_secondary_left = FloatingWindowPosition { x: -2575, y: -15 };
        assert_eq!(
            resolve_position(flush_secondary_left, &monitors),
            flush_secondary_left
        );
    }

    #[test]
    fn resolve_position_clamps_disconnected_monitor_and_shrunk_screen_to_visible_work_area() {
        let primary = monitor(0, 0, 1920, 1040, 1.0, true);
        let disconnected_pos = FloatingWindowPosition { x: 2400, y: 300 };
        assert_eq!(
            resolve_position(disconnected_pos, &[primary]),
            FloatingWindowPosition {
                x: 1920 - 96 + 10,
                y: 300,
            }
        );

        let shrunk = monitor(0, 0, 1280, 680, 1.0, true);
        assert_eq!(
            resolve_position(FloatingWindowPosition { x: 1850, y: 980 }, &[shrunk]),
            FloatingWindowPosition {
                x: 1280 - 96 + 10,
                y: 680 - 96 + 10,
            }
        );

        // Equidistant from primary and secondary -> tie breaks in favor of primary.
        let left_primary = monitor(0, 0, 1000, 1000, 1.0, true);
        let right_secondary = monitor(1080, 0, 1000, 1000, 1.0, false);
        let tie = FloatingWindowPosition {
            x: 1000 - 48,
            y: 400,
        };
        let resolved = resolve_position(tie, &[right_secondary, left_primary]);
        assert_eq!(resolved.x, 1000 - 96 + 10);
    }

    #[test]
    fn resolve_position_clamps_taskbar_overlap_into_work_area() {
        // Primary monitor with a 60px top taskbar (work_area.top = 60).
        let top_taskbar = monitor(0, 60, 1920, 1020, 1.0, true);
        assert_eq!(
            resolve_position(FloatingWindowPosition { x: 500, y: 0 }, &[top_taskbar]),
            FloatingWindowPosition { x: 500, y: 50 }
        );

        // Primary monitor with a 48px bottom taskbar (work_area.height = 1032).
        let bottom_taskbar = monitor(0, 0, 1920, 1032, 1.0, true);
        assert_eq!(
            resolve_position(
                FloatingWindowPosition { x: 500, y: 1020 },
                &[bottom_taskbar]
            ),
            FloatingWindowPosition {
                x: 500,
                y: 1032 - 96 + 10,
            }
        );
    }

    #[test]
    fn manager_debounces_burst_ignores_initial_and_sentinel_and_flushes_on_shutdown() {
        let dir = temp_config_dir("manager");
        let path = dir.join(CONFIG_FILE_NAME);
        let _ = fs::remove_dir_all(&dir);

        // Simulate unplugged secondary monitor: persisted was (2500, 100),
        // restored & clamped position on startup is (1834, 100).
        let saved_offscreen = FloatingWindowPosition { x: 2500, y: 100 };
        save_position(&path, saved_offscreen).expect("seed saved offscreen position");
        let clamped_startup = FloatingWindowPosition { x: 1834, y: 100 };

        let manager = FloatingWindowManager::with_path_and_debounce(
            Some(path.clone()),
            Some(clamped_startup),
            Some(saved_offscreen),
            Duration::from_secs(60),
        );

        // Startup duplicate move and Windows minimized sentinel must not overwrite saved position.
        manager.record_position(clamped_startup);
        manager.record_position(FloatingWindowPosition {
            x: -32000,
            y: -32000,
        });
        assert_eq!(load_position(&path), Some(saved_offscreen));

        // Rapid burst of drag positions; immediate shutdown flushes only the final position.
        manager.record_position(FloatingWindowPosition { x: 1700, y: 150 });
        manager.record_position(FloatingWindowPosition { x: 1500, y: 200 });
        let final_pos = FloatingWindowPosition { x: 1200, y: 340 };
        manager.record_position(final_pos);

        // Before debounce elapses (60s), disk still holds the pre-drag file.
        assert_eq!(load_position(&path), Some(saved_offscreen));

        // Explicit shutdown flushes synchronously without waiting 60s.
        manager.shutdown();
        assert_eq!(load_position(&path), Some(final_pos));

        let _ = fs::remove_dir_all(&dir);
    }
}
