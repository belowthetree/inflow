//! Desktop shell updater manager: preferences (`updater.json`), install-kind detection,
//! dual-channel GitHub update checks, resumable verified downloads, and restart apply handoff.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use inflow_core::IwError;
use inflow_updater::client::{
    check_for_update, download_asset_resumable, is_within_interval_hours, now_utc_rfc3339,
    CheckOutcome, UpdaterEndpoints,
};
use inflow_updater::crypto::BUILTIN_PUBLIC_KEYS;
use inflow_updater::error::UpdaterError;
use inflow_updater::launcher::{spawn_apply_update, ApplyRequest};
use inflow_updater::macos_bundle::stage_macos_app_archive;
use inflow_updater::manifest::{
    validate_mirror_prefix, AssetEntry, InstallKind, UpdateChannel, UpdateManifest,
};
use inflow_updater::portable::stage_portable_zip;
use inflow_updater::semver::SemVer;
use inflow_updater::{current_platform_key, DEFAULT_REPO};
use serde::{Deserialize, Deserializer, Serialize};
use tauri::{AppHandle, Manager, Runtime};

pub(crate) const CONFIG_VERSION: u32 = 1;
pub(crate) const CONFIG_FILE_NAME: &str = "updater.json";
const DEFAULT_CHECK_INTERVAL_HOURS: u32 = 24;
const PORTABLE_MARKER_FILE: &str = ".portable";
const NSIS_UNINSTALLER_FILE: &str = "uninstall.exe";
const PORTABLE_LEGACY_README: &str = "README.txt";

/// Persisted updater preferences stored inside `<app_config_dir>/updater.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdaterConfig {
    #[serde(default = "default_version")]
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) channel: UpdateChannel,
    #[serde(default = "default_true")]
    pub(crate) auto_check: bool,
    #[serde(default = "default_interval_hours")]
    pub(crate) check_interval_hours: u32,
    #[serde(default)]
    pub(crate) skipped_version: Option<String>,
    #[serde(default)]
    pub(crate) last_checked_at: Option<String>,
    #[serde(default)]
    pub(crate) mirror_prefix: Option<String>,
    #[serde(default)]
    pub(crate) prerelease_etag: Option<String>,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_true() -> bool {
    true
}

fn default_interval_hours() -> u32 {
    DEFAULT_CHECK_INTERVAL_HOURS
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            channel: UpdateChannel::Stable,
            auto_check: true,
            check_interval_hours: DEFAULT_CHECK_INTERVAL_HOURS,
            skipped_version: None,
            last_checked_at: None,
            mirror_prefix: None,
            prerelease_etag: None,
        }
    }
}

/// Settings view returned by `get_update_settings` and `update_update_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettingsView {
    pub channel: UpdateChannel,
    pub auto_check: bool,
    pub check_interval_hours: u32,
    pub skipped_version: Option<String>,
    pub last_checked_at: Option<String>,
    pub mirror_prefix: Option<String>,
}

impl From<&UpdaterConfig> for UpdateSettingsView {
    fn from(cfg: &UpdaterConfig) -> Self {
        Self {
            channel: cfg.channel,
            auto_check: cfg.auto_check,
            check_interval_hours: cfg.check_interval_hours,
            skipped_version: cfg.skipped_version.clone(),
            last_checked_at: cfg.last_checked_at.clone(),
            mirror_prefix: cfg.mirror_prefix.clone(),
        }
    }
}

/// Partial settings patch accepted by `update_update_settings`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettingsInput {
    #[serde(default)]
    pub channel: Option<UpdateChannel>,
    #[serde(default)]
    pub auto_check: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_nullable_opt")]
    pub skipped_version: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_nullable_opt")]
    pub mirror_prefix: Option<Option<String>>,
}

fn deserialize_nullable_opt<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

/// Lifecycle state exposed to the desktop frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Verifying,
    ReadyToInstall,
    Installing,
    Error,
}

/// UI-ready summary of a newly discovered GitHub release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateReleaseInfo {
    pub version: String,
    pub tag: String,
    pub channel: UpdateChannel,
    pub published_at: String,
    pub release_url: String,
    pub notes: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub notes_by_locale: BTreeMap<String, String>,
    pub file_name: Option<String>,
    pub size_bytes: u64,
    pub can_install_in_app: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported_code: Option<String>,
    pub unsupported_reason: Option<String>,
}

/// Full runtime status snapshot returned by `get_update_status` and update actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatusView {
    pub current_version: String,
    pub install_kind: InstallKind,
    pub channel: UpdateChannel,
    pub state: UpdateState,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub release: Option<UpdateReleaseInfo>,
    pub last_checked_at: Option<String>,
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_status: Option<u16>,
}

struct RuntimeState {
    config: UpdaterConfig,
    state: UpdateState,
    downloaded_bytes: u64,
    total_bytes: u64,
    manifest: Option<UpdateManifest>,
    selected_asset: Option<AssetEntry>,
    release: Option<UpdateReleaseInfo>,
    staged_payload: Option<PathBuf>,
    error_message: Option<String>,
    error_code: Option<String>,
    error_status: Option<u16>,
    active_download_gen: u64,
}

impl RuntimeState {
    fn clear_error(&mut self) {
        self.error_message = None;
        self.error_code = None;
        self.error_status = None;
    }

    fn set_error(&mut self, err: &UpdaterError) {
        self.error_message = Some(err.to_string());
        self.error_code = Some(err.error_code().to_owned());
        self.error_status = err.http_status();
    }
}

/// Shared updater coordinator managed in Tauri app state.
pub(crate) struct UpdateManager {
    config_path: PathBuf,
    updates_dir: PathBuf,
    current_version: String,
    install_kind: InstallKind,
    exe_path: Option<PathBuf>,
    endpoints: UpdaterEndpoints,
    state: Arc<Mutex<RuntimeState>>,
    cancel_flag: Arc<AtomicBool>,
}

impl UpdateManager {
    /// Initialize manager from `<app_config_dir>/updater.json` and detect install kind.
    pub(crate) fn start<R: Runtime>(app: &AppHandle<R>) -> Self {
        let config_dir = app.path().app_config_dir().ok();
        let config_path = config_dir
            .as_deref()
            .map(|dir| dir.join(CONFIG_FILE_NAME))
            .unwrap_or_else(|| PathBuf::from(CONFIG_FILE_NAME));

        let local_data = app.path().app_local_data_dir().ok();
        let updates_dir = local_data
            .as_deref()
            .map(|dir| dir.join("updates"))
            .unwrap_or_else(|| PathBuf::from("updates"));

        let exe_path = std::env::current_exe().ok();
        let install_kind = detect_install_kind(exe_path.as_deref(), cfg!(debug_assertions));
        let current_version = env!("CARGO_PKG_VERSION").to_owned();
        let config = load_config(&config_path);

        let updates_dir_cleanup = updates_dir.clone();
        let current_ver_cleanup = current_version.clone();
        std::thread::Builder::new()
            .name("iw-updater-cleanup".to_owned())
            .spawn(move || cleanup_old_update_caches(&updates_dir_cleanup, &current_ver_cleanup))
            .ok();

        Self {
            config_path,
            updates_dir,
            current_version,
            install_kind,
            exe_path,
            endpoints: UpdaterEndpoints::for_repo(DEFAULT_REPO),
            state: Arc::new(Mutex::new(RuntimeState {
                config,
                state: UpdateState::Idle,
                downloaded_bytes: 0,
                total_bytes: 0,
                manifest: None,
                selected_asset: None,
                release: None,
                staged_payload: None,
                error_message: None,
                error_code: None,
                error_status: None,
                active_download_gen: 0,
            })),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn settings_view(&self) -> UpdateSettingsView {
        let guard = self.state.lock().expect("updater mutex poisoned");
        UpdateSettingsView::from(&guard.config)
    }

    pub(crate) fn status_view(&self) -> UpdateStatusView {
        let guard = self.state.lock().expect("updater mutex poisoned");
        Self::project_status(&self.current_version, self.install_kind, &guard)
    }

    fn project_status(
        current_version: &str,
        install_kind: InstallKind,
        guard: &RuntimeState,
    ) -> UpdateStatusView {
        UpdateStatusView {
            current_version: current_version.to_owned(),
            install_kind,
            channel: guard.config.channel,
            state: guard.state,
            downloaded_bytes: guard.downloaded_bytes,
            total_bytes: guard.total_bytes,
            release: guard.release.clone(),
            last_checked_at: guard.config.last_checked_at.clone(),
            error_message: guard.error_message.clone(),
            error_code: guard.error_code.clone(),
            error_status: guard.error_status,
        }
    }

    pub(crate) fn update_settings(
        &self,
        input: UpdateSettingsInput,
    ) -> Result<UpdateSettingsView, IwError> {
        let validated_mirror = match &input.mirror_prefix {
            Some(Some(raw)) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    let normalized = validate_mirror_prefix(trimmed).map_err(|e| {
                        IwError::validation("mirrorPrefix", e.to_string())
                            .with_detail("reason", e.error_code())
                    })?;
                    Some(Some(normalized))
                }
            }
            Some(None) => Some(None),
            None => None,
        };

        let mut guard = self.state.lock().expect("updater mutex poisoned");
        let channel_changed = input
            .channel
            .is_some_and(|next| next != guard.config.channel);

        if let Some(channel) = input.channel {
            guard.config.channel = channel;
        }
        if let Some(auto_check) = input.auto_check {
            guard.config.auto_check = auto_check;
        }
        if let Some(skipped) = input.skipped_version {
            guard.config.skipped_version = skipped.and_then(|s| {
                let t = s.trim().to_owned();
                if t.is_empty() {
                    None
                } else {
                    Some(t)
                }
            });
        }
        if let Some(mirror) = validated_mirror {
            guard.config.mirror_prefix = mirror;
        }

        if channel_changed
            && !matches!(
                guard.state,
                UpdateState::Downloading | UpdateState::Installing
            )
        {
            guard.state = UpdateState::Idle;
            guard.manifest = None;
            guard.selected_asset = None;
            guard.release = None;
            guard.staged_payload = None;
            guard.downloaded_bytes = 0;
            guard.total_bytes = 0;
            guard.clear_error();
            guard.config.prerelease_etag = None;
        }

        save_config(&self.config_path, &guard.config)
            .map_err(|msg| IwError::internal(msg).with_detail("reason", "updater_save_failed"))?;
        Ok(UpdateSettingsView::from(&guard.config))
    }

    /// Blocking network check called on `spawn_blocking` from Tauri command layer.
    pub(crate) fn check_for_updates(&self, force: bool) -> Result<UpdateStatusView, IwError> {
        let (channel, mirror_prefix, cached_etag, current_state) = {
            let mut guard = self.state.lock().expect("updater mutex poisoned");
            if matches!(
                guard.state,
                UpdateState::Downloading | UpdateState::Verifying | UpdateState::Installing
            ) {
                return Ok(Self::project_status(
                    &self.current_version,
                    self.install_kind,
                    &guard,
                ));
            }
            if !force
                && is_within_interval_hours(
                    guard.config.last_checked_at.as_deref(),
                    guard.config.check_interval_hours,
                )
            {
                return Ok(Self::project_status(
                    &self.current_version,
                    self.install_kind,
                    &guard,
                ));
            }
            guard.state = UpdateState::Checking;
            guard.clear_error();
            (
                guard.config.channel,
                guard.config.mirror_prefix.clone(),
                guard.config.prerelease_etag.clone(),
                guard.state,
            )
        };
        let _ = current_state;

        let outcome = check_for_update(
            &self.endpoints,
            &self.current_version,
            channel,
            mirror_prefix.as_deref(),
            cached_etag.as_deref(),
            BUILTIN_PUBLIC_KEYS,
        );

        let now_iso = now_utc_rfc3339();
        let mut guard = self.state.lock().expect("updater mutex poisoned");
        match outcome {
            Ok(CheckOutcome::Available { manifest, etag }) => {
                if let Some(tag) = etag {
                    guard.config.prerelease_etag = Some(tag);
                }
                guard.config.last_checked_at = Some(now_iso);
                let _ = save_config(&self.config_path, &guard.config);

                let (release_info, asset_opt) = build_release_info(
                    &manifest,
                    current_platform_key(),
                    self.install_kind,
                    self.exe_path.as_deref(),
                );
                guard.manifest = Some(manifest);
                guard.selected_asset = asset_opt;
                guard.release = Some(release_info);
                guard.staged_payload = None;
                guard.downloaded_bytes = 0;
                guard.total_bytes = guard.selected_asset.as_ref().map(|a| a.size).unwrap_or(0);
                guard.state = UpdateState::Available;
                guard.clear_error();
            }
            Ok(CheckOutcome::UpToDate { etag, .. }) => {
                if let Some(tag) = etag {
                    guard.config.prerelease_etag = Some(tag);
                }
                guard.config.last_checked_at = Some(now_iso);
                let _ = save_config(&self.config_path, &guard.config);

                guard.manifest = None;
                guard.selected_asset = None;
                guard.release = None;
                guard.staged_payload = None;
                guard.downloaded_bytes = 0;
                guard.total_bytes = 0;
                guard.state = UpdateState::UpToDate;
                guard.clear_error();
            }
            Ok(CheckOutcome::NotModified { etag }) => {
                if let Some(tag) = etag {
                    guard.config.prerelease_etag = Some(tag);
                }
                guard.config.last_checked_at = Some(now_iso);
                let _ = save_config(&self.config_path, &guard.config);
                guard.state = if guard.release.is_some() {
                    UpdateState::Available
                } else {
                    UpdateState::UpToDate
                };
                guard.clear_error();
            }
            Err(err) => {
                guard.state = UpdateState::Error;
                guard.set_error(&err);
            }
        }

        Ok(Self::project_status(
            &self.current_version,
            self.install_kind,
            &guard,
        ))
    }

    pub(crate) fn start_download(&self) -> Result<UpdateStatusView, IwError> {
        let (asset, version, mirror_prefix, download_gen) = {
            let mut guard = self.state.lock().expect("updater mutex poisoned");
            if matches!(
                guard.state,
                UpdateState::Downloading | UpdateState::Verifying
            ) {
                return Ok(Self::project_status(
                    &self.current_version,
                    self.install_kind,
                    &guard,
                ));
            }
            if guard.state == UpdateState::ReadyToInstall && guard.staged_payload.is_some() {
                return Ok(Self::project_status(
                    &self.current_version,
                    self.install_kind,
                    &guard,
                ));
            }
            let Some(release) = guard.release.as_ref() else {
                return Err(IwError::unsupported_operation("当前没有可下载的新版本。")
                    .with_detail("reason", "no_update_available"));
            };
            if !release.can_install_in_app {
                let reason_code = release
                    .unsupported_code
                    .as_deref()
                    .unwrap_or("unsupported_install_kind");
                return Err(IwError::unsupported_operation(
                    release
                        .unsupported_reason
                        .clone()
                        .unwrap_or_else(|| "当前安装形态不支持应用内下载安装。".to_owned()),
                )
                .with_detail("reason", reason_code));
            }
            let Some(asset) = guard.selected_asset.clone() else {
                return Err(
                    IwError::unsupported_operation("当前安装形态缺少匹配安装包。")
                        .with_detail("reason", "platform_asset_missing"),
                );
            };
            let version = release.version.clone();
            let mirror = guard.config.mirror_prefix.clone();

            self.cancel_flag.store(false, Ordering::SeqCst);
            guard.active_download_gen = guard.active_download_gen.wrapping_add(1);
            guard.state = UpdateState::Downloading;
            guard.downloaded_bytes = 0;
            guard.total_bytes = asset.size;
            guard.staged_payload = None;
            guard.clear_error();

            (asset, version, mirror, guard.active_download_gen)
        };

        let version_dir = self.updates_dir.join(&version);
        let dest_path = version_dir.join(&asset.file_name);
        let staging_dir = version_dir.join("staging");
        let install_kind = self.install_kind;
        let state_arc = Arc::clone(&self.state);
        let cancel_arc = Arc::clone(&self.cancel_flag);

        std::thread::Builder::new()
            .name("iw-updater-download".to_owned())
            .spawn(move || {
                let res = download_asset_resumable(
                    &asset.url,
                    asset.size,
                    &asset.sha256,
                    &dest_path,
                    mirror_prefix.as_deref(),
                    &cancel_arc,
                    |downloaded, total| {
                        if let Ok(mut guard) = state_arc.lock() {
                            if guard.active_download_gen == download_gen
                                && guard.state == UpdateState::Downloading
                            {
                                guard.downloaded_bytes = downloaded;
                                guard.total_bytes = total;
                            }
                        }
                    },
                );

                match res {
                    Ok(()) => {
                        if let Ok(mut guard) = state_arc.lock() {
                            if guard.active_download_gen != download_gen {
                                return;
                            }
                            guard.downloaded_bytes = asset.size;
                            guard.total_bytes = asset.size;
                            guard.state = UpdateState::Verifying;
                        }

                        let ready_payload = match install_kind {
                            InstallKind::Portable => {
                                match stage_portable_zip(&dest_path, &staging_dir) {
                                    Ok(()) => Ok(staging_dir),
                                    Err(e) => Err(e),
                                }
                            }
                            InstallKind::MacosApp => {
                                stage_macos_app_archive(&dest_path, &staging_dir)
                            }
                            InstallKind::Nsis | InstallKind::Msi | InstallKind::Dev => {
                                Ok(dest_path)
                            }
                        };

                        if let Ok(mut guard) = state_arc.lock() {
                            if guard.active_download_gen != download_gen {
                                return;
                            }
                            match ready_payload {
                                Ok(payload) => {
                                    guard.staged_payload = Some(payload);
                                    guard.state = UpdateState::ReadyToInstall;
                                    guard.clear_error();
                                }
                                Err(e) => {
                                    guard.state = UpdateState::Error;
                                    guard.set_error(&e);
                                }
                            }
                        }
                    }
                    Err(UpdaterError::Cancelled) => {
                        if let Ok(mut guard) = state_arc.lock() {
                            if guard.active_download_gen == download_gen {
                                guard.state = if guard.release.is_some() {
                                    UpdateState::Available
                                } else {
                                    UpdateState::Idle
                                };
                                guard.clear_error();
                            }
                        }
                    }
                    Err(err) => {
                        if let Ok(mut guard) = state_arc.lock() {
                            if guard.active_download_gen == download_gen {
                                guard.state = UpdateState::Error;
                                guard.set_error(&err);
                            }
                        }
                    }
                }
            })
            .map_err(|e| {
                IwError::internal(format!("无法启动下载线程：{e}"))
                    .with_detail("reason", "updater_download_spawn_failed")
            })?;

        Ok(self.status_view())
    }

    pub(crate) fn cancel_download(&self) -> Result<UpdateStatusView, IwError> {
        self.cancel_flag.store(true, Ordering::SeqCst);
        let mut guard = self.state.lock().expect("updater mutex poisoned");
        if guard.state == UpdateState::Downloading {
            guard.state = if guard.release.is_some() {
                UpdateState::Available
            } else {
                UpdateState::Idle
            };
            guard.clear_error();
        }
        Ok(Self::project_status(
            &self.current_version,
            self.install_kind,
            &guard,
        ))
    }

    pub(crate) fn install_and_restart<R: Runtime>(
        &self,
        app: &AppHandle<R>,
    ) -> Result<(), IwError> {
        if self.install_kind == InstallKind::Dev {
            return Err(
                IwError::unsupported_operation("开发调试模式不支持应用内重启更新。")
                    .with_detail("reason", "dev_mode_unsupported"),
            );
        }

        let exe_path = std::env::current_exe().map_err(|e| {
            IwError::internal(format!("无法获取当前程序路径：{e}"))
                .with_detail("reason", "exe_path_unavailable")
        })?;

        let (app_dir, relaunch_exe, script_name) = if self.install_kind == InstallKind::MacosApp {
            if let Some((code, reason)) = macos_app_update_block(&exe_path) {
                return Err(IwError::unsupported_operation(reason).with_detail("reason", code));
            }
            let bundle = detect_macos_app_bundle(&exe_path).ok_or_else(|| {
                IwError::internal("无法定位当前运行的 .app 应用包目录。")
                    .with_detail("reason", "exe_path_unavailable")
            })?;
            (bundle.clone(), bundle, "apply-update.sh")
        } else {
            let dir = exe_path.parent().map(Path::to_path_buf).ok_or_else(|| {
                IwError::internal("无法解析应用安装目录。")
                    .with_detail("reason", "exe_path_unavailable")
            })?;
            (dir, exe_path, "apply-update.ps1")
        };

        let payload_path = {
            let mut guard = self.state.lock().expect("updater mutex poisoned");
            if guard.state != UpdateState::ReadyToInstall {
                return Err(IwError::unsupported_operation(
                    "更新包尚未下载校验就绪，请先下载更新。",
                )
                .with_detail("reason", "update_not_ready"));
            }
            let Some(payload) = guard.staged_payload.clone() else {
                return Err(IwError::internal("未找到已就绪的更新安装路径。")
                    .with_detail("reason", "update_not_ready"));
            };
            guard.state = UpdateState::Installing;
            payload
        };

        let req = ApplyRequest {
            target_pid: std::process::id(),
            install_kind: self.install_kind,
            payload_path,
            app_dir,
            exe_path: relaunch_exe,
            script_path: self.updates_dir.join(script_name),
            log_path: self.updates_dir.join("apply-update.log"),
        };

        if let Err(err) = spawn_apply_update(&req) {
            if let Ok(mut guard) = self.state.lock() {
                guard.state = UpdateState::Error;
                guard.set_error(&err);
            }
            return Err(IwError::internal(err.to_string()).with_detail("reason", err.error_code()));
        }

        if let Some(exit_state) = app.try_state::<crate::tray::ExitState>() {
            exit_state.mark_quitting();
        }
        app.exit(0);
        Ok(())
    }

    pub(crate) fn open_release_page(&self, url: &str) -> Result<(), IwError> {
        let trimmed = url.trim();
        let expected_prefix = format!("https://github.com/{DEFAULT_REPO}/");
        if !trimmed.starts_with(&expected_prefix) {
            return Err(IwError::security_violation(
                "仅支持在系统浏览器中打开当前仓库的 GitHub Release 页面。",
            )
            .with_detail("reason", "update_release_url_untrusted"));
        }
        crate::commands::folder::open_external_url(trimmed)
    }
}

fn build_release_info(
    manifest: &UpdateManifest,
    platform: &str,
    install_kind: InstallKind,
    exe_path: Option<&Path>,
) -> (UpdateReleaseInfo, Option<AssetEntry>) {
    let asset = manifest
        .asset_for_install_kind(platform, install_kind)
        .cloned();

    let (can_install_in_app, unsupported_code, unsupported_reason) = match install_kind {
        InstallKind::Dev => (
            false,
            Some("dev_mode_unsupported".to_owned()),
            Some("当前处于本地开发调试模式，仅检查版本，请前往 GitHub 下载或拉取代码更新。".to_owned()),
        ),
        InstallKind::Msi if asset.is_none() => (
            false,
            Some("msi_prerelease_unsupported".to_owned()),
            Some("预发布版本暂仅提供 NSIS 安装包与便携版，当前 MSI 安装版可前往 GitHub 查看或等待正式版。".to_owned()),
        ),
        _ if asset.is_none() => (
            false,
            Some("platform_asset_missing".to_owned()),
            Some("该版本尚未包含适配当前安装形态的安装包，请前往 GitHub 手动下载。".to_owned()),
        ),
        InstallKind::MacosApp => {
            if let Some((code, reason)) = exe_path.and_then(macos_app_update_block) {
                (false, Some(code.to_owned()), Some(reason))
            } else {
                (true, None, None)
            }
        }
        _ => (true, None, None),
    };

    let release_info = UpdateReleaseInfo {
        version: manifest.version.clone(),
        tag: manifest.tag.clone(),
        channel: manifest.channel,
        published_at: manifest.published_at.clone(),
        release_url: manifest.release_url.clone(),
        notes: manifest.notes.clone(),
        notes_by_locale: manifest.notes_by_locale.clone(),
        file_name: asset.as_ref().map(|a| a.file_name.clone()),
        size_bytes: asset.as_ref().map(|a| a.size).unwrap_or(0),
        can_install_in_app,
        unsupported_code,
        unsupported_reason,
    };

    (release_info, asset)
}

/// Resolve `<bundle>.app` from `<bundle>.app/Contents/MacOS/<exe>`.
pub(crate) fn detect_macos_app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let bundle_dir = contents_dir.parent()?;
    let bundle_name = bundle_dir.file_name()?.to_str()?;
    if bundle_name.len() > 4 && bundle_name.ends_with(".app") {
        Some(bundle_dir.to_path_buf())
    } else {
        None
    }
}

fn macos_app_update_block(exe: &Path) -> Option<(&'static str, String)> {
    let normalized = exe.to_string_lossy().replace('\\', "/");
    if normalized.starts_with("/Volumes/") {
        return Some((
            "readonly_bundle",
            "当前应用正在从磁盘映像（DMG）运行，请先将 inflow.app 拖入「应用程序」文件夹后再应用更新，或前往 GitHub 手动下载。".to_owned(),
        ));
    }
    if normalized.contains("/AppTranslocation/") {
        return Some((
            "macos_app_translocated",
            "当前应用处于 macOS 安全隔离随机路径（App Translocation），请将 inflow.app 移动至「应用程序」文件夹后重新打开，或前往 GitHub 手动下载。".to_owned(),
        ));
    }
    None
}

/// Detect how the desktop binary is installed on the current OS.
pub(crate) fn detect_install_kind(exe_path: Option<&Path>, is_debug: bool) -> InstallKind {
    detect_install_kind_for_target(exe_path, is_debug, cfg!(target_os = "macos"))
}

fn detect_install_kind_for_target(
    exe_path: Option<&Path>,
    is_debug: bool,
    is_macos: bool,
) -> InstallKind {
    if is_debug {
        return InstallKind::Dev;
    }
    let Some(exe) = exe_path else {
        return InstallKind::Dev;
    };
    if is_macos {
        return if detect_macos_app_bundle(exe).is_some() {
            InstallKind::MacosApp
        } else {
            InstallKind::Dev
        };
    }
    let Some(dir) = exe.parent() else {
        return InstallKind::Dev;
    };

    if dir.join(PORTABLE_MARKER_FILE).is_file() {
        return InstallKind::Portable;
    }
    if dir.join(NSIS_UNINSTALLER_FILE).is_file() {
        return InstallKind::Nsis;
    }
    if dir.join(PORTABLE_LEGACY_README).is_file() {
        return InstallKind::Portable;
    }
    InstallKind::Msi
}

pub(crate) fn load_config(path: &Path) -> UpdaterConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return UpdaterConfig::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<UpdaterConfig>(&raw) else {
        return UpdaterConfig::default();
    };
    parsed.version = CONFIG_VERSION;
    if parsed.check_interval_hours == 0 {
        parsed.check_interval_hours = DEFAULT_CHECK_INTERVAL_HOURS;
    }
    parsed
}

pub(crate) fn save_config(path: &Path, config: &UpdaterConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("无法创建更新配置目录：{e}"))?;
        }
    }
    let serialized =
        serde_json::to_string_pretty(config).map_err(|e| format!("无法序列化更新配置：{e}"))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(CONFIG_FILE_NAME);
    let tmp_path = path.with_file_name(format!("{file_name}.tmp"));
    fs::write(&tmp_path, serialized).map_err(|e| format!("写入更新临时配置失败：{e}"))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path).map_err(|e| format!("落盘更新配置失败：{e}"))?;
    Ok(())
}

/// Remove cached downloaded installers for `version <= current_version`.
pub(crate) fn cleanup_old_update_caches(updates_dir: &Path, current_version: &str) {
    let Ok(current) = SemVer::parse(current_version) else {
        return;
    };
    let Ok(entries) = fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Ok(ver) = SemVer::parse(name) {
            if !ver.is_newer_than(&current) {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use inflow_updater::client::{is_within_interval_hours, now_utc_rfc3339};
    use inflow_updater::manifest::{InstallKind, UpdateChannel, UpdateManifest};

    use super::{
        build_release_info, cleanup_old_update_caches, detect_install_kind,
        detect_install_kind_for_target, detect_macos_app_bundle, load_config, save_config,
        UpdaterConfig, NSIS_UNINSTALLER_FILE, PORTABLE_LEGACY_README, PORTABLE_MARKER_FILE,
    };

    fn test_scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-updater")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_all_install_kinds_across_windows_and_macos() {
        let root = test_scratch("install-kinds");

        // Dev build always returns Dev regardless of markers.
        let dev_dir = root.join("dev");
        fs::create_dir_all(&dev_dir).unwrap();
        let dev_exe = dev_dir.join("inflow-desktop.exe");
        fs::write(&dev_exe, b"exe").unwrap();
        assert_eq!(detect_install_kind(Some(&dev_exe), true), InstallKind::Dev);
        assert_eq!(
            detect_install_kind_for_target(Some(&dev_exe), true, false),
            InstallKind::Dev
        );
        assert_eq!(
            detect_install_kind_for_target(Some(&dev_exe), true, true),
            InstallKind::Dev
        );

        // `.portable` marker beats `uninstall.exe`.
        let port_dir = root.join("portable");
        fs::create_dir_all(&port_dir).unwrap();
        let port_exe = port_dir.join("inflow-desktop.exe");
        fs::write(&port_exe, b"exe").unwrap();
        fs::write(port_dir.join(PORTABLE_MARKER_FILE), b"1").unwrap();
        assert_eq!(
            detect_install_kind_for_target(Some(&port_exe), false, false),
            InstallKind::Portable
        );

        // `uninstall.exe` identifies NSIS.
        let nsis_dir = root.join("nsis");
        fs::create_dir_all(&nsis_dir).unwrap();
        let nsis_exe = nsis_dir.join("inflow-desktop.exe");
        fs::write(&nsis_exe, b"exe").unwrap();
        fs::write(nsis_dir.join(NSIS_UNINSTALLER_FILE), b"uninst").unwrap();
        assert_eq!(
            detect_install_kind_for_target(Some(&nsis_exe), false, false),
            InstallKind::Nsis
        );

        // Legacy portable (`README.txt` without `uninstall.exe`).
        let legacy_dir = root.join("legacy-portable");
        fs::create_dir_all(&legacy_dir).unwrap();
        let legacy_exe = legacy_dir.join("inflow-desktop.exe");
        fs::write(&legacy_exe, b"exe").unwrap();
        fs::write(legacy_dir.join(PORTABLE_LEGACY_README), b"readme").unwrap();
        assert_eq!(
            detect_install_kind_for_target(Some(&legacy_exe), false, false),
            InstallKind::Portable
        );

        // MSI has neither marker nor `uninstall.exe`.
        let msi_dir = root.join("msi");
        fs::create_dir_all(&msi_dir).unwrap();
        let msi_exe = msi_dir.join("inflow-desktop.exe");
        fs::write(&msi_exe, b"exe").unwrap();
        assert_eq!(
            detect_install_kind_for_target(Some(&msi_exe), false, false),
            InstallKind::Msi
        );

        // macOS `.app/Contents/MacOS/inflow-desktop` resolves to `MacosApp`, bare binary -> `Dev`.
        let mac_app_exe = Path::new("/Applications/inflow.app/Contents/MacOS/inflow-desktop");
        assert_eq!(
            detect_macos_app_bundle(mac_app_exe),
            Some(PathBuf::from("/Applications/inflow.app"))
        );
        assert_eq!(
            detect_install_kind_for_target(Some(mac_app_exe), false, true),
            InstallKind::MacosApp
        );
        let mac_bare = Path::new("/usr/local/bin/inflow-desktop");
        assert_eq!(detect_macos_app_bundle(mac_bare), None);
        assert_eq!(
            detect_install_kind_for_target(Some(mac_bare), false, true),
            InstallKind::Dev
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn builds_macos_release_info_and_blocks_dmg_or_translocation() {
        use inflow_updater::manifest::{AssetEntry, PlatformAssets, MANIFEST_SCHEMA_VERSION};
        use inflow_updater::PLATFORM_MACOS_ARM64;
        use std::collections::BTreeMap;

        let mut platforms = BTreeMap::new();
        platforms.insert(
            PLATFORM_MACOS_ARM64.to_owned(),
            PlatformAssets {
                app_tar_gz: Some(AssetEntry {
                    file_name: "inflow_0.2.0_aarch64.app.tar.gz".to_owned(),
                    url: "https://github.com/belowthetree/inflow/releases/download/v0.2.0/inflow_0.2.0_aarch64.app.tar.gz".to_owned(),
                    size: 1024,
                    sha256: "a".repeat(64),
                }),
                ..Default::default()
            },
        );
        let manifest = UpdateManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            version: "0.2.0".to_owned(),
            tag: "v0.2.0".to_owned(),
            channel: UpdateChannel::Stable,
            published_at: "2026-12-15T00:00:00Z".to_owned(),
            release_url: "https://github.com/belowthetree/inflow/releases/tag/v0.2.0".to_owned(),
            notes: "macOS update".to_owned(),
            notes_by_locale: BTreeMap::from([("en".to_owned(), "English notes".to_owned())]),
            platforms,
        };

        let normal_exe = Path::new("/Applications/inflow.app/Contents/MacOS/inflow-desktop");
        let (ok_info, ok_asset) = build_release_info(
            &manifest,
            PLATFORM_MACOS_ARM64,
            InstallKind::MacosApp,
            Some(normal_exe),
        );
        assert!(ok_asset.is_some());
        assert!(ok_info.can_install_in_app);
        assert!(ok_info.unsupported_code.is_none());
        assert!(ok_info.unsupported_reason.is_none());
        assert_eq!(
            ok_info.notes_by_locale.get("en").map(String::as_str),
            Some("English notes")
        );

        let dmg_exe = Path::new("/Volumes/inflow/inflow.app/Contents/MacOS/inflow-desktop");
        let (dmg_info, _) = build_release_info(
            &manifest,
            PLATFORM_MACOS_ARM64,
            InstallKind::MacosApp,
            Some(dmg_exe),
        );
        assert!(!dmg_info.can_install_in_app);
        assert_eq!(
            dmg_info.unsupported_code.as_deref(),
            Some("readonly_bundle")
        );
        assert!(dmg_info
            .unsupported_reason
            .as_deref()
            .unwrap()
            .contains("DMG"));

        let translocated_exe = Path::new(
            "/private/var/folders/xx/yy/T/AppTranslocation/1234/d/inflow.app/Contents/MacOS/inflow-desktop",
        );
        let (trans_info, _) = build_release_info(
            &manifest,
            PLATFORM_MACOS_ARM64,
            InstallKind::MacosApp,
            Some(translocated_exe),
        );
        assert!(!trans_info.can_install_in_app);
        assert_eq!(
            trans_info.unsupported_code.as_deref(),
            Some("macos_app_translocated")
        );
        assert!(trans_info
            .unsupported_reason
            .as_deref()
            .unwrap()
            .contains("App Translocation"));
    }

    #[test]
    fn persists_config_cooldown_and_cleans_old_caches() {
        let root = test_scratch("config-cache");
        let cfg_path = root.join("updater.json");
        let default_cfg = load_config(&cfg_path);
        assert_eq!(default_cfg.channel, UpdateChannel::Stable);
        assert!(default_cfg.auto_check);

        let updated = UpdaterConfig {
            channel: UpdateChannel::Prerelease,
            auto_check: false,
            skipped_version: Some("0.2.0-beta.1".to_owned()),
            last_checked_at: Some(now_utc_rfc3339()),
            mirror_prefix: Some("https://ghproxy.example".to_owned()),
            ..default_cfg
        };
        save_config(&cfg_path, &updated).unwrap();
        let reloaded = load_config(&cfg_path);
        assert_eq!(reloaded.channel, UpdateChannel::Prerelease);
        assert!(!reloaded.auto_check);
        assert!(is_within_interval_hours(
            reloaded.last_checked_at.as_deref(),
            reloaded.check_interval_hours
        ));
        assert!(!is_within_interval_hours(
            Some("2020-01-01T00:00:00Z"),
            reloaded.check_interval_hours
        ));
        assert!(!is_within_interval_hours(None, 24));

        let cache = root.join("updates");
        fs::create_dir_all(cache.join("0.1.4")).unwrap();
        fs::create_dir_all(cache.join("0.1.5")).unwrap();
        fs::create_dir_all(cache.join("0.1.6")).unwrap();
        cleanup_old_update_caches(&cache, "0.1.5");
        assert!(!cache.join("0.1.4").exists());
        assert!(!cache.join("0.1.5").exists());
        assert!(cache.join("0.1.6").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
