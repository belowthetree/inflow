use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{Result, UpdaterError};
use crate::semver::SemVer;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Release channel preference stored on the client and declared on manifests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Prerelease,
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Prerelease => "prerelease",
        }
    }
}

/// Detected installation packaging flavor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallKind {
    Nsis,
    Msi,
    Portable,
    MacosApp,
    Dev,
}

impl InstallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nsis => "nsis",
            Self::Msi => "msi",
            Self::Portable => "portable",
            Self::MacosApp => "macos_app",
            Self::Dev => "dev",
        }
    }
}

/// Downloadable installer or portable archive metadata inside a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetEntry {
    pub file_name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// Platform-specific downloadable assets (`nsis`/`msi`/`portable` on Windows, `appTarGz`/`dmg` on macOS).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformAssets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nsis: Option<AssetEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msi: Option<AssetEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portable: Option<AssetEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_tar_gz: Option<AssetEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dmg: Option<AssetEntry>,
}

impl PlatformAssets {
    pub fn is_empty(&self) -> bool {
        self.nsis.is_none()
            && self.msi.is_none()
            && self.portable.is_none()
            && self.app_tar_gz.is_none()
            && self.dmg.is_none()
    }
}

/// Signed `update-manifest.json` structure produced by CI and verified by clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateManifest {
    pub schema_version: u32,
    pub version: String,
    pub tag: String,
    pub channel: UpdateChannel,
    pub published_at: String,
    pub release_url: String,
    pub notes: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub notes_by_locale: BTreeMap<String, String>,
    pub platforms: BTreeMap<String, PlatformAssets>,
}

impl UpdateManifest {
    /// Validate schema version, SemVer format, GitHub origin prefixes, filenames, sizes, and SHA-256 hex.
    pub fn validate(&self, repo: &str) -> Result<SemVer> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(UpdaterError::InvalidManifest(format!(
                "不支持的 schemaVersion：{}",
                self.schema_version
            )));
        }

        let ver = SemVer::parse(&self.version)?;
        let expected_tag = format!("v{ver}");
        if self.tag != expected_tag {
            return Err(UpdaterError::InvalidManifest(format!(
                "tag `{}` 与版本 `{}` 不匹配",
                self.tag, self.version
            )));
        }

        let expected_release_prefix = format!("https://github.com/{repo}/");
        if !self.release_url.starts_with(&expected_release_prefix) {
            return Err(UpdaterError::UntrustedUrl(format!(
                "releaseUrl 不属于官方仓库前缀：{}",
                self.release_url
            )));
        }

        let expected_download_prefix = format!("https://github.com/{repo}/releases/download/");
        for (platform_key, assets) in &self.platforms {
            if platform_key.trim().is_empty() {
                return Err(UpdaterError::InvalidManifest("存在空平台键名".to_owned()));
            }
            for asset in [
                &assets.nsis,
                &assets.msi,
                &assets.portable,
                &assets.app_tar_gz,
                &assets.dmg,
            ]
            .into_iter()
            .flatten()
            {
                validate_asset(asset, &expected_download_prefix)?;
            }
        }

        Ok(ver)
    }

    /// Return the asset matching `platform` and the local `InstallKind`.
    pub fn asset_for_install_kind(&self, platform: &str, kind: InstallKind) -> Option<&AssetEntry> {
        let plat = self.platforms.get(platform)?;
        match kind {
            InstallKind::Nsis => plat.nsis.as_ref(),
            InstallKind::Msi => plat.msi.as_ref(),
            InstallKind::Portable => plat.portable.as_ref(),
            InstallKind::MacosApp => plat.app_tar_gz.as_ref(),
            InstallKind::Dev => None,
        }
    }
}

fn validate_asset(asset: &AssetEntry, download_prefix: &str) -> Result<()> {
    if !is_safe_file_name(&asset.file_name) {
        return Err(UpdaterError::InvalidManifest(format!(
            "安装包文件名不安全：{}",
            asset.file_name
        )));
    }
    if asset.size == 0 {
        return Err(UpdaterError::InvalidManifest(format!(
            "安装包大小不能为 0：{}",
            asset.file_name
        )));
    }
    if !is_sha256_hex(&asset.sha256) {
        return Err(UpdaterError::InvalidManifest(format!(
            "安装包 sha256 格式无效：{}",
            asset.file_name
        )));
    }
    if !asset.url.starts_with(download_prefix) {
        return Err(UpdaterError::UntrustedUrl(format!(
            "资产下载地址不在官方仓库路径下：{}",
            asset.url
        )));
    }
    Ok(())
}

fn is_safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.chars().any(char::is_control)
}

fn is_sha256_hex(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Normalize and validate an optional HTTPS GitHub proxy prefix (e.g. `https://mirror.example.com`).
pub fn validate_mirror_prefix(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(UpdaterError::UntrustedUrl("镜像前缀不能为空".to_owned()));
    }
    if trimmed.chars().any(char::is_whitespace) || trimmed.contains('?') || trimmed.contains('#') {
        return Err(UpdaterError::UntrustedUrl(
            "镜像前缀不能包含空白、查询参数或锚点".to_owned(),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| UpdaterError::UntrustedUrl("镜像前缀不是合法 URL".to_owned()))?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(UpdaterError::UntrustedUrl(
            "镜像前缀必须使用 https:// 且不能包含凭据".to_owned(),
        ));
    }
    if parsed.host_str().is_none() {
        return Err(UpdaterError::UntrustedUrl("镜像前缀缺少主机名".to_owned()));
    }
    Ok(trimmed.to_owned())
}

/// Combine an origin GitHub URL with an optional validated HTTPS mirror prefix.
pub fn apply_mirror_prefix(origin_url: &str, mirror_prefix: Option<&str>) -> Result<String> {
    validate_final_url(origin_url, None)?;
    match mirror_prefix {
        None => Ok(origin_url.to_owned()),
        Some(raw) => {
            let clean = validate_mirror_prefix(raw)?;
            let proxied = format!("{clean}/{origin_url}");
            validate_final_url(&proxied, Some(&clean))?;
            Ok(proxied)
        }
    }
}

const TRUSTED_GITHUB_HOSTS: &[&str] = &[
    "github.com",
    "raw.githubusercontent.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

/// Validate a request or redirect target URL against HTTPS and GitHub/mirror host constraints.
pub fn validate_final_url(url: &str, mirror_prefix: Option<&str>) -> Result<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| UpdaterError::UntrustedUrl(format!("无效 URL：{url}")))?;
    if parsed.scheme() != "https" {
        return Err(UpdaterError::UntrustedUrl(format!(
            "更新请求必须使用 HTTPS：{url}"
        )));
    }
    let Some(host) = parsed.host_str() else {
        return Err(UpdaterError::UntrustedUrl(format!("URL 缺少主机名：{url}")));
    };

    if let Some(raw_prefix) = mirror_prefix {
        let clean = validate_mirror_prefix(raw_prefix)?;
        let mirror_parsed = reqwest::Url::parse(&clean)
            .map_err(|_| UpdaterError::UntrustedUrl("镜像前缀解析失败".to_owned()))?;
        if mirror_parsed.host_str() == Some(host) || TRUSTED_GITHUB_HOSTS.contains(&host) {
            return Ok(());
        }
        return Err(UpdaterError::UntrustedUrl(format!(
            "镜像重定向到了未信任主机：{host}"
        )));
    }

    if TRUSTED_GITHUB_HOSTS.contains(&host) {
        Ok(())
    } else {
        Err(UpdaterError::UntrustedUrl(format!(
            "URL 主机不在 GitHub 白名单内：{host}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        apply_mirror_prefix, validate_final_url, validate_mirror_prefix, AssetEntry, InstallKind,
        PlatformAssets, UpdateChannel, UpdateManifest, MANIFEST_SCHEMA_VERSION,
    };

    fn sample_manifest() -> UpdateManifest {
        let mut platforms = BTreeMap::new();
        platforms.insert(
            "windows-x86_64".to_owned(),
            PlatformAssets {
                nsis: Some(AssetEntry {
                    file_name: "inflow_0.1.6_x64-setup.exe".to_owned(),
                    url: "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_x64-setup.exe".to_owned(),
                    size: 1024,
                    sha256: "a".repeat(64),
                }),
                msi: None,
                portable: Some(AssetEntry {
                    file_name: "inflow_0.1.6_x64_portable.zip".to_owned(),
                    url: "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_x64_portable.zip".to_owned(),
                    size: 2048,
                    sha256: "b".repeat(64),
                }),
                ..Default::default()
            },
        );
        platforms.insert(
            "macos-aarch64".to_owned(),
            PlatformAssets {
                app_tar_gz: Some(AssetEntry {
                    file_name: "inflow_0.1.6_aarch64.app.tar.gz".to_owned(),
                    url: "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_aarch64.app.tar.gz".to_owned(),
                    size: 3072,
                    sha256: "c".repeat(64),
                }),
                dmg: Some(AssetEntry {
                    file_name: "inflow_0.1.6_aarch64.dmg".to_owned(),
                    url: "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_aarch64.dmg".to_owned(),
                    size: 4096,
                    sha256: "d".repeat(64),
                }),
                ..Default::default()
            },
        );
        UpdateManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            version: "0.1.6".to_owned(),
            tag: "v0.1.6".to_owned(),
            channel: UpdateChannel::Stable,
            published_at: "2026-12-15T00:00:00Z".to_owned(),
            release_url: "https://github.com/belowthetree/inflow/releases/tag/v0.1.6".to_owned(),
            notes: "notes".to_owned(),
            notes_by_locale: BTreeMap::new(),
            platforms,
        }
    }

    #[test]
    fn validates_manifest_and_asset_selection() {
        let m = sample_manifest();
        let ver = m.validate("belowthetree/inflow").unwrap();
        assert_eq!(ver.to_string(), "0.1.6");
        assert!(m
            .asset_for_install_kind("windows-x86_64", InstallKind::Nsis)
            .is_some());
        assert!(m
            .asset_for_install_kind("windows-x86_64", InstallKind::Msi)
            .is_none());
        assert!(m
            .asset_for_install_kind("windows-x86_64", InstallKind::Dev)
            .is_none());
        assert_eq!(
            m.asset_for_install_kind("macos-aarch64", InstallKind::MacosApp)
                .map(|a| a.file_name.as_str()),
            Some("inflow_0.1.6_aarch64.app.tar.gz")
        );
        assert!(m
            .asset_for_install_kind("macos-aarch64", InstallKind::Nsis)
            .is_none());
        assert_eq!(
            serde_json::to_string(&InstallKind::MacosApp).unwrap(),
            "\"macos_app\""
        );
        assert_eq!(
            serde_json::to_string(&InstallKind::Portable).unwrap(),
            "\"portable\""
        );

        let serialized = serde_json::to_value(&m).unwrap();
        assert!(serialized["platforms"]["windows-x86_64"]
            .get("appTarGz")
            .is_none());
        assert!(serialized["platforms"]["macos-aarch64"]
            .get("nsis")
            .is_none());

        // Backward compatibility: older manifests only declare windows-x86_64 { nsis, msi, portable }.
        let legacy_json = r#"{
            "schemaVersion": 1,
            "version": "0.1.6",
            "tag": "v0.1.6",
            "channel": "stable",
            "publishedAt": "2026-12-15T00:00:00Z",
            "releaseUrl": "https://github.com/belowthetree/inflow/releases/tag/v0.1.6",
            "notes": "legacy",
            "platforms": {
                "windows-x86_64": {
                    "nsis": {
                        "fileName": "inflow_0.1.6_x64-setup.exe",
                        "url": "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_x64-setup.exe",
                        "size": 1024,
                        "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    }
                }
            }
        }"#;
        let legacy: UpdateManifest = serde_json::from_str(legacy_json).unwrap();
        assert!(legacy.validate("belowthetree/inflow").is_ok());
        assert!(legacy
            .asset_for_install_kind("windows-x86_64", InstallKind::Nsis)
            .is_some());
        assert!(legacy
            .asset_for_install_kind("macos-aarch64", InstallKind::MacosApp)
            .is_none());
    }

    #[test]
    fn rejects_untrusted_asset_urls_and_bad_mirrors() {
        let mut m = sample_manifest();
        m.platforms
            .get_mut("windows-x86_64")
            .unwrap()
            .nsis
            .as_mut()
            .unwrap()
            .url = "https://evil.example/payload.exe".to_owned();
        assert!(m.validate("belowthetree/inflow").is_err());

        assert!(validate_mirror_prefix("http://insecure.example").is_err());
        assert!(validate_mirror_prefix("https://user:pass@mirror.example").is_err());
        assert!(validate_mirror_prefix("https://ghproxy.example/").is_ok());

        let mirrored = apply_mirror_prefix(
            "https://github.com/belowthetree/inflow/releases/latest/download/update-manifest.json",
            Some("https://ghproxy.example/"),
        )
        .unwrap();
        assert_eq!(
            mirrored,
            "https://ghproxy.example/https://github.com/belowthetree/inflow/releases/latest/download/update-manifest.json"
        );
        assert!(validate_final_url("https://evil.example/foo", None).is_err());
        assert!(validate_final_url("https://objects.githubusercontent.com/foo", None).is_ok());
    }

    #[test]
    fn notes_by_locale_omits_when_empty_and_round_trips() {
        let mut m = sample_manifest();
        let plain = serde_json::to_value(&m).unwrap();
        assert!(plain.get("notesByLocale").is_none());

        m.notes_by_locale
            .insert("en".to_owned(), "### Fixes\n- Fixed bug".to_owned());
        let encoded = serde_json::to_string(&m).unwrap();
        let decoded: UpdateManifest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(
            decoded.notes_by_locale.get("en").map(String::as_str),
            Some("### Fixes\n- Fixed bug")
        );
    }
}
