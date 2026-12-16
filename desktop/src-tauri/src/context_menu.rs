//! Windows File Explorer classic context-menu registration (`HKCU\Software\Classes`).
//!
//! Stores user preferences in `<app_config_dir>/context-menu.json` (defaulting
//! to `enabled = true, includeBackground = true`), skips automatic startup
//! writes in `InstallKind::Dev` or when `INFOWORLD_DISABLE_CONTEXT_MENU=1`, and
//! reconciles the per-user shell verbs without requiring UAC or calling
//! `SHChangeNotify`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use inflow_core::{IwError, Locale};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const CONFIG_FILE_NAME: &str = "context-menu.json";
pub(crate) const DISABLE_CONTEXT_MENU_ENV: &str = "INFOWORLD_DISABLE_CONTEXT_MENU";
pub(crate) const MENU_LABEL: &str = "添加到信息流";
const MENU_LABEL_EN: &str = "Save to inflow";

/// Localized label used for the Windows Explorer verb (`MUIVerb`) and macOS Quick Action.
#[must_use]
pub(crate) const fn menu_label(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => MENU_LABEL,
        Locale::En => MENU_LABEL_EN,
    }
}
#[cfg(any(windows, test))]
pub(crate) const KEY_FILES: &str = r"Software\Classes\*\shell\InfoWorldAdd";
#[cfg(any(windows, test))]
pub(crate) const KEY_DIRECTORY: &str = r"Software\Classes\Directory\shell\InfoWorldAdd";
#[cfg(any(windows, test))]
pub(crate) const KEY_BACKGROUND: &str = r"Software\Classes\Directory\Background\shell\InfoWorldAdd";

/// Formats the Windows `Icon` registry value for the shell verb.
#[cfg(any(windows, test))]
pub(crate) fn format_context_menu_icon(exe_path: &Path) -> String {
    format!("{},0", crate::autostart::clean_exe_path(exe_path))
}

/// Formats the Windows `command` value passing `--capture-path` and `placeholder`
/// (`"%1"` for files/folders or `r"%V\."` for directory background).
#[cfg(any(windows, test))]
pub(crate) fn format_context_menu_command(exe_path: &Path, placeholder: &str) -> String {
    format!(
        "\"{}\" --capture-path \"{placeholder}\"",
        crate::autostart::clean_exe_path(exe_path)
    )
}

/// Persisted desktop shell preferences for Explorer context-menu integration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContextMenuConfig {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
    #[serde(default = "default_true")]
    pub(crate) include_background: bool,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_true() -> bool {
    true
}

impl Default for ContextMenuConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            enabled: true,
            include_background: true,
        }
    }
}

/// Wire view returned by `get_context_menu_settings` and `update_context_menu_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextMenuSettingsView {
    pub enabled: bool,
    pub include_background: bool,
    pub registered: bool,
    pub background_registered: bool,
    pub supported: bool,
    pub skipped_in_dev: bool,
    pub error_message: Option<String>,
}

/// Partial update payload accepted by `update_context_menu_settings`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextMenuSettingsInput {
    pub enabled: Option<bool>,
    pub include_background: Option<bool>,
}

/// Live registration flags read from the host backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ContextMenuRegistrationStatus {
    pub(crate) files: bool,
    pub(crate) directory: bool,
    pub(crate) background: bool,
}

/// Loads persisted context-menu config; missing or invalid JSON falls back to defaults.
pub(crate) fn load_config(path: &Path) -> ContextMenuConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return ContextMenuConfig::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<ContextMenuConfig>(&raw) else {
        return ContextMenuConfig::default();
    };
    parsed.version = CONFIG_VERSION;
    parsed
}

/// Persists context-menu config atomically via a sibling `.tmp` file.
pub(crate) fn save_config(path: &Path, config: &ContextMenuConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| format!("无法创建配置目录：{error}"))?;
        }
    }
    let payload = serde_json::to_string_pretty(config)
        .map_err(|error| format!("无法序列化右键菜单配置：{error}"))?;
    let temp_name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => format!("{name}.tmp"),
        None => "context-menu.json.tmp".to_owned(),
    };
    let temp = path.with_file_name(temp_name);
    fs::write(&temp, payload).map_err(|error| format!("无法写入右键菜单配置：{error}"))?;
    if let Err(rename_err) = fs::rename(&temp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(retry_err) = fs::rename(&temp, path) {
                let _ = fs::remove_file(&temp);
                return Err(format!("无法保存右键菜单配置：{retry_err}"));
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(format!("无法保存右键菜单配置：{rename_err}"));
        }
    }
    Ok(())
}

/// Abstraction over OS context-menu registration so unit tests never touch host registry keys.
pub(crate) trait ContextMenuBackend: Send + Sync {
    fn is_supported(&self) -> bool;
    fn status(&self) -> Result<ContextMenuRegistrationStatus, String>;
    fn enable(&self, exe_path: &Path, include_background: bool) -> Result<(), String>;
    fn enable_for_locale(
        &self,
        exe_path: &Path,
        include_background: bool,
        _locale: Locale,
    ) -> Result<(), String> {
        self.enable(exe_path, include_background)
    }
    fn disable(&self) -> Result<(), String>;
}

#[cfg(any(target_os = "macos", test))]
pub(crate) struct MacosQuickActionBackend {
    home_dir: Option<PathBuf>,
}

#[cfg(any(target_os = "macos", test))]
impl MacosQuickActionBackend {
    #[cfg(target_os = "macos")]
    pub(crate) fn new() -> Self {
        let home_dir = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from);
        Self { home_dir }
    }

    #[cfg(test)]
    pub(crate) fn with_home_dir(home: &Path) -> Self {
        Self {
            home_dir: Some(home.to_path_buf()),
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl ContextMenuBackend for MacosQuickActionBackend {
    fn is_supported(&self) -> bool {
        self.home_dir.is_some()
    }

    fn status(&self) -> Result<ContextMenuRegistrationStatus, String> {
        let installed = self.home_dir.as_deref().is_some_and(|home| {
            Locale::ALL.iter().copied().any(|locale| {
                let dir = crate::macos_services::resolve_quick_action_dir_for_locale(home, locale);
                crate::macos_services::is_quick_action_installed(&dir)
            })
        });
        Ok(ContextMenuRegistrationStatus {
            files: installed,
            directory: installed,
            background: installed,
        })
    }

    fn enable(&self, exe_path: &Path, include_background: bool) -> Result<(), String> {
        self.enable_for_locale(exe_path, include_background, Locale::ZhCn)
    }

    fn enable_for_locale(
        &self,
        exe_path: &Path,
        _include_background: bool,
        locale: Locale,
    ) -> Result<(), String> {
        let home = self
            .home_dir
            .as_deref()
            .ok_or_else(|| "无法定位 ~/Library/Services/ 目录，暂无法启用快速操作。".to_owned())?;
        crate::macos_services::install_quick_action_for_locale(home, exe_path, locale)
    }

    fn disable(&self) -> Result<(), String> {
        let Some(home) = self.home_dir.as_deref() else {
            return Ok(());
        };
        for locale in Locale::ALL.iter().copied() {
            let dir = crate::macos_services::resolve_quick_action_dir_for_locale(home, locale);
            crate::macos_services::remove_quick_action(&dir)?;
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use std::path::Path;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };

    use super::{
        format_context_menu_command, format_context_menu_icon, menu_label, ContextMenuBackend,
        ContextMenuRegistrationStatus, KEY_BACKGROUND, KEY_DIRECTORY, KEY_FILES,
    };
    use inflow_core::Locale;

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    fn to_wide_null(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn write_reg_sz(hkey: HKEY, name: Option<&str>, value: &str) -> Result<(), String> {
        let wide_name = name.map(to_wide_null);
        let value_name = match wide_name.as_ref() {
            Some(buf) => PCWSTR(buf.as_ptr()),
            None => PCWSTR::null(),
        };
        let wide_val = to_wide_null(value);
        let bytes: Vec<u8> = wide_val.into_iter().flat_map(u16::to_le_bytes).collect();
        let set_err = unsafe { RegSetValueExW(hkey, value_name, None, REG_SZ, Some(&bytes)) };
        if set_err != ERROR_SUCCESS {
            return Err(format!(
                "无法写入 Windows 右键菜单注册表键值（错误码 {}）。",
                set_err.0
            ));
        }
        Ok(())
    }

    fn write_shell_verb(
        subkey: &str,
        label: &str,
        icon: &str,
        command: &str,
        multi_select_document: bool,
    ) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey = HKEY::default();
        let create_err = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
        };
        if create_err != ERROR_SUCCESS {
            return Err(format!(
                "无法创建 Windows 右键菜单注册表项（错误码 {}）。",
                create_err.0
            ));
        }
        let _verb_guard = RegKeyGuard(hkey);

        write_reg_sz(hkey, Some("MUIVerb"), label)?;
        write_reg_sz(hkey, Some("Icon"), icon)?;
        if multi_select_document {
            write_reg_sz(hkey, Some("MultiSelectModel"), "Document")?;
        }

        let cmd_subkey = format!(r"{subkey}\command");
        let cmd_subkey_w = to_wide_null(&cmd_subkey);
        let mut cmd_hkey = HKEY::default();
        let cmd_err = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(cmd_subkey_w.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut cmd_hkey,
                None,
            )
        };
        if cmd_err != ERROR_SUCCESS {
            return Err(format!(
                "无法创建 Windows 右键菜单命令注册表项（错误码 {}）。",
                cmd_err.0
            ));
        }
        let _cmd_guard = RegKeyGuard(cmd_hkey);
        write_reg_sz(cmd_hkey, None, command)
    }

    fn delete_shell_verb(subkey: &str) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey);
        let err = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr())) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        Err(format!(
            "无法清理 Windows 右键菜单注册表项（错误码 {}）。",
            err.0
        ))
    }

    fn has_shell_verb(subkey: &str) -> Result<bool, String> {
        let cmd_subkey = format!(r"{subkey}\command");
        let cmd_subkey_w = to_wide_null(&cmd_subkey);
        let mut hkey = HKEY::default();
        let open_err = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(cmd_subkey_w.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if open_err == ERROR_FILE_NOT_FOUND || open_err == ERROR_PATH_NOT_FOUND {
            return Ok(false);
        }
        if open_err != ERROR_SUCCESS {
            return Err(format!(
                "无法读取 Windows 右键菜单注册表项（错误码 {}）。",
                open_err.0
            ));
        }
        let _guard = RegKeyGuard(hkey);

        let mut value_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        let query_err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut value_type),
                None,
                Some(&mut byte_len),
            )
        };
        if query_err == ERROR_FILE_NOT_FOUND || query_err == ERROR_PATH_NOT_FOUND {
            return Ok(false);
        }
        if query_err != ERROR_SUCCESS {
            return Err(format!(
                "无法查询 Windows 右键菜单命令键值（错误码 {}）。",
                query_err.0
            ));
        }
        Ok((value_type == REG_SZ || value_type == REG_EXPAND_SZ) && byte_len > 2)
    }

    pub(super) struct WindowsRegistryBackend;

    impl ContextMenuBackend for WindowsRegistryBackend {
        fn is_supported(&self) -> bool {
            true
        }

        fn status(&self) -> Result<ContextMenuRegistrationStatus, String> {
            Ok(ContextMenuRegistrationStatus {
                files: has_shell_verb(KEY_FILES)?,
                directory: has_shell_verb(KEY_DIRECTORY)?,
                background: has_shell_verb(KEY_BACKGROUND)?,
            })
        }

        fn enable(&self, exe_path: &Path, include_background: bool) -> Result<(), String> {
            self.enable_for_locale(exe_path, include_background, Locale::ZhCn)
        }

        fn enable_for_locale(
            &self,
            exe_path: &Path,
            include_background: bool,
            locale: Locale,
        ) -> Result<(), String> {
            let label = menu_label(locale);
            let icon = format_context_menu_icon(exe_path);
            let item_cmd = format_context_menu_command(exe_path, "%1");
            write_shell_verb(KEY_FILES, label, &icon, &item_cmd, true)?;
            write_shell_verb(KEY_DIRECTORY, label, &icon, &item_cmd, true)?;
            if include_background {
                let bg_cmd = format_context_menu_command(exe_path, r"%V\.");
                write_shell_verb(KEY_BACKGROUND, label, &icon, &bg_cmd, false)?;
            } else {
                delete_shell_verb(KEY_BACKGROUND)?;
            }
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            delete_shell_verb(KEY_FILES)?;
            delete_shell_verb(KEY_DIRECTORY)?;
            delete_shell_verb(KEY_BACKGROUND)?;
            Ok(())
        }
    }

    pub(super) fn default_backend() -> Box<dyn ContextMenuBackend> {
        Box::new(WindowsRegistryBackend)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{ContextMenuBackend, MacosQuickActionBackend};

    pub(super) fn default_backend() -> Box<dyn ContextMenuBackend> {
        Box::new(MacosQuickActionBackend::new())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::path::Path;

    use super::{ContextMenuBackend, ContextMenuRegistrationStatus};

    struct UnsupportedBackend;

    impl ContextMenuBackend for UnsupportedBackend {
        fn is_supported(&self) -> bool {
            false
        }

        fn status(&self) -> Result<ContextMenuRegistrationStatus, String> {
            Ok(ContextMenuRegistrationStatus::default())
        }

        fn enable(&self, _exe_path: &Path, _include_background: bool) -> Result<(), String> {
            Err("当前平台暂不支持系统右键菜单。".to_owned())
        }

        fn disable(&self) -> Result<(), String> {
            Ok(())
        }
    }

    pub(super) fn default_backend() -> Box<dyn ContextMenuBackend> {
        Box::new(UnsupportedBackend)
    }
}

struct ManagerState {
    config: ContextMenuConfig,
    status: ContextMenuRegistrationStatus,
    skipped_in_dev: bool,
    error_message: Option<String>,
}

/// Shared Tauri state owning Explorer context-menu preferences and HKCU registration sync.
pub struct ContextMenuManager {
    config_path: Option<PathBuf>,
    exe_path: Option<PathBuf>,
    skip_sync: bool,
    backend: Box<dyn ContextMenuBackend>,
    state: Mutex<ManagerState>,
}

impl ContextMenuManager {
    /// Load persisted preferences (defaulting to enabled) and sync Windows Explorer
    /// shell verbs on startup, skipping writes under `Dev` or `INFOWORLD_DISABLE_CONTEXT_MENU=1`.
    pub fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        let config_path = app
            .path()
            .app_config_dir()
            .ok()
            .map(|dir| dir.join(CONFIG_FILE_NAME));
        let exe_path = std::env::current_exe().ok();
        let skip_sync = std::env::var(DISABLE_CONTEXT_MENU_ENV)
            .ok()
            .is_some_and(|val| val == "1" || val.eq_ignore_ascii_case("true"));
        if skip_sync {
            let config = config_path.as_deref().map(load_config).unwrap_or_default();
            return Self {
                config_path,
                exe_path,
                skip_sync: true,
                backend: platform::default_backend(),
                state: Mutex::new(ManagerState {
                    config,
                    status: ContextMenuRegistrationStatus::default(),
                    skipped_in_dev: false,
                    error_message: None,
                }),
            };
        }

        let is_dev =
            crate::updater::detect_install_kind(exe_path.as_deref(), cfg!(debug_assertions))
                == inflow_updater::manifest::InstallKind::Dev;
        let locale = crate::locale::current_locale(app);

        Self::new_with_backend_for_locale(
            config_path,
            exe_path,
            is_dev,
            platform::default_backend(),
            locale,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_backend(
        config_path: Option<PathBuf>,
        exe_path: Option<PathBuf>,
        is_dev: bool,
        backend: Box<dyn ContextMenuBackend>,
    ) -> Self {
        Self::new_with_backend_for_locale(config_path, exe_path, is_dev, backend, Locale::ZhCn)
    }

    pub(crate) fn new_with_backend_for_locale(
        config_path: Option<PathBuf>,
        exe_path: Option<PathBuf>,
        is_dev: bool,
        backend: Box<dyn ContextMenuBackend>,
        locale: Locale,
    ) -> Self {
        let existed = config_path.as_deref().is_some_and(Path::exists);
        let config = config_path.as_deref().map(load_config).unwrap_or_default();

        let (status, skipped_in_dev, error_message) = if !backend.is_supported() {
            (ContextMenuRegistrationStatus::default(), false, None)
        } else if is_dev {
            match backend.status() {
                Ok(status) => (status, true, None),
                Err(error) => (ContextMenuRegistrationStatus::default(), true, Some(error)),
            }
        } else if config.enabled {
            match exe_path.as_deref() {
                Some(exe) => {
                    match backend.enable_for_locale(exe, config.include_background, locale) {
                        Ok(()) => {
                            if !existed {
                                if let Some(path) = config_path.as_deref() {
                                    let _ = save_config(path, &config);
                                }
                            }
                            (
                                ContextMenuRegistrationStatus {
                                    files: true,
                                    directory: true,
                                    background: config.include_background,
                                },
                                false,
                                None,
                            )
                        }
                        Err(error) => (backend.status().unwrap_or_default(), false, Some(error)),
                    }
                }
                None => (
                    backend.status().unwrap_or_default(),
                    false,
                    Some("无法解析当前可执行文件路径。".to_owned()),
                ),
            }
        } else {
            match backend.disable() {
                Ok(()) => (ContextMenuRegistrationStatus::default(), false, None),
                Err(error) => (backend.status().unwrap_or_default(), false, Some(error)),
            }
        };

        Self {
            config_path,
            exe_path,
            skip_sync: false,
            backend,
            state: Mutex::new(ManagerState {
                config,
                status,
                skipped_in_dev,
                error_message,
            }),
        }
    }

    /// Read current settings and live registration status.
    pub fn settings_view(&self) -> ContextMenuSettingsView {
        let supported = self.backend.is_supported();
        let live_status = if supported {
            Some(self.backend.status())
        } else {
            None
        };

        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (status, error_message) = match live_status {
            Some(Ok(actual)) => (actual, guard.error_message.clone()),
            Some(Err(err)) => (guard.status, Some(err)),
            None => (ContextMenuRegistrationStatus::default(), None),
        };

        ContextMenuSettingsView {
            enabled: guard.config.enabled,
            include_background: guard.config.include_background,
            registered: status.files && status.directory,
            background_registered: status.background,
            supported,
            skipped_in_dev: guard.skipped_in_dev,
            error_message,
        }
    }

    /// Apply and persist partial setting updates using the default Chinese label (tests).
    #[cfg(test)]
    pub fn update_settings(
        &self,
        input: ContextMenuSettingsInput,
    ) -> Result<ContextMenuSettingsView, IwError> {
        self.update_settings_for_locale(input, Locale::ZhCn)
    }

    /// Apply and persist partial setting updates; explicit toggles execute even in `Dev`.
    pub fn update_settings_for_locale(
        &self,
        input: ContextMenuSettingsInput,
        locale: Locale,
    ) -> Result<ContextMenuSettingsView, IwError> {
        if !self.backend.is_supported() {
            return Err(
                IwError::unsupported_operation("当前平台暂不支持系统右键菜单。")
                    .with_detail("reason", "context_menu_unsupported"),
            );
        }

        let (next_enabled, next_include_background) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                input.enabled.unwrap_or(guard.config.enabled),
                input
                    .include_background
                    .unwrap_or(guard.config.include_background),
            )
        };

        if next_enabled {
            let exe = self.exe_path.as_deref().ok_or_else(|| {
                IwError::internal("无法解析当前可执行文件路径。")
                    .with_detail("reason", "exe_path_unavailable")
            })?;
            self.backend
                .enable_for_locale(exe, next_include_background, locale)
                .map_err(|message| {
                    let reason = crate::autostart::bundle_error_reason(&message)
                        .unwrap_or("context_menu_enable_failed");
                    IwError::internal(message).with_detail("reason", reason)
                })?;
        } else {
            self.backend.disable().map_err(|message| {
                IwError::internal(message).with_detail("reason", "context_menu_disable_failed")
            })?;
        }

        let next_config = ContextMenuConfig {
            version: CONFIG_VERSION,
            enabled: next_enabled,
            include_background: next_include_background,
        };
        if let Some(path) = self.config_path.as_deref() {
            save_config(path, &next_config).map_err(|message| {
                IwError::internal(message).with_detail("reason", "context_menu_save_failed")
            })?;
        }

        let applied_status = ContextMenuRegistrationStatus {
            files: next_enabled,
            directory: next_enabled,
            background: next_enabled && next_include_background,
        };

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.config = next_config;
        guard.status = applied_status;
        guard.skipped_in_dev = false;
        guard.error_message = None;

        Ok(ContextMenuSettingsView {
            enabled: guard.config.enabled,
            include_background: guard.config.include_background,
            registered: applied_status.files && applied_status.directory,
            background_registered: applied_status.background,
            supported: true,
            skipped_in_dev: false,
            error_message: None,
        })
    }

    /// Re-write the registered context-menu verb/workflow for `locale` when active
    /// and not skipped in development or via `INFOWORLD_DISABLE_CONTEXT_MENU=1`.
    pub fn sync_locale(&self, locale: Locale) {
        if self.skip_sync || !self.backend.is_supported() {
            return;
        }
        let (enabled, include_background, skipped_in_dev) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.config.enabled,
                guard.config.include_background,
                guard.skipped_in_dev,
            )
        };
        if !enabled || skipped_in_dev {
            return;
        }
        let Some(exe) = self.exe_path.as_deref() else {
            return;
        };
        let outcome = self
            .backend
            .enable_for_locale(exe, include_background, locale);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.error_message = outcome.err();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use inflow_testkit::TempDataDir;

    use super::*;

    #[derive(Default)]
    struct MockBackendState {
        supported: bool,
        files: bool,
        directory: bool,
        background: bool,
        last_exe: Option<PathBuf>,
        last_include_background: Option<bool>,
        last_locale: Option<Locale>,
        enable_calls: usize,
        disable_calls: usize,
        fail_enable: Option<String>,
        fail_disable: Option<String>,
        fail_status: Option<String>,
    }

    struct MockBackend {
        state: Arc<Mutex<MockBackendState>>,
    }

    impl MockBackend {
        fn new(state: MockBackendState) -> (Self, Arc<Mutex<MockBackendState>>) {
            let shared = Arc::new(Mutex::new(state));
            (
                Self {
                    state: Arc::clone(&shared),
                },
                shared,
            )
        }
    }

    impl ContextMenuBackend for MockBackend {
        fn is_supported(&self) -> bool {
            self.state.lock().unwrap().supported
        }

        fn status(&self) -> Result<ContextMenuRegistrationStatus, String> {
            let guard = self.state.lock().unwrap();
            if let Some(err) = &guard.fail_status {
                return Err(err.clone());
            }
            Ok(ContextMenuRegistrationStatus {
                files: guard.files,
                directory: guard.directory,
                background: guard.background,
            })
        }

        fn enable(&self, exe_path: &Path, include_background: bool) -> Result<(), String> {
            self.enable_for_locale(exe_path, include_background, Locale::ZhCn)
        }

        fn enable_for_locale(
            &self,
            exe_path: &Path,
            include_background: bool,
            locale: Locale,
        ) -> Result<(), String> {
            let mut guard = self.state.lock().unwrap();
            guard.enable_calls += 1;
            if let Some(err) = &guard.fail_enable {
                return Err(err.clone());
            }
            guard.files = true;
            guard.directory = true;
            guard.background = include_background;
            guard.last_exe = Some(exe_path.to_path_buf());
            guard.last_include_background = Some(include_background);
            guard.last_locale = Some(locale);
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            let mut guard = self.state.lock().unwrap();
            guard.disable_calls += 1;
            if let Some(err) = &guard.fail_disable {
                return Err(err.clone());
            }
            guard.files = false;
            guard.directory = false;
            guard.background = false;
            Ok(())
        }
    }

    #[test]
    fn format_icon_and_command_strip_verbatim_prefix_and_quote_paths() {
        let local = Path::new(r"\\?\C:\Program Files\信息流\inflow-desktop.exe");
        assert_eq!(
            format_context_menu_icon(local),
            r"C:\Program Files\信息流\inflow-desktop.exe,0"
        );
        assert_eq!(
            format_context_menu_command(local, "%1"),
            r#""C:\Program Files\信息流\inflow-desktop.exe" --capture-path "%1""#
        );
        assert_eq!(
            format_context_menu_command(local, r"%V\."),
            r#""C:\Program Files\信息流\inflow-desktop.exe" --capture-path "%V\.""#
        );

        let unc = Path::new(r"\\?\UNC\server\共享目录\inflow-desktop.exe");
        assert_eq!(
            format_context_menu_icon(unc),
            r"\\server\共享目录\inflow-desktop.exe,0"
        );
        assert_eq!(
            format_context_menu_command(unc, "%1"),
            r#""\\server\共享目录\inflow-desktop.exe" --capture-path "%1""#
        );
    }

    #[test]
    fn config_defaults_enabled_roundtrips_and_recovers_from_corrupt_json() {
        let dir = TempDataDir::new();
        let config_path = dir.path().join("cfg").join(CONFIG_FILE_NAME);

        let initial = load_config(&config_path);
        assert_eq!(initial, ContextMenuConfig::default());
        assert!(initial.enabled);
        assert!(initial.include_background);

        let saved = ContextMenuConfig {
            version: 99,
            enabled: false,
            include_background: false,
        };
        save_config(&config_path, &saved).expect("save config");
        let reloaded = load_config(&config_path);
        assert_eq!(reloaded.version, CONFIG_VERSION);
        assert!(!reloaded.enabled);
        assert!(!reloaded.include_background);

        fs::write(&config_path, "{broken-json").expect("corrupt json");
        let recovered = load_config(&config_path);
        assert_eq!(recovered, ContextMenuConfig::default());
    }

    #[test]
    fn first_launch_registers_all_three_keys_and_persists_config() {
        let dir = TempDataDir::new();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let exe_path = dir.path().join("inflow-desktop.exe");
        let (backend, shared) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });

        let manager = ContextMenuManager::new_with_backend(
            Some(config_path.clone()),
            Some(exe_path.clone()),
            false,
            Box::new(backend),
        );

        let view = manager.settings_view();
        assert!(view.enabled);
        assert!(view.include_background);
        assert!(view.registered);
        assert!(view.background_registered);
        assert!(view.supported);
        assert!(!view.skipped_in_dev);
        assert_eq!(view.error_message, None);
        assert!(config_path.is_file());

        let state = shared.lock().unwrap();
        assert_eq!(state.enable_calls, 1);
        assert_eq!(state.disable_calls, 0);
        assert_eq!(state.last_exe.as_deref(), Some(exe_path.as_path()));
        assert_eq!(state.last_include_background, Some(true));
    }

    #[test]
    fn dev_mode_skips_automatic_startup_writes_for_both_empty_and_existing_registry() {
        let dir = TempDataDir::new();
        let dev_exe = dir.path().join("target").join("debug").join("inflow.exe");

        // Empty registry in Dev mode stays untouched.
        let cfg1 = dir.path().join("empty").join(CONFIG_FILE_NAME);
        let (backend1, shared1) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });
        let mgr1 = ContextMenuManager::new_with_backend(
            Some(cfg1.clone()),
            Some(dev_exe.clone()),
            true,
            Box::new(backend1),
        );
        let view1 = mgr1.settings_view();
        assert!(view1.enabled);
        assert!(!view1.registered);
        assert!(!view1.background_registered);
        assert!(view1.skipped_in_dev);
        assert!(!cfg1.exists());
        {
            let state1 = shared1.lock().unwrap();
            assert_eq!(state1.enable_calls, 0);
            assert_eq!(state1.disable_calls, 0);
        }

        // Pre-existing release registry stays untouched when Dev launches, even if config says disabled.
        let cfg2 = dir.path().join("existing").join(CONFIG_FILE_NAME);
        save_config(
            &cfg2,
            &ContextMenuConfig {
                version: CONFIG_VERSION,
                enabled: false,
                include_background: false,
            },
        )
        .expect("write disabled dev config");
        let (backend2, shared2) = MockBackend::new(MockBackendState {
            supported: true,
            files: true,
            directory: true,
            background: true,
            ..Default::default()
        });
        let mgr2 = ContextMenuManager::new_with_backend(
            Some(cfg2),
            Some(dev_exe),
            true,
            Box::new(backend2),
        );
        let view2 = mgr2.settings_view();
        assert!(!view2.enabled);
        assert!(view2.registered);
        assert!(view2.background_registered);
        assert!(view2.skipped_in_dev);
        {
            let state2 = shared2.lock().unwrap();
            assert_eq!(state2.enable_calls, 0);
            assert_eq!(state2.disable_calls, 0);
        }

        // Explicit user toggle applies immediately and clears skipped_in_dev.
        let toggled = mgr2
            .update_settings(ContextMenuSettingsInput {
                enabled: Some(true),
                include_background: Some(true),
            })
            .expect("explicit toggle in dev succeeds");
        assert!(toggled.enabled);
        assert!(toggled.registered);
        assert!(toggled.background_registered);
        assert!(!toggled.skipped_in_dev);
        assert_eq!(shared2.lock().unwrap().enable_calls, 1);
    }

    #[test]
    fn update_settings_merges_partial_fields_and_toggles_background_independently() {
        let dir = TempDataDir::new();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let exe_path = dir.path().join("inflow-desktop.exe");
        let (backend, shared) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });
        let manager = ContextMenuManager::new_with_backend(
            Some(config_path.clone()),
            Some(exe_path),
            false,
            Box::new(backend),
        );

        let no_bg = manager
            .update_settings(ContextMenuSettingsInput {
                enabled: None,
                include_background: Some(false),
            })
            .expect("disable background only");
        assert!(no_bg.enabled);
        assert!(!no_bg.include_background);
        assert!(no_bg.registered);
        assert!(!no_bg.background_registered);

        let disabled = manager
            .update_settings(ContextMenuSettingsInput {
                enabled: Some(false),
                include_background: None,
            })
            .expect("disable all");
        assert!(!disabled.enabled);
        assert!(!disabled.include_background);
        assert!(!disabled.registered);
        assert!(!disabled.background_registered);

        let restored = manager
            .update_settings(ContextMenuSettingsInput {
                enabled: Some(true),
                include_background: Some(true),
            })
            .expect("re-enable all");
        assert!(restored.enabled);
        assert!(restored.include_background);
        assert!(restored.registered);
        assert!(restored.background_registered);
        assert!(load_config(&config_path).include_background);

        let state = shared.lock().unwrap();
        assert_eq!(state.enable_calls, 3);
        assert_eq!(state.disable_calls, 1);
    }

    #[test]
    fn unsupported_backend_reports_unsupported_and_rejects_updates() {
        let (backend, _shared) = MockBackend::new(MockBackendState {
            supported: false,
            ..Default::default()
        });
        let manager = ContextMenuManager::new_with_backend(None, None, false, Box::new(backend));

        let view = manager.settings_view();
        assert!(!view.supported);
        assert!(!view.registered);
        assert!(!view.background_registered);
        assert!(!view.skipped_in_dev);
        assert_eq!(view.error_message, None);

        let err = manager
            .update_settings(ContextMenuSettingsInput {
                enabled: Some(true),
                include_background: Some(true),
            })
            .expect_err("unsupported platform rejects toggle");
        assert_eq!(err.code(), inflow_core::ErrorCode::UnsupportedOperation);
    }

    #[test]
    fn nsis_hooks_and_windows_config_clean_up_all_context_menu_and_native_messaging_keys() {
        let win_conf_raw = include_str!("../tauri.windows.conf.json");
        let win_conf: serde_json::Value =
            serde_json::from_str(win_conf_raw).expect("valid tauri.windows.conf.json");
        assert_eq!(
            win_conf["bundle"]["windows"]["nsis"]["installerHooks"],
            "windows/hooks.nsh"
        );

        let hooks = include_str!("../windows/hooks.nsh");
        assert!(hooks.is_ascii(), "hooks.nsh must stay pure ASCII");
        assert!(hooks.contains("NSIS_HOOK_POSTUNINSTALL"));
        assert!(hooks.contains("$UpdateMode <> 1"));
        for expected in [
            r#"DeleteRegKey HKCU "Software\Classes\*\shell\InfoWorldAdd""#,
            r#"DeleteRegKey HKCU "Software\Classes\Directory\shell\InfoWorldAdd""#,
            r#"DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\InfoWorldAdd""#,
            r#"DeleteRegKey HKCU "Software\Google\Chrome\NativeMessagingHosts\com.inflow.desktop""#,
            r#"DeleteRegKey HKCU "Software\Microsoft\Edge\NativeMessagingHosts\com.inflow.desktop""#,
            r#"DeleteRegKey HKCU "Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.inflow.desktop""#,
            r#"DeleteRegKey HKCU "Software\Chromium\NativeMessagingHosts\com.inflow.desktop""#,
            r#"DeleteRegKey HKCU "Software\Mozilla\NativeMessagingHosts\com.inflow.desktop""#,
        ] {
            assert!(hooks.contains(expected), "hooks.nsh missing: {expected}");
        }
        assert!(!hooks.contains(r"Drive\shell"));
        assert!(!hooks.contains(r"DesktopBackground\shell"));
    }

    #[test]
    fn macos_quick_action_backend_installs_checks_and_removes_workflow() {
        let dir = TempDataDir::new();
        let backend = MacosQuickActionBackend::with_home_dir(dir.path());
        assert!(backend.is_supported());
        assert_eq!(
            backend.status().unwrap(),
            ContextMenuRegistrationStatus::default()
        );

        assert!(backend
            .enable(
                Path::new("/Volumes/InfoWorld/InfoWorld.app/Contents/MacOS/inflow-desktop"),
                true,
            )
            .is_err());

        backend
            .enable(
                Path::new("/Applications/InfoWorld.app/Contents/MacOS/inflow-desktop"),
                false,
            )
            .expect("install macos quick action");
        assert_eq!(
            backend.status().unwrap(),
            ContextMenuRegistrationStatus {
                files: true,
                directory: true,
                background: true,
            }
        );

        backend.disable().expect("remove macos quick action");
        assert_eq!(
            backend.status().unwrap(),
            ContextMenuRegistrationStatus::default()
        );
    }

    #[test]
    fn macos_quick_action_switches_locale_and_cleans_previous_workflow() {
        let dir = TempDataDir::new();
        let backend = MacosQuickActionBackend::with_home_dir(dir.path());
        let exe = Path::new("/Applications/InfoWorld.app/Contents/MacOS/inflow-desktop");
        let zh_dir =
            crate::macos_services::resolve_quick_action_dir_for_locale(dir.path(), Locale::ZhCn);
        let en_dir =
            crate::macos_services::resolve_quick_action_dir_for_locale(dir.path(), Locale::En);

        backend
            .enable_for_locale(exe, true, Locale::ZhCn)
            .expect("install zh-CN workflow");
        assert!(crate::macos_services::is_quick_action_installed(&zh_dir));
        assert!(!en_dir.exists());

        backend
            .enable_for_locale(exe, true, Locale::En)
            .expect("switch to en workflow");
        assert!(!zh_dir.exists());
        assert!(crate::macos_services::is_quick_action_installed(&en_dir));
        let plist = fs::read_to_string(en_dir.join("Contents").join("Info.plist")).unwrap();
        assert!(plist.contains("<string>Save to inflow</string>"));
        assert!(plist.contains(crate::macos_services::QUICK_ACTION_BUNDLE_ID));
        assert!(backend.status().unwrap().files);

        backend.disable().expect("disable removes en workflow");
        assert!(!en_dir.exists());
        assert!(!backend.status().unwrap().files);
    }

    #[test]
    fn sync_locale_respects_dev_and_enabled_flags() {
        let dir = TempDataDir::new();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let exe = PathBuf::from(r"C:\Program Files\inflow\inflow-desktop.exe");

        let (dev_backend, dev_state) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });
        let dev_mgr = ContextMenuManager::new_with_backend(
            Some(config_path.clone()),
            Some(exe.clone()),
            true,
            Box::new(dev_backend),
        );
        dev_mgr.sync_locale(Locale::En);
        assert_eq!(dev_state.lock().unwrap().enable_calls, 0);

        let (prod_backend, prod_state) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });
        let prod_mgr = ContextMenuManager::new_with_backend(
            Some(config_path),
            Some(exe),
            false,
            Box::new(prod_backend),
        );
        assert_eq!(prod_state.lock().unwrap().enable_calls, 1);
        prod_mgr.sync_locale(Locale::En);
        assert_eq!(prod_state.lock().unwrap().enable_calls, 2);
        assert_eq!(prod_state.lock().unwrap().last_locale, Some(Locale::En));

        prod_mgr
            .update_settings_for_locale(
                ContextMenuSettingsInput {
                    enabled: Some(false),
                    include_background: None,
                },
                Locale::En,
            )
            .unwrap();
        prod_mgr.sync_locale(Locale::ZhCn);
        assert_eq!(prod_state.lock().unwrap().enable_calls, 2);
    }
}
