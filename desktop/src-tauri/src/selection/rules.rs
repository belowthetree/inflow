//! Pure-Rust rules, gesture tracking, safety blacklists, and single-use
//! in-memory text buffering for global selection capture.

use std::fmt;
use std::ptr;
use std::sync::atomic::{compiler_fence, Ordering};

use super::config::{normalize_process_name, SelectionTriggerMode};

pub(crate) const DRAG_MIN_DISTANCE_LOGICAL: f64 = 8.0;
pub(crate) const DRAG_MIN_MS: u64 = 40;
pub(crate) const DRAG_MAX_MS: u64 = 3000;
pub(crate) const PREVIEW_MAX_CHARS: usize = 80;
pub(crate) const CLIPBOARD_FALLBACK_COOLDOWN_MS: u64 = 250;
pub(crate) const MAX_CLIPBOARD_FORMAT_BYTES: usize = 16 * 1024 * 1024;

/// Terminal emulators where synthesized Ctrl+C / Cmd+C could send SIGINT to
/// foreground commands. Only zero-side-effect Tier 1 (UIA / AX) may run here.
pub(crate) const TERMINAL_BLACKLIST: &[&str] = &[
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "windowsterminal.exe",
    "windowsterminalpreview.exe",
    "wt.exe",
    "mintty.exe",
    "putty.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    "kitty.exe",
    "ssh.exe",
    "wsl.exe",
    "conhost.exe",
    "openconsole.exe",
    "git-bash.exe",
    "bash.exe",
    "hyper.exe",
    "tabby.exe",
    "terminal",
    "iterm2",
    "warp",
    "alacritty",
    "wezterm",
    "kitty",
    "ghostty",
    "rio",
    "hyper",
    "tabby",
];

#[cfg(any(windows, test))]
pub(crate) fn is_terminal_window_class(class_name: &str) -> bool {
    matches!(
        class_name.trim().to_ascii_lowercase().as_str(),
        "consolewindowclass"
            | "cascadia_hosting_window_class"
            | "mintty"
            | "putty"
            | "virtualconsoleclass"
    )
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_macos_non_client_role(role: &str, subrole: Option<&str>) -> bool {
    let role_hit = matches!(
        role,
        "AXTitleBar"
            | "AXToolbar"
            | "AXScrollBar"
            | "AXValueIndicator"
            | "AXGrowArea"
            | "AXSplitter"
            | "AXMenuBar"
            | "AXMenuBarItem"
            | "AXMenu"
            | "AXMenuItem"
            | "AXDockItem"
            | "AXCloseButton"
            | "AXMinimizeButton"
            | "AXZoomButton"
            | "AXFullScreenButton"
            | "AXIncrementor"
            | "AXSlider"
            | "AXResizeHandle"
            | "AXTabGroup"
            | "AXTab"
    );
    if role_hit {
        return true;
    }
    subrole.is_some_and(|sr| {
        matches!(
            sr,
            "AXCloseButton"
                | "AXMinimizeButton"
                | "AXZoomButton"
                | "AXFullScreenButton"
                | "AXToolbarButton"
                | "AXTabButton"
        )
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ModifierState {
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    pub(crate) win: bool,
}

impl ModifierState {
    /// Ctrl and Win/Cmd invalidate mouse-selection gestures (`Shift` is allowed
    /// so `Shift+Click` range selection continues working cleanly).
    pub(crate) fn has_disallowed_modifier(self) -> bool {
        self.ctrl || self.win
    }

    pub(crate) fn any_held(self) -> bool {
        self.ctrl || self.alt || self.shift || self.win
    }

    pub(crate) fn only_selection_modifiers_held(self) -> bool {
        (self.alt || self.shift) && !self.ctrl && !self.win
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GestureContext {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) root_hwnd: isize,
    pub(crate) timestamp_ms: u64,
    pub(crate) is_client_area: bool,
    pub(crate) scale_factor: f64,
    pub(crate) modifiers: ModifierState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectionGesture {
    Drag,
    MultiClick,
}

#[derive(Debug, Default)]
pub(crate) struct MouseGestureTracker {
    pending_down: Option<GestureContext>,
    last_click: Option<LastClick>,
}

#[derive(Debug, Clone, Copy)]
struct LastClick {
    x: i32,
    y: i32,
    root_hwnd: isize,
    timestamp_ms: u64,
    count: u8,
}

impl MouseGestureTracker {
    pub(crate) fn on_left_down(&mut self, ctx: GestureContext) {
        self.pending_down = Some(ctx);
    }

    pub(crate) fn on_left_up(
        &mut self,
        up: GestureContext,
        double_click_ms: u64,
        double_click_radius_px: i32,
        trigger_mode: SelectionTriggerMode,
    ) -> Option<SelectionGesture> {
        let down = self.pending_down.take()?;
        if trigger_mode == SelectionTriggerMode::HotkeyOnly {
            self.last_click = None;
            return None;
        }
        if down.root_hwnd == 0 || down.root_hwnd != up.root_hwnd {
            self.last_click = None;
            return None;
        }
        if !down.is_client_area || !up.is_client_area {
            self.last_click = None;
            return None;
        }
        if down.modifiers.has_disallowed_modifier() || up.modifiers.has_disallowed_modifier() {
            self.last_click = None;
            return None;
        }
        if trigger_mode == SelectionTriggerMode::ModifierAlt
            && !down.modifiers.alt
            && !up.modifiers.alt
        {
            return None;
        }

        let duration = up.timestamp_ms.saturating_sub(down.timestamp_ms);
        let dx = f64::from(up.x.saturating_sub(down.x));
        let dy = f64::from(up.y.saturating_sub(down.y));
        let dist_phys = dx.hypot(dy);
        let scale = if down.scale_factor.is_finite() && down.scale_factor > 0.0 {
            down.scale_factor
        } else {
            1.0
        };
        let dist_logical = dist_phys / scale;

        if (DRAG_MIN_MS..=DRAG_MAX_MS).contains(&duration)
            && dist_logical >= DRAG_MIN_DISTANCE_LOGICAL
        {
            self.last_click = None;
            return Some(SelectionGesture::Drag);
        }

        let click_window = double_click_ms.max(200);
        let click_radius = f64::from(double_click_radius_px.max(4));
        if duration <= click_window && dist_phys <= click_radius {
            let next_count = match self.last_click {
                Some(prev)
                    if prev.root_hwnd == up.root_hwnd
                        && up.timestamp_ms.saturating_sub(prev.timestamp_ms) <= click_window
                        && f64::from(up.x.saturating_sub(prev.x))
                            .hypot(f64::from(up.y.saturating_sub(prev.y)))
                            <= click_radius =>
                {
                    prev.count.saturating_add(1).min(3)
                }
                _ => 1,
            };
            self.last_click = Some(LastClick {
                x: up.x,
                y: up.y,
                root_hwnd: up.root_hwnd,
                timestamp_ms: up.timestamp_ms,
                count: next_count,
            });
            if next_count >= 2 {
                return Some(SelectionGesture::MultiClick);
            }
            return None;
        }

        self.last_click = None;
        None
    }

    pub(crate) fn reset(&mut self) {
        self.pending_down = None;
        self.last_click = None;
    }
}

/// Returns `true` when the normalized process matches a known terminal emulator.
pub(crate) fn is_terminal_process(process_name: &str) -> bool {
    let Some(norm) = normalize_process_name(process_name) else {
        return false;
    };
    TERMINAL_BLACKLIST.contains(&norm.as_str())
}

/// Returns `true` when the normalized process is present in `excluded_apps`.
pub(crate) fn is_excluded_process(process_name: &str, excluded_apps: &[String]) -> bool {
    let Some(norm) = normalize_process_name(process_name) else {
        return false;
    };
    let stem = norm.strip_suffix(".exe").unwrap_or(&norm);
    excluded_apps.iter().any(|entry| {
        normalize_process_name(entry)
            .is_some_and(|candidate| candidate == norm || candidate == stem)
    })
}

/// Friendly short application label shown on the selection action pill.
pub(crate) fn display_app_name(process_name: &str) -> String {
    let Some(norm) = normalize_process_name(process_name) else {
        return String::new();
    };
    norm.strip_suffix(".exe")
        .or_else(|| norm.strip_suffix(".app"))
        .unwrap_or(&norm)
        .to_owned()
}

/// Single-pass preview builder collapsing whitespace runs and clamping to
/// [`PREVIEW_MAX_CHARS`] characters without allocating huge buffers.
pub(crate) fn build_preview_text(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;

    for ch in text.chars() {
        if ch.is_whitespace() {
            if count > 0 {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if count >= PREVIEW_MAX_CHARS {
                out.push('…');
                return out;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= PREVIEW_MAX_CHARS {
            out.push('…');
            return out;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Returns `"webpage"` when the selection consists solely of a single HTTP(S)
/// link or recognized bare domain, otherwise `"text"`.
pub(crate) fn detect_selection_kind(text: &str) -> &'static str {
    if inflow_core::is_single_web_link(text) {
        "webpage"
    } else {
        "text"
    }
}

/// Normalizes CRLF/CR line endings, trims surrounding whitespace, and enforces
/// `min_chars..=MAX_TEXT_CHARS`.
pub(crate) fn clean_selected_text(raw: &str, min_chars: usize) -> Option<(String, usize)> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return None;
    }
    let char_count = trimmed.chars().count();
    let floor = min_chars.max(1);
    if char_count < floor || char_count > inflow_core::MAX_TEXT_CHARS {
        return None;
    }
    Some((trimmed.to_owned(), char_count))
}

/// Converts macOS Cocoa bottom-left screen coordinates (`NSEvent::mouseLocation`)
/// into top-left global physical screen pixels consistent with `WorkArea`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn cocoa_point_to_top_left_phys(
    cursor_x: f64,
    cursor_y: f64,
    primary_frame_height: f64,
    scale_factor: f64,
) -> (i32, i32) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let top_logical = primary_frame_height - cursor_y;
    (
        (cursor_x * scale).round() as i32,
        (top_logical * scale).round() as i32,
    )
}

/// Evaluates all safety guards for Tier 2 synthesized clipboard capture.
#[allow(clippy::too_many_arguments)]
pub(crate) fn should_allow_clipboard_fallback(
    clipboard_fallback: bool,
    process_name: &str,
    is_ibeam: bool,
    require_ibeam: bool,
    modifiers: ModifierState,
    same_or_lower_integrity: bool,
    elapsed_since_last_ms: Option<u64>,
) -> bool {
    if !clipboard_fallback {
        return false;
    }
    if is_terminal_process(process_name) {
        return false;
    }
    if require_ibeam && !is_ibeam {
        return false;
    }
    if modifiers.any_held() {
        return false;
    }
    if !same_or_lower_integrity {
        return false;
    }
    if let Some(elapsed) = elapsed_since_last_ms {
        if elapsed < CLIPBOARD_FALLBACK_COOLDOWN_MS {
            return false;
        }
    }
    true
}

/// Ephemeral in-memory selection payload held only until confirmed, dismissed,
/// or superseded by a newer selection. Never persisted or logged.
pub(crate) struct PendingSelection {
    pub(crate) token: u64,
    pub(crate) text: String,
    pub(crate) source_process: String,
    pub(crate) source_app_name: String,
}

impl fmt::Debug for PendingSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSelection")
            .field("token", &self.token)
            .field("text_len", &self.text.len())
            .field("source_process", &self.source_process)
            .field("source_app_name", &self.source_app_name)
            .finish()
    }
}

impl Drop for PendingSelection {
    fn drop(&mut self) {
        // SAFETY: Zeroing the mutable buffer before clearing overwrites heap
        // bytes without invalidating allocation metadata; `clear()` resets len to 0.
        unsafe {
            for byte in self.text.as_mut_vec() {
                ptr::write_volatile(byte, 0);
            }
        }
        compiler_fence(Ordering::SeqCst);
        self.text.clear();
    }
}

#[derive(Debug, Default)]
pub(crate) struct PendingSelectionStore {
    next_token: u64,
    current: Option<PendingSelection>,
}

impl PendingSelectionStore {
    pub(crate) fn store(
        &mut self,
        text: String,
        source_process: String,
        source_app_name: String,
    ) -> u64 {
        self.next_token = self.next_token.saturating_add(1).max(1);
        let token = self.next_token;
        self.current = Some(PendingSelection {
            token,
            text,
            source_process,
            source_app_name,
        });
        token
    }

    pub(crate) fn take(&mut self, token: u64) -> Option<PendingSelection> {
        let matches = self
            .current
            .as_ref()
            .is_some_and(|entry| entry.token == token);
        if matches {
            self.current.take()
        } else {
            None
        }
    }

    pub(crate) fn clear(&mut self) {
        self.current = None;
    }

    pub(crate) fn clear_if_token(&mut self, token: u64) -> bool {
        let matches = self
            .current
            .as_ref()
            .is_some_and(|entry| entry.token == token);
        if matches {
            self.current = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(x: i32, y: i32, timestamp_ms: u64) -> GestureContext {
        GestureContext {
            x,
            y,
            root_hwnd: 0x1001,
            timestamp_ms,
            is_client_area: true,
            scale_factor: 1.0,
            modifiers: ModifierState::default(),
        }
    }

    #[test]
    fn mouse_gesture_tracker_accepts_valid_drag_and_multi_click_and_rejects_noise() {
        let mut tracker = MouseGestureTracker::default();

        // Valid drag >= 8 logical px inside 40..=3000 ms.
        tracker.on_left_down(ctx(100, 100, 1000));
        assert_eq!(
            tracker.on_left_up(ctx(118, 102, 1180), 500, 4, SelectionTriggerMode::Auto),
            Some(SelectionGesture::Drag)
        );

        // High DPI: 14px physical at scale 2.0 is only 7px logical -> ignored.
        tracker.on_left_down(GestureContext {
            scale_factor: 2.0,
            ..ctx(100, 100, 2000)
        });
        assert_eq!(
            tracker.on_left_up(
                GestureContext {
                    scale_factor: 2.0,
                    ..ctx(114, 100, 2200)
                },
                500,
                4,
                SelectionTriggerMode::Auto
            ),
            None
        );

        // Too fast (< 40ms) or too slow (> 3000ms) drags ignored.
        tracker.on_left_down(ctx(100, 100, 3000));
        assert_eq!(
            tracker.on_left_up(ctx(140, 100, 3020), 500, 4, SelectionTriggerMode::Auto),
            None
        );
        tracker.on_left_down(ctx(100, 100, 4000));
        assert_eq!(
            tracker.on_left_up(ctx(140, 100, 7200), 500, 4, SelectionTriggerMode::Auto),
            None
        );

        // Cross-window or non-client area rejected.
        tracker.on_left_down(ctx(100, 100, 8000));
        assert_eq!(
            tracker.on_left_up(
                GestureContext {
                    root_hwnd: 0x2002,
                    ..ctx(160, 100, 8200)
                },
                500,
                4,
                SelectionTriggerMode::Auto
            ),
            None
        );
        tracker.on_left_down(GestureContext {
            is_client_area: false,
            ..ctx(100, 100, 9000)
        });
        assert_eq!(
            tracker.on_left_up(ctx(160, 100, 9200), 500, 4, SelectionTriggerMode::Auto),
            None
        );

        // Ctrl and Win block gesture, whereas Shift is allowed.
        tracker.on_left_down(ctx(100, 100, 10_000));
        assert_eq!(
            tracker.on_left_up(
                GestureContext {
                    modifiers: ModifierState {
                        ctrl: true,
                        ..Default::default()
                    },
                    ..ctx(150, 100, 10_150)
                },
                500,
                4,
                SelectionTriggerMode::Auto
            ),
            None
        );
        tracker.on_left_down(ctx(100, 100, 11_000));
        assert_eq!(
            tracker.on_left_up(
                GestureContext {
                    modifiers: ModifierState {
                        shift: true,
                        ..Default::default()
                    },
                    ..ctx(150, 100, 11_150)
                },
                500,
                4,
                SelectionTriggerMode::Auto
            ),
            Some(SelectionGesture::Drag)
        );

        // ModifierAlt requires Alt on down or up.
        tracker.on_left_down(ctx(100, 100, 12_000));
        assert_eq!(
            tracker.on_left_up(
                ctx(150, 100, 12_150),
                500,
                4,
                SelectionTriggerMode::ModifierAlt
            ),
            None
        );
        tracker.on_left_down(GestureContext {
            modifiers: ModifierState {
                alt: true,
                ..Default::default()
            },
            ..ctx(100, 100, 13_000)
        });
        assert_eq!(
            tracker.on_left_up(
                ctx(150, 100, 13_150),
                500,
                4,
                SelectionTriggerMode::ModifierAlt
            ),
            Some(SelectionGesture::Drag)
        );

        // Double click & triple click within threshold.
        tracker.reset();
        tracker.on_left_down(ctx(200, 200, 14_000));
        assert_eq!(
            tracker.on_left_up(ctx(200, 201, 14_060), 500, 4, SelectionTriggerMode::Auto),
            None
        );
        tracker.on_left_down(ctx(201, 201, 14_150));
        assert_eq!(
            tracker.on_left_up(ctx(201, 201, 14_200), 500, 4, SelectionTriggerMode::Auto),
            Some(SelectionGesture::MultiClick)
        );
        tracker.on_left_down(ctx(201, 201, 14_320));
        assert_eq!(
            tracker.on_left_up(ctx(201, 201, 14_360), 500, 4, SelectionTriggerMode::Auto),
            Some(SelectionGesture::MultiClick)
        );

        // HotkeyOnly ignores mouse gestures altogether.
        tracker.on_left_down(ctx(100, 100, 15_000));
        assert_eq!(
            tracker.on_left_up(
                ctx(160, 100, 15_150),
                500,
                4,
                SelectionTriggerMode::HotkeyOnly
            ),
            None
        );
    }

    #[test]
    fn blacklists_preview_link_detection_and_pending_store_behave_safely() {
        for term in [
            "WindowsTerminal.exe",
            "C:\\Windows\\System32\\cmd.exe",
            "pwsh.exe",
            "mintty.exe",
            "Terminal",
            "iTerm2",
            "ssh.exe",
            "wsl.exe",
            "conhost.exe",
            "ghostty",
        ] {
            assert!(is_terminal_process(term), "{term} must be blacklisted");
        }
        assert!(!is_terminal_process("chrome.exe"));
        assert!(!is_terminal_process("notepad.exe"));
        assert!(is_terminal_window_class("ConsoleWindowClass"));
        assert!(is_terminal_window_class("CASCADIA_HOSTING_WINDOW_CLASS"));
        assert!(!is_terminal_window_class("Chrome_WidgetWin_1"));
        assert!(is_macos_non_client_role("AXTitleBar", None));
        assert!(is_macos_non_client_role("AXButton", Some("AXTabButton")));
        assert!(!is_macos_non_client_role("AXTextArea", None));
        assert!(ModifierState {
            alt: true,
            ..Default::default()
        }
        .only_selection_modifiers_held());
        assert!(!ModifierState {
            ctrl: true,
            alt: true,
            ..Default::default()
        }
        .only_selection_modifiers_held());

        assert!(is_excluded_process(
            "C:\\Program Files\\1Password\\1Password.exe",
            &["1password.exe".to_owned()]
        ));
        assert!(is_excluded_process(
            "1Password.exe",
            &["1password".to_owned()]
        ));
        assert!(!is_excluded_process(
            "code.exe",
            &["1password.exe".to_owned()]
        ));
        assert_eq!(display_app_name("C:\\Windows\\notepad.exe"), "notepad");

        assert_eq!(
            build_preview_text("  第一行\n\n  第二行\t内容  "),
            "第一行 第二行 内容"
        );
        let long_cjk = "中".repeat(95);
        let preview = build_preview_text(&long_cjk);
        assert_eq!(preview.chars().count(), PREVIEW_MAX_CHARS + 1);
        assert!(preview.ends_with('…'));

        assert_eq!(detect_selection_kind("https://example.com/docs"), "webpage");
        assert_eq!(detect_selection_kind("example.com/path"), "webpage");
        assert_eq!(
            detect_selection_kind("这是一段普通笔记，附带 https://example.com 链接"),
            "text"
        );

        assert_eq!(clean_selected_text("   \r\n ", 1), None);
        assert_eq!(clean_selected_text("hi", 3), None);
        assert_eq!(
            clean_selected_text("  line1\r\nline2  ", 1),
            Some(("line1\nline2".to_owned(), 11))
        );

        let no_mods = ModifierState::default();
        assert!(should_allow_clipboard_fallback(
            true,
            "chrome.exe",
            true,
            true,
            no_mods,
            true,
            Some(300)
        ));
        assert!(!should_allow_clipboard_fallback(
            true,
            "wt.exe",
            true,
            true,
            no_mods,
            true,
            Some(300)
        ));
        assert!(!should_allow_clipboard_fallback(
            true,
            "chrome.exe",
            false,
            true,
            no_mods,
            true,
            Some(300)
        ));
        assert!(should_allow_clipboard_fallback(
            true,
            "chrome.exe",
            false,
            false,
            no_mods,
            true,
            Some(300)
        ));
        assert!(!should_allow_clipboard_fallback(
            true,
            "chrome.exe",
            true,
            true,
            ModifierState {
                shift: true,
                ..Default::default()
            },
            true,
            Some(300)
        ));
        assert!(!should_allow_clipboard_fallback(
            true,
            "chrome.exe",
            true,
            true,
            no_mods,
            false,
            Some(300)
        ));
        assert!(!should_allow_clipboard_fallback(
            true,
            "chrome.exe",
            true,
            true,
            no_mods,
            true,
            Some(120)
        ));

        let mut store = PendingSelectionStore::default();
        let t1 = store.store(
            "secret one".to_owned(),
            "notepad.exe".to_owned(),
            "notepad".to_owned(),
        );
        let t2 = store.store(
            "secret two".to_owned(),
            "chrome.exe".to_owned(),
            "chrome".to_owned(),
        );
        assert_ne!(t1, t2);
        assert!(store.take(t1).is_none());
        let taken = store.take(t2).expect("take active token");
        assert_eq!(taken.text, "secret two");
        let debug_str = format!("{taken:?}");
        assert!(!debug_str.contains("secret two"));
        assert!(store.take(t2).is_none());
        let t3 = store.store("third".to_owned(), "code.exe".to_owned(), "code".to_owned());
        assert!(!store.clear_if_token(t3 + 99));
        assert!(store.clear_if_token(t3));
        assert!(store.take(t3).is_none());
        let t4 = store.store(
            "fourth".to_owned(),
            "code.exe".to_owned(),
            "code".to_owned(),
        );
        store.clear();
        assert!(store.take(t4).is_none());

        assert_eq!(
            cocoa_point_to_top_left_phys(120.0, 700.0, 900.0, 2.0),
            (240, 400)
        );
        assert_eq!(
            cocoa_point_to_top_left_phys(-300.0, 450.0, 1080.0, 1.0),
            (-300, 630)
        );
    }
}
