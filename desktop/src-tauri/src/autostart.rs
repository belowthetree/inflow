//! OS login auto-start management via Windows `HKCU\...\Run` or macOS LaunchAgents.
//!
//! Stores the user preference in `<app_config_dir>/autostart.json` (defaulting
//! to `enabled = true`) and reconciles the OS startup entry during desktop startup
//! and whenever the user toggles it in Settings.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use inflow_core::IwError;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const CONFIG_FILE_NAME: &str = "autostart.json";
#[cfg(windows)]
pub(crate) const AUTOSTART_VALUE_NAME: &str = "InfoWorld";
#[cfg(any(target_os = "macos", test))]
pub(crate) const LAUNCH_AGENT_LABEL: &str = "com.inflow.desktop";
pub(crate) const AUTOSTART_ARG: &str = "--autostart";
#[cfg(windows)]
const RUN_KEY_SUBPATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const DISABLE_AUTOSTART_ENV: &str = "INFOWORLD_DISABLE_AUTOSTART";

/// Persisted desktop shell preference for auto-starting on OS login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutostartConfig {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_true() -> bool {
    true
}

impl Default for AutostartConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            enabled: true,
        }
    }
}

/// View returned by `get_autostart_settings` and `update_autostart_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutostartSettingsView {
    pub enabled: bool,
    pub registered: bool,
    pub supported: bool,
    pub error_message: Option<String>,
}

/// Payload accepted by `update_autostart_settings`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutostartSettingsInput {
    pub enabled: bool,
}

/// Strips Windows verbatim path prefixes (`\\?\UNC\` and `\\?\`) from an executable path.
#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn clean_exe_path(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        raw.into_owned()
    }
}

/// Formats the executable path as a quoted Windows startup launch string
/// carrying `--autostart` so login launches stay silent in tray + floating ball.
#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn format_launch_command(exe_path: &Path) -> String {
    let clean = clean_exe_path(exe_path);
    format!("\"{clean}\" {AUTOSTART_ARG}")
}

/// Validates that a macOS bundle/executable path is installed outside DMG
/// mounts and Gatekeeper AppTranslocation sandboxes before registering OS
/// integration entries.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn validate_macos_bundle_exe(
    exe_path: &Path,
    action_label: &str,
) -> Result<String, String> {
    let raw = exe_path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.starts_with('/') {
        return Err(format!(
            "无法定位应用可执行文件路径，暂无法{action_label}。"
        ));
    }
    if trimmed.starts_with("/Volumes/") || trimmed.contains("/AppTranslocation/") {
        return Err(format!(
            "请先将应用拖入“应用程序”文件夹后再{action_label}。"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Map known macOS bundle-location validation messages produced by
/// [`validate_macos_bundle_exe`] to stable error reasons without changing
/// backend `Result<_, String>` signatures.
pub(crate) fn bundle_error_reason(message: &str) -> Option<&'static str> {
    if message.contains("拖入“应用程序”") {
        Some("macos_app_translocated")
    } else if message.contains("无法定位应用可执行文件路径") {
        Some("exe_path_unavailable")
    } else {
        None
    }
}

/// Validates that a macOS executable path is installed outside DMG mounts and
/// Gatekeeper AppTranslocation sandboxes before writing a LaunchAgent entry.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn validate_macos_autostart_exe(exe_path: &Path) -> Result<String, String> {
    validate_macos_bundle_exe(exe_path, "开启开机启动")
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn escape_xml_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Renders the per-user LaunchAgent `.plist` payload launching `<exe> --autostart`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn render_launch_agent_plist(exe_path: &str) -> String {
    let escaped_label = escape_xml_text(LAUNCH_AGENT_LABEL);
    let escaped_exe = escape_xml_text(exe_path);
    let escaped_arg = escape_xml_text(AUTOSTART_ARG);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
  <key>Label</key>\n\
  <string>{escaped_label}</string>\n\
  <key>ProgramArguments</key>\n\
  <array>\n\
    <string>{escaped_exe}</string>\n\
    <string>{escaped_arg}</string>\n\
  </array>\n\
  <key>RunAtLoad</key>\n\
  <true/>\n\
  <key>ProcessType</key>\n\
  <string>Interactive</string>\n\
</dict>\n\
</plist>\n"
    )
}

/// Checks whether a CLI argument list contains the silent auto-start flag.
pub(crate) fn is_autostart_args<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .any(|arg| arg.as_ref().eq_ignore_ascii_case(AUTOSTART_ARG))
}

/// Returns `true` when the current process was launched via the `--autostart` flag.
#[allow(dead_code)]
pub(crate) fn is_autostart_launch() -> bool {
    is_autostart_args(std::env::args().skip(1))
}

/// Reveals the `main` window on normal manual launches, keeping it hidden on `--autostart`.
pub(crate) fn should_show_main_window_on_startup(launched_via_autostart: bool) -> bool {
    !launched_via_autostart
}

/// Loads persisted auto-start config; missing or invalid files fall back to
/// defaults (`enabled = true`).
pub(crate) fn load_config(path: &Path) -> AutostartConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return AutostartConfig::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<AutostartConfig>(&raw) else {
        return AutostartConfig::default();
    };
    parsed.version = CONFIG_VERSION;
    parsed
}

/// Persists auto-start config atomically via a sibling `.tmp` file.
pub(crate) fn save_config(path: &Path, config: &AutostartConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| format!("无法创建配置目录：{error}"))?;
        }
    }
    let payload = serde_json::to_string_pretty(config)
        .map_err(|error| format!("无法序列化开机启动配置：{error}"))?;
    let temp_name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => format!("{name}.tmp"),
        None => "autostart.json.tmp".to_owned(),
    };
    let temp = path.with_file_name(temp_name);
    fs::write(&temp, payload).map_err(|error| format!("无法写入开机启动配置：{error}"))?;
    if let Err(rename_err) = fs::rename(&temp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(retry_err) = fs::rename(&temp, path) {
                let _ = fs::remove_file(&temp);
                return Err(format!("无法保存开机启动配置：{retry_err}"));
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(format!("无法保存开机启动配置：{rename_err}"));
        }
    }
    Ok(())
}

/// Abstraction over OS startup registration so unit tests never touch the host registry.
pub(crate) trait AutostartBackend: Send + Sync {
    fn is_supported(&self) -> bool;
    fn is_registered(&self) -> Result<bool, String>;
    fn enable(&self, command: &str) -> Result<(), String>;
    fn disable(&self) -> Result<(), String>;
}

#[cfg(windows)]
mod platform {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };

    use super::{AutostartBackend, AUTOSTART_VALUE_NAME, RUN_KEY_SUBPATH};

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

    pub(super) struct WindowsRegistryBackend;

    impl AutostartBackend for WindowsRegistryBackend {
        fn is_supported(&self) -> bool {
            true
        }

        fn is_registered(&self) -> Result<bool, String> {
            let subkey = to_wide_null(RUN_KEY_SUBPATH);
            let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
            let mut hkey = HKEY::default();
            let open_err = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
                    None,
                    KEY_QUERY_VALUE,
                    &mut hkey,
                )
            };
            if open_err == ERROR_FILE_NOT_FOUND {
                return Ok(false);
            }
            if open_err != ERROR_SUCCESS {
                return Err(format!(
                    "无法读取 Windows 开机启动注册表项（错误码 {}）。",
                    open_err.0
                ));
            }
            let _guard = RegKeyGuard(hkey);

            let mut value_type = REG_VALUE_TYPE::default();
            let mut byte_len = 0u32;
            let query_err = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR(value_name.as_ptr()),
                    None,
                    Some(&mut value_type),
                    None,
                    Some(&mut byte_len),
                )
            };
            if query_err == ERROR_FILE_NOT_FOUND {
                return Ok(false);
            }
            if query_err != ERROR_SUCCESS {
                return Err(format!(
                    "无法查询 Windows 开机启动键值（错误码 {}）。",
                    query_err.0
                ));
            }
            Ok((value_type == REG_SZ || value_type == REG_EXPAND_SZ) && byte_len > 2)
        }

        fn enable(&self, command: &str) -> Result<(), String> {
            let subkey = to_wide_null(RUN_KEY_SUBPATH);
            let value_name = to_wide_null(AUTOSTART_VALUE_NAME);
            let wide_cmd = to_wide_null(command);
            let bytes: Vec<u8> = wide_cmd.into_iter().flat_map(u16::to_le_bytes).collect();

            let mut hkey = HKEY::default();
            let create_err = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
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
                    "无法打开 Windows 开机启动注册表项（错误码 {}）。",
                    create_err.0
                ));
            }
            let _guard = RegKeyGuard(hkey);

            let set_err = unsafe {
                RegSetValueExW(
                    hkey,
                    PCWSTR(value_name.as_ptr()),
                    None,
                    REG_SZ,
                    Some(&bytes),
                )
            };
            if set_err != ERROR_SUCCESS {
                return Err(format!(
                    "无法写入 Windows 开机启动注册表项（错误码 {}）。",
                    set_err.0
                ));
            }
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            let subkey = to_wide_null(RUN_KEY_SUBPATH);
            let value_name = to_wide_null(AUTOSTART_VALUE_NAME);

            let mut hkey = HKEY::default();
            let open_err = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(subkey.as_ptr()),
                    None,
                    KEY_SET_VALUE,
                    &mut hkey,
                )
            };
            if open_err == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if open_err != ERROR_SUCCESS {
                return Err(format!(
                    "无法打开 Windows 开机启动注册表项（错误码 {}）。",
                    open_err.0
                ));
            }
            let _guard = RegKeyGuard(hkey);

            let delete_err = unsafe { RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr())) };
            if delete_err == ERROR_SUCCESS || delete_err == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            Err(format!(
                "无法删除 Windows 开机启动注册表项（错误码 {}）。",
                delete_err.0
            ))
        }
    }

    pub(super) fn default_backend() -> Box<dyn AutostartBackend> {
        Box::new(WindowsRegistryBackend)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::{
        render_launch_agent_plist, validate_macos_autostart_exe, AutostartBackend,
        LAUNCH_AGENT_LABEL,
    };

    pub(super) struct MacosLaunchAgentBackend {
        plist_path: Option<PathBuf>,
    }

    impl MacosLaunchAgentBackend {
        pub(super) fn new() -> Self {
            let plist_path = std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| {
                    PathBuf::from(home)
                        .join("Library")
                        .join("LaunchAgents")
                        .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
                });
            Self { plist_path }
        }

        #[cfg(test)]
        pub(super) fn with_plist_path(plist_path: PathBuf) -> Self {
            Self {
                plist_path: Some(plist_path),
            }
        }
    }

    impl AutostartBackend for MacosLaunchAgentBackend {
        fn is_supported(&self) -> bool {
            self.plist_path.is_some()
        }

        fn is_registered(&self) -> Result<bool, String> {
            Ok(self.plist_path.as_deref().is_some_and(Path::is_file))
        }

        fn enable(&self, command: &str) -> Result<(), String> {
            let path = self
                .plist_path
                .as_deref()
                .ok_or_else(|| "无法定位当前用户的 LaunchAgents 目录。".to_owned())?;
            let validated = validate_macos_autostart_exe(Path::new(command))?;
            let content = render_launch_agent_plist(&validated);

            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("无法创建 LaunchAgents 目录：{error}"))?;
            }
            let tmp_path = path.with_extension("plist.tmp");
            fs::write(&tmp_path, content.as_bytes())
                .map_err(|error| format!("无法写入开机启动配置文件：{error}"))?;
            if let Err(error) = fs::rename(&tmp_path, path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("无法更新开机启动配置文件：{error}"));
            }
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            let Some(path) = self.plist_path.as_deref() else {
                return Ok(());
            };
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!("无法移除开机启动配置文件：{error}")),
            }
        }
    }

    pub(super) fn default_backend() -> Box<dyn AutostartBackend> {
        Box::new(MacosLaunchAgentBackend::new())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::AutostartBackend;

    struct UnsupportedBackend;

    impl AutostartBackend for UnsupportedBackend {
        fn is_supported(&self) -> bool {
            false
        }

        fn is_registered(&self) -> Result<bool, String> {
            Ok(false)
        }

        fn enable(&self, _command: &str) -> Result<(), String> {
            Err("当前平台暂不支持开机自动启动。".to_owned())
        }

        fn disable(&self) -> Result<(), String> {
            Ok(())
        }
    }

    pub(super) fn default_backend() -> Box<dyn AutostartBackend> {
        Box::new(UnsupportedBackend)
    }
}

struct ManagerState {
    config: AutostartConfig,
    registered: bool,
    error_message: Option<String>,
}

/// Shared Tauri state owning the auto-start preference and Windows Run key sync.
pub struct AutostartManager {
    config_path: Option<PathBuf>,
    launch_command: Option<String>,
    backend: Box<dyn AutostartBackend>,
    state: Mutex<ManagerState>,
}

impl AutostartManager {
    /// Load persisted preference (defaulting to enabled) and sync the OS startup
    /// entry during application setup without aborting app launch on failure.
    pub fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        let config_path = app
            .path()
            .app_config_dir()
            .ok()
            .map(|dir| dir.join(CONFIG_FILE_NAME));
        let launch_command = std::env::current_exe().ok().map(|exe| {
            #[cfg(target_os = "macos")]
            {
                exe.to_string_lossy().into_owned()
            }
            #[cfg(not(target_os = "macos"))]
            {
                format_launch_command(&exe)
            }
        });
        let skip_sync = std::env::var(DISABLE_AUTOSTART_ENV)
            .ok()
            .is_some_and(|val| val == "1" || val.eq_ignore_ascii_case("true"));
        if skip_sync {
            let config = config_path.as_deref().map(load_config).unwrap_or_default();
            return Self {
                config_path,
                launch_command,
                backend: platform::default_backend(),
                state: Mutex::new(ManagerState {
                    config,
                    registered: false,
                    error_message: None,
                }),
            };
        }
        Self::new_with_backend(config_path, launch_command, platform::default_backend())
    }

    pub(crate) fn new_with_backend(
        config_path: Option<PathBuf>,
        launch_command: Option<String>,
        backend: Box<dyn AutostartBackend>,
    ) -> Self {
        let existed = config_path.as_deref().is_some_and(Path::exists);
        let config = config_path.as_deref().map(load_config).unwrap_or_default();

        let (registered, error_message) = if !backend.is_supported() {
            (false, None)
        } else if config.enabled {
            match launch_command.as_deref() {
                Some(command) => match backend.enable(command) {
                    Ok(()) => {
                        if !existed {
                            if let Some(path) = config_path.as_deref() {
                                let _ = save_config(path, &config);
                            }
                        }
                        (true, None)
                    }
                    Err(error) => (backend.is_registered().unwrap_or(false), Some(error)),
                },
                None => (
                    backend.is_registered().unwrap_or(false),
                    Some("无法解析当前可执行文件路径。".to_owned()),
                ),
            }
        } else {
            match backend.disable() {
                Ok(()) => (false, None),
                Err(error) => (backend.is_registered().unwrap_or(true), Some(error)),
            }
        };

        Self {
            config_path,
            launch_command,
            backend,
            state: Mutex::new(ManagerState {
                config,
                registered,
                error_message,
            }),
        }
    }

    pub fn settings_view(&self) -> AutostartSettingsView {
        let supported = self.backend.is_supported();
        let live_registered = if supported {
            Some(self.backend.is_registered())
        } else {
            None
        };

        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (registered, error_message) = match live_registered {
            Some(Ok(actual)) => (actual, guard.error_message.clone()),
            Some(Err(err)) => (guard.registered, Some(err)),
            None => (false, None),
        };

        AutostartSettingsView {
            enabled: guard.config.enabled,
            registered,
            supported,
            error_message,
        }
    }

    pub fn update_settings(
        &self,
        input: AutostartSettingsInput,
    ) -> Result<AutostartSettingsView, IwError> {
        if !self.backend.is_supported() {
            return Err(
                IwError::unsupported_operation("当前平台暂不支持开机自动启动。")
                    .with_detail("reason", "autostart_unsupported"),
            );
        }

        if input.enabled {
            let command = self.launch_command.as_deref().ok_or_else(|| {
                IwError::internal("无法解析当前可执行文件路径。")
                    .with_detail("reason", "exe_path_unavailable")
            })?;
            self.backend.enable(command).map_err(|message| {
                let reason = bundle_error_reason(&message).unwrap_or("autostart_enable_failed");
                IwError::internal(message).with_detail("reason", reason)
            })?;
        } else {
            self.backend.disable().map_err(|message| {
                IwError::internal(message).with_detail("reason", "autostart_disable_failed")
            })?;
        }

        let next_config = AutostartConfig {
            version: CONFIG_VERSION,
            enabled: input.enabled,
        };
        if let Some(path) = self.config_path.as_deref() {
            save_config(path, &next_config).map_err(|message| {
                IwError::internal(message).with_detail("reason", "autostart_save_failed")
            })?;
        }

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.config = next_config;
        guard.registered = input.enabled;
        guard.error_message = None;

        Ok(AutostartSettingsView {
            enabled: guard.config.enabled,
            registered: guard.registered,
            supported: true,
            error_message: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[derive(Default)]
    struct MockBackendState {
        supported: bool,
        registered: bool,
        last_command: Option<String>,
        enable_calls: usize,
        disable_calls: usize,
        fail_enable: Option<String>,
        fail_disable: Option<String>,
        fail_query: Option<String>,
    }

    struct MockBackend {
        state: Arc<Mutex<MockBackendState>>,
    }

    impl MockBackend {
        fn supported() -> (Self, Arc<Mutex<MockBackendState>>) {
            let state = Arc::new(Mutex::new(MockBackendState {
                supported: true,
                ..Default::default()
            }));
            (
                Self {
                    state: Arc::clone(&state),
                },
                state,
            )
        }

        fn unsupported() -> (Self, Arc<Mutex<MockBackendState>>) {
            let state = Arc::new(Mutex::new(MockBackendState {
                supported: false,
                ..Default::default()
            }));
            (
                Self {
                    state: Arc::clone(&state),
                },
                state,
            )
        }
    }

    impl AutostartBackend for MockBackend {
        fn is_supported(&self) -> bool {
            self.state.lock().unwrap().supported
        }

        fn is_registered(&self) -> Result<bool, String> {
            let guard = self.state.lock().unwrap();
            if let Some(err) = &guard.fail_query {
                return Err(err.clone());
            }
            Ok(guard.registered)
        }

        fn enable(&self, command: &str) -> Result<(), String> {
            let mut guard = self.state.lock().unwrap();
            guard.enable_calls += 1;
            if let Some(err) = &guard.fail_enable {
                return Err(err.clone());
            }
            guard.registered = true;
            guard.last_command = Some(command.to_owned());
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            let mut guard = self.state.lock().unwrap();
            guard.disable_calls += 1;
            if let Some(err) = &guard.fail_disable {
                return Err(err.clone());
            }
            guard.registered = false;
            guard.last_command = None;
            Ok(())
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("iw-autostart-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn config_defaults_enabled_roundtrips_and_recovers_from_corrupt_json() {
        let dir = temp_dir("config");
        let path = dir.join(CONFIG_FILE_NAME);

        let default_cfg = load_config(&path);
        assert_eq!(
            default_cfg,
            AutostartConfig {
                version: CONFIG_VERSION,
                enabled: true,
            }
        );

        let disabled = AutostartConfig {
            version: CONFIG_VERSION,
            enabled: false,
        };
        save_config(&path, &disabled).expect("save disabled config");
        assert_eq!(load_config(&path), disabled);

        fs::write(&path, "{ invalid json").expect("write corrupt config");
        assert_eq!(load_config(&path), AutostartConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_launch_command_quotes_spaces_chinese_and_strips_verbatim_prefix() {
        let normal = Path::new(r"C:\Program Files\信息流中文\inflow-desktop.exe");
        assert_eq!(
            format_launch_command(normal),
            "\"C:\\Program Files\\信息流中文\\inflow-desktop.exe\" --autostart"
        );

        let verbatim = Path::new(r"\\?\C:\Users\demo\inflow-desktop.exe");
        assert_eq!(
            format_launch_command(verbatim),
            "\"C:\\Users\\demo\\inflow-desktop.exe\" --autostart"
        );

        let unc = Path::new(r"\\?\UNC\server\share\inflow-desktop.exe");
        assert_eq!(
            format_launch_command(unc),
            "\"\\\\server\\share\\inflow-desktop.exe\" --autostart"
        );
    }

    #[test]
    fn autostart_arg_detection_and_startup_window_policy() {
        assert!(!is_autostart_args::<[&str; 0], &str>([]));
        assert!(!is_autostart_args(["--foo", "--bar"]));
        assert!(is_autostart_args(["--autostart"]));
        assert!(is_autostart_args(["--other", "--AUTOSTART"]));

        assert!(!should_show_main_window_on_startup(true));
        assert!(should_show_main_window_on_startup(false));
    }

    #[test]
    fn first_launch_auto_registers_and_persists_enabled_true() {
        let dir = temp_dir("first-launch");
        let path = dir.join(CONFIG_FILE_NAME);
        let (backend, state) = MockBackend::supported();

        let manager = AutostartManager::new_with_backend(
            Some(path.clone()),
            Some("\"C:\\App\\inflow-desktop.exe\"".to_owned()),
            Box::new(backend),
        );

        let view = manager.settings_view();
        assert!(view.enabled);
        assert!(view.registered);
        assert!(view.supported);
        assert_eq!(view.error_message, None);
        assert!(path.exists(), "first launch persists default config");
        assert!(load_config(&path).enabled);

        let guard = state.lock().unwrap();
        assert_eq!(guard.enable_calls, 1);
        assert_eq!(
            guard.last_command.as_deref(),
            Some("\"C:\\App\\inflow-desktop.exe\"")
        );

        drop(guard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persisted_disabled_preference_disables_startup_and_toggles_cleanly() {
        let dir = temp_dir("toggle");
        let path = dir.join(CONFIG_FILE_NAME);
        save_config(
            &path,
            &AutostartConfig {
                version: CONFIG_VERSION,
                enabled: false,
            },
        )
        .expect("seed disabled config");
        let (backend, state) = MockBackend::supported();
        state.lock().unwrap().registered = true;

        let manager = AutostartManager::new_with_backend(
            Some(path.clone()),
            Some("\"C:\\App\\inflow-desktop.exe\"".to_owned()),
            Box::new(backend),
        );

        let initial = manager.settings_view();
        assert!(!initial.enabled);
        assert!(!initial.registered);
        assert_eq!(state.lock().unwrap().disable_calls, 1);

        let reenabled = manager
            .update_settings(AutostartSettingsInput { enabled: true })
            .expect("enable autostart");
        assert!(reenabled.enabled);
        assert!(reenabled.registered);
        assert!(load_config(&path).enabled);

        let disabled_again = manager
            .update_settings(AutostartSettingsInput { enabled: false })
            .expect("disable autostart");
        assert!(!disabled_again.enabled);
        assert!(!disabled_again.registered);
        assert!(!load_config(&path).enabled);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_failure_and_external_removal_are_surfaced_without_panicking() {
        let dir = temp_dir("failure");
        let path = dir.join(CONFIG_FILE_NAME);
        let (backend, state) = MockBackend::supported();
        state.lock().unwrap().fail_enable = Some("模拟注册表拒绝写入".to_owned());

        let manager = AutostartManager::new_with_backend(
            Some(path.clone()),
            Some("\"C:\\App\\inflow-desktop.exe\"".to_owned()),
            Box::new(backend),
        );

        let failed_view = manager.settings_view();
        assert!(failed_view.enabled);
        assert!(!failed_view.registered);
        assert_eq!(
            failed_view.error_message.as_deref(),
            Some("模拟注册表拒绝写入")
        );

        // Recover and allow enable, then simulate external registry removal.
        state.lock().unwrap().fail_enable = None;
        let recovered = manager
            .update_settings(AutostartSettingsInput { enabled: true })
            .expect("recover enable");
        assert!(recovered.registered);
        assert_eq!(recovered.error_message, None);

        state.lock().unwrap().registered = false;
        let external_removed = manager.settings_view();
        assert!(external_removed.enabled);
        assert!(!external_removed.registered);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_backend_reports_unsupported_and_rejects_updates() {
        let (backend, _) = MockBackend::unsupported();
        let manager = AutostartManager::new_with_backend(None, None, Box::new(backend));

        let view = manager.settings_view();
        assert!(!view.supported);
        assert!(!view.registered);
        assert_eq!(view.error_message, None);

        let error = manager
            .update_settings(AutostartSettingsInput { enabled: true })
            .expect_err("unsupported platform rejects update");
        assert_eq!(error.code().as_str(), "unsupported_operation");
    }

    #[test]
    fn macos_autostart_exe_validation_rejects_dmg_and_translocation() {
        assert_eq!(
            validate_macos_autostart_exe(Path::new(
                "/Applications/inflow.app/Contents/MacOS/inflow"
            )),
            Ok("/Applications/inflow.app/Contents/MacOS/inflow".to_owned())
        );
        assert!(validate_macos_autostart_exe(Path::new(
            "/Volumes/InfoWorld/inflow.app/Contents/MacOS/inflow"
        ))
        .is_err());
        assert!(validate_macos_autostart_exe(Path::new(
            "/private/var/folders/xx/AppTranslocation/ABC/d/inflow.app/Contents/MacOS/inflow"
        ))
        .is_err());
        assert!(validate_macos_autostart_exe(Path::new("relative/inflow")).is_err());
    }

    #[test]
    fn macos_launch_agent_plist_renders_and_escapes_xml() {
        let plist =
            render_launch_agent_plist("/Applications/Info & <Flow>.app/Contents/MacOS/inflow");
        assert!(plist.contains("<string>com.inflow.desktop</string>"));
        assert!(plist.contains(
            "<string>/Applications/Info &amp; &lt;Flow&gt;.app/Contents/MacOS/inflow</string>"
        ));
        assert!(plist.contains("<string>--autostart</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<true/>"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_launch_agent_backend_writes_and_removes_plist() {
        let dir = std::env::temp_dir().join(format!("iw-launch-agent-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let plist_path = dir.join(format!("{LAUNCH_AGENT_LABEL}.plist"));
        let backend = platform::MacosLaunchAgentBackend::with_plist_path(plist_path.clone());

        assert!(backend.is_supported());
        assert_eq!(backend.is_registered(), Ok(false));

        assert!(backend
            .enable("/Volumes/InfoWorld/inflow.app/Contents/MacOS/inflow")
            .is_err());
        assert_eq!(backend.is_registered(), Ok(false));

        backend
            .enable("/Applications/inflow.app/Contents/MacOS/inflow")
            .expect("write plist");
        assert_eq!(backend.is_registered(), Ok(true));
        let raw = fs::read_to_string(&plist_path).expect("read plist");
        assert!(raw.contains("/Applications/inflow.app/Contents/MacOS/inflow"));
        assert!(raw.contains("--autostart"));

        backend.disable().expect("remove plist");
        assert_eq!(backend.is_registered(), Ok(false));
        backend.disable().expect("idempotent disable");

        let _ = fs::remove_dir_all(&dir);
    }
}
