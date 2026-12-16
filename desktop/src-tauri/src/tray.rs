//! System tray icon, context menu, and close-to-tray window lifecycle.
//!
//! Closing the main window hides it to the system tray instead of exiting the
//! application; left-clicking (or double-clicking) the tray icon or picking
//! "打开主窗口" restores and focuses it, while choosing "退出信息流" from
//! the tray right-click menu marks an explicit exit and shuts the app down.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use inflow_core::Locale;
use tauri::menu::{CheckMenuItem, MenuBuilder, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, CloseRequestApi, Manager, Runtime};

pub(crate) const MAIN_WINDOW_LABEL: &str = "main";
pub(crate) const FLOATING_WINDOW_LABEL: &str = "floating";

const TRAY_ID: &str = "main-tray";
const MENU_SHOW_MAIN_ID: &str = "tray_show_main";
const MENU_QUICK_SEARCH_ID: &str = "tray_quick_search";
const MENU_SELECTION_CAPTURE_ID: &str = "tray_selection_capture";
const MENU_QUIT_ID: &str = "tray_quit";

#[cfg(target_os = "macos")]
const MACOS_TRAY_TEMPLATE_PNG: &[u8] = include_bytes!("../icons/tray-macos-template.png");

/// Holds references to every tray menu item so shortcut, permission, and
/// interface-locale changes can refresh their labels immediately in place.
struct TrayMenuHandles<R: Runtime> {
    show_main: Mutex<MenuItem<R>>,
    quick_search: Mutex<MenuItem<R>>,
    selection_capture: Mutex<CheckMenuItem<R>>,
    quit: Mutex<MenuItem<R>>,
}

pub(crate) fn format_selection_capture_menu_label(
    needs_accessibility: bool,
    locale: Locale,
) -> &'static str {
    crate::locale::tray_selection_capture(needs_accessibility, locale)
}

fn format_shortcut_for_platform(shortcut: &str) -> String {
    let trimmed = shortcut.trim();
    if cfg!(target_os = "macos") {
        trimmed
            .split('+')
            .map(|token| match token.trim().to_ascii_lowercase().as_str() {
                "alt" | "option" => "Option",
                "win" | "super" | "meta" | "cmd" | "command" => "Cmd",
                _ => token.trim(),
            })
            .collect::<Vec<_>>()
            .join("+")
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn format_quick_search_menu_label(
    shortcut: &str,
    enabled: bool,
    locale: Locale,
) -> String {
    if enabled && !shortcut.trim().is_empty() {
        let formatted = format_shortcut_for_platform(shortcut);
        crate::locale::tray_quick_search(Some(&formatted), locale)
    } else {
        crate::locale::tray_quick_search(None, locale)
    }
}

/// Tracks whether the user explicitly requested a real application exit via
/// the tray context menu rather than closing a window to the tray.
#[derive(Default)]
pub(crate) struct ExitState {
    quitting: AtomicBool,
}

impl ExitState {
    pub(crate) fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::Acquire)
    }

    pub(crate) fn mark_quitting(&self) {
        self.quitting.store(true, Ordering::Release);
    }
}

/// How a window's `CloseRequested` event should be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseDecision {
    /// Allow the window to close normally because the app is truly exiting.
    AllowClose,
    /// Prevent destruction and hide the window to the system tray.
    HideToTray,
    /// Prevent destruction while keeping the window intact (for example an
    /// accidental close shortcut while the borderless floating ball has focus).
    PreventCloseOnly,
}

/// Actions dispatched from the system tray's right-click context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayMenuAction {
    ShowMain,
    QuickSearch,
    ToggleSelectionCapture,
    Quit,
}

/// Create the system tray icon with its right-click context menu.
pub(crate) fn setup_tray<R: Runtime>(
    app: &AppHandle<R>,
    locale: Locale,
    shortcut: &str,
    hotkey_enabled: bool,
    selection_enabled: bool,
) -> tauri::Result<()> {
    let show_main_item = MenuItem::with_id(
        app,
        MENU_SHOW_MAIN_ID,
        crate::locale::tray_show_main(locale),
        true,
        None::<&str>,
    )?;
    let quick_search_item = MenuItem::with_id(
        app,
        MENU_QUICK_SEARCH_ID,
        format_quick_search_menu_label(shortcut, hotkey_enabled, locale),
        true,
        None::<&str>,
    )?;
    let selection_item = CheckMenuItem::with_id(
        app,
        MENU_SELECTION_CAPTURE_ID,
        format_selection_capture_menu_label(false, locale),
        true,
        selection_enabled,
        None::<&str>,
    )?;
    let quit_item = MenuItem::with_id(
        app,
        MENU_QUIT_ID,
        crate::locale::tray_quit(locale),
        true,
        None::<&str>,
    )?;

    let menu = MenuBuilder::new(app)
        .item(&show_main_item)
        .item(&quick_search_item)
        .item(&selection_item)
        .separator()
        .item(&quit_item)
        .build()?;

    app.manage(TrayMenuHandles {
        show_main: Mutex::new(show_main_item),
        quick_search: Mutex::new(quick_search_item),
        selection_capture: Mutex::new(selection_item),
        quit: Mutex::new(quit_item),
    });

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip(crate::locale::tray_tooltip(locale))
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app_handle, event| handle_menu_event(app_handle, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| handle_tray_icon_event(tray.app_handle(), &event));

    #[cfg(target_os = "macos")]
    {
        let icon = tauri::image::Image::from_bytes(MACOS_TRAY_TEMPLATE_PNG)?;
        builder = builder.icon(icon).icon_as_template(true);
    }

    #[cfg(not(target_os = "macos"))]
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    Ok(())
}

/// Refresh all tray menu item labels and the tray tooltip after a locale switch.
pub(crate) fn sync_tray_locale<R: Runtime>(
    app: &AppHandle<R>,
    locale: Locale,
    shortcut: &str,
    hotkey_enabled: bool,
    needs_accessibility: bool,
) {
    if let Some(handles) = app.try_state::<TrayMenuHandles<R>>() {
        if let Ok(item) = handles.show_main.lock() {
            let _ = item.set_text(crate::locale::tray_show_main(locale));
        }
        if let Ok(item) = handles.quick_search.lock() {
            let _ = item.set_text(format_quick_search_menu_label(
                shortcut,
                hotkey_enabled,
                locale,
            ));
        }
        if let Ok(item) = handles.selection_capture.lock() {
            let _ = item.set_text(format_selection_capture_menu_label(
                needs_accessibility,
                locale,
            ));
        }
        if let Ok(item) = handles.quit.lock() {
            let _ = item.set_text(crate::locale::tray_quit(locale));
        }
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(crate::locale::tray_tooltip(locale)));
    }
}

/// Refresh the tray menu's quick-search label after the user changes the
/// global shortcut in Settings.
pub(crate) fn sync_quick_search_menu_label<R: Runtime>(
    app: &AppHandle<R>,
    shortcut: &str,
    enabled: bool,
) {
    let locale = crate::locale::current_locale(app);
    if let Some(handles) = app.try_state::<TrayMenuHandles<R>>() {
        if let Ok(item) = handles.quick_search.lock() {
            let _ = item.set_text(format_quick_search_menu_label(shortcut, enabled, locale));
        }
    }
}

/// Sync the tray checkable item state for global selection capture.
pub(crate) fn sync_selection_capture_menu_checked<R: Runtime>(app: &AppHandle<R>, checked: bool) {
    if let Some(handles) = app.try_state::<TrayMenuHandles<R>>() {
        if let Ok(item) = handles.selection_capture.lock() {
            let _ = item.set_checked(checked);
        }
    }
}

/// Sync the tray selection-capture label (used on macOS when Accessibility permission is missing).
pub(crate) fn sync_selection_capture_menu_label<R: Runtime>(
    app: &AppHandle<R>,
    needs_accessibility: bool,
) {
    let locale = crate::locale::current_locale(app);
    if let Some(handles) = app.try_state::<TrayMenuHandles<R>>() {
        if let Ok(item) = handles.selection_capture.lock() {
            let _ = item.set_text(format_selection_capture_menu_label(
                needs_accessibility,
                locale,
            ));
        }
    }
}

#[cfg(target_os = "macos")]
fn activate_macos_app<R: Runtime>(app: &AppHandle<R>) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;

    let activate = || {
        if let Some(mtm) = MainThreadMarker::new() {
            let ns_app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            ns_app.activateIgnoringOtherApps(true);
        }
    };
    if MainThreadMarker::new().is_some() {
        activate();
    } else {
        let _ = app.run_on_main_thread(activate);
    }
}

/// Restore, show, and focus the main window (shared by the tray icon, tray
/// menu, and the floating ball command).
pub(crate) fn show_main_window<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let window = app
        .get_webview_window(MAIN_WINDOW_LABEL)
        .ok_or_else(|| "主窗口不存在。".to_string())?;

    window.unminimize().map_err(|error| error.to_string())?;
    window.show().map_err(|error| error.to_string())?;
    #[cfg(target_os = "macos")]
    activate_macos_app(app);
    window.set_focus().map_err(|error| error.to_string())?;
    Ok(())
}

/// Handle a window `CloseRequested` event so closing defaults to minimizing to
/// the system tray instead of exiting the application.
pub(crate) fn handle_close_requested<R: Runtime>(
    app: &AppHandle<R>,
    label: &str,
    api: &CloseRequestApi,
) {
    let quitting = app
        .try_state::<ExitState>()
        .is_some_and(|state| state.is_quitting());
    match decide_window_close(label, quitting) {
        CloseDecision::AllowClose => {}
        CloseDecision::HideToTray => {
            api.prevent_close();
            if let Some(window) = app.get_webview_window(label) {
                let _ = window.hide();
            }
        }
        CloseDecision::PreventCloseOnly => {
            api.prevent_close();
        }
    }
}

/// Trigger a real application exit from the tray context menu.
pub(crate) fn request_app_exit<R: Runtime>(app: &AppHandle<R>) {
    if let Some(state) = app.try_state::<ExitState>() {
        state.mark_quitting();
    }
    // Hide windows and delete the tray icon immediately so the shell feels
    // responsive and never leaves a ghost icon while `IwCore::shutdown` joins
    // background workers on `RunEvent::Exit`.
    for window in app.webview_windows().values() {
        let _ = window.hide();
    }
    drop(app.remove_tray_by_id(TRAY_ID));
    app.exit(0);
}

/// Decide what to do when a window receives `CloseRequested`.
pub(crate) fn decide_window_close(label: &str, quitting: bool) -> CloseDecision {
    if quitting {
        return CloseDecision::AllowClose;
    }
    match label {
        FLOATING_WINDOW_LABEL => CloseDecision::PreventCloseOnly,
        _ => CloseDecision::HideToTray,
    }
}

/// Decide whether `RunEvent::ExitRequested` should be blocked so the app stays
/// resident in the system tray until explicitly closed from the tray menu.
pub(crate) fn should_prevent_app_exit(exit_code: Option<i32>, quitting: bool) -> bool {
    !quitting && exit_code.is_none()
}

/// Map a tray menu item ID to its action.
pub(crate) fn parse_tray_menu_action(id: &str) -> Option<TrayMenuAction> {
    match id {
        MENU_SHOW_MAIN_ID => Some(TrayMenuAction::ShowMain),
        MENU_QUICK_SEARCH_ID => Some(TrayMenuAction::QuickSearch),
        MENU_SELECTION_CAPTURE_ID => Some(TrayMenuAction::ToggleSelectionCapture),
        MENU_QUIT_ID => Some(TrayMenuAction::Quit),
        _ => None,
    }
}

/// Whether a tray icon mouse event should bring the main window forward.
pub(crate) fn should_show_main_on_tray_event(event: &TrayIconEvent) -> bool {
    matches!(
        event,
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        }
    )
}

fn handle_menu_event<R: Runtime>(app: &AppHandle<R>, menu_id: &str) {
    match parse_tray_menu_action(menu_id) {
        Some(TrayMenuAction::ShowMain) => {
            let _ = show_main_window(app);
        }
        Some(TrayMenuAction::QuickSearch) => {
            if let Some(manager) = app.try_state::<crate::quick_search::QuickSearchManager>() {
                let _ = manager.show(app);
            }
        }
        Some(TrayMenuAction::ToggleSelectionCapture) => {
            if let Some(manager) = app.try_state::<crate::selection::SelectionCaptureManager>() {
                let _ = manager.toggle_enabled(app);
            }
        }
        Some(TrayMenuAction::Quit) => {
            request_app_exit(app);
        }
        None => {}
    }
}

fn handle_tray_icon_event<R: Runtime>(app: &AppHandle<R>, event: &TrayIconEvent) {
    if should_show_main_on_tray_event(event) {
        let _ = show_main_window(app);
    }
}

#[cfg(test)]
mod tests {
    use tauri::tray::TrayIconId;
    use tauri::{PhysicalPosition, Rect};

    use super::*;

    fn click_event(button: MouseButton, button_state: MouseButtonState) -> TrayIconEvent {
        TrayIconEvent::Click {
            id: TrayIconId::new(TRAY_ID),
            position: PhysicalPosition::default(),
            rect: Rect::default(),
            button,
            button_state,
        }
    }

    fn double_click_event(button: MouseButton) -> TrayIconEvent {
        TrayIconEvent::DoubleClick {
            id: TrayIconId::new(TRAY_ID),
            position: PhysicalPosition::default(),
            rect: Rect::default(),
            button,
        }
    }

    #[test]
    fn closing_main_window_hides_to_tray_until_explicit_quit() {
        assert_eq!(
            decide_window_close(MAIN_WINDOW_LABEL, false),
            CloseDecision::HideToTray
        );
        assert_eq!(
            decide_window_close(FLOATING_WINDOW_LABEL, false),
            CloseDecision::PreventCloseOnly
        );
        assert_eq!(
            decide_window_close(crate::quick_search::QUICK_SEARCH_WINDOW_LABEL, false),
            CloseDecision::HideToTray
        );
        assert_eq!(
            decide_window_close(crate::capture_overlay::CAPTURE_OVERLAY_WINDOW_LABEL, false),
            CloseDecision::HideToTray
        );
        assert_eq!(
            decide_window_close(MAIN_WINDOW_LABEL, true),
            CloseDecision::AllowClose
        );
        assert_eq!(
            decide_window_close(crate::quick_search::QUICK_SEARCH_WINDOW_LABEL, true),
            CloseDecision::AllowClose
        );
        assert_eq!(
            decide_window_close(FLOATING_WINDOW_LABEL, true),
            CloseDecision::AllowClose
        );
    }

    #[test]
    fn exit_requested_is_blocked_unless_explicitly_quitting() {
        assert!(should_prevent_app_exit(None, false));
        assert!(!should_prevent_app_exit(None, true));
        assert!(!should_prevent_app_exit(Some(0), true));
        assert!(!should_prevent_app_exit(Some(0), false));
    }

    #[test]
    fn exit_state_starts_false_and_transitions_on_mark_quitting() {
        let state = ExitState::default();
        assert!(!state.is_quitting());
        state.mark_quitting();
        assert!(state.is_quitting());
    }

    #[test]
    fn tray_menu_ids_map_to_expected_actions() {
        assert_eq!(
            parse_tray_menu_action(MENU_SHOW_MAIN_ID),
            Some(TrayMenuAction::ShowMain)
        );
        assert_eq!(
            parse_tray_menu_action(MENU_QUICK_SEARCH_ID),
            Some(TrayMenuAction::QuickSearch)
        );
        assert_eq!(
            parse_tray_menu_action(MENU_SELECTION_CAPTURE_ID),
            Some(TrayMenuAction::ToggleSelectionCapture)
        );
        assert_eq!(
            parse_tray_menu_action(MENU_QUIT_ID),
            Some(TrayMenuAction::Quit)
        );
        assert_eq!(
            format_selection_capture_menu_label(false, Locale::ZhCn),
            "划词添加"
        );
        assert_eq!(
            format_selection_capture_menu_label(true, Locale::ZhCn),
            "划词添加（需辅助功能权限）"
        );
        assert_eq!(
            format_selection_capture_menu_label(false, Locale::En),
            "Selection Capture"
        );
        assert_eq!(
            format_selection_capture_menu_label(true, Locale::En),
            "Selection Capture (Accessibility required)"
        );
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                format_quick_search_menu_label("Alt+Space", true, Locale::ZhCn),
                "快速搜索（Option+Space）"
            );
            assert_eq!(
                format_quick_search_menu_label("Alt+Space", true, Locale::En),
                "Quick Search (Option+Space)"
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(
                format_quick_search_menu_label("Alt+Space", true, Locale::ZhCn),
                "快速搜索（Alt+Space）"
            );
            assert_eq!(
                format_quick_search_menu_label("Alt+Space", true, Locale::En),
                "Quick Search (Alt+Space)"
            );
        }
        assert_eq!(
            format_quick_search_menu_label("Alt+Space", false, Locale::ZhCn),
            "快速搜索"
        );
        assert_eq!(
            format_quick_search_menu_label("Alt+Space", false, Locale::En),
            "Quick Search"
        );
        assert_eq!(parse_tray_menu_action("unknown"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_tray_template_icon_decodes_cleanly() {
        let icon = tauri::image::Image::from_bytes(MACOS_TRAY_TEMPLATE_PNG)
            .expect("macOS monochrome tray PNG must decode cleanly");
        assert_eq!(icon.width(), 44);
        assert_eq!(icon.height(), 44);
    }

    #[test]
    fn only_left_click_up_and_left_double_click_restore_main_window() {
        assert!(should_show_main_on_tray_event(&click_event(
            MouseButton::Left,
            MouseButtonState::Up
        )));
        assert!(should_show_main_on_tray_event(&double_click_event(
            MouseButton::Left
        )));

        assert!(!should_show_main_on_tray_event(&click_event(
            MouseButton::Left,
            MouseButtonState::Down
        )));
        assert!(!should_show_main_on_tray_event(&click_event(
            MouseButton::Right,
            MouseButtonState::Up
        )));
        assert!(!should_show_main_on_tray_event(&click_event(
            MouseButton::Right,
            MouseButtonState::Down
        )));
        assert!(!should_show_main_on_tray_event(&click_event(
            MouseButton::Middle,
            MouseButtonState::Up
        )));
        assert!(!should_show_main_on_tray_event(&double_click_event(
            MouseButton::Right
        )));
        assert!(!should_show_main_on_tray_event(&TrayIconEvent::Enter {
            id: TrayIconId::new(TRAY_ID),
            position: PhysicalPosition::default(),
            rect: Rect::default(),
        }));
    }
}
