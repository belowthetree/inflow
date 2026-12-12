//! Global hotkey parsing, validation, persistence, and native Windows
//! `RegisterHotKey` message-loop management.
//!
//! The shortcut is a pure desktop shell preference stored under Tauri's
//! `app_config_dir()/quick-search.json` so Rust can register it in `setup()`
//! before any WebView loads, without adding UI shell preferences to `inflow-core`.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const DEFAULT_SHORTCUT: &str = "Alt+Space";
pub(crate) const CONFIG_FILE_NAME: &str = "quick-search.json";

/// Persisted desktop shell settings for the global quick-search overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuickSearchConfig {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
    #[serde(default = "default_shortcut")]
    pub(crate) shortcut: String,
    #[serde(default = "default_true")]
    pub(crate) hide_on_blur: bool,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_true() -> bool {
    true
}

fn default_shortcut() -> String {
    DEFAULT_SHORTCUT.to_owned()
}

impl Default for QuickSearchConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            enabled: true,
            shortcut: DEFAULT_SHORTCUT.to_owned(),
            hide_on_blur: true,
        }
    }
}

/// Canonical, validated global hotkey representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedShortcut {
    pub(crate) ctrl: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
    pub(crate) win: bool,
    pub(crate) key: String,
    pub(crate) vk: u32,
}

impl ParsedShortcut {
    /// Parse and validate a user-supplied shortcut expression such as
    /// `"Alt+Space"`, `"Ctrl+Alt+K"`, or `"Ctrl+Shift+Space"`.
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("快捷键不能为空。".to_owned());
        }

        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut main_key: Option<(String, u32)> = None;

        for token in trimmed.split('+') {
            let part = token.trim();
            if part.is_empty() {
                return Err("快捷键格式不完整，请不要包含空白键位。".to_owned());
            }
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" => {
                    if ctrl {
                        return Err("快捷键中重复包含了 Ctrl。".to_owned());
                    }
                    ctrl = true;
                }
                "alt" | "option" => {
                    if alt {
                        return Err("快捷键中重复包含了 Alt。".to_owned());
                    }
                    alt = true;
                }
                "shift" => {
                    if shift {
                        return Err("快捷键中重复包含了 Shift。".to_owned());
                    }
                    shift = true;
                }
                "win" | "super" | "meta" | "cmd" | "command" => {
                    if win {
                        return Err("快捷键中重复包含了 Win。".to_owned());
                    }
                    win = true;
                }
                _ => {
                    if main_key.is_some() {
                        return Err("快捷键只能包含一个主键。".to_owned());
                    }
                    let parsed = parse_main_key(part)?;
                    main_key = Some(parsed);
                }
            }
        }

        let (key, vk) =
            main_key.ok_or_else(|| "快捷键必须包含一个主键（如 Space、K、F1）。".to_owned())?;

        let has_primary_modifier = ctrl || alt || win;
        if !has_primary_modifier {
            if shift {
                return Err(
                    "不能仅使用 Shift 作为修饰键，请配合 Ctrl、Alt 或 Win 组合。".to_owned(),
                );
            }
            return Err("全局快捷键必须包含至少一个修饰键（Ctrl、Alt 或 Win）。".to_owned());
        }

        let shortcut = Self {
            ctrl,
            alt,
            shift,
            win,
            key,
            vk,
        };

        if shortcut.is_reserved_system_shortcut() {
            return Err(format!(
                "{} 是系统保留快捷键，请更换其他组合。",
                shortcut.canonical()
            ));
        }

        Ok(shortcut)
    }

    /// Canonical display & persistence representation (e.g. `"Ctrl+Alt+Space"`).
    pub(crate) fn canonical(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    fn is_reserved_system_shortcut(&self) -> bool {
        let key = self.key.as_str();
        // Alt+Tab, Alt+F4, Alt+Escape
        if self.alt && !self.ctrl && !self.win && matches!(key, "Tab" | "F4" | "Escape") {
            return true;
        }
        // Win+L (lock screen)
        if self.win && !self.ctrl && !self.alt && !self.shift && key == "L" {
            return true;
        }
        // Ctrl+Alt+Delete / Ctrl+Shift+Escape
        if self.ctrl && self.alt && !self.win && key == "Delete" {
            return true;
        }
        if self.ctrl && self.shift && !self.alt && !self.win && key == "Escape" {
            return true;
        }
        false
    }
}

fn parse_main_key(token: &str) -> Result<(String, u32), String> {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "space" | "spacebar" | " " => return Ok(("Space".to_owned(), 0x20)),
        "tab" => return Ok(("Tab".to_owned(), 0x09)),
        "esc" | "escape" => return Ok(("Escape".to_owned(), 0x1B)),
        "del" | "delete" => return Ok(("Delete".to_owned(), 0x2E)),
        "backquote" | "`" => return Ok(("`".to_owned(), 0xC0)),
        "minus" | "-" => return Ok(("-".to_owned(), 0xBD)),
        "equal" | "=" => return Ok(("=".to_owned(), 0xBB)),
        "slash" | "/" => return Ok(("/".to_owned(), 0xBF)),
        "semicolon" | ";" => return Ok((";".to_owned(), 0xBA)),
        "quote" | "'" => return Ok(("'".to_owned(), 0xDE)),
        "comma" | "," => return Ok((",".to_owned(), 0xBC)),
        "period" | "." => return Ok((".".to_owned(), 0xBE)),
        "bracketleft" | "[" => return Ok(("[".to_owned(), 0xDB)),
        "bracketright" | "]" => return Ok(("]".to_owned(), 0xDD)),
        _ => {}
    }

    if token.len() == 1 {
        let ch = token.chars().next().unwrap_or_default();
        if ch.is_ascii_alphabetic() {
            let upper = ch.to_ascii_uppercase();
            return Ok((upper.to_string(), upper as u32));
        }
        if ch.is_ascii_digit() {
            return Ok((ch.to_string(), ch as u32));
        }
    }

    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(num) = rest.parse::<u32>() {
            if (1..=12).contains(&num) {
                return Ok((format!("F{num}"), 0x70 + (num - 1)));
            }
        }
    }

    Err(format!(
        "不支持的快捷键主键「{token}」，请使用 Space、A–Z、0–9、F1–F12 或常用标点键。"
    ))
}

/// Load quick-search shell config; missing or corrupted files fall back to
/// defaults so startup is never blocked.
pub(crate) fn load_config(path: &Path) -> QuickSearchConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return QuickSearchConfig::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<QuickSearchConfig>(&raw) else {
        return QuickSearchConfig::default();
    };
    parsed.version = CONFIG_VERSION;
    match ParsedShortcut::parse(&parsed.shortcut) {
        Ok(valid) => parsed.shortcut = valid.canonical(),
        Err(_) => parsed.shortcut = DEFAULT_SHORTCUT.to_owned(),
    }
    parsed
}

/// Persist quick-search shell config atomically via a temporary file.
pub(crate) fn save_config(path: &Path, config: &QuickSearchConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("无法创建配置目录：{error}"))?;
    }
    let payload = serde_json::to_string_pretty(config)
        .map_err(|error| format!("无法序列化快捷搜索配置：{error}"))?;
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, payload).map_err(|error| format!("无法写入快捷搜索配置：{error}"))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&temp, path).map_err(|error| format!("无法保存快捷搜索配置：{error}"))?;
    Ok(())
}

#[cfg(windows)]
mod platform {
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
        MOD_SHIFT, MOD_WIN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY, WM_QUIT,
    };

    use super::ParsedShortcut;

    const WM_APP_REBIND: u32 = WM_APP + 1;
    const SLOT_A: i32 = 1;
    const SLOT_B: i32 = 2;

    struct RebindCommand {
        target: Option<ParsedShortcut>,
        reply: mpsc::Sender<Result<(), String>>,
    }

    pub(crate) struct HotkeyService {
        thread_id: u32,
        pending: Arc<Mutex<Option<RebindCommand>>>,
        join: Option<JoinHandle<()>>,
    }

    impl HotkeyService {
        pub(crate) fn spawn<F>(
            initial: Option<ParsedShortcut>,
            on_trigger: F,
        ) -> Result<(Self, Result<(), String>), String>
        where
            F: Fn() + Send + 'static,
        {
            let pending: Arc<Mutex<Option<RebindCommand>>> = Arc::new(Mutex::new(None));
            let pending_for_thread = Arc::clone(&pending);
            let (ready_tx, ready_rx) = mpsc::channel::<(u32, Result<(), String>)>();

            let join = thread::Builder::new()
                .name("iw-global-hotkey".to_owned())
                .spawn(move || {
                    let thread_id = unsafe { GetCurrentThreadId() };
                    // Ensure the thread message queue exists before exposing
                    // `thread_id` so `PostThreadMessageW` never races.
                    let mut prime_msg = MSG::default();
                    unsafe {
                        let _ = PeekMessageW(&mut prime_msg, None, 0, 0, PM_NOREMOVE);
                    }

                    let mut active_slot: Option<(i32, ParsedShortcut)> = None;
                    let initial_outcome = match initial {
                        Some(shortcut) => match register_slot(SLOT_A, &shortcut) {
                            Ok(()) => {
                                active_slot = Some((SLOT_A, shortcut));
                                Ok(())
                            }
                            Err(message) => Err(message),
                        },
                        None => Ok(()),
                    };

                    let _ = ready_tx.send((thread_id, initial_outcome));

                    let mut msg = MSG::default();
                    loop {
                        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                        if status.0 <= 0 {
                            break;
                        }
                        if msg.message == WM_HOTKEY {
                            on_trigger();
                        } else if msg.message == WM_APP_REBIND {
                            let command = pending_for_thread
                                .lock()
                                .ok()
                                .and_then(|mut guard| guard.take());
                            if let Some(cmd) = command {
                                let result = apply_rebind(&mut active_slot, cmd.target);
                                let _ = cmd.reply.send(result);
                            }
                        }
                    }

                    if let Some((slot, _)) = active_slot.take() {
                        unsafe {
                            let _ = UnregisterHotKey(None, slot);
                        }
                    }
                })
                .map_err(|error| format!("无法启动全局快捷键监听线程：{error}"))?;

            let (thread_id, initial_outcome) = ready_rx
                .recv()
                .map_err(|_| "全局快捷键监听线程意外中止。".to_owned())?;

            Ok((
                Self {
                    thread_id,
                    pending,
                    join: Some(join),
                },
                initial_outcome,
            ))
        }

        pub(crate) fn rebind(&self, target: Option<ParsedShortcut>) -> Result<(), String> {
            let (reply_tx, reply_rx) = mpsc::channel();
            {
                let mut guard = self
                    .pending
                    .lock()
                    .map_err(|_| "快捷键状态锁异常。".to_owned())?;
                *guard = Some(RebindCommand {
                    target,
                    reply: reply_tx,
                });
            }
            unsafe {
                PostThreadMessageW(self.thread_id, WM_APP_REBIND, WPARAM(0), LPARAM(0))
                    .map_err(|error| format!("无法向快捷键线程发送更新指令：{error}"))?;
            }
            reply_rx
                .recv()
                .map_err(|_| "全局快捷键更新未收到响应。".to_owned())?
        }

        pub(crate) fn shutdown(&mut self) {
            if let Some(handle) = self.join.take() {
                unsafe {
                    let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
                let _ = handle.join();
            }
        }
    }

    impl Drop for HotkeyService {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    fn apply_rebind(
        active_slot: &mut Option<(i32, ParsedShortcut)>,
        target: Option<ParsedShortcut>,
    ) -> Result<(), String> {
        match target {
            None => {
                if let Some((slot, _)) = active_slot.take() {
                    unsafe {
                        let _ = UnregisterHotKey(None, slot);
                    }
                }
                Ok(())
            }
            Some(next) => {
                if let Some((_, current)) = active_slot.as_ref() {
                    if *current == next {
                        return Ok(());
                    }
                }
                let next_slot = match active_slot {
                    Some((SLOT_A, _)) => SLOT_B,
                    _ => SLOT_A,
                };
                register_slot(next_slot, &next)?;
                if let Some((old_slot, _)) = active_slot.replace((next_slot, next)) {
                    unsafe {
                        let _ = UnregisterHotKey(None, old_slot);
                    }
                }
                Ok(())
            }
        }
    }

    fn register_slot(slot: i32, shortcut: &ParsedShortcut) -> Result<(), String> {
        let mut mods = MOD_NOREPEAT;
        if shortcut.ctrl {
            mods |= MOD_CONTROL;
        }
        if shortcut.alt {
            mods |= MOD_ALT;
        }
        if shortcut.shift {
            mods |= MOD_SHIFT;
        }
        if shortcut.win {
            mods |= MOD_WIN;
        }
        let mods: HOT_KEY_MODIFIERS = mods;
        unsafe { RegisterHotKey(None, slot, mods, shortcut.vk) }.map_err(|error| {
            if error.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() {
                format!(
                    "快捷键 {} 已被其他应用占用，请在设置中更换其他组合。",
                    shortcut.canonical()
                )
            } else {
                format!("无法注册全局快捷键 {}：{error}", shortcut.canonical())
            }
        })
    }
}

#[cfg(not(windows))]
mod platform {
    use super::ParsedShortcut;

    pub(crate) struct HotkeyService;

    impl HotkeyService {
        pub(crate) fn spawn<F>(
            initial: Option<ParsedShortcut>,
            _on_trigger: F,
        ) -> Result<(Self, Result<(), String>), String>
        where
            F: Fn() + Send + 'static,
        {
            let outcome = if initial.is_some() {
                Err("当前平台暂不支持系统级全局快捷键。".to_owned())
            } else {
                Ok(())
            };
            Ok((Self, outcome))
        }

        pub(crate) fn rebind(&self, target: Option<ParsedShortcut>) -> Result<(), String> {
            if target.is_some() {
                Err("当前平台暂不支持系统级全局快捷键。".to_owned())
            } else {
                Ok(())
            }
        }

        pub(crate) fn shutdown(&mut self) {}
    }
}

pub(crate) use platform::HotkeyService;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn parses_canonical_and_aliased_shortcuts() {
        let alt_space = ParsedShortcut::parse("alt + space").expect("parse Alt+Space");
        assert!(alt_space.alt && !alt_space.ctrl && !alt_space.shift && !alt_space.win);
        assert_eq!(alt_space.vk, 0x20);
        assert_eq!(alt_space.canonical(), "Alt+Space");

        let combo = ParsedShortcut::parse("shift + option + control + k").expect("parse combo");
        assert_eq!(combo.canonical(), "Ctrl+Alt+Shift+K");
        assert_eq!(combo.vk, 'K' as u32);

        let fn_key = ParsedShortcut::parse("Ctrl+Alt+f9").expect("parse F9");
        assert_eq!(fn_key.canonical(), "Ctrl+Alt+F9");
        assert_eq!(fn_key.vk, 0x78);

        let punct = ParsedShortcut::parse("Alt+Backquote").expect("parse backquote");
        assert_eq!(punct.canonical(), "Alt+`");
        assert_eq!(punct.vk, 0xC0);
    }

    #[test]
    fn rejects_invalid_bare_shift_only_and_reserved_shortcuts() {
        assert!(ParsedShortcut::parse("").is_err());
        assert!(ParsedShortcut::parse("Space").is_err());
        assert!(ParsedShortcut::parse("Shift+K").is_err());
        assert!(ParsedShortcut::parse("Shift+Space").is_err());
        assert!(ParsedShortcut::parse("Alt+Alt+Space").is_err());
        assert!(ParsedShortcut::parse("Ctrl+A+B").is_err());
        assert!(ParsedShortcut::parse("Alt+F4").is_err());
        assert!(ParsedShortcut::parse("Alt+Tab").is_err());
        assert!(ParsedShortcut::parse("Win+L").is_err());
        assert!(ParsedShortcut::parse("Ctrl+Alt+Delete").is_err());
        assert!(ParsedShortcut::parse("Ctrl+Shift+Escape").is_err());
    }

    #[test]
    fn config_roundtrip_and_corrupt_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "iw-quick-search-config-test-{}",
            std::process::id()
        ));
        let path: PathBuf = dir.join(CONFIG_FILE_NAME);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(load_config(&path), QuickSearchConfig::default());

        let saved = QuickSearchConfig {
            version: CONFIG_VERSION,
            enabled: true,
            shortcut: "Ctrl+Alt+Space".to_owned(),
            hide_on_blur: false,
        };
        save_config(&path, &saved).expect("save config");
        assert_eq!(load_config(&path), saved);

        fs::write(&path, "{ invalid json").expect("write corrupt json");
        assert_eq!(load_config(&path), QuickSearchConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }
}
