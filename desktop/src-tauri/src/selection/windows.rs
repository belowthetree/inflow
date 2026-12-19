//! Windows selection capture backend (`WH_MOUSE_LL` + `SetWinEventHook` +
//! `IUIAutomation` / `EM_GETSEL` + guarded clipboard fallback).

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{BSTR, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, GetOpenClipboardWindow, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern, SetWinEventHook,
    UIA_TextPatternId, UnhookWinEvent, HWINEVENTHOOK,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT, VK_XBUTTON1, VK_XBUTTON2,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DestroyWindow, DispatchMessageW, GetAncestor, GetClassNameW,
    GetCursorInfo, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetMessageW,
    GetSystemMetrics, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsWindowUnicode,
    LoadCursorW, PeekMessageW, PostThreadMessageW, SendMessageTimeoutW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WindowFromPoint, CURSORINFO, CURSOR_SHOWING,
    EVENT_SYSTEM_FOREGROUND, GA_ROOT, GUITHREADINFO, GWL_STYLE, HCURSOR, HTCLIENT, HWND_MESSAGE,
    IDC_IBEAM, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, SMTO_ABORTIFHUNG, SMTO_BLOCK, SM_CXDOUBLECLK, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_GETTEXT, WM_GETTEXTLENGTH,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
    WM_NCHITTEST, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WS_OVERLAPPED,
};

use super::config::SelectionTriggerMode;
use super::rules::{
    build_preview_text, clean_selected_text, detect_selection_kind, display_app_name,
    is_excluded_process, is_terminal_window_class, should_allow_clipboard_fallback, GestureContext,
    ModifierState, MouseGestureTracker, MAX_CLIPBOARD_FORMAT_BYTES,
};
use super::{
    is_selection_overlay_visible, selection_overlay_hwnd, SelectionDetected, SelectionEvent,
    SelectionRuntimeConfig,
};

const EM_GETSEL: u32 = 0x00B0;
const EM_GETPASSWORDCHAR: u32 = 0x00D2;
const ES_PASSWORD: i32 = 0x0020;
const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_DIB: u32 = 8;
const CF_PALETTE: u32 = 9;
const CF_UNICODETEXT: u32 = 13;
const CF_ENHMETAFILE: u32 = 14;
const CF_DIBV5: u32 = 17;

static HOOK_TX: OnceLock<Mutex<Option<mpsc::SyncSender<WorkerMsg>>>> = OnceLock::new();

#[derive(Debug)]
enum WorkerMsg {
    MouseLeftDown { x: i32, y: i32, timestamp_ms: u64 },
    MouseLeftUp { x: i32, y: i32, timestamp_ms: u64 },
    OtherClickOrWheel { x: i32, y: i32 },
    KeyboardActivity,
    ForegroundChanged,
    HotkeyTriggered,
    Shutdown,
}

enum UiExtraction {
    Text(String),
    Password,
    Empty,
}

pub(crate) fn is_supported() -> bool {
    true
}

pub(crate) fn is_accessibility_required() -> bool {
    false
}

pub(crate) fn is_accessibility_granted() -> bool {
    true
}

pub(crate) fn open_accessibility_settings() -> Result<(), inflow_core::IwError> {
    Err(
        inflow_core::IwError::unsupported_operation("当前平台不支持打开 macOS 辅助功能设置。")
            .with_detail("reason", "accessibility_unsupported"),
    )
}

pub(crate) struct NativeSelectionListener {
    config: Arc<Mutex<SelectionRuntimeConfig>>,
    worker_tx: mpsc::SyncSender<WorkerMsg>,
    hook_thread_id: Option<u32>,
    hook_join: Option<JoinHandle<()>>,
    worker_join: Option<JoinHandle<()>>,
    watch_mouse: bool,
}

impl NativeSelectionListener {
    pub(crate) fn start(
        config: SelectionRuntimeConfig,
        emit: Arc<dyn Fn(SelectionEvent) + Send + Sync>,
        _run_main: Option<super::MainThreadRunner>,
    ) -> Result<Self, String> {
        let watch_mouse = config.enabled && config.trigger_mode != SelectionTriggerMode::HotkeyOnly;
        let shared_config = Arc::new(Mutex::new(config));
        let config_for_worker = Arc::clone(&shared_config);
        let (worker_tx, worker_rx) = mpsc::sync_channel::<WorkerMsg>(64);

        let worker_join = thread::Builder::new()
            .name("iw-selection-worker".to_owned())
            .spawn(move || run_worker_loop(worker_rx, config_for_worker, emit))
            .map_err(|error| format!("无法启动划词采集工作线程：{error}"))?;

        let tx_cell = HOOK_TX.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = tx_cell.lock() {
            *guard = Some(worker_tx.clone());
        }

        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
        let hook_join = thread::Builder::new()
            .name("iw-selection-hook".to_owned())
            .spawn(move || run_hook_loop(watch_mouse, ready_tx))
            .map_err(|error| format!("无法启动划词监听线程：{error}"))?;

        let hook_thread_id = match ready_rx.recv() {
            Ok(Ok(tid)) => tid,
            Ok(Err(message)) => {
                if let Some(cell) = HOOK_TX.get() {
                    if let Ok(mut guard) = cell.lock() {
                        *guard = None;
                    }
                }
                let _ = hook_join.join();
                let _ = worker_tx.send(WorkerMsg::Shutdown);
                let _ = worker_join.join();
                return Err(message);
            }
            Err(_) => {
                if let Some(cell) = HOOK_TX.get() {
                    if let Ok(mut guard) = cell.lock() {
                        *guard = None;
                    }
                }
                let _ = hook_join.join();
                let _ = worker_tx.send(WorkerMsg::Shutdown);
                let _ = worker_join.join();
                return Err("划词监听线程意外中止。".to_owned());
            }
        };

        Ok(Self {
            config: shared_config,
            worker_tx,
            hook_thread_id: Some(hook_thread_id),
            hook_join: Some(hook_join),
            worker_join: Some(worker_join),
            watch_mouse,
        })
    }

    pub(crate) fn update_config(&self, next: SelectionRuntimeConfig) {
        if let Ok(mut guard) = self.config.lock() {
            *guard = next;
        }
    }

    pub(crate) fn watches_mouse(&self) -> bool {
        self.watch_mouse
    }

    pub(crate) fn trigger_hotkey(&self) {
        let _ = self.worker_tx.try_send(WorkerMsg::HotkeyTriggered);
    }

    pub(crate) fn shutdown(&mut self) {
        if let Some(cell) = HOOK_TX.get() {
            if let Ok(mut guard) = cell.lock() {
                *guard = None;
            }
        }
        if let Some(tid) = self.hook_thread_id.take() {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.hook_join.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.worker_join.take() {
            let _ = self.worker_tx.send(WorkerMsg::Shutdown);
            let _ = handle.join();
        }
    }
}

impl Drop for NativeSelectionListener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_hook_loop(watch_mouse: bool, ready_tx: mpsc::Sender<Result<u32, String>>) {
    let tid = unsafe { GetCurrentThreadId() };
    let mut prime_msg = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut prime_msg, None, 0, 0, PM_NOREMOVE);
    }

    let mouse_hook = if watch_mouse {
        match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) } {
            Ok(hook) => Some(hook),
            Err(error) => {
                let _ = ready_tx.send(Err(format!("无法安装鼠标低级钩子：{error}")));
                return;
            }
        }
    } else {
        None
    };

    // The overlay is intentionally non-focusable, so its WebView cannot receive
    // Escape or editing keys sent to the source application. A minimal low-level
    // keyboard hook forwards only key-down activity while the selection pill is
    // visible; it reads only injection flags and never inspects key codes.
    let keyboard_hook =
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) }.ok();

    let win_event_hook: HWINEVENTHOOK = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    let _ = ready_tx.send(Ok(tid));

    let mut msg = MSG::default();
    loop {
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if let Some(hook) = keyboard_hook {
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
    if let Some(hook) = mouse_hook {
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
    if !win_event_hook.is_invalid() {
        unsafe {
            let _ = UnhookWinEvent(win_event_hook);
        }
    }
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        // SAFETY: Windows passes a valid `MSLLHOOKSTRUCT` pointer when `code >= 0`.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let event = match wparam.0 as u32 {
            WM_LBUTTONDOWN => Some(WorkerMsg::MouseLeftDown {
                x: info.pt.x,
                y: info.pt.y,
                timestamp_ms: u64::from(info.time),
            }),
            WM_LBUTTONUP => Some(WorkerMsg::MouseLeftUp {
                x: info.pt.x,
                y: info.pt.y,
                timestamp_ms: u64::from(info.time),
            }),
            WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                if is_selection_overlay_visible() {
                    Some(WorkerMsg::OtherClickOrWheel {
                        x: info.pt.x,
                        y: info.pt.y,
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(ev) = event {
            if let Some(cell) = HOOK_TX.get() {
                if let Ok(guard) = cell.try_lock() {
                    if let Some(tx) = guard.as_ref() {
                        let _ = tx.try_send(ev);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn should_forward_keyboard_activity(
    code: i32,
    message: u32,
    overlay_visible: bool,
    injected: bool,
) -> bool {
    code >= 0 && overlay_visible && !injected && matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN)
}

unsafe extern "system" fn keyboard_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let injected = if code >= 0 && lparam.0 != 0 {
        // SAFETY: Windows passes a valid `KBDLLHOOKSTRUCT` pointer when `code >= 0`.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        info.flags.contains(LLKHF_INJECTED) || info.flags.contains(LLKHF_LOWER_IL_INJECTED)
    } else {
        false
    };
    if should_forward_keyboard_activity(
        code,
        wparam.0 as u32,
        is_selection_overlay_visible(),
        injected,
    ) {
        if let Some(cell) = HOOK_TX.get() {
            if let Ok(guard) = cell.try_lock() {
                if let Some(tx) = guard.as_ref() {
                    let _ = tx.try_send(WorkerMsg::KeyboardActivity);
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if !is_selection_overlay_visible() {
        return;
    }
    let overlay_hwnd = selection_overlay_hwnd();
    if overlay_hwnd != 0 && hwnd.0 as isize == overlay_hwnd {
        return;
    }
    if let Some(cell) = HOOK_TX.get() {
        if let Ok(guard) = cell.try_lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.try_send(WorkerMsg::ForegroundChanged);
            }
        }
    }
}

struct MessageOnlyWindow {
    hwnd: HWND,
}

impl MessageOnlyWindow {
    fn new() -> Option<Self> {
        let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .ok()?;
        (!hwnd.is_invalid()).then_some(Self { hwnd })
    }
}

impl Drop for MessageOnlyWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn run_worker_loop(
    rx: mpsc::Receiver<WorkerMsg>,
    shared_config: Arc<Mutex<SelectionRuntimeConfig>>,
    emit: Arc<dyn Fn(SelectionEvent) + Send + Sync>,
) {
    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let uia: Option<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
    let clip_owner = MessageOnlyWindow::new();
    let ibeam_cursor = unsafe { LoadCursorW(None, IDC_IBEAM) }.unwrap_or_default();

    let mut tracker = MouseGestureTracker::default();
    let mut last_fallback_at: Option<Instant> = None;

    while let Ok(msg) = rx.recv() {
        match msg {
            WorkerMsg::Shutdown => break,
            WorkerMsg::KeyboardActivity => {
                tracker.reset();
                if is_selection_overlay_visible() {
                    emit(SelectionEvent::DismissOverlay);
                }
            }
            WorkerMsg::ForegroundChanged => {
                tracker.reset();
                if is_selection_overlay_visible() {
                    emit(SelectionEvent::DismissOverlay);
                }
            }
            WorkerMsg::OtherClickOrWheel { x, y } => {
                if is_selection_overlay_visible() && !point_in_overlay(x, y) {
                    tracker.reset();
                    emit(SelectionEvent::DismissOverlay);
                }
            }
            WorkerMsg::MouseLeftDown { x, y, timestamp_ms } => {
                if is_selection_overlay_visible() {
                    if point_in_overlay(x, y) {
                        // Do not start a new selection gesture inside our own pill.
                        tracker.reset();
                        continue;
                    }
                    emit(SelectionEvent::DismissOverlay);
                }
                let down_ctx = build_gesture_context(x, y, timestamp_ms);
                tracker.on_left_down(down_ctx);
            }
            WorkerMsg::MouseLeftUp { x, y, timestamp_ms } => {
                if is_selection_overlay_visible() && point_in_overlay(x, y) {
                    tracker.reset();
                    continue;
                }
                let cfg = shared_config.lock().map(|g| g.clone()).unwrap_or_default();
                if !cfg.enabled {
                    tracker.reset();
                    continue;
                }
                let up_ctx = build_gesture_context(x, y, timestamp_ms);
                let dbl_ms = u64::from(unsafe { GetDoubleClickTime() }).max(200);
                let dbl_radius = unsafe { GetSystemMetrics(SM_CXDOUBLECLK) }.max(4);
                let gesture = tracker.on_left_up(up_ctx, dbl_ms, dbl_radius, cfg.trigger_mode);
                if gesture.is_some() {
                    thread::sleep(Duration::from_millis(20));
                    try_capture_selection(
                        up_ctx.root_hwnd,
                        (x, y),
                        false,
                        &cfg,
                        uia.as_ref(),
                        clip_owner.as_ref().map(|w| w.hwnd),
                        ibeam_cursor,
                        &mut last_fallback_at,
                        &*emit,
                    );
                }
            }
            WorkerMsg::HotkeyTriggered => {
                let cfg = shared_config.lock().map(|g| g.clone()).unwrap_or_default();
                if !cfg.enabled {
                    continue;
                }
                let fg_hwnd = unsafe { GetForegroundWindow() };
                if fg_hwnd.is_invalid() {
                    continue;
                }
                let mut cursor = POINT::default();
                let _ = unsafe { GetCursorPos(&mut cursor) };
                try_capture_selection(
                    fg_hwnd.0 as isize,
                    (cursor.x, cursor.y),
                    true,
                    &cfg,
                    uia.as_ref(),
                    clip_owner.as_ref().map(|w| w.hwnd),
                    ibeam_cursor,
                    &mut last_fallback_at,
                    &*emit,
                );
            }
        }
    }

    drop(clip_owner);
    drop(uia);
    if com_hr.is_ok() {
        unsafe {
            CoUninitialize();
        }
    }
}

fn point_in_overlay(x: i32, y: i32) -> bool {
    let raw = selection_overlay_hwnd();
    if raw == 0 {
        return false;
    }
    let hwnd = HWND(raw as *mut c_void);
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn query_dpi_scale_for_point(root_hwnd: isize, pt: POINT) -> f64 {
    let hmonitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if !hmonitor.is_invalid() {
        let mut dpi_x: u32 = 0;
        let mut dpi_y: u32 = 0;
        if unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok()
            && dpi_x >= 72
        {
            return f64::from(dpi_x) / 96.0;
        }
    }
    if root_hwnd != 0 {
        let dpi = unsafe { GetDpiForWindow(HWND(root_hwnd as *mut c_void)) };
        if dpi >= 72 {
            return f64::from(dpi) / 96.0;
        }
    }
    1.0
}

fn build_gesture_context(x: i32, y: i32, timestamp_ms: u64) -> GestureContext {
    let pt = POINT { x, y };
    let hit_hwnd = unsafe { WindowFromPoint(pt) };
    let root_hwnd = if hit_hwnd.is_invalid() {
        0
    } else {
        let root = unsafe { GetAncestor(hit_hwnd, GA_ROOT) };
        if root.is_invalid() {
            hit_hwnd.0 as isize
        } else {
            root.0 as isize
        }
    };
    let is_client_area = !hit_hwnd.is_invalid() && is_hit_client_area(hit_hwnd, x, y);
    let scale_factor = query_dpi_scale_for_point(root_hwnd, pt);
    GestureContext {
        x,
        y,
        root_hwnd,
        timestamp_ms,
        is_client_area,
        scale_factor,
        modifiers: read_modifiers(),
    }
}

fn is_hit_client_area(hwnd: HWND, x: i32, y: i32) -> bool {
    let packed = (((y as u16 as usize) << 16) | (x as u16 as usize)) as isize;
    let mut hit_result = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NCHITTEST,
            WPARAM(0),
            LPARAM(packed),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            50,
            Some(&mut hit_result),
        )
    };
    sent.0 != 0 && hit_result == HTCLIENT as usize
}

fn read_modifiers() -> ModifierState {
    fn key_down(vk: VIRTUAL_KEY) -> bool {
        (unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16 & 0x8000) != 0
    }
    ModifierState {
        ctrl: key_down(VK_CONTROL) || key_down(VK_LCONTROL) || key_down(VK_RCONTROL),
        alt: key_down(VK_MENU) || key_down(VK_LMENU) || key_down(VK_RMENU),
        shift: key_down(VK_SHIFT) || key_down(VK_LSHIFT) || key_down(VK_RSHIFT),
        win: key_down(VK_LWIN) || key_down(VK_RWIN),
    }
}

#[allow(clippy::too_many_arguments)]
fn try_capture_selection(
    root_hwnd_raw: isize,
    cursor_phys: (i32, i32),
    from_hotkey: bool,
    cfg: &SelectionRuntimeConfig,
    uia: Option<&IUIAutomation>,
    clip_owner: Option<HWND>,
    ibeam_cursor: HCURSOR,
    last_fallback_at: &mut Option<Instant>,
    emit: &(dyn Fn(SelectionEvent) + Send + Sync),
) {
    if root_hwnd_raw == 0 {
        return;
    }
    let root_hwnd = HWND(root_hwnd_raw as *mut c_void);
    let mut pid: u32 = 0;
    let thread_id = unsafe { GetWindowThreadProcessId(root_hwnd, Some(&mut pid)) };
    if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
        return;
    }

    let process_name = query_process_basename(pid).unwrap_or_default();
    if is_excluded_process(&process_name, &cfg.excluded_apps) {
        return;
    }

    if cfg.ignore_fullscreen && is_fullscreen_or_busy() {
        return;
    }

    let mut raw_text: Option<String> = None;

    if let Some(uia_client) = uia {
        match extract_via_uia(uia_client, pid, cursor_phys, !from_hotkey) {
            UiExtraction::Password => return,
            UiExtraction::Text(text) => raw_text = Some(text),
            UiExtraction::Empty => {}
        }
    }

    if raw_text.is_none() && thread_id != 0 {
        match extract_via_em_getsel(thread_id, pid) {
            UiExtraction::Password => return,
            UiExtraction::Text(text) => raw_text = Some(text),
            UiExtraction::Empty => {}
        }
    }

    if raw_text.is_none() {
        let is_term_class = is_terminal_hwnd_or_focus(root_hwnd, thread_id);
        raw_text = extract_via_clipboard_fallback(
            cfg.clipboard_fallback,
            &process_name,
            is_term_class,
            pid,
            from_hotkey,
            clip_owner,
            ibeam_cursor,
            last_fallback_at,
        );
    }

    let Some(raw) = raw_text else {
        return;
    };
    let Some((text, char_count)) = clean_selected_text(&raw, cfg.min_chars) else {
        return;
    };
    let preview_text = build_preview_text(&text);
    let detected_kind = detect_selection_kind(&text);
    let source_app_name = display_app_name(&process_name);

    emit(SelectionEvent::Detected(SelectionDetected {
        token_text: text,
        char_count,
        detected_kind,
        preview_text,
        source_pid: pid as i32,
        source_process: process_name,
        source_app_name,
        cursor_phys,
        auto_hide_ms: cfg.auto_hide_ms,
    }));
}

fn query_process_basename(pid: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    struct ProcessGuard(HANDLE);
    impl Drop for ProcessGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
    let _guard = ProcessGuard(handle);
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    full.rsplit(['\\', '/'])
        .next()
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

fn is_fullscreen_or_busy() -> bool {
    let Ok(state) = (unsafe { SHQueryUserNotificationState() }) else {
        return false;
    };
    state == QUNS_BUSY || state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE
}

fn query_window_class_name(hwnd: HWND) -> Option<String> {
    if hwnd.is_invalid() {
        return None;
    }
    let mut class_buf = [0u16; 128];
    let class_len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
    if class_len <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&class_buf[..class_len as usize]).to_ascii_lowercase())
}

fn is_terminal_hwnd_or_focus(root_hwnd: HWND, thread_id: u32) -> bool {
    if query_window_class_name(root_hwnd)
        .is_some_and(|class_name| is_terminal_window_class(&class_name))
    {
        return true;
    }
    if thread_id != 0 {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetGUIThreadInfo(thread_id, &mut info) }.is_ok()
            && !info.hwndFocus.is_invalid()
            && query_window_class_name(info.hwndFocus)
                .is_some_and(|class_name| is_terminal_window_class(&class_name))
        {
            return true;
        }
    }
    false
}

fn extract_via_uia(
    uia: &IUIAutomation,
    target_pid: u32,
    cursor_phys: (i32, i32),
    allow_point_fallback: bool,
) -> UiExtraction {
    if let Ok(focused) = unsafe { uia.GetFocusedElement() } {
        match extract_from_uia_element(&focused, target_pid) {
            UiExtraction::Empty => {}
            outcome => return outcome,
        }
    }
    if allow_point_fallback {
        let pt = POINT {
            x: cursor_phys.0,
            y: cursor_phys.1,
        };
        if let Ok(at_point) = unsafe { uia.ElementFromPoint(pt) } {
            return extract_from_uia_element(&at_point, target_pid);
        }
    }
    UiExtraction::Empty
}

fn extract_from_uia_element(elem: &IUIAutomationElement, target_pid: u32) -> UiExtraction {
    let Ok(elem_pid) = (unsafe { elem.CurrentProcessId() }) else {
        return UiExtraction::Empty;
    };
    if elem_pid != target_pid as i32 {
        return UiExtraction::Empty;
    }
    if unsafe { elem.CurrentIsPassword() }.is_ok_and(|b| b.as_bool()) {
        return UiExtraction::Password;
    }
    let Ok(pattern) =
        (unsafe { elem.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) })
    else {
        return UiExtraction::Empty;
    };
    let Ok(ranges) = (unsafe { pattern.GetSelection() }) else {
        return UiExtraction::Empty;
    };
    let Ok(count) = (unsafe { ranges.Length() }) else {
        return UiExtraction::Empty;
    };
    if count <= 0 {
        return UiExtraction::Empty;
    }
    let max_per_range = i32::try_from(inflow_core::MAX_TEXT_CHARS).unwrap_or(1_000_000);
    let mut parts: Vec<String> = Vec::new();
    for idx in 0..count.min(64) {
        let Ok(range) = (unsafe { ranges.GetElement(idx) }) else {
            continue;
        };
        let Ok(bstr): windows::core::Result<BSTR> = (unsafe { range.GetText(max_per_range) })
        else {
            continue;
        };
        let piece = bstr.to_string();
        if !piece.is_empty() {
            parts.push(piece);
        }
    }
    if parts.is_empty() {
        UiExtraction::Empty
    } else {
        UiExtraction::Text(parts.join("\n"))
    }
}

fn extract_via_em_getsel(thread_id: u32, target_pid: u32) -> UiExtraction {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(thread_id, &mut info) }.is_err() || info.hwndFocus.is_invalid() {
        return UiExtraction::Empty;
    }
    let focus_hwnd = info.hwndFocus;
    let mut focus_pid: u32 = 0;
    let _ = unsafe { GetWindowThreadProcessId(focus_hwnd, Some(&mut focus_pid)) };
    if focus_pid != target_pid {
        return UiExtraction::Empty;
    }
    let Some(class_name) = query_window_class_name(focus_hwnd) else {
        return UiExtraction::Empty;
    };
    if class_name != "edit" {
        return UiExtraction::Empty;
    }
    if !unsafe { IsWindowUnicode(focus_hwnd) }.as_bool() {
        return UiExtraction::Empty;
    }
    let style = unsafe { GetWindowLongW(focus_hwnd, GWL_STYLE) };
    if (style & ES_PASSWORD) != 0 {
        return UiExtraction::Password;
    }
    let mut pwd_char: usize = 0;
    let pwd_ok = unsafe {
        SendMessageTimeoutW(
            focus_hwnd,
            EM_GETPASSWORDCHAR,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            Some(&mut pwd_char),
        )
    };
    if pwd_ok.0 != 0 && pwd_char != 0 {
        return UiExtraction::Password;
    }

    let mut sel_packed: usize = 0;
    let sel_ok = unsafe {
        SendMessageTimeoutW(
            focus_hwnd,
            EM_GETSEL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            Some(&mut sel_packed),
        )
    };
    if sel_ok.0 == 0 {
        return UiExtraction::Empty;
    }
    let start = sel_packed & 0xFFFF;
    let end = (sel_packed >> 16) & 0xFFFF;
    if end <= start || end >= 0xFFFF {
        return UiExtraction::Empty;
    }

    let mut text_len: usize = 0;
    let len_ok = unsafe {
        SendMessageTimeoutW(
            focus_hwnd,
            WM_GETTEXTLENGTH,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            Some(&mut text_len),
        )
    };
    if len_ok.0 == 0 || text_len == 0 || text_len > 65_535 {
        return UiExtraction::Empty;
    }

    let mut buf = vec![0u16; text_len + 2];
    let mut copied: usize = 0;
    let get_ok = unsafe {
        SendMessageTimeoutW(
            focus_hwnd,
            WM_GETTEXT,
            WPARAM(buf.len()),
            LPARAM(buf.as_mut_ptr() as isize),
            SMTO_ABORTIFHUNG,
            100,
            Some(&mut copied),
        )
    };
    if get_ok.0 == 0 || copied == 0 {
        return UiExtraction::Empty;
    }
    let actual_len = copied.min(buf.len());
    if end > actual_len || start >= end {
        return UiExtraction::Empty;
    }
    if (0xDC00..=0xDFFF).contains(&buf[start]) || (0xD800..=0xDBFF).contains(&buf[end - 1]) {
        return UiExtraction::Empty;
    }
    UiExtraction::Text(String::from_utf16_lossy(&buf[start..end]))
}

fn is_ibeam_cursor(ibeam: HCURSOR) -> bool {
    if ibeam.is_invalid() {
        return false;
    }
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetCursorInfo(&mut info) }.is_err() {
        return false;
    }
    (info.flags.0 & CURSOR_SHOWING.0) != 0 && info.hCursor == ibeam
}

fn process_integrity_rid(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
    let _token_guard = HandleGuard(token);

    let mut needed: u32 = 0;
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed) };
    if needed < size_of::<TOKEN_MANDATORY_LABEL>() as u32 || needed > 4096 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            needed,
            &mut needed,
        )
    }
    .ok()?;
    // SAFETY: `GetTokenInformation(TokenIntegrityLevel)` writes a valid
    // `TOKEN_MANDATORY_LABEL` header into `buf`.
    let label = unsafe { &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()) };
    let sid = label.Label.Sid;
    if sid.is_invalid() {
        return None;
    }
    let count_ptr = unsafe { GetSidSubAuthorityCount(sid) };
    if count_ptr.is_null() {
        return None;
    }
    let count = unsafe { *count_ptr };
    if count == 0 {
        return None;
    }
    let rid_ptr = unsafe { GetSidSubAuthority(sid, u32::from(count - 1)) };
    if rid_ptr.is_null() {
        return None;
    }
    Some(unsafe { *rid_ptr })
}

fn is_same_or_lower_integrity(target_pid: u32) -> bool {
    let Ok(target_proc) =
        (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, target_pid) })
    else {
        return false;
    };
    struct ProcessGuard(HANDLE);
    impl Drop for ProcessGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
    let _target_guard = ProcessGuard(target_proc);

    let Some(target_rid) = process_integrity_rid(target_proc) else {
        return false;
    };
    let Some(self_rid) = process_integrity_rid(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    target_rid <= self_rid
}

fn any_mouse_button_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]
        .into_iter()
        .any(|vk| (unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16 & 0x8000) != 0)
}

fn foreground_window_matches_pid(target_pid: u32) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() {
        return false;
    }
    let mut fg_pid: u32 = 0;
    let _ = unsafe { GetWindowThreadProcessId(fg, Some(&mut fg_pid)) };
    fg_pid != 0 && fg_pid == target_pid
}

fn wait_for_safe_fallback_input(from_hotkey: bool) -> Option<ModifierState> {
    if any_mouse_button_down() {
        return None;
    }
    let initial = read_modifiers();
    if !initial.any_held() {
        return Some(initial);
    }
    if !from_hotkey && !initial.only_selection_modifiers_held() {
        return None;
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(15));
        if any_mouse_button_down() {
            return None;
        }
        let mods = read_modifiers();
        if !mods.any_held() {
            return Some(mods);
        }
        if !from_hotkey && !mods.only_selection_modifiers_held() {
            return None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_via_clipboard_fallback(
    clipboard_fallback: bool,
    process_name: &str,
    is_terminal_class: bool,
    target_pid: u32,
    from_hotkey: bool,
    clip_owner: Option<HWND>,
    ibeam_cursor: HCURSOR,
    last_fallback_at: &mut Option<Instant>,
) -> Option<String> {
    if !clipboard_fallback || is_terminal_class {
        return None;
    }
    let modifiers = wait_for_safe_fallback_input(from_hotkey)?;
    let is_ibeam = is_ibeam_cursor(ibeam_cursor);
    let same_or_lower = is_same_or_lower_integrity(target_pid);
    let elapsed_ms = last_fallback_at.map(|t| t.elapsed().as_millis() as u64);

    if !should_allow_clipboard_fallback(
        clipboard_fallback,
        process_name,
        is_ibeam,
        !from_hotkey,
        modifiers,
        same_or_lower,
        elapsed_ms,
    ) {
        return None;
    }
    if !foreground_window_matches_pid(target_pid) {
        return None;
    }
    *last_fallback_at = Some(Instant::now());

    let owner = clip_owner?;
    let (seq_before, snapshot) = snapshot_clipboard(owner)?;

    if any_mouse_button_down()
        || read_modifiers().any_held()
        || !foreground_window_matches_pid(target_pid)
    {
        return None;
    }
    send_ctrl_c();

    let mut changed_seq: Option<u32> = None;
    let mut settled_open = false;
    for _ in 0..25 {
        thread::sleep(Duration::from_millis(10));
        let cur = unsafe { GetClipboardSequenceNumber() };
        if cur != seq_before {
            changed_seq = Some(cur);
            let open_hwnd = unsafe { GetOpenClipboardWindow() }.unwrap_or_default();
            if open_hwnd.is_invalid() {
                settled_open = true;
                break;
            }
        }
    }

    changed_seq?;
    let expected_seq = changed_seq.filter(|_| settled_open);
    read_text_and_restore_clipboard(owner, expected_seq, &snapshot)
}

fn open_clipboard_retry(owner: HWND) -> bool {
    for _ in 0..5 {
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

struct RegisteredClipFormats {
    history: u32,
    cloud: u32,
    exclude: u32,
    data_object: u32,
    ole_private: u32,
}

impl RegisteredClipFormats {
    fn skip_on_snapshot(&self) -> [u32; 5] {
        [
            self.history,
            self.cloud,
            self.exclude,
            self.data_object,
            self.ole_private,
        ]
    }
}

fn register_privacy_formats() -> RegisteredClipFormats {
    let history_name = HSTRING::from("CanIncludeInClipboardHistory");
    let cloud_name = HSTRING::from("CanUploadToCloudClipboard");
    let exclude_name = HSTRING::from("ExcludeClipboardContentFromMonitorProcessing");
    let data_obj_name = HSTRING::from("DataObject");
    let ole_priv_name = HSTRING::from("Ole Private Data");
    unsafe {
        RegisteredClipFormats {
            history: RegisterClipboardFormatW(&history_name),
            cloud: RegisterClipboardFormatW(&cloud_name),
            exclude: RegisterClipboardFormatW(&exclude_name),
            data_object: RegisterClipboardFormatW(&data_obj_name),
            ole_private: RegisterClipboardFormatW(&ole_priv_name),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipboardFormatAction {
    Copy,
    Skip,
    Abort,
}

fn classify_clipboard_format(
    fmt: u32,
    has_dib: bool,
    has_text: bool,
    skip_formats: &[u32],
) -> ClipboardFormatAction {
    if fmt != 0 && skip_formats.contains(&fmt) {
        return ClipboardFormatAction::Skip;
    }
    if matches!(fmt, CF_BITMAP | CF_PALETTE) && has_dib {
        return ClipboardFormatAction::Skip;
    }
    if matches!(fmt, CF_METAFILEPICT | CF_ENHMETAFILE) && (has_dib || has_text) {
        return ClipboardFormatAction::Skip;
    }
    if matches!(
        fmt,
        CF_BITMAP | CF_METAFILEPICT | CF_PALETTE | CF_ENHMETAFILE | 0x80..=0x8E | 0x0200..=0x03FF
    ) {
        return ClipboardFormatAction::Abort;
    }
    ClipboardFormatAction::Copy
}

type ClipboardSnapshot = Vec<(u32, Vec<u8>)>;

fn snapshot_clipboard(owner: HWND) -> Option<(u32, ClipboardSnapshot)> {
    let formats = register_privacy_formats();
    if !open_clipboard_retry(owner) {
        return None;
    }

    struct ClipGuard;
    impl Drop for ClipGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }
    let _clip_guard = ClipGuard;

    let seq_before = unsafe { GetClipboardSequenceNumber() };
    let mut format_ids: Vec<u32> = Vec::new();
    let mut fmt = 0u32;
    loop {
        fmt = unsafe { EnumClipboardFormats(fmt) };
        if fmt == 0 {
            break;
        }
        format_ids.push(fmt);
    }

    let has_dib = format_ids.iter().any(|&f| matches!(f, CF_DIB | CF_DIBV5));
    let has_text = format_ids
        .iter()
        .any(|&f| matches!(f, CF_TEXT | CF_UNICODETEXT));
    let skip_list = formats.skip_on_snapshot();

    let mut entries: ClipboardSnapshot = Vec::new();
    let mut total_bytes: usize = 0;
    let total_budget = MAX_CLIPBOARD_FORMAT_BYTES.saturating_mul(2);

    for fmt in format_ids {
        match classify_clipboard_format(fmt, has_dib, has_text, &skip_list) {
            ClipboardFormatAction::Skip => continue,
            ClipboardFormatAction::Abort => return None,
            ClipboardFormatAction::Copy => {}
        }
        let Ok(handle) = (unsafe { GetClipboardData(fmt) }) else {
            return None;
        };
        if handle.is_invalid() || handle.0.is_null() {
            // Delayed-render handle: do not clobber user data.
            return None;
        }
        let hglobal = HGLOBAL(handle.0);
        let size = unsafe { GlobalSize(hglobal) };
        if size == 0 || size > MAX_CLIPBOARD_FORMAT_BYTES {
            return None;
        }
        if total_bytes.saturating_add(size) > total_budget {
            return None;
        }
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            return None;
        }
        // SAFETY: `GlobalLock` returned a valid non-null pointer to at least
        // `size` bytes until `GlobalUnlock` is called below.
        let bytes = unsafe { std::slice::from_raw_parts(locked.cast::<u8>(), size).to_vec() };
        let _ = unsafe { GlobalUnlock(hglobal) };
        total_bytes = total_bytes.saturating_add(bytes.len());
        entries.push((fmt, bytes));
    }

    Some((seq_before, entries))
}

fn read_text_and_restore_clipboard(
    owner: HWND,
    expected_seq: Option<u32>,
    snapshot: &[(u32, Vec<u8>)],
) -> Option<String> {
    let formats = register_privacy_formats();
    if !open_clipboard_retry(owner) {
        return None;
    }

    struct ClipGuard;
    impl Drop for ClipGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }
    let _clip_guard = ClipGuard;

    let extracted = read_cf_unicode_text();

    let seq_unchanged =
        expected_seq.is_some_and(|exp| unsafe { GetClipboardSequenceNumber() } == exp);
    if seq_unchanged && unsafe { EmptyClipboard() }.is_ok() && !snapshot.is_empty() {
        for (fmt, bytes) in snapshot {
            let _ = write_clipboard_bytes(*fmt, bytes);
        }
        let _ = write_clipboard_dword(formats.history, 0);
        let _ = write_clipboard_dword(formats.cloud, 0);
        let _ = write_clipboard_dword(formats.exclude, 1);
    }

    extracted
}

fn read_cf_unicode_text() -> Option<String> {
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT) }.ok()?;
    if handle.is_invalid() || handle.0.is_null() {
        return None;
    }
    let hglobal = HGLOBAL(handle.0);
    let byte_len = unsafe { GlobalSize(hglobal) };
    if byte_len < 2 || byte_len > inflow_core::MAX_TEXT_CHARS.saturating_mul(4).max(16) {
        return None;
    }
    let locked = unsafe { GlobalLock(hglobal) };
    if locked.is_null() {
        return None;
    }
    let word_len = byte_len / 2;
    // SAFETY: `GlobalLock` guarantees `word_len` aligned UTF-16 code units or bytes
    // copied conservatively via `copy_nonoverlapping` into an aligned `Vec<u16>`.
    let mut words = vec![0u16; word_len];
    unsafe {
        ptr::copy_nonoverlapping(
            locked.cast::<u8>(),
            words.as_mut_ptr().cast::<u8>(),
            word_len * 2,
        );
        let _ = GlobalUnlock(hglobal);
    }
    let end = words
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(words.len());
    Some(String::from_utf16_lossy(&words[..end]))
}

fn write_clipboard_dword(fmt: u32, value: u32) -> bool {
    if fmt == 0 {
        return false;
    }
    write_clipboard_bytes(fmt, &value.to_le_bytes())
}

fn write_clipboard_bytes(fmt: u32, bytes: &[u8]) -> bool {
    let alloc_len = bytes.len().max(1);
    let Ok(hglobal) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, alloc_len) }) else {
        return false;
    };
    let locked = unsafe { GlobalLock(hglobal) };
    if locked.is_null() {
        unsafe {
            let _ = GlobalFree(Some(hglobal));
        }
        return false;
    }
    // SAFETY: `GlobalAlloc` succeeded for `alloc_len` bytes.
    unsafe {
        if !bytes.is_empty() {
            ptr::copy_nonoverlapping(bytes.as_ptr(), locked.cast::<u8>(), bytes.len());
        }
        let _ = GlobalUnlock(hglobal);
    }
    if unsafe { SetClipboardData(fmt, Some(HANDLE(hglobal.0))) }.is_err() {
        unsafe {
            let _ = GlobalFree(Some(hglobal));
        }
        return false;
    }
    true
}

fn send_ctrl_c() {
    let key_input = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let vk_c = VIRTUAL_KEY(u16::from(b'C'));
    let inputs = [
        key_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        key_input(vk_c, KEYBD_EVENT_FLAGS(0)),
        key_input(vk_c, KEYEVENTF_KEYUP),
        key_input(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_activity_is_forwarded_only_for_visible_overlay_keydown() {
        for message in [WM_KEYDOWN, WM_SYSKEYDOWN] {
            assert!(should_forward_keyboard_activity(0, message, true, false));
            assert!(!should_forward_keyboard_activity(0, message, false, false));
            assert!(!should_forward_keyboard_activity(-1, message, true, false));
            assert!(!should_forward_keyboard_activity(0, message, true, true));
        }
        assert!(!should_forward_keyboard_activity(0, 0x0101, true, false)); // WM_KEYUP
        assert!(!should_forward_keyboard_activity(
            0,
            WM_LBUTTONUP,
            true,
            false
        ));
    }

    #[test]
    fn clipboard_format_classifier_handles_synthesized_gdi_and_ole_formats() {
        let skip = [49_100, 49_101, 49_102, 49_200, 49_201];

        // Privacy / DataObject / Ole Private Data skipped cleanly without aborting.
        assert_eq!(
            classify_clipboard_format(49_200, true, false, &skip),
            ClipboardFormatAction::Skip
        );
        assert_eq!(
            classify_clipboard_format(49_201, false, true, &skip),
            ClipboardFormatAction::Skip
        );

        // Synthesized CF_BITMAP / CF_PALETTE skipped when DIB exists, aborted otherwise.
        assert_eq!(
            classify_clipboard_format(CF_BITMAP, true, false, &skip),
            ClipboardFormatAction::Skip
        );
        assert_eq!(
            classify_clipboard_format(CF_PALETTE, true, false, &skip),
            ClipboardFormatAction::Skip
        );
        assert_eq!(
            classify_clipboard_format(CF_BITMAP, false, false, &skip),
            ClipboardFormatAction::Abort
        );

        // Office CF_ENHMETAFILE skipped when text or DIB exists, aborted alone.
        assert_eq!(
            classify_clipboard_format(CF_ENHMETAFILE, false, true, &skip),
            ClipboardFormatAction::Skip
        );
        assert_eq!(
            classify_clipboard_format(CF_ENHMETAFILE, false, false, &skip),
            ClipboardFormatAction::Abort
        );

        // Standard HGLOBAL and unknown GDI/owner ranges.
        assert_eq!(
            classify_clipboard_format(CF_UNICODETEXT, false, true, &skip),
            ClipboardFormatAction::Copy
        );
        assert_eq!(
            classify_clipboard_format(15, false, false, &skip),
            ClipboardFormatAction::Copy
        );
        assert_eq!(
            classify_clipboard_format(0x0205, false, false, &skip),
            ClipboardFormatAction::Abort
        );
    }
}
