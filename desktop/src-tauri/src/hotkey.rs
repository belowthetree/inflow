//! Global hotkey parsing, validation, persistence, and native Windows/macOS
//! global hotkey management.
//!
//! The shortcut is a pure desktop shell preference stored under Tauri's
//! `app_config_dir()/quick-search.json` so Rust can register it in `setup()`
//! before any WebView loads, without adding UI shell preferences to `inflow-core`.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use inflow_core::IwError;
use serde::{Deserialize, Serialize};

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const DEFAULT_SHORTCUT: &str = "Alt+Space";
pub(crate) const CONFIG_FILE_NAME: &str = "quick-search.json";

/// Logical global hotkey slots sharing the desktop shell listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HotkeySlot {
    QuickSearch,
    SelectionCapture,
}

impl HotkeySlot {
    pub(crate) const COUNT: usize = 2;

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::QuickSearch => 0,
            Self::SelectionCapture => 1,
        }
    }

    pub(crate) const fn id_pair(self) -> (u32, u32) {
        match self {
            Self::QuickSearch => (1, 2),
            Self::SelectionCapture => (3, 4),
        }
    }

    pub(crate) const fn from_id(id: u32) -> Option<Self> {
        match id {
            1 | 2 => Some(Self::QuickSearch),
            3 | 4 => Some(Self::SelectionCapture),
            _ => None,
        }
    }
}

/// Structured global hotkey parsing and registration error carrying a stable
/// `details.reason` and safe, non-sensitive parameters for frontend localization.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum HotkeyError {
    Empty,
    Incomplete,
    DuplicateModifier(&'static str),
    MultipleKeys,
    MissingKey,
    ShiftOnly,
    MissingModifier,
    UnsupportedKey { key: String, message: String },
    Reserved(String),
    Conflict(String),
    InUse { shortcut: String, message: String },
    RegisterFailed { shortcut: String, message: String },
    Unsupported,
    ServiceStopped,
    Internal(String),
}

impl HotkeyError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Empty => "快捷键不能为空。".to_owned(),
            Self::Incomplete => "快捷键格式不完整，请不要包含空白键位。".to_owned(),
            Self::DuplicateModifier(modifier) => format!("快捷键中重复包含了 {modifier}。"),
            Self::MultipleKeys => "快捷键只能包含一个主键。".to_owned(),
            Self::MissingKey => "快捷键必须包含一个主键（如 Space、K、F1）。".to_owned(),
            Self::ShiftOnly => {
                "不能仅使用 Shift 作为修饰键，请配合 Ctrl、Alt 或 Win 组合。".to_owned()
            }
            Self::MissingModifier => {
                "全局快捷键必须包含至少一个修饰键（Ctrl、Alt 或 Win）。".to_owned()
            }
            Self::UnsupportedKey { message, .. }
            | Self::InUse { message, .. }
            | Self::RegisterFailed { message, .. }
            | Self::Internal(message) => message,
            Self::Reserved(shortcut) => format!("{shortcut} 是系统保留快捷键，请更换其他组合。"),
            Self::Conflict(shortcut) => {
                format!("快捷键 {shortcut} 与应用内其他全局快捷键冲突，请更换其他组合。")
            }
            Self::Unsupported => "当前平台暂不支持系统级全局快捷键。".to_owned(),
            Self::ServiceStopped => "全局快捷键服务已停止。".to_owned(),
        }
    }

    pub(crate) fn into_validation_error(self, field: &str) -> IwError {
        match self {
            Self::Empty => IwError::validation(field, Self::Empty.into_message())
                .with_detail("reason", "hotkey_empty"),
            Self::Incomplete => IwError::validation(field, Self::Incomplete.into_message())
                .with_detail("reason", "hotkey_incomplete"),
            Self::DuplicateModifier(modifier) => {
                IwError::validation(field, Self::DuplicateModifier(modifier).into_message())
                    .with_detail("reason", "hotkey_duplicate_modifier")
                    .with_detail("modifier", modifier)
            }
            Self::MultipleKeys => IwError::validation(field, Self::MultipleKeys.into_message())
                .with_detail("reason", "hotkey_multiple_keys"),
            Self::MissingKey => IwError::validation(field, Self::MissingKey.into_message())
                .with_detail("reason", "hotkey_missing_key"),
            Self::ShiftOnly => IwError::validation(field, Self::ShiftOnly.into_message())
                .with_detail("reason", "hotkey_shift_only"),
            Self::MissingModifier => {
                IwError::validation(field, Self::MissingModifier.into_message())
                    .with_detail("reason", "hotkey_missing_modifier")
            }
            Self::UnsupportedKey { key, message } => IwError::validation(field, message)
                .with_detail("reason", "hotkey_unsupported_key")
                .with_detail("key", key),
            Self::Reserved(shortcut) => {
                let message = Self::Reserved(shortcut.clone()).into_message();
                IwError::validation(field, message)
                    .with_detail("reason", "hotkey_reserved")
                    .with_detail("shortcut", shortcut)
            }
            Self::Conflict(shortcut) => {
                let message = Self::Conflict(shortcut.clone()).into_message();
                IwError::validation(field, message)
                    .with_detail("reason", "hotkey_conflict")
                    .with_detail("shortcut", shortcut)
            }
            Self::InUse { shortcut, message } => IwError::validation(field, message)
                .with_detail("reason", "hotkey_in_use")
                .with_detail("shortcut", shortcut),
            Self::RegisterFailed { shortcut, message } => IwError::validation(field, message)
                .with_detail("reason", "hotkey_register_failed")
                .with_detail("shortcut", shortcut),
            Self::Unsupported => IwError::validation(field, Self::Unsupported.into_message())
                .with_detail("reason", "hotkey_unsupported"),
            Self::ServiceStopped => IwError::validation(field, Self::ServiceStopped.into_message())
                .with_detail("reason", "hotkey_service_stopped"),
            Self::Internal(message) => {
                IwError::validation(field, message).with_detail("reason", "hotkey_service_error")
            }
        }
    }
}

#[allow(dead_code)]
fn check_slot_conflict_detailed(
    slots: &[Option<ParsedShortcut>; HotkeySlot::COUNT],
    slot: HotkeySlot,
    candidate: &ParsedShortcut,
) -> Result<(), HotkeyError> {
    for (idx, existing) in slots.iter().enumerate() {
        if idx != slot.index() {
            if let Some(other) = existing.as_ref() {
                if other == candidate {
                    return Err(HotkeyError::Conflict(candidate.canonical()));
                }
            }
        }
    }
    Ok(())
}

/// Checks whether `candidate` collides with any *other* active hotkey slot.
#[allow(dead_code)]
pub(crate) fn check_slot_conflict(
    slots: &[Option<ParsedShortcut>; HotkeySlot::COUNT],
    slot: HotkeySlot,
    candidate: &ParsedShortcut,
) -> Result<(), String> {
    check_slot_conflict_detailed(slots, slot, candidate).map_err(HotkeyError::into_message)
}

/// Shared Tauri-managed owner for the single OS global hotkey listener.
pub(crate) struct SharedHotkeyService(pub(crate) Option<Arc<HotkeyService>>);

impl SharedHotkeyService {
    pub(crate) fn shutdown(&self) {
        if let Some(svc) = self.0.as_ref() {
            svc.shutdown();
        }
    }
}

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
    /// Parse and validate a user-supplied shortcut expression, returning a
    /// structured [`IwError`] carrying `details.reason` and safe parameters.
    pub(crate) fn parse_iw(raw: &str, field: &str) -> Result<Self, IwError> {
        Self::parse_detailed(raw).map_err(|err| err.into_validation_error(field))
    }

    /// Parse and validate a user-supplied shortcut expression such as
    /// `"Alt+Space"`, `"Ctrl+Alt+K"`, or `"Ctrl+Shift+Space"`.
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        Self::parse_detailed(raw).map_err(HotkeyError::into_message)
    }

    fn parse_detailed(raw: &str) -> Result<Self, HotkeyError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(HotkeyError::Empty);
        }

        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut main_key: Option<(String, u32)> = None;

        for token in trimmed.split('+') {
            let part = token.trim();
            if part.is_empty() {
                return Err(HotkeyError::Incomplete);
            }
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" => {
                    if ctrl {
                        return Err(HotkeyError::DuplicateModifier("Ctrl"));
                    }
                    ctrl = true;
                }
                "alt" | "option" => {
                    if alt {
                        return Err(HotkeyError::DuplicateModifier("Alt"));
                    }
                    alt = true;
                }
                "shift" => {
                    if shift {
                        return Err(HotkeyError::DuplicateModifier("Shift"));
                    }
                    shift = true;
                }
                "win" | "super" | "meta" | "cmd" | "command" => {
                    if win {
                        return Err(HotkeyError::DuplicateModifier("Win"));
                    }
                    win = true;
                }
                _ => {
                    if main_key.is_some() {
                        return Err(HotkeyError::MultipleKeys);
                    }
                    let parsed = parse_main_key(part)?;
                    main_key = Some(parsed);
                }
            }
        }

        let (key, vk) = main_key.ok_or(HotkeyError::MissingKey)?;

        let has_primary_modifier = ctrl || alt || win;
        if !has_primary_modifier {
            if shift {
                return Err(HotkeyError::ShiftOnly);
            }
            return Err(HotkeyError::MissingModifier);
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
            return Err(HotkeyError::Reserved(shortcut.canonical()));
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
        #[cfg(target_os = "macos")]
        {
            // Cmd+Q, Cmd+W, Cmd+H, Cmd+M, Cmd+Tab, Cmd+Space (Spotlight)
            if self.win
                && !self.ctrl
                && !self.alt
                && !self.shift
                && matches!(key, "Q" | "W" | "H" | "M" | "Tab" | "Space")
            {
                return true;
            }
            // Cmd+Option+Escape (Force Quit)
            if self.win && self.alt && !self.ctrl && !self.shift && key == "Escape" {
                return true;
            }
        }
        false
    }
}

fn parse_main_key(token: &str) -> Result<(String, u32), HotkeyError> {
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

    Err(HotkeyError::UnsupportedKey {
        key: token.to_owned(),
        message: format!(
            "不支持的快捷键主键「{token}」，请使用 Space、A–Z、0–9、F1–F12 或常用标点键。"
        ),
    })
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
    use std::collections::VecDeque;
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

    use super::{check_slot_conflict_detailed, HotkeyError, HotkeySlot, ParsedShortcut};

    const WM_APP_REBIND: u32 = WM_APP + 1;

    struct RebindCommand {
        slot: HotkeySlot,
        target: Option<ParsedShortcut>,
        reply: mpsc::Sender<Result<(), HotkeyError>>,
    }

    pub(crate) struct HotkeyService {
        thread_id: u32,
        pending: Arc<Mutex<VecDeque<RebindCommand>>>,
        join: Mutex<Option<JoinHandle<()>>>,
    }

    impl HotkeyService {
        pub(crate) fn spawn<F, M>(_run_main: M, on_trigger: F) -> Result<Self, String>
        where
            F: Fn(HotkeySlot) + Send + 'static,
            M: Fn(Box<dyn FnOnce() + Send>) -> Result<(), String> + Send + Sync + 'static,
        {
            let pending: Arc<Mutex<VecDeque<RebindCommand>>> =
                Arc::new(Mutex::new(VecDeque::new()));
            let pending_for_thread = Arc::clone(&pending);
            let (ready_tx, ready_rx) = mpsc::channel::<u32>();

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

                    let mut active_slots: [Option<(i32, ParsedShortcut)>; HotkeySlot::COUNT] =
                        [None, None];
                    let _ = ready_tx.send(thread_id);

                    let mut msg = MSG::default();
                    loop {
                        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                        if status.0 <= 0 {
                            break;
                        }
                        if msg.message == WM_HOTKEY {
                            let raw_id = msg.wParam.0 as u32;
                            if let Some(slot) = HotkeySlot::from_id(raw_id) {
                                let matches_active = active_slots[slot.index()]
                                    .as_ref()
                                    .is_some_and(|(id, _)| *id == raw_id as i32);
                                if matches_active {
                                    on_trigger(slot);
                                }
                            }
                        } else if msg.message == WM_APP_REBIND {
                            loop {
                                let command = pending_for_thread
                                    .lock()
                                    .ok()
                                    .and_then(|mut guard| guard.pop_front());
                                let Some(cmd) = command else {
                                    break;
                                };
                                let result = apply_rebind(&mut active_slots, cmd.slot, cmd.target);
                                let _ = cmd.reply.send(result);
                            }
                        }
                    }

                    for entry in &mut active_slots {
                        if let Some((slot_id, _)) = entry.take() {
                            unsafe {
                                let _ = UnregisterHotKey(None, slot_id);
                            }
                        }
                    }
                })
                .map_err(|error| format!("无法启动全局快捷键监听线程：{error}"))?;

            let thread_id = ready_rx
                .recv()
                .map_err(|_| "全局快捷键监听线程意外中止。".to_owned())?;

            Ok(Self {
                thread_id,
                pending,
                join: Mutex::new(Some(join)),
            })
        }

        pub(crate) fn rebind(
            &self,
            slot: HotkeySlot,
            target: Option<ParsedShortcut>,
        ) -> Result<(), String> {
            self.rebind_detailed(slot, target)
                .map_err(HotkeyError::into_message)
        }

        pub(crate) fn rebind_detailed(
            &self,
            slot: HotkeySlot,
            target: Option<ParsedShortcut>,
        ) -> Result<(), HotkeyError> {
            let (reply_tx, reply_rx) = mpsc::channel();
            {
                let join_guard = self
                    .join
                    .lock()
                    .map_err(|_| HotkeyError::Internal("快捷键线程锁异常。".to_owned()))?;
                if join_guard.is_none() {
                    return Err(HotkeyError::ServiceStopped);
                }
                {
                    let mut guard = self
                        .pending
                        .lock()
                        .map_err(|_| HotkeyError::Internal("快捷键状态锁异常。".to_owned()))?;
                    guard.push_back(RebindCommand {
                        slot,
                        target,
                        reply: reply_tx,
                    });
                }
                unsafe {
                    PostThreadMessageW(self.thread_id, WM_APP_REBIND, WPARAM(0), LPARAM(0))
                        .map_err(|error| {
                            HotkeyError::Internal(format!("无法向快捷键线程发送更新指令：{error}"))
                        })?;
                }
            }
            reply_rx
                .recv()
                .map_err(|_| HotkeyError::Internal("全局快捷键更新未收到响应。".to_owned()))?
        }

        pub(crate) fn shutdown(&self) {
            let handle = self.join.lock().ok().and_then(|mut guard| guard.take());
            if let Some(handle) = handle {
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
        active_slots: &mut [Option<(i32, ParsedShortcut)>; HotkeySlot::COUNT],
        slot: HotkeySlot,
        target: Option<ParsedShortcut>,
    ) -> Result<(), HotkeyError> {
        let idx = slot.index();
        match target {
            None => {
                if let Some((old_id, _)) = active_slots[idx].take() {
                    unsafe {
                        let _ = UnregisterHotKey(None, old_id);
                    }
                }
                Ok(())
            }
            Some(next) => {
                if let Some((_, current)) = active_slots[idx].as_ref() {
                    if *current == next {
                        return Ok(());
                    }
                }
                let current_shortcuts: [Option<ParsedShortcut>; HotkeySlot::COUNT] = [
                    active_slots[0].as_ref().map(|(_, s)| s.clone()),
                    active_slots[1].as_ref().map(|(_, s)| s.clone()),
                ];
                check_slot_conflict_detailed(&current_shortcuts, slot, &next)?;

                let (id_a, id_b) = slot.id_pair();
                let id_a = id_a as i32;
                let id_b = id_b as i32;
                let next_id = match active_slots[idx].as_ref() {
                    Some((current_id, _)) if *current_id == id_a => id_b,
                    _ => id_a,
                };
                register_slot(next_id, &next)?;
                if let Some((old_id, _)) = active_slots[idx].replace((next_id, next)) {
                    unsafe {
                        let _ = UnregisterHotKey(None, old_id);
                    }
                }
                Ok(())
            }
        }
    }

    fn register_slot(slot_id: i32, shortcut: &ParsedShortcut) -> Result<(), HotkeyError> {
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
        unsafe { RegisterHotKey(None, slot_id, mods, shortcut.vk) }.map_err(|error| {
            let canonical = shortcut.canonical();
            if error.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() {
                HotkeyError::InUse {
                    message: format!(
                        "快捷键 {canonical} 已被其他应用占用，请在设置中更换其他组合。"
                    ),
                    shortcut: canonical,
                }
            } else {
                HotkeyError::RegisterFailed {
                    message: format!("无法注册全局快捷键 {canonical}：{error}"),
                    shortcut: canonical,
                }
            }
        })
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_keycode(key: &str) -> Option<u32> {
    match key {
        "A" => Some(0x00),
        "S" => Some(0x01),
        "D" => Some(0x02),
        "F" => Some(0x03),
        "H" => Some(0x04),
        "G" => Some(0x05),
        "Z" => Some(0x06),
        "X" => Some(0x07),
        "C" => Some(0x08),
        "V" => Some(0x09),
        "B" => Some(0x0B),
        "Q" => Some(0x0C),
        "W" => Some(0x0D),
        "E" => Some(0x0E),
        "R" => Some(0x0F),
        "Y" => Some(0x10),
        "T" => Some(0x11),
        "1" => Some(0x12),
        "2" => Some(0x13),
        "3" => Some(0x14),
        "4" => Some(0x15),
        "6" => Some(0x16),
        "5" => Some(0x17),
        "=" => Some(0x18),
        "9" => Some(0x19),
        "7" => Some(0x1A),
        "-" => Some(0x1B),
        "8" => Some(0x1C),
        "0" => Some(0x1D),
        "]" => Some(0x1E),
        "O" => Some(0x1F),
        "U" => Some(0x20),
        "[" => Some(0x21),
        "I" => Some(0x22),
        "P" => Some(0x23),
        "L" => Some(0x25),
        "J" => Some(0x26),
        "'" => Some(0x27),
        "K" => Some(0x28),
        ";" => Some(0x29),
        "," => Some(0x2B),
        "/" => Some(0x2C),
        "N" => Some(0x2D),
        "M" => Some(0x2E),
        "." => Some(0x2F),
        "Tab" => Some(0x30),
        "Space" => Some(0x31),
        "`" => Some(0x32),
        "Escape" => Some(0x35),
        "Delete" => Some(0x75),
        "F1" => Some(0x7A),
        "F2" => Some(0x78),
        "F3" => Some(0x63),
        "F4" => Some(0x76),
        "F5" => Some(0x60),
        "F6" => Some(0x61),
        "F7" => Some(0x62),
        "F8" => Some(0x64),
        "F9" => Some(0x65),
        "F10" => Some(0x6D),
        "F11" => Some(0x67),
        "F12" => Some(0x6F),
        _ => None,
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_modifiers(shortcut: &ParsedShortcut) -> u32 {
    const CMD_KEY: u32 = 1 << 8;
    const SHIFT_KEY: u32 = 1 << 9;
    const OPTION_KEY: u32 = 1 << 11;
    const CONTROL_KEY: u32 = 1 << 12;

    let mut mods = 0u32;
    if shortcut.ctrl {
        mods |= CONTROL_KEY;
    }
    if shortcut.alt {
        mods |= OPTION_KEY;
    }
    if shortcut.shift {
        mods |= SHIFT_KEY;
    }
    if shortcut.win {
        mods |= CMD_KEY;
    }
    mods
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    use objc2::MainThreadMarker;

    use super::{
        check_slot_conflict_detailed, macos_keycode, macos_modifiers, HotkeyError, HotkeySlot,
        ParsedShortcut,
    };

    type OSStatus = i32;
    type EventRef = *mut c_void;
    type EventTargetRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHandlerCallRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;
    type EventHandlerProcPtr =
        Option<unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus>;
    type MainThreadRunner =
        Arc<dyn Fn(Box<dyn FnOnce() + Send>) -> Result<(), String> + Send + Sync>;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    const HOTKEY_SIGNATURE: u32 = u32::from_be_bytes(*b"INFL");

    const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
    const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
    const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
    const K_EVENT_HOT_KEY_EXCLUSIVE: u32 = 1 << 0;
    const EVENT_NOT_HANDLED_ERR: OSStatus = -9874;
    const EVENT_HOT_KEY_EXISTS_ERR: OSStatus = -9878;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: EventHandlerProcPtr,
            in_num_types: usize,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> OSStatus;
        fn RemoveEventHandler(in_handler_ref: EventHandlerRef) -> OSStatus;
        fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> OSStatus;
        fn UnregisterEventHotKey(in_hot_key: EventHotKeyRef) -> OSStatus;
        fn GetEventParameter(
            in_event: EventRef,
            in_name: u32,
            in_desired_type: u32,
            out_actual_type: *mut u32,
            in_buffer_size: usize,
            out_actual_size: *mut usize,
            out_data: *mut c_void,
        ) -> OSStatus;
    }

    struct TriggerBox {
        active_slot_ids: Arc<[AtomicU32; HotkeySlot::COUNT]>,
        callback: Box<dyn Fn(HotkeySlot) + Send + 'static>,
    }

    struct CarbonHotkeyState {
        handler_ref: EventHandlerRef,
        active_slots: [Option<(u32, ParsedShortcut, EventHotKeyRef)>; HotkeySlot::COUNT],
        trigger_ptr: *mut TriggerBox,
        active_slot_ids: Arc<[AtomicU32; HotkeySlot::COUNT]>,
    }

    // SAFETY: Every Carbon call against `CarbonHotkeyState` is dispatched onto the
    // macOS main thread via `run_on_main_sync`.
    unsafe impl Send for CarbonHotkeyState {}

    pub(crate) struct HotkeyService {
        run_main: MainThreadRunner,
        state: Arc<Mutex<Option<CarbonHotkeyState>>>,
    }

    fn run_on_main_sync<T: Send + 'static>(
        run_main: &MainThreadRunner,
        op: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        if MainThreadMarker::new().is_some() {
            return Ok(op());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        run_main(Box::new(move || {
            let _ = tx.send(op());
        }))?;
        rx.recv()
            .map_err(|_| "主线程调度全局快捷键操作未收到响应。".to_owned())
    }

    extern "C" fn hotkey_event_handler(
        _call_ref: EventHandlerCallRef,
        event: EventRef,
        user_data: *mut c_void,
    ) -> OSStatus {
        if event.is_null() || user_data.is_null() {
            return EVENT_NOT_HANDLED_ERR;
        }
        let mut hotkey_id = EventHotKeyID {
            signature: 0,
            id: 0,
        };
        let status = unsafe {
            GetEventParameter(
                event,
                K_EVENT_PARAM_DIRECT_OBJECT,
                TYPE_EVENT_HOT_KEY_ID,
                ptr::null_mut(),
                std::mem::size_of::<EventHotKeyID>(),
                ptr::null_mut(),
                (&raw mut hotkey_id).cast(),
            )
        };
        if status != 0 || hotkey_id.signature != HOTKEY_SIGNATURE {
            return EVENT_NOT_HANDLED_ERR;
        }

        let Some(slot) = HotkeySlot::from_id(hotkey_id.id) else {
            return EVENT_NOT_HANDLED_ERR;
        };

        let trigger = unsafe { &*user_data.cast::<TriggerBox>() };
        let expected_id = trigger.active_slot_ids[slot.index()].load(Ordering::Acquire);
        if expected_id == 0 || hotkey_id.id != expected_id {
            return EVENT_NOT_HANDLED_ERR;
        }

        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (trigger.callback)(slot);
        }));
        0
    }

    fn register_slot(
        slot_id: u32,
        shortcut: &ParsedShortcut,
    ) -> Result<EventHotKeyRef, HotkeyError> {
        let keycode = macos_keycode(&shortcut.key).ok_or_else(|| HotkeyError::UnsupportedKey {
            key: shortcut.key.clone(),
            message: format!("当前不支持在 macOS 上绑定键位 {}。", shortcut.key),
        })?;
        let mods = macos_modifiers(shortcut);

        let mut out_ref: EventHotKeyRef = ptr::null_mut();
        let status = unsafe {
            RegisterEventHotKey(
                keycode,
                mods,
                EventHotKeyID {
                    signature: HOTKEY_SIGNATURE,
                    id: slot_id,
                },
                GetApplicationEventTarget(),
                K_EVENT_HOT_KEY_EXCLUSIVE,
                &mut out_ref,
            )
        };
        if status != 0 || out_ref.is_null() {
            let canonical = shortcut.canonical();
            if status == EVENT_HOT_KEY_EXISTS_ERR {
                return Err(HotkeyError::InUse {
                    message: format!(
                        "快捷键 {canonical} 已被系统或其他应用占用，请在设置中更换其他组合。"
                    ),
                    shortcut: canonical,
                });
            }
            return Err(HotkeyError::RegisterFailed {
                message: format!("无法注册全局快捷键 {canonical}（OSStatus {status}）。"),
                shortcut: canonical,
            });
        }
        Ok(out_ref)
    }

    fn apply_rebind(
        state: &mut CarbonHotkeyState,
        slot: HotkeySlot,
        target: Option<ParsedShortcut>,
    ) -> Result<(), HotkeyError> {
        let idx = slot.index();
        match target {
            None => {
                state.active_slot_ids[idx].store(0, Ordering::Release);
                if let Some((_, _, old_ref)) = state.active_slots[idx].take() {
                    unsafe {
                        let _ = UnregisterEventHotKey(old_ref);
                    }
                }
                Ok(())
            }
            Some(next) => {
                if let Some((_, current, _)) = state.active_slots[idx].as_ref() {
                    if *current == next {
                        return Ok(());
                    }
                }
                let current_shortcuts: [Option<ParsedShortcut>; HotkeySlot::COUNT] = [
                    state.active_slots[0].as_ref().map(|(_, s, _)| s.clone()),
                    state.active_slots[1].as_ref().map(|(_, s, _)| s.clone()),
                ];
                check_slot_conflict_detailed(&current_shortcuts, slot, &next)?;

                let (id_a, id_b) = slot.id_pair();
                let next_id = match state.active_slots[idx].as_ref() {
                    Some((current_id, _, _)) if *current_id == id_a => id_b,
                    _ => id_a,
                };
                let new_ref = register_slot(next_id, &next)?;
                state.active_slot_ids[idx].store(next_id, Ordering::Release);
                if let Some((_, _, old_ref)) =
                    state.active_slots[idx].replace((next_id, next, new_ref))
                {
                    unsafe {
                        let _ = UnregisterEventHotKey(old_ref);
                    }
                }
                Ok(())
            }
        }
    }

    impl HotkeyService {
        pub(crate) fn spawn<F, M>(run_main: M, on_trigger: F) -> Result<Self, String>
        where
            F: Fn(HotkeySlot) + Send + 'static,
            M: Fn(Box<dyn FnOnce() + Send>) -> Result<(), String> + Send + Sync + 'static,
        {
            let runner: MainThreadRunner = Arc::new(run_main);
            let state =
                run_on_main_sync(&runner, move || -> Result<CarbonHotkeyState, String> {
                    let active_slot_ids = Arc::new([AtomicU32::new(0), AtomicU32::new(0)]);
                    let trigger_ptr = Box::into_raw(Box::new(TriggerBox {
                        active_slot_ids: Arc::clone(&active_slot_ids),
                        callback: Box::new(on_trigger),
                    }));

                    let event_types = [EventTypeSpec {
                        event_class: K_EVENT_CLASS_KEYBOARD,
                        event_kind: K_EVENT_HOT_KEY_PRESSED,
                    }];
                    let mut handler_ref: EventHandlerRef = ptr::null_mut();
                    let install_status = unsafe {
                        InstallEventHandler(
                            GetApplicationEventTarget(),
                            Some(hotkey_event_handler),
                            event_types.len(),
                            event_types.as_ptr(),
                            trigger_ptr.cast(),
                            &mut handler_ref,
                        )
                    };
                    if install_status != 0 || handler_ref.is_null() {
                        unsafe {
                            drop(Box::from_raw(trigger_ptr));
                        }
                        return Err(format!(
                            "无法安装 macOS 全局快捷键事件处理器（OSStatus {install_status}）。"
                        ));
                    }

                    Ok(CarbonHotkeyState {
                        handler_ref,
                        active_slots: [None, None],
                        trigger_ptr,
                        active_slot_ids,
                    })
                })??;

            Ok(Self {
                run_main: runner,
                state: Arc::new(Mutex::new(Some(state))),
            })
        }

        pub(crate) fn rebind(
            &self,
            slot: HotkeySlot,
            target: Option<ParsedShortcut>,
        ) -> Result<(), String> {
            self.rebind_detailed(slot, target)
                .map_err(HotkeyError::into_message)
        }

        pub(crate) fn rebind_detailed(
            &self,
            slot: HotkeySlot,
            target: Option<ParsedShortcut>,
        ) -> Result<(), HotkeyError> {
            let state = Arc::clone(&self.state);
            run_on_main_sync(&self.run_main, move || {
                let mut guard = state
                    .lock()
                    .map_err(|_| HotkeyError::Internal("快捷键状态锁异常。".to_owned()))?;
                let Some(inner) = guard.as_mut() else {
                    return Err(HotkeyError::ServiceStopped);
                };
                apply_rebind(inner, slot, target)
            })
            .map_err(HotkeyError::Internal)?
        }

        pub(crate) fn shutdown(&self) {
            let state = Arc::clone(&self.state);
            let _ = run_on_main_sync(&self.run_main, move || {
                let taken = state.lock().ok().and_then(|mut guard| guard.take());
                if let Some(mut inner) = taken {
                    for slot_id in inner.active_slot_ids.iter() {
                        slot_id.store(0, Ordering::Release);
                    }
                    for slot in &mut inner.active_slots {
                        if let Some((_, _, hk_ref)) = slot.take() {
                            unsafe {
                                let _ = UnregisterEventHotKey(hk_ref);
                            }
                        }
                    }
                    if !inner.handler_ref.is_null() {
                        unsafe {
                            let _ = RemoveEventHandler(inner.handler_ref);
                        }
                    }
                    if !inner.trigger_ptr.is_null() {
                        unsafe {
                            drop(Box::from_raw(inner.trigger_ptr));
                        }
                    }
                }
            });
        }
    }

    impl Drop for HotkeyService {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::{HotkeyError, HotkeySlot, ParsedShortcut};

    pub(crate) struct HotkeyService;

    impl HotkeyService {
        pub(crate) fn spawn<F, M>(_run_main: M, _on_trigger: F) -> Result<Self, String>
        where
            F: Fn(HotkeySlot) + Send + 'static,
            M: Fn(Box<dyn FnOnce() + Send>) -> Result<(), String> + Send + Sync + 'static,
        {
            Ok(Self)
        }

        pub(crate) fn rebind(
            &self,
            slot: HotkeySlot,
            target: Option<ParsedShortcut>,
        ) -> Result<(), String> {
            self.rebind_detailed(slot, target)
                .map_err(HotkeyError::into_message)
        }

        pub(crate) fn rebind_detailed(
            &self,
            _slot: HotkeySlot,
            target: Option<ParsedShortcut>,
        ) -> Result<(), HotkeyError> {
            if target.is_some() {
                Err(HotkeyError::Unsupported)
            } else {
                Ok(())
            }
        }

        pub(crate) fn shutdown(&self) {}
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

    #[test]
    fn macos_keycode_covers_supported_keys() {
        assert_eq!(macos_keycode("Space"), Some(0x31));
        assert_eq!(macos_keycode("Tab"), Some(0x30));
        assert_eq!(macos_keycode("Escape"), Some(0x35));
        assert_eq!(macos_keycode("Delete"), Some(0x75));
        assert_eq!(macos_keycode("A"), Some(0x00));
        assert_eq!(macos_keycode("K"), Some(0x28));
        assert_eq!(macos_keycode("0"), Some(0x1D));
        assert_eq!(macos_keycode("`"), Some(0x32));
        assert_eq!(macos_keycode("F1"), Some(0x7A));
        assert_eq!(macos_keycode("F12"), Some(0x6F));
        assert_eq!(macos_keycode("Unknown"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_rejects_reserved_command_shortcuts_and_supports_option_space() {
        for reserved in [
            "Cmd+Q",
            "Cmd+W",
            "Cmd+H",
            "Cmd+M",
            "Cmd+Tab",
            "Cmd+Space",
            "Cmd+Option+Escape",
        ] {
            assert!(
                ParsedShortcut::parse(reserved).is_err(),
                "{reserved} must be rejected on macOS"
            );
        }
        let opt_space = ParsedShortcut::parse("Option+Space").expect("Option+Space allowed");
        assert_eq!(opt_space.canonical(), "Alt+Space");
        assert_eq!(macos_keycode(&opt_space.key), Some(0x31));

        let cmd_k = ParsedShortcut::parse("Cmd+Shift+K").expect("Cmd+Shift+K allowed");
        assert_eq!(cmd_k.canonical(), "Shift+Win+K");
    }

    #[test]
    fn macos_modifiers_map_to_carbon_flags() {
        let opt_space = ParsedShortcut::parse("Option+Space").expect("parse Option+Space");
        assert_eq!(macos_modifiers(&opt_space), 1 << 11);

        let all_mods = ParsedShortcut::parse("Ctrl+Option+Shift+Cmd+K").expect("parse all mods");
        assert_eq!(
            macos_modifiers(&all_mods),
            (1 << 12) | (1 << 11) | (1 << 9) | (1 << 8)
        );
    }

    #[test]
    fn hotkey_slots_map_to_disjoint_id_pairs_and_detect_conflicts() {
        let qs_pair = HotkeySlot::QuickSearch.id_pair();
        let sel_pair = HotkeySlot::SelectionCapture.id_pair();
        assert_ne!(qs_pair.0, qs_pair.1);
        assert_ne!(sel_pair.0, sel_pair.1);
        assert_ne!(qs_pair.0, sel_pair.0);
        assert_ne!(qs_pair.1, sel_pair.1);
        assert_ne!(
            HotkeySlot::QuickSearch.index(),
            HotkeySlot::SelectionCapture.index()
        );

        assert_eq!(
            HotkeySlot::from_id(qs_pair.0),
            Some(HotkeySlot::QuickSearch)
        );
        assert_eq!(
            HotkeySlot::from_id(qs_pair.1),
            Some(HotkeySlot::QuickSearch)
        );
        assert_eq!(
            HotkeySlot::from_id(sel_pair.0),
            Some(HotkeySlot::SelectionCapture)
        );
        assert_eq!(
            HotkeySlot::from_id(sel_pair.1),
            Some(HotkeySlot::SelectionCapture)
        );
        assert_eq!(HotkeySlot::from_id(0), None);
        assert_eq!(HotkeySlot::from_id(99), None);

        let alt_space = ParsedShortcut::parse("Alt+Space").expect("Alt+Space");
        let alt_shift_s = ParsedShortcut::parse("Alt+Shift+S").expect("Alt+Shift+S");
        let slots = [Some(alt_space.clone()), None];
        assert!(check_slot_conflict(&slots, HotkeySlot::QuickSearch, &alt_space).is_ok());
        assert!(check_slot_conflict(&slots, HotkeySlot::SelectionCapture, &alt_shift_s).is_ok());
        assert!(check_slot_conflict(&slots, HotkeySlot::SelectionCapture, &alt_space).is_err());

        let empty = ParsedShortcut::parse_iw("", "shortcut").expect_err("empty");
        assert_eq!(empty.details()["reason"], "hotkey_empty");
        let dup = ParsedShortcut::parse_iw("Ctrl+Ctrl+K", "shortcut").expect_err("dup");
        assert_eq!(dup.details()["reason"], "hotkey_duplicate_modifier");
        assert_eq!(dup.details()["modifier"], "Ctrl");
        let reserved = ParsedShortcut::parse_iw("Alt+F4", "shortcut").expect_err("reserved");
        assert_eq!(reserved.details()["reason"], "hotkey_reserved");
        assert_eq!(reserved.details()["shortcut"], "Alt+F4");
        let bad_key = ParsedShortcut::parse_iw("Ctrl+F13", "shortcut").expect_err("bad key");
        assert_eq!(bad_key.details()["reason"], "hotkey_unsupported_key");
        assert_eq!(bad_key.details()["key"], "F13");
        let conflict =
            check_slot_conflict_detailed(&slots, HotkeySlot::SelectionCapture, &alt_space)
                .expect_err("conflict")
                .into_validation_error("hotkey");
        assert_eq!(conflict.details()["reason"], "hotkey_conflict");
        assert_eq!(conflict.details()["shortcut"], "Alt+Space");
    }
}
