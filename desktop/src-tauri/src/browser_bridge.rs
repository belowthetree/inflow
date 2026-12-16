//! Browser Native Messaging host registration (`com.inflow.desktop`).
//!
//! Generates separate Chromium and Firefox Native Messaging manifests pointing to
//! the bundled `inflow` CLI executable, reconciles current-user registry keys on
//! Windows without UAC prompts, skips automatic startup writes in `InstallKind::Dev`
//! or when `INFOWORLD_DISABLE_BROWSER_BRIDGE=1`, and opens the packaged
//! `browser-clipper` extension folder in the OS file manager.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use inflow_core::{ErrorCode, IwError, Locale};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime};

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const CONFIG_FILE_NAME: &str = "browser-bridge.json";
pub(crate) const DISABLE_BROWSER_BRIDGE_ENV: &str = "INFOWORLD_DISABLE_BROWSER_BRIDGE";
pub(crate) const NATIVE_HOST_NAME: &str = "com.inflow.desktop";
pub(crate) const NATIVE_HOST_DESCRIPTION: &str = "信息流桌面端本地采集桥接宿主";
const NATIVE_HOST_DESCRIPTION_EN: &str = "inflow desktop local capture native host";

/// Localized description written into Chromium and Firefox Native Messaging manifests.
#[must_use]
pub(crate) const fn native_host_description(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => NATIVE_HOST_DESCRIPTION,
        Locale::En => NATIVE_HOST_DESCRIPTION_EN,
    }
}
pub(crate) const BUILTIN_CHROMIUM_EXTENSION_ID: &str = "aighemglggbcphhpfhmagdcjmmlfgdkn";
pub(crate) const FIREFOX_EXTENSION_ID: &str = "clipper@inflow.app";
#[cfg(windows)]
pub(crate) const CHROMIUM_MANIFEST_FILE: &str = "com.inflow.desktop.chromium.json";
#[cfg(windows)]
pub(crate) const FIREFOX_MANIFEST_FILE: &str = "com.inflow.desktop.firefox.json";
pub(crate) const MAX_CUSTOM_EXTENSION_IDS: usize = 16;

#[cfg(any(target_os = "macos", test))]
pub(crate) const MACOS_MANIFEST_FILE: &str = "com.inflow.desktop.json";
#[cfg(any(target_os = "macos", test))]
pub(crate) const MACOS_CHROMIUM_MANIFEST_DIRS: [&str; 5] = [
    "Google/Chrome/NativeMessagingHosts",
    "Microsoft Edge/NativeMessagingHosts",
    "BraveSoftware/Brave-Browser/NativeMessagingHosts",
    "Chromium/NativeMessagingHosts",
    "Arc/User Data/NativeMessagingHosts",
];
#[cfg(any(target_os = "macos", test))]
pub(crate) const MACOS_FIREFOX_MANIFEST_DIR: &str = "Mozilla/NativeMessagingHosts";

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_manifest_targets(home: &Path) -> (Vec<PathBuf>, PathBuf) {
    let base = home.join("Library").join("Application Support");
    let chromium = MACOS_CHROMIUM_MANIFEST_DIRS
        .iter()
        .map(|rel| base.join(rel).join(MACOS_MANIFEST_FILE))
        .collect();
    let firefox = base
        .join(MACOS_FIREFOX_MANIFEST_DIR)
        .join(MACOS_MANIFEST_FILE);
    (chromium, firefox)
}

#[cfg(any(windows, test))]
pub(crate) const CHROMIUM_REG_KEYS: [&str; 4] = [
    r"Software\Google\Chrome\NativeMessagingHosts\com.inflow.desktop",
    r"Software\Microsoft\Edge\NativeMessagingHosts\com.inflow.desktop",
    r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.inflow.desktop",
    r"Software\Chromium\NativeMessagingHosts\com.inflow.desktop",
];
#[cfg(any(windows, test))]
pub(crate) const FIREFOX_REG_KEY: &str =
    r"Software\Mozilla\NativeMessagingHosts\com.inflow.desktop";

#[cfg(windows)]
const CLI_BINARY_NAME: &str = "inflow.exe";
#[cfg(not(windows))]
const CLI_BINARY_NAME: &str = "inflow";
#[cfg(any(windows, test))]
const WINDOWS_STAGED_CLI_NAME: &str = "inflow-x86_64-pc-windows-msvc.exe";

/// Clean verbatim prefixes (`\\?\` / `\\?\UNC\`) before writing OS manifest files.
pub(crate) fn clean_manifest_path(path: &Path) -> String {
    #[cfg(not(target_os = "macos"))]
    {
        crate::autostart::clean_exe_path(path)
    }
    #[cfg(target_os = "macos")]
    {
        path.to_string_lossy().into_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtensionIdError {
    Invalid,
    LimitReached,
}

impl ExtensionIdError {
    fn into_message(self) -> String {
        match self {
            Self::Invalid => "扩展 ID 格式无效：请填写 32 位 Chrome/Edge 扩展 ID（a-p）或 chrome-extension:// 源地址。".to_owned(),
            Self::LimitReached => {
                format!("最多允许添加 {MAX_CUSTOM_EXTENSION_IDS} 个自定义扩展 ID。")
            }
        }
    }

    fn into_iw_error(self) -> IwError {
        let message = self.into_message();
        match self {
            Self::Invalid => IwError::validation("custom_extension_ids", message)
                .with_detail("reason", "extension_id_invalid"),
            Self::LimitReached => IwError::validation("custom_extension_ids", message)
                .with_detail("reason", "extension_id_limit")
                .with_detail("max", MAX_CUSTOM_EXTENSION_IDS),
        }
    }
}

fn normalize_custom_extension_ids_detailed(
    raw: &[String],
) -> Result<Vec<String>, ExtensionIdError> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for entry in raw {
        let lowered = entry.trim().to_ascii_lowercase();
        if lowered.is_empty() {
            continue;
        }
        let bare = if let Some(rest) = lowered.strip_prefix("chrome-extension://") {
            rest.strip_suffix('/').unwrap_or(rest)
        } else {
            lowered.as_str()
        };
        if bare.len() != 32 || !bare.bytes().all(|b| matches!(b, b'a'..=b'p')) {
            return Err(ExtensionIdError::Invalid);
        }
        if bare == BUILTIN_CHROMIUM_EXTENSION_ID || !seen.insert(bare.to_owned()) {
            continue;
        }
        if out.len() >= MAX_CUSTOM_EXTENSION_IDS {
            return Err(ExtensionIdError::LimitReached);
        }
        out.push(bare.to_owned());
    }

    Ok(out)
}

/// Validate and normalize user-provided Chromium extension IDs or `chrome-extension://` origins.
pub(crate) fn normalize_custom_extension_ids(raw: &[String]) -> Result<Vec<String>, String> {
    normalize_custom_extension_ids_detailed(raw).map_err(ExtensionIdError::into_message)
}

/// Render the Chromium Native Messaging manifest JSON (`allowed_origins` only).
#[cfg(test)]
pub(crate) fn render_chromium_manifest(
    cli_path: &Path,
    custom_ids: &[String],
) -> Result<String, String> {
    render_chromium_manifest_for_locale(cli_path, custom_ids, Locale::ZhCn)
}

/// Render the Chromium Native Messaging manifest JSON (`allowed_origins` only) for `locale`.
pub(crate) fn render_chromium_manifest_for_locale(
    cli_path: &Path,
    custom_ids: &[String],
    locale: Locale,
) -> Result<String, String> {
    let normalized_custom = normalize_custom_extension_ids(custom_ids)?;
    let mut origins = Vec::with_capacity(1 + normalized_custom.len());
    origins.push(format!(
        "chrome-extension://{BUILTIN_CHROMIUM_EXTENSION_ID}/"
    ));
    for id in normalized_custom {
        origins.push(format!("chrome-extension://{id}/"));
    }

    let manifest = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": native_host_description(locale),
        "path": clean_manifest_path(cli_path),
        "type": "stdio",
        "allowed_origins": origins,
    });
    serde_json::to_string_pretty(&manifest)
        .map_err(|error| format!("无法序列化 Chromium 原生宿主清单：{error}"))
}

/// Render the Firefox Native Messaging manifest JSON (`allowed_extensions` only).
#[cfg(test)]
pub(crate) fn render_firefox_manifest(cli_path: &Path) -> Result<String, String> {
    render_firefox_manifest_for_locale(cli_path, Locale::ZhCn)
}

/// Render the Firefox Native Messaging manifest JSON (`allowed_extensions` only) for `locale`.
pub(crate) fn render_firefox_manifest_for_locale(
    cli_path: &Path,
    locale: Locale,
) -> Result<String, String> {
    let manifest = serde_json::json!({
        "name": NATIVE_HOST_NAME,
        "description": native_host_description(locale),
        "path": clean_manifest_path(cli_path),
        "type": "stdio",
        "allowed_extensions": [FIREFOX_EXTENSION_ID],
    });
    serde_json::to_string_pretty(&manifest)
        .map_err(|error| format!("无法序列化 Firefox 原生宿主清单：{error}"))
}

/// Resolve the bundled `inflow` CLI binary for Native Messaging (`exe_dir` first,
/// then `resource_dir`, with cargo/dev fallbacks only when `is_debug` is true).
pub(crate) fn resolve_native_host_binary(
    resource_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    is_debug: bool,
) -> Option<PathBuf> {
    if let Some(found) = crate::resolve_bundled_resource(exe_dir, resource_dir, CLI_BINARY_NAME) {
        return Some(found);
    }
    if !is_debug {
        return None;
    }

    let search_root = exe_dir.or(resource_dir)?;
    for ancestor in search_root.ancestors().take(6) {
        #[cfg_attr(not(any(windows, test)), allow(unused_mut))]
        let mut candidates = vec![
            ancestor.join("target").join("debug").join(CLI_BINARY_NAME),
            ancestor
                .join("target")
                .join("release")
                .join(CLI_BINARY_NAME),
        ];
        #[cfg(any(windows, test))]
        {
            candidates.push(ancestor.join("binaries").join(WINDOWS_STAGED_CLI_NAME));
            candidates.push(
                ancestor
                    .join("desktop")
                    .join("src-tauri")
                    .join("binaries")
                    .join(WINDOWS_STAGED_CLI_NAME),
            );
        }
        if let Some(found) = candidates.into_iter().find(|candidate| candidate.is_file()) {
            return Some(found);
        }
    }
    None
}

/// Resolve the packaged `browser-clipper` extension folder (containing `manifest.json`).
pub(crate) fn resolve_extension_dir(
    resource_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    is_debug: bool,
) -> Option<PathBuf> {
    let direct_candidates = [
        resource_dir.map(|d| d.join("browser-clipper")),
        exe_dir.map(|d| d.join("browser-clipper")),
        exe_dir.map(|d| d.join("resources").join("browser-clipper")),
    ];
    for candidate in direct_candidates.into_iter().flatten() {
        if is_valid_extension_dir(&candidate) {
            return Some(candidate);
        }
    }
    if !is_debug {
        return None;
    }

    let search_root = exe_dir.or(resource_dir)?;
    for ancestor in search_root.ancestors().take(7) {
        let candidate = ancestor.join("extensions").join("browser-clipper");
        if is_valid_extension_dir(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_valid_extension_dir(dir: &Path) -> bool {
    dir.is_dir() && dir.join("manifest.json").is_file()
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn should_stage_extension_copy(src: &Path) -> bool {
    src.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|segment| segment.ends_with(".app"))
    })
}

#[cfg(any(target_os = "macos", test))]
fn copy_extension_tree_filtered(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|error| format!("无法创建扩展副本目录：{error}"))?;
    let entries = fs::read_dir(src).map_err(|error| format!("无法读取内置扩展目录：{error}"))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("无法读取扩展文件条目：{error}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".DS_Store" || name_str.contains(".test.") {
            continue;
        }
        let child_src = entry.path();
        let child_dst = dst.join(&name);
        let meta = fs::symlink_metadata(&child_src)
            .map_err(|error| format!("无法读取文件元数据：{error}"))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            copy_extension_tree_filtered(&child_src, &child_dst)?;
        } else if meta.is_file() {
            fs::copy(&child_src, &child_dst)
                .map_err(|error| format!("无法复制扩展文件 {}：{error}", child_src.display()))?;
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn sync_extension_dir_copy(src: &Path, dst: &Path) -> Result<(), String> {
    if !is_valid_extension_dir(src) {
        return Err("内置扩展目录缺少 manifest.json。".to_owned());
    }
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "扩展副本目标路径无效。".to_owned())?;
    fs::create_dir_all(parent).map_err(|error| format!("无法创建扩展副本父目录：{error}"))?;

    let suffix = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_dst = parent.join(format!(".browser-clipper.{suffix}.tmp"));
    let backup_dst = parent.join(format!(".browser-clipper.{suffix}.old"));
    let _ = fs::remove_dir_all(&tmp_dst);
    let _ = fs::remove_dir_all(&backup_dst);

    if let Err(error) = copy_extension_tree_filtered(src, &tmp_dst) {
        let _ = fs::remove_dir_all(&tmp_dst);
        return Err(error);
    }

    let had_existing = dst.exists();
    if had_existing {
        if let Err(error) = fs::rename(dst, &backup_dst) {
            let _ = fs::remove_dir_all(&tmp_dst);
            return Err(format!("无法备份旧浏览器扩展副本：{error}"));
        }
    }

    if let Err(error) = fs::rename(&tmp_dst, dst) {
        let _ = fs::remove_dir_all(&tmp_dst);
        if had_existing && backup_dst.exists() {
            let _ = fs::rename(&backup_dst, dst);
        }
        return Err(format!("无法更新浏览器扩展副本：{error}"));
    }

    if had_existing {
        let _ = fs::remove_dir_all(&backup_dst);
    }
    Ok(())
}

/// Persisted browser bridge preference (`<app_config_dir>/browser-bridge.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserBridgeConfig {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    #[serde(default = "default_true")]
    pub(crate) enabled: bool,
    #[serde(default)]
    pub(crate) custom_extension_ids: Vec<String>,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_true() -> bool {
    true
}

impl Default for BrowserBridgeConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            enabled: true,
            custom_extension_ids: Vec::new(),
        }
    }
}

/// Wire view returned by `get_browser_bridge_settings` and `update_browser_bridge_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserBridgeSettingsView {
    pub enabled: bool,
    pub registered: bool,
    pub supported: bool,
    pub cli_available: bool,
    pub extension_dir_available: bool,
    pub builtin_extension_id: String,
    pub custom_extension_ids: Vec<String>,
    pub skipped_in_dev: bool,
    pub error_message: Option<String>,
}

/// Partial update payload accepted by `update_browser_bridge_settings`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserBridgeSettingsInput {
    pub enabled: Option<bool>,
    pub custom_extension_ids: Option<Vec<String>>,
}

/// Load persisted browser bridge configuration; corrupt files reset to defaults.
pub(crate) fn load_config(path: &Path) -> BrowserBridgeConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return BrowserBridgeConfig::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<BrowserBridgeConfig>(&raw) else {
        return BrowserBridgeConfig::default();
    };
    parsed.version = CONFIG_VERSION;
    parsed.custom_extension_ids =
        normalize_custom_extension_ids(&parsed.custom_extension_ids).unwrap_or_default();
    parsed
}

/// Atomically persist text to `path` via a sibling `.tmp` file.
pub(crate) fn atomic_write_text(path: &Path, content: &str, label: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| format!("无法创建{label}目录：{error}"))?;
        }
    }
    let temp_name = match path.file_name().and_then(|name| name.to_str()) {
        Some(name) => format!("{name}.tmp"),
        None => "tmp.json".to_owned(),
    };
    let temp = path.with_file_name(temp_name);
    fs::write(&temp, content).map_err(|error| format!("无法写入{label}：{error}"))?;
    if let Err(rename_err) = fs::rename(&temp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(retry_err) = fs::rename(&temp, path) {
                let _ = fs::remove_file(&temp);
                return Err(format!("无法保存{label}：{retry_err}"));
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(format!("无法保存{label}：{rename_err}"));
        }
    }
    Ok(())
}

/// Atomically save `browser-bridge.json`.
pub(crate) fn save_config(path: &Path, config: &BrowserBridgeConfig) -> Result<(), String> {
    let payload = serde_json::to_string_pretty(config)
        .map_err(|error| format!("无法序列化浏览器桥接配置：{error}"))?;
    atomic_write_text(path, &payload, "浏览器桥接配置")
}

/// Abstraction over OS Native Messaging manifest & registry persistence.
pub(crate) trait BrowserBridgeBackend: Send + Sync {
    fn is_supported(&self) -> bool;
    fn is_registered(&self, expected_cli_path: Option<&Path>) -> Result<bool, String>;
    fn enable(&self, cli_path: &Path, custom_ids: &[String]) -> Result<(), String>;
    fn enable_for_locale(
        &self,
        cli_path: &Path,
        custom_ids: &[String],
        _locale: Locale,
    ) -> Result<(), String> {
        self.enable(cli_path, custom_ids)
    }
    fn disable(&self) -> Result<(), String>;
}

fn verify_manifest_file(manifest_path: &Path, expected_cli_path: Option<&Path>) -> bool {
    let Ok(raw) = fs::read_to_string(manifest_path) else {
        return false;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    if json.get("name").and_then(|v| v.as_str()) != Some(NATIVE_HOST_NAME) {
        return false;
    }
    if json.get("type").and_then(|v| v.as_str()) != Some("stdio") {
        return false;
    }
    if let Some(expected_cli) = expected_cli_path {
        let expected_str = clean_manifest_path(expected_cli);
        if json.get("path").and_then(|v| v.as_str()) != Some(expected_str.as_str()) {
            return false;
        }
    }
    true
}

#[cfg(any(target_os = "macos", test))]
pub(crate) struct MacosBrowserBridgeBackend {
    home_dir: Option<PathBuf>,
}

#[cfg(any(target_os = "macos", test))]
impl MacosBrowserBridgeBackend {
    #[cfg(target_os = "macos")]
    pub(crate) fn new() -> Self {
        let home_dir = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .map(PathBuf::from);
        Self { home_dir }
    }

    #[cfg(test)]
    pub(crate) fn with_home_dir(home: PathBuf) -> Self {
        Self {
            home_dir: Some(home),
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl BrowserBridgeBackend for MacosBrowserBridgeBackend {
    fn is_supported(&self) -> bool {
        self.home_dir.is_some()
    }

    fn is_registered(&self, expected_cli_path: Option<&Path>) -> Result<bool, String> {
        let Some(home) = self.home_dir.as_deref() else {
            return Ok(false);
        };
        let (chromium_paths, firefox_path) = macos_manifest_targets(home);
        for path in chromium_paths {
            if !verify_manifest_file(&path, expected_cli_path) {
                return Ok(false);
            }
        }
        Ok(verify_manifest_file(&firefox_path, expected_cli_path))
    }

    fn enable(&self, cli_path: &Path, custom_ids: &[String]) -> Result<(), String> {
        self.enable_for_locale(cli_path, custom_ids, Locale::ZhCn)
    }

    fn enable_for_locale(
        &self,
        cli_path: &Path,
        custom_ids: &[String],
        locale: Locale,
    ) -> Result<(), String> {
        let home = self.home_dir.as_deref().ok_or_else(|| {
            "无法定位当前用户主目录，暂无法注册 macOS 浏览器原生宿主。".to_owned()
        })?;
        let _clean_cli =
            crate::autostart::validate_macos_bundle_exe(cli_path, "启用浏览器扩展桥接")?;
        let chromium_body = render_chromium_manifest_for_locale(cli_path, custom_ids, locale)?;
        let firefox_body = render_firefox_manifest_for_locale(cli_path, locale)?;
        let (chromium_paths, firefox_path) = macos_manifest_targets(home);
        for path in chromium_paths {
            atomic_write_text(&path, &chromium_body, "Chromium 原生宿主清单")?;
        }
        atomic_write_text(&firefox_path, &firefox_body, "Firefox 原生宿主清单")?;
        Ok(())
    }

    fn disable(&self) -> Result<(), String> {
        let Some(home) = self.home_dir.as_deref() else {
            return Ok(());
        };
        let (chromium_paths, firefox_path) = macos_manifest_targets(home);
        for path in chromium_paths
            .into_iter()
            .chain(std::iter::once(firefox_path))
        {
            if let Err(err) = fs::remove_file(&path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    return Err(format!("无法移除 macOS 原生宿主清单文件：{err}"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use std::fs;
    use std::path::{Path, PathBuf};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
    };

    use inflow_core::Locale;

    use super::{
        atomic_write_text, clean_manifest_path, render_chromium_manifest_for_locale,
        render_firefox_manifest_for_locale, verify_manifest_file, BrowserBridgeBackend,
        CHROMIUM_MANIFEST_FILE, CHROMIUM_REG_KEYS, FIREFOX_MANIFEST_FILE, FIREFOX_REG_KEY,
    };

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

    fn write_default_reg_sz(subkey: &str, value: &str) -> Result<(), String> {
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
                "无法创建浏览器原生宿主注册表项（错误码 {}）。",
                create_err.0
            ));
        }
        let _guard = RegKeyGuard(hkey);

        let wide_val = to_wide_null(value);
        let bytes: Vec<u8> = wide_val.into_iter().flat_map(u16::to_le_bytes).collect();
        let set_err = unsafe { RegSetValueExW(hkey, PCWSTR::null(), None, REG_SZ, Some(&bytes)) };
        if set_err != ERROR_SUCCESS {
            return Err(format!(
                "无法写入浏览器原生宿主注册表路径（错误码 {}）。",
                set_err.0
            ));
        }
        Ok(())
    }

    fn delete_reg_key(subkey: &str) -> Result<(), String> {
        let subkey_w = to_wide_null(subkey);
        let err = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(subkey_w.as_ptr())) };
        if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            return Ok(());
        }
        Err(format!(
            "无法清理浏览器原生宿主注册表项（错误码 {}）。",
            err.0
        ))
    }

    fn read_default_reg_sz(subkey: &str) -> Result<Option<String>, String> {
        let subkey_w = to_wide_null(subkey);
        let mut hkey = HKEY::default();
        let open_err = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                None,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if open_err == ERROR_FILE_NOT_FOUND || open_err == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        if open_err != ERROR_SUCCESS {
            return Err(format!(
                "无法读取浏览器原生宿主注册表项（错误码 {}）。",
                open_err.0
            ));
        }
        let _guard = RegKeyGuard(hkey);

        let mut value_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        let probe_err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut value_type),
                None,
                Some(&mut byte_len),
            )
        };
        if probe_err == ERROR_FILE_NOT_FOUND || probe_err == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        if probe_err != ERROR_SUCCESS {
            return Err(format!(
                "无法查询浏览器原生宿主注册表键值（错误码 {}）。",
                probe_err.0
            ));
        }
        if (value_type != REG_SZ && value_type != REG_EXPAND_SZ) || byte_len < 2 {
            return Ok(None);
        }

        let mut raw = vec![0u8; byte_len as usize];
        let mut actual_len = byte_len;
        let read_err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::null(),
                None,
                Some(&mut value_type),
                Some(raw.as_mut_ptr()),
                Some(&mut actual_len),
            )
        };
        if read_err != ERROR_SUCCESS {
            return Err(format!(
                "无法读取浏览器原生宿主清单路径（错误码 {}）。",
                read_err.0
            ));
        }
        let usable = (actual_len as usize).min(raw.len());
        let mut words = Vec::with_capacity(usable / 2);
        let mut idx = 0usize;
        while idx + 1 < usable {
            words.push(u16::from_le_bytes([raw[idx], raw[idx + 1]]));
            idx += 2;
        }
        while words.last().copied() == Some(0) {
            words.pop();
        }
        Ok(Some(String::from_utf16_lossy(&words)))
    }

    pub(super) struct WindowsBrowserBridgeBackend {
        manifests_dir: Option<PathBuf>,
    }

    impl WindowsBrowserBridgeBackend {
        pub(super) fn new(manifests_dir: Option<PathBuf>) -> Self {
            Self { manifests_dir }
        }

        fn manifest_paths(&self) -> Result<(PathBuf, PathBuf), String> {
            let dir = self
                .manifests_dir
                .as_deref()
                .ok_or_else(|| "无法定位原生宿主清单目录。".to_owned())?;
            Ok((
                dir.join(CHROMIUM_MANIFEST_FILE),
                dir.join(FIREFOX_MANIFEST_FILE),
            ))
        }
    }

    impl BrowserBridgeBackend for WindowsBrowserBridgeBackend {
        fn is_supported(&self) -> bool {
            self.manifests_dir.is_some()
        }

        fn is_registered(&self, expected_cli_path: Option<&Path>) -> Result<bool, String> {
            let Ok((chromium_manifest, firefox_manifest)) = self.manifest_paths() else {
                return Ok(false);
            };
            if !verify_manifest_file(&chromium_manifest, expected_cli_path)
                || !verify_manifest_file(&firefox_manifest, expected_cli_path)
            {
                return Ok(false);
            }

            let expected_chromium = clean_manifest_path(&chromium_manifest);
            for subkey in CHROMIUM_REG_KEYS {
                match read_default_reg_sz(subkey)? {
                    Some(actual) if actual == expected_chromium => {}
                    _ => return Ok(false),
                }
            }

            let expected_firefox = clean_manifest_path(&firefox_manifest);
            match read_default_reg_sz(FIREFOX_REG_KEY)? {
                Some(actual) if actual == expected_firefox => Ok(true),
                _ => Ok(false),
            }
        }

        fn enable(&self, cli_path: &Path, custom_ids: &[String]) -> Result<(), String> {
            self.enable_for_locale(cli_path, custom_ids, Locale::ZhCn)
        }

        fn enable_for_locale(
            &self,
            cli_path: &Path,
            custom_ids: &[String],
            locale: Locale,
        ) -> Result<(), String> {
            let (chromium_manifest, firefox_manifest) = self.manifest_paths()?;
            let chromium_body = render_chromium_manifest_for_locale(cli_path, custom_ids, locale)?;
            let firefox_body = render_firefox_manifest_for_locale(cli_path, locale)?;
            atomic_write_text(&chromium_manifest, &chromium_body, "Chromium 原生宿主清单")?;
            atomic_write_text(&firefox_manifest, &firefox_body, "Firefox 原生宿主清单")?;

            let chromium_str = clean_manifest_path(&chromium_manifest);
            for subkey in CHROMIUM_REG_KEYS {
                write_default_reg_sz(subkey, &chromium_str)?;
            }
            let firefox_str = clean_manifest_path(&firefox_manifest);
            write_default_reg_sz(FIREFOX_REG_KEY, &firefox_str)?;
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            for subkey in CHROMIUM_REG_KEYS {
                delete_reg_key(subkey)?;
            }
            delete_reg_key(FIREFOX_REG_KEY)?;
            if let Ok((chromium_manifest, firefox_manifest)) = self.manifest_paths() {
                for manifest in [chromium_manifest, firefox_manifest] {
                    if let Err(err) = fs::remove_file(&manifest) {
                        if err.kind() != std::io::ErrorKind::NotFound {
                            return Err(format!("无法移除原生宿主清单文件：{err}"));
                        }
                    }
                }
            }
            Ok(())
        }
    }

    pub(super) fn default_backend(manifests_dir: Option<PathBuf>) -> Box<dyn BrowserBridgeBackend> {
        Box::new(WindowsBrowserBridgeBackend::new(manifests_dir))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::PathBuf;

    use super::{BrowserBridgeBackend, MacosBrowserBridgeBackend};

    pub(super) fn default_backend(
        _manifests_dir: Option<PathBuf>,
    ) -> Box<dyn BrowserBridgeBackend> {
        Box::new(MacosBrowserBridgeBackend::new())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use std::path::{Path, PathBuf};

    use super::BrowserBridgeBackend;

    struct UnsupportedBackend;

    impl BrowserBridgeBackend for UnsupportedBackend {
        fn is_supported(&self) -> bool {
            false
        }

        fn is_registered(&self, _expected_cli_path: Option<&Path>) -> Result<bool, String> {
            Ok(false)
        }

        fn enable(&self, _cli_path: &Path, _custom_ids: &[String]) -> Result<(), String> {
            Err("当前平台暂不支持浏览器扩展 Native Messaging 注册。".to_owned())
        }

        fn disable(&self) -> Result<(), String> {
            Ok(())
        }
    }

    pub(super) fn default_backend(
        _manifests_dir: Option<PathBuf>,
    ) -> Box<dyn BrowserBridgeBackend> {
        Box::new(UnsupportedBackend)
    }
}

struct ManagerState {
    config: BrowserBridgeConfig,
    registered: bool,
    skipped_in_dev: bool,
    error_message: Option<String>,
}

/// Shared Tauri state managing browser Native Messaging manifests and extension directory access.
pub struct BrowserBridgeManager {
    config_path: Option<PathBuf>,
    cli_path: Option<PathBuf>,
    extension_dir: Option<PathBuf>,
    skip_sync: bool,
    backend: Box<dyn BrowserBridgeBackend>,
    state: Mutex<ManagerState>,
}

impl BrowserBridgeManager {
    /// Load persisted configuration, locate the bundled `inflow` CLI and extension
    /// directory, and reconcile Native Messaging registration cleanly on startup.
    pub fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        let config_dir = app.path().app_config_dir().ok();
        let config_path = config_dir.as_deref().map(|d| d.join(CONFIG_FILE_NAME));
        let manifests_dir = config_dir.as_deref().map(|d| d.join("native-messaging"));

        let resource_dir = app.path().resource_dir().ok();
        let current_exe = std::env::current_exe().ok();
        let exe_dir = current_exe
            .as_deref()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let is_debug = cfg!(debug_assertions);

        let cli_path =
            resolve_native_host_binary(resource_dir.as_deref(), exe_dir.as_deref(), is_debug);
        let extension_dir =
            resolve_extension_dir(resource_dir.as_deref(), exe_dir.as_deref(), is_debug);

        let skip_sync = std::env::var(DISABLE_BROWSER_BRIDGE_ENV)
            .ok()
            .is_some_and(|val| val == "1" || val.eq_ignore_ascii_case("true"));
        if skip_sync {
            let config = config_path.as_deref().map(load_config).unwrap_or_default();
            return Self {
                config_path,
                cli_path,
                extension_dir,
                skip_sync: true,
                backend: platform::default_backend(manifests_dir),
                state: Mutex::new(ManagerState {
                    config,
                    registered: false,
                    skipped_in_dev: false,
                    error_message: None,
                }),
            };
        }

        let is_dev = crate::updater::detect_install_kind(current_exe.as_deref(), is_debug)
            == inflow_updater::manifest::InstallKind::Dev;
        let locale = crate::locale::current_locale(app);

        Self::new_with_backend_for_locale(
            config_path,
            cli_path,
            extension_dir,
            is_dev,
            platform::default_backend(manifests_dir),
            locale,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_backend(
        config_path: Option<PathBuf>,
        cli_path: Option<PathBuf>,
        extension_dir: Option<PathBuf>,
        is_dev: bool,
        backend: Box<dyn BrowserBridgeBackend>,
    ) -> Self {
        Self::new_with_backend_for_locale(
            config_path,
            cli_path,
            extension_dir,
            is_dev,
            backend,
            Locale::ZhCn,
        )
    }

    pub(crate) fn new_with_backend_for_locale(
        config_path: Option<PathBuf>,
        cli_path: Option<PathBuf>,
        extension_dir: Option<PathBuf>,
        is_dev: bool,
        backend: Box<dyn BrowserBridgeBackend>,
        locale: Locale,
    ) -> Self {
        let existed = config_path.as_deref().is_some_and(Path::exists);
        let config = config_path.as_deref().map(load_config).unwrap_or_default();

        let (registered, skipped_in_dev, error_message) = if !backend.is_supported() {
            (false, false, None)
        } else if is_dev {
            match backend.is_registered(cli_path.as_deref()) {
                Ok(active) => (active, true, None),
                Err(error) => (false, true, Some(error)),
            }
        } else if config.enabled {
            match cli_path.as_deref() {
                Some(cli) => {
                    match backend.enable_for_locale(cli, &config.custom_extension_ids, locale) {
                        Ok(()) => {
                            if !existed {
                                if let Some(path) = config_path.as_deref() {
                                    let _ = save_config(path, &config);
                                }
                            }
                            (true, false, None)
                        }
                        Err(error) => (
                            backend.is_registered(Some(cli)).unwrap_or(false),
                            false,
                            Some(error),
                        ),
                    }
                }
                None => (
                    false,
                    false,
                    Some("未找到随应用分发的 inflow CLI 宿主程序。".to_owned()),
                ),
            }
        } else {
            match backend.disable() {
                Ok(()) => (false, false, None),
                Err(error) => (
                    backend.is_registered(cli_path.as_deref()).unwrap_or(false),
                    false,
                    Some(error),
                ),
            }
        };

        Self {
            config_path,
            cli_path,
            extension_dir,
            skip_sync: false,
            backend,
            state: Mutex::new(ManagerState {
                config,
                registered,
                skipped_in_dev,
                error_message,
            }),
        }
    }

    /// Read current settings and live host registration status.
    pub fn settings_view(&self) -> BrowserBridgeSettingsView {
        let supported = self.backend.is_supported();
        let live_registered = if supported {
            Some(self.backend.is_registered(self.cli_path.as_deref()))
        } else {
            None
        };

        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (registered, error_message) = match live_registered {
            Some(Ok(actual)) => (actual, guard.error_message.clone()),
            Some(Err(err)) => (guard.registered, Some(err)),
            None => (false, None),
        };

        BrowserBridgeSettingsView {
            enabled: guard.config.enabled,
            registered,
            supported,
            cli_available: self.cli_path.as_deref().is_some_and(Path::is_file),
            extension_dir_available: self
                .extension_dir
                .as_deref()
                .is_some_and(is_valid_extension_dir),
            builtin_extension_id: BUILTIN_CHROMIUM_EXTENSION_ID.to_owned(),
            custom_extension_ids: guard.config.custom_extension_ids.clone(),
            skipped_in_dev: guard.skipped_in_dev,
            error_message,
        }
    }

    /// Validate custom IDs, persist updates, and reconcile host manifests using Chinese (tests).
    #[cfg(test)]
    pub fn update_settings(
        &self,
        input: BrowserBridgeSettingsInput,
    ) -> Result<BrowserBridgeSettingsView, IwError> {
        self.update_settings_for_locale(input, Locale::ZhCn)
    }

    /// Validate custom IDs, persist updates, and reconcile host manifests even in `Dev`.
    pub fn update_settings_for_locale(
        &self,
        input: BrowserBridgeSettingsInput,
        locale: Locale,
    ) -> Result<BrowserBridgeSettingsView, IwError> {
        if !self.backend.is_supported() {
            return Err(IwError::unsupported_operation(
                "当前平台暂不支持浏览器扩展 Native Messaging 注册。",
            )
            .with_detail("reason", "browser_bridge_unsupported"));
        }

        let next_custom_ids = match input.custom_extension_ids {
            Some(raw) => normalize_custom_extension_ids_detailed(&raw)
                .map_err(ExtensionIdError::into_iw_error)?,
            None => {
                let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.config.custom_extension_ids.clone()
            }
        };

        let next_enabled = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            input.enabled.unwrap_or(guard.config.enabled)
        };

        if next_enabled {
            let cli = self.cli_path.as_deref().ok_or_else(|| {
                IwError::internal("未找到随应用分发的 inflow CLI 宿主程序。")
                    .with_detail("reason", "cli_unavailable")
            })?;
            self.backend
                .enable_for_locale(cli, &next_custom_ids, locale)
                .map_err(|message| {
                    let reason = crate::autostart::bundle_error_reason(&message)
                        .unwrap_or("browser_bridge_enable_failed");
                    IwError::internal(message).with_detail("reason", reason)
                })?;
        } else {
            self.backend.disable().map_err(|message| {
                IwError::internal(message).with_detail("reason", "browser_bridge_disable_failed")
            })?;
        }

        let next_config = BrowserBridgeConfig {
            version: CONFIG_VERSION,
            enabled: next_enabled,
            custom_extension_ids: next_custom_ids,
        };
        if let Some(path) = self.config_path.as_deref() {
            save_config(path, &next_config).map_err(|message| {
                IwError::internal(message).with_detail("reason", "browser_bridge_save_failed")
            })?;
        }

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.config = next_config;
        guard.registered = next_enabled;
        guard.skipped_in_dev = false;
        guard.error_message = None;

        Ok(BrowserBridgeSettingsView {
            enabled: guard.config.enabled,
            registered: next_enabled,
            supported: true,
            cli_available: self.cli_path.as_deref().is_some_and(Path::is_file),
            extension_dir_available: self
                .extension_dir
                .as_deref()
                .is_some_and(is_valid_extension_dir),
            builtin_extension_id: BUILTIN_CHROMIUM_EXTENSION_ID.to_owned(),
            custom_extension_ids: guard.config.custom_extension_ids.clone(),
            skipped_in_dev: false,
            error_message: None,
        })
    }

    /// Re-write Native Messaging manifests with the localized description for `locale`
    /// when enabled and not skipped in development or via `INFOWORLD_DISABLE_BROWSER_BRIDGE=1`.
    pub fn sync_locale(&self, locale: Locale) {
        if self.skip_sync || !self.backend.is_supported() {
            return;
        }
        let (enabled, custom_ids, skipped_in_dev) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.config.enabled,
                guard.config.custom_extension_ids.clone(),
                guard.skipped_in_dev,
            )
        };
        if !enabled || skipped_in_dev {
            return;
        }
        let Some(cli) = self.cli_path.as_deref() else {
            return;
        };
        let outcome = self.backend.enable_for_locale(cli, &custom_ids, locale);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.error_message = outcome.err();
    }

    /// Open the bundled `browser-clipper` extension folder in the OS file manager.
    ///
    /// On macOS packaged `.app` bundles, copies the extension to a writable
    /// `<app_local_data_dir>/browser-clipper` directory first so opening Finder or
    /// swapping Firefox manifests never invalidates `.app` `codesign` seals.
    pub fn open_extension_folder<R: Runtime>(&self, app: &AppHandle<R>) -> Result<(), IwError> {
        let dir = self
            .extension_dir
            .as_deref()
            .filter(|candidate| candidate.is_dir())
            .ok_or_else(|| {
                IwError::new(
                    ErrorCode::FilesystemError,
                    "未找到随应用分发的浏览器扩展目录。",
                )
                .with_detail("reason", "extension_dir_missing")
            })?;
        #[cfg(target_os = "macos")]
        if should_stage_extension_copy(dir) {
            let local_data = app.path().app_local_data_dir().map_err(|error| {
                IwError::new(
                    ErrorCode::FilesystemError,
                    format!("无法定位浏览器扩展可写副本目录：{error}"),
                )
                .with_detail("reason", "extension_dir_stage_failed")
            })?;
            let staged = local_data.join("browser-clipper");
            sync_extension_dir_copy(dir, &staged).map_err(|message| {
                IwError::new(ErrorCode::FilesystemError, message)
                    .with_detail("reason", "extension_dir_stage_failed")
            })?;
            return crate::commands::folder::open_directory(
                &staged,
                "无法在文件管理器中打开浏览器扩展目录。",
            )
            .map_err(|err| err.with_detail("reason", "extension_dir_open_failed"));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = app;

        crate::commands::folder::open_directory(dir, "无法在文件管理器中打开浏览器扩展目录。")
            .map_err(|err| err.with_detail("reason", "extension_dir_open_failed"))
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
        registered: bool,
        last_cli: Option<PathBuf>,
        last_custom_ids: Vec<String>,
        enable_calls: usize,
        disable_calls: usize,
        fail_enable: Option<String>,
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

    impl BrowserBridgeBackend for MockBackend {
        fn is_supported(&self) -> bool {
            self.state.lock().unwrap().supported
        }

        fn is_registered(&self, expected_cli_path: Option<&Path>) -> Result<bool, String> {
            let guard = self.state.lock().unwrap();
            if !guard.registered {
                return Ok(false);
            }
            if let Some(expected) = expected_cli_path {
                if guard.last_cli.as_deref().is_some()
                    && guard.last_cli.as_deref() != Some(expected)
                {
                    return Ok(false);
                }
            }
            Ok(true)
        }

        fn enable(&self, cli_path: &Path, custom_ids: &[String]) -> Result<(), String> {
            let mut guard = self.state.lock().unwrap();
            guard.enable_calls += 1;
            if let Some(err) = &guard.fail_enable {
                return Err(err.clone());
            }
            guard.registered = true;
            guard.last_cli = Some(cli_path.to_path_buf());
            guard.last_custom_ids = custom_ids.to_vec();
            Ok(())
        }

        fn disable(&self) -> Result<(), String> {
            let mut guard = self.state.lock().unwrap();
            guard.disable_calls += 1;
            guard.registered = false;
            Ok(())
        }
    }

    #[test]
    fn normalizes_and_validates_custom_extension_ids() {
        let custom_a = "bcdefghijklmnopabcdefghijklmnopa";
        let custom_b = "ponmlkjihgfedcbaponmlkjihgfedcba";
        let normalized = normalize_custom_extension_ids(&[
            "  ".to_owned(),
            format!("CHROME-EXTENSION://{custom_a}/"),
            custom_a.to_ascii_uppercase(),
            format!("chrome-extension://{BUILTIN_CHROMIUM_EXTENSION_ID}/"),
            custom_b.to_owned(),
        ])
        .expect("valid ids");
        assert_eq!(normalized, vec![custom_a.to_owned(), custom_b.to_owned()]);

        assert!(normalize_custom_extension_ids(&["short".to_owned()]).is_err());
        assert!(
            normalize_custom_extension_ids(&["zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_owned()])
                .is_err()
        );

        let mut unique_17 = Vec::with_capacity(17);
        for i in 0..17u8 {
            let first = char::from(b'b' + (i / 16));
            let second = char::from(b'a' + (i % 16));
            let mut id = format!("{first}{second}");
            id.push_str(&"a".repeat(30));
            unique_17.push(id);
        }
        assert!(normalize_custom_extension_ids(&unique_17).is_err());
    }

    #[test]
    fn renders_separate_chromium_and_firefox_manifests_without_mutually_exclusive_keys() {
        #[cfg(not(target_os = "macos"))]
        let (cli_path, expected_path) = (
            Path::new(r"\\?\C:\Program Files\InfoWorld\inflow.exe"),
            r"C:\Program Files\InfoWorld\inflow.exe",
        );
        #[cfg(target_os = "macos")]
        let (cli_path, expected_path) = (
            Path::new("/Applications/InfoWorld.app/Contents/MacOS/inflow"),
            "/Applications/InfoWorld.app/Contents/MacOS/inflow",
        );
        let custom = "bcdefghijklmnopabcdefghijklmnopa".to_owned();

        let chromium_raw = render_chromium_manifest(cli_path, std::slice::from_ref(&custom))
            .expect("chromium manifest");
        let chromium: serde_json::Value =
            serde_json::from_str(&chromium_raw).expect("valid chromium json");
        assert_eq!(chromium["name"], NATIVE_HOST_NAME);
        assert_eq!(chromium["type"], "stdio");
        assert_eq!(chromium["path"], expected_path);
        assert!(chromium.get("allowed_extensions").is_none());
        assert_eq!(
            chromium["allowed_origins"],
            serde_json::json!([
                format!("chrome-extension://{BUILTIN_CHROMIUM_EXTENSION_ID}/"),
                format!("chrome-extension://{custom}/"),
            ])
        );

        let firefox_raw = render_firefox_manifest(cli_path).expect("firefox manifest");
        let firefox: serde_json::Value =
            serde_json::from_str(&firefox_raw).expect("valid firefox json");
        assert_eq!(firefox["name"], NATIVE_HOST_NAME);
        assert_eq!(firefox["type"], "stdio");
        assert!(firefox.get("allowed_origins").is_none());
        assert_eq!(
            firefox["allowed_extensions"],
            serde_json::json!([FIREFOX_EXTENSION_ID])
        );
    }

    #[test]
    fn first_launch_registers_self_heals_and_dev_mode_skips_startup_writes() {
        let dir = TempDataDir::new();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let cli_v1 = dir.path().join("v1").join("inflow.exe");
        let cli_v2 = dir.path().join("v2").join("inflow.exe");
        let ext_dir = dir.path().join("browser-clipper");
        fs::create_dir_all(cli_v1.parent().unwrap()).unwrap();
        fs::create_dir_all(cli_v2.parent().unwrap()).unwrap();
        fs::create_dir_all(&ext_dir).unwrap();
        fs::write(&cli_v1, b"exe1").unwrap();
        fs::write(&cli_v2, b"exe2").unwrap();
        fs::write(ext_dir.join("manifest.json"), b"{}").unwrap();

        let (backend1, shared1) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });
        let mgr1 = BrowserBridgeManager::new_with_backend(
            Some(config_path.clone()),
            Some(cli_v1.clone()),
            Some(ext_dir.clone()),
            false,
            Box::new(backend1),
        );
        let view1 = mgr1.settings_view();
        assert!(view1.enabled);
        assert!(view1.registered);
        assert!(view1.cli_available);
        assert!(view1.extension_dir_available);
        assert!(!view1.skipped_in_dev);
        assert!(config_path.is_file());
        assert_eq!(
            shared1.lock().unwrap().last_cli.as_deref(),
            Some(cli_v1.as_path())
        );

        // Moving portable directory / updating binary triggers self-heal on startup.
        let (backend2, shared2) = MockBackend::new(MockBackendState {
            supported: true,
            registered: true,
            last_cli: Some(cli_v1),
            ..Default::default()
        });
        let mgr2 = BrowserBridgeManager::new_with_backend(
            Some(config_path.clone()),
            Some(cli_v2.clone()),
            Some(ext_dir.clone()),
            false,
            Box::new(backend2),
        );
        assert!(mgr2.settings_view().registered);
        assert_eq!(
            shared2.lock().unwrap().last_cli.as_deref(),
            Some(cli_v2.as_path())
        );

        // Dev mode skips startup writes.
        let (backend_dev, shared_dev) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });
        let mgr_dev = BrowserBridgeManager::new_with_backend(
            Some(config_path),
            Some(cli_v2),
            Some(ext_dir),
            true,
            Box::new(backend_dev),
        );
        let dev_view = mgr_dev.settings_view();
        assert!(dev_view.skipped_in_dev);
        assert!(!dev_view.registered);
        assert_eq!(shared_dev.lock().unwrap().enable_calls, 0);
        assert_eq!(shared_dev.lock().unwrap().disable_calls, 0);
    }

    #[test]
    fn update_settings_validates_ids_and_persists_changes() {
        let dir = TempDataDir::new();
        let config_path = dir.path().join(CONFIG_FILE_NAME);
        let cli_path = dir.path().join("inflow.exe");
        fs::write(&cli_path, b"exe").unwrap();
        let (backend, _shared) = MockBackend::new(MockBackendState {
            supported: true,
            ..Default::default()
        });
        let mgr = BrowserBridgeManager::new_with_backend(
            Some(config_path.clone()),
            Some(cli_path),
            None,
            true,
            Box::new(backend),
        );

        let invalid = mgr.update_settings(BrowserBridgeSettingsInput {
            enabled: Some(true),
            custom_extension_ids: Some(vec!["not-valid".to_owned()]),
        });
        assert!(invalid.is_err());
        assert_eq!(invalid.unwrap_err().code(), ErrorCode::ValidationError);

        let custom = "bcdefghijklmnopabcdefghijklmnopa".to_owned();
        let saved = mgr
            .update_settings(BrowserBridgeSettingsInput {
                enabled: Some(true),
                custom_extension_ids: Some(vec![format!("chrome-extension://{custom}/")]),
            })
            .expect("valid update in dev");
        assert!(saved.enabled);
        assert!(saved.registered);
        assert!(!saved.skipped_in_dev);
        assert_eq!(saved.custom_extension_ids, vec![custom.clone()]);
        assert_eq!(load_config(&config_path).custom_extension_ids, vec![custom]);
    }

    #[test]
    fn resolve_native_host_binary_and_extension_dir_prefer_bundled_paths() {
        let dir = TempDataDir::new();
        let root = dir.path();
        let res_dir = root.join("res");
        let exe_dir = root.join("exe");
        let fallback_ext = root.join("extensions").join("browser-clipper");
        fs::create_dir_all(&res_dir).unwrap();
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&fallback_ext).unwrap();
        fs::write(fallback_ext.join("manifest.json"), b"{}").unwrap();

        let bundled_cli = exe_dir.join(CLI_BINARY_NAME);
        let res_cli = res_dir.join(CLI_BINARY_NAME);
        fs::write(&bundled_cli, b"exe").unwrap();
        fs::write(&res_cli, b"res").unwrap();
        assert_eq!(
            resolve_native_host_binary(Some(&res_dir), Some(&exe_dir), true).as_deref(),
            Some(bundled_cli.as_path())
        );

        let res_ext = res_dir.join("browser-clipper");
        fs::create_dir_all(&res_ext).unwrap();
        fs::write(res_ext.join("manifest.json"), b"{}").unwrap();
        assert_eq!(
            resolve_extension_dir(Some(&res_dir), Some(&exe_dir), true).as_deref(),
            Some(res_ext.as_path())
        );

        // Without resource copy, debug falls back to repo extensions/browser-clipper.
        let exe_nested = root
            .join("desktop")
            .join("src-tauri")
            .join("target")
            .join("debug");
        fs::create_dir_all(&exe_nested).unwrap();
        assert_eq!(
            resolve_extension_dir(None, Some(&exe_nested), true).as_deref(),
            Some(fallback_ext.as_path())
        );
        assert_eq!(resolve_extension_dir(None, Some(&exe_nested), false), None);
    }

    #[test]
    fn unsupported_backend_reports_unsupported_and_rejects_updates() {
        let (backend, _shared) = MockBackend::new(MockBackendState {
            supported: false,
            ..Default::default()
        });
        let mgr =
            BrowserBridgeManager::new_with_backend(None, None, None, false, Box::new(backend));

        let view = mgr.settings_view();
        assert!(!view.supported);
        assert!(!view.registered);

        let err = mgr
            .update_settings(BrowserBridgeSettingsInput {
                enabled: Some(true),
                custom_extension_ids: None,
            })
            .expect_err("unsupported backend fails");
        assert_eq!(err.code(), ErrorCode::UnsupportedOperation);
    }

    #[test]
    fn hooks_nsh_and_wix_delete_every_registered_integration_key() {
        let hooks = include_str!("../windows/hooks.nsh");
        let wix = include_str!("../windows/uninstall-cleanup.wxs");
        for subkey in CHROMIUM_REG_KEYS
            .iter()
            .copied()
            .chain(std::iter::once(FIREFOX_REG_KEY))
            .chain([
                crate::context_menu::KEY_FILES,
                crate::context_menu::KEY_DIRECTORY,
                crate::context_menu::KEY_BACKGROUND,
            ])
        {
            let expected_nsis = format!(r#"DeleteRegKey HKCU "{subkey}""#);
            assert!(
                hooks.contains(&expected_nsis),
                "windows/hooks.nsh missing cleanup for: {expected_nsis}"
            );
            let expected_wix = format!(r#"Key="{subkey}""#);
            assert!(
                wix.contains(&expected_wix),
                "windows/uninstall-cleanup.wxs missing cleanup for: {expected_wix}"
            );
        }
        assert!(hooks.contains(
            r#"DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "InfoWorld""#
        ));
    }

    #[test]
    fn macos_extension_copy_stages_cleanly_without_test_files_or_ds_store() {
        assert!(should_stage_extension_copy(Path::new(
            "/Applications/inflow.app/Contents/Resources/browser-clipper"
        )));
        assert!(!should_stage_extension_copy(Path::new(
            "/Users/dev/InfoWorld/extensions/browser-clipper"
        )));

        let dir = TempDataDir::new();
        let src = dir.path().join("src-ext");
        let dst = dir.path().join("data").join("browser-clipper");
        fs::create_dir_all(src.join("icons")).unwrap();
        fs::write(src.join("manifest.json"), "{\"version\":\"0.1.9\"}").unwrap();
        fs::write(src.join(".DS_Store"), b"junk").unwrap();
        fs::write(src.join("protocol.test.mjs"), "test").unwrap();
        fs::write(src.join("icons").join("icon-16.png"), b"png").unwrap();

        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("stale.js"), "old").unwrap();

        sync_extension_dir_copy(&src, &dst).expect("sync extension copy");
        assert!(dst.join("manifest.json").is_file());
        assert!(dst.join("icons").join("icon-16.png").is_file());
        assert!(!dst.join(".DS_Store").exists());
        assert!(!dst.join("protocol.test.mjs").exists());
        assert!(!dst.join("stale.js").exists());
    }

    #[test]
    fn macos_backend_manages_all_manifests_and_blocks_volumes_and_translocation() {
        let dir = TempDataDir::new();
        let backend = MacosBrowserBridgeBackend::with_home_dir(dir.path().to_path_buf());
        assert!(backend.is_supported());

        assert!(backend
            .enable(
                Path::new("/Volumes/InfoWorld/InfoWorld.app/Contents/MacOS/inflow"),
                &[],
            )
            .is_err());
        assert!(backend
            .enable(
                Path::new(
                    "/private/var/folders/ab/c/AppTranslocation/xyz/d/InfoWorld.app/Contents/MacOS/inflow",
                ),
                &[],
            )
            .is_err());

        let cli = Path::new("/Applications/InfoWorld.app/Contents/MacOS/inflow");
        let custom = "bcdefghijklmnopabcdefghijklmnopa".to_owned();
        backend
            .enable(cli, std::slice::from_ref(&custom))
            .expect("enable macos browser bridge");

        assert!(backend.is_registered(Some(cli)).expect("registered check"));
        assert!(!backend
            .is_registered(Some(Path::new(
                "/Applications/Other.app/Contents/MacOS/inflow"
            )))
            .expect("mismatch path fails verification"));

        let (chromium_paths, firefox_path) = macos_manifest_targets(dir.path());
        assert_eq!(chromium_paths.len(), 5);
        for path in &chromium_paths {
            let parsed: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(parsed["name"], NATIVE_HOST_NAME);
            assert!(parsed.get("allowed_origins").is_some());
            assert!(parsed.get("allowed_extensions").is_none());
        }
        let ff: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&firefox_path).unwrap()).unwrap();
        assert_eq!(ff["name"], NATIVE_HOST_NAME);
        assert!(ff.get("allowed_extensions").is_some());
        assert!(ff.get("allowed_origins").is_none());

        fs::remove_file(&chromium_paths[0]).unwrap();
        assert!(!backend.is_registered(Some(cli)).unwrap());

        backend
            .disable()
            .expect("disable cleans remaining manifests");
        assert!(!firefox_path.exists());
        for path in &chromium_paths {
            assert!(!path.exists());
        }
        backend.disable().expect("idempotent disable");
    }

    #[test]
    fn extension_id_errors_attach_stable_reasons() {
        let invalid = normalize_custom_extension_ids_detailed(&["short".to_owned()])
            .expect_err("invalid id")
            .into_iw_error();
        assert_eq!(invalid.details()["reason"], "extension_id_invalid");

        let too_many: Vec<String> = (0..=MAX_CUSTOM_EXTENSION_IDS)
            .map(|i| {
                let tail = format!("{:02}", i);
                let encoded: String = tail.bytes().map(|b| (b'a' + (b - b'0')) as char).collect();
                format!("{}{encoded}", "a".repeat(30))
            })
            .collect();
        let limit = normalize_custom_extension_ids_detailed(&too_many)
            .expect_err("too many ids")
            .into_iw_error();
        assert_eq!(limit.details()["reason"], "extension_id_limit");
        assert_eq!(limit.details()["max"], MAX_CUSTOM_EXTENSION_IDS);
    }

    #[test]
    fn native_host_manifests_localize_description_for_locale() {
        let cli = Path::new(r"C:\Program Files\inflow\inflow.exe");
        let chromium_en: serde_json::Value = serde_json::from_str(
            &render_chromium_manifest_for_locale(cli, &[], Locale::En).unwrap(),
        )
        .unwrap();
        assert_eq!(
            chromium_en["description"],
            "inflow desktop local capture native host"
        );
        let firefox_en: serde_json::Value =
            serde_json::from_str(&render_firefox_manifest_for_locale(cli, Locale::En).unwrap())
                .unwrap();
        assert_eq!(
            firefox_en["description"],
            "inflow desktop local capture native host"
        );
    }
}
