use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::crypto::verify_bytes;
use crate::error::{Result, UpdaterError};
use crate::manifest::{apply_mirror_prefix, validate_final_url, UpdateChannel, UpdateManifest};
use crate::semver::SemVer;

const CONNECT_TIMEOUT_SECS: u64 = 15;
const REQUEST_TIMEOUT_SECS: u64 = 60;
const DOWNLOAD_TIMEOUT_SECS: u64 = 3600;
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;
const USER_AGENT: &str = concat!("InfoWorld-Updater/", env!("CARGO_PKG_VERSION"));

/// Current UTC timestamp formatted as RFC 3339 seconds (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_utc_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Returns `true` when `last_checked_rfc3339` is within `interval_hours` of current UTC time.
pub fn is_within_interval_hours(last_checked_rfc3339: Option<&str>, interval_hours: u32) -> bool {
    let Some(raw) = last_checked_rfc3339 else {
        return false;
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
        return false;
    };
    let elapsed = Utc::now().signed_duration_since(parsed.with_timezone(&Utc));
    elapsed >= chrono::Duration::zero()
        && elapsed < chrono::Duration::hours(i64::from(interval_hours))
}

/// GitHub repository endpoints for dual-channel update discovery.
#[derive(Debug, Clone)]
pub struct UpdaterEndpoints {
    pub repo: String,
    pub stable_manifest_url: String,
    pub stable_sig_url: String,
    pub prerelease_manifest_url: String,
    pub prerelease_sig_url: String,
    pub releases_api_url: String,
}

impl UpdaterEndpoints {
    pub fn for_repo(repo: &str) -> Self {
        Self {
            repo: repo.to_owned(),
            stable_manifest_url: format!(
                "https://github.com/{repo}/releases/latest/download/update-manifest.json"
            ),
            stable_sig_url: format!(
                "https://github.com/{repo}/releases/latest/download/update-manifest.json.sig"
            ),
            prerelease_manifest_url: format!(
                "https://raw.githubusercontent.com/{repo}/update-channels/prerelease.json"
            ),
            prerelease_sig_url: format!(
                "https://raw.githubusercontent.com/{repo}/update-channels/prerelease.json.sig"
            ),
            releases_api_url: format!("https://api.github.com/repos/{repo}/releases?per_page=10"),
        }
    }
}

/// Result returned by `check_for_update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate {
        current_version: String,
        latest_version: Option<String>,
        etag: Option<String>,
    },
    Available {
        manifest: UpdateManifest,
        etag: Option<String>,
    },
    NotModified {
        etag: Option<String>,
    },
}

/// Install the Rustls `ring` crypto provider once (workspace reqwest disables default provider).
fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub(crate) struct HttpResponseData {
    pub status: u16,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

pub(crate) trait HttpTransport {
    fn get_bytes(
        &self,
        url: &str,
        mirror_prefix: Option<&str>,
        if_none_match: Option<&str>,
        accept: &str,
    ) -> Result<HttpResponseData>;

    fn open_download_stream(
        &self,
        url: &str,
        mirror_prefix: Option<&str>,
        offset: u64,
    ) -> Result<DownloadStream>;
}

pub(crate) struct DownloadStream {
    pub status: u16,
    pub content_length: Option<u64>,
    pub reader: Box<dyn Read + Send>,
}

pub(crate) struct ReqwestTransport;

impl HttpTransport for ReqwestTransport {
    fn get_bytes(
        &self,
        url: &str,
        mirror_prefix: Option<&str>,
        if_none_match: Option<&str>,
        accept: &str,
    ) -> Result<HttpResponseData> {
        install_crypto_provider();
        validate_final_url(url, mirror_prefix)?;
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .build()
            .map_err(|e| UpdaterError::Network(format!("无法创建 HTTP 客户端：{e}")))?;

        let mut req = client.get(url).header(reqwest::header::ACCEPT, accept);
        if let Some(etag) = if_none_match {
            if !etag.trim().is_empty() {
                req = req.header(reqwest::header::IF_NONE_MATCH, etag.trim());
            }
        }
        let resp = req
            .send()
            .map_err(|e| UpdaterError::Network(format!("请求失败：{e}")))?;
        validate_final_url(resp.url().as_str(), mirror_prefix)?;

        let status = resp.status().as_u16();
        let etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        if status == 304 {
            return Ok(HttpResponseData {
                status,
                etag,
                body: Vec::new(),
            });
        }
        if !resp.status().is_success() {
            return Err(UpdaterError::HttpStatus {
                status,
                context: "获取更新元数据".to_owned(),
            });
        }
        let body = resp
            .bytes()
            .map_err(|e| UpdaterError::Network(format!("读取响应失败：{e}")))?
            .to_vec();
        Ok(HttpResponseData { status, etag, body })
    }

    fn open_download_stream(
        &self,
        url: &str,
        mirror_prefix: Option<&str>,
        offset: u64,
    ) -> Result<DownloadStream> {
        install_crypto_provider();
        validate_final_url(url, mirror_prefix)?;
        let client = reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
            .build()
            .map_err(|e| UpdaterError::Network(format!("无法创建下载客户端：{e}")))?;

        let mut req = client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/octet-stream");
        if offset > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let resp = req
            .send()
            .map_err(|e| UpdaterError::Network(format!("下载连接失败：{e}")))?;
        validate_final_url(resp.url().as_str(), mirror_prefix)?;

        let status = resp.status().as_u16();
        if status != 200 && status != 206 && status != 416 {
            return Err(UpdaterError::HttpStatus {
                status,
                context: "下载更新安装包".to_owned(),
            });
        }
        let content_length = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok());

        Ok(DownloadStream {
            status,
            content_length,
            reader: Box::new(resp),
        })
    }
}

/// Check GitHub for an update on `channel`, verifying the Ed25519 signature BEFORE
/// trusting any manifest content.
pub fn check_for_update(
    endpoints: &UpdaterEndpoints,
    current_version: &str,
    channel: UpdateChannel,
    mirror_prefix: Option<&str>,
    cached_etag: Option<&str>,
    public_keys: &[&str],
) -> Result<CheckOutcome> {
    check_for_update_with_transport(
        &ReqwestTransport,
        endpoints,
        current_version,
        channel,
        mirror_prefix,
        cached_etag,
        public_keys,
    )
}

pub(crate) fn check_for_update_with_transport(
    transport: &dyn HttpTransport,
    endpoints: &UpdaterEndpoints,
    current_version: &str,
    channel: UpdateChannel,
    mirror_prefix: Option<&str>,
    cached_etag: Option<&str>,
    public_keys: &[&str],
) -> Result<CheckOutcome> {
    let current = SemVer::parse(current_version)?;

    match channel {
        UpdateChannel::Stable => {
            let manifest_url = apply_mirror_prefix(&endpoints.stable_manifest_url, mirror_prefix)?;
            let sig_url = apply_mirror_prefix(&endpoints.stable_sig_url, mirror_prefix)?;
            fetch_verify_and_compare(
                transport,
                &manifest_url,
                &sig_url,
                &endpoints.repo,
                &current,
                mirror_prefix,
                None,
                public_keys,
            )
        }
        UpdateChannel::Prerelease => {
            let manifest_url =
                apply_mirror_prefix(&endpoints.prerelease_manifest_url, mirror_prefix)?;
            let sig_url = apply_mirror_prefix(&endpoints.prerelease_sig_url, mirror_prefix)?;
            match fetch_verify_and_compare(
                transport,
                &manifest_url,
                &sig_url,
                &endpoints.repo,
                &current,
                mirror_prefix,
                None,
                public_keys,
            ) {
                Ok(outcome) => Ok(outcome),
                Err(UpdaterError::Network(_)) | Err(UpdaterError::HttpStatus { .. }) => {
                    check_prerelease_via_api(
                        transport,
                        endpoints,
                        &current,
                        mirror_prefix,
                        cached_etag,
                        public_keys,
                    )
                }
                Err(other) => Err(other),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fetch_verify_and_compare(
    transport: &dyn HttpTransport,
    manifest_url: &str,
    sig_url: &str,
    repo: &str,
    current: &SemVer,
    mirror_prefix: Option<&str>,
    etag: Option<String>,
    public_keys: &[&str],
) -> Result<CheckOutcome> {
    let manifest_resp =
        transport.get_bytes(manifest_url, mirror_prefix, None, "application/json")?;
    let sig_resp = transport.get_bytes(sig_url, mirror_prefix, None, "text/plain")?;
    let sig_str = std::str::from_utf8(&sig_resp.body)
        .map_err(|_| UpdaterError::SignatureInvalid("签名文件不是有效 UTF-8 文本".to_owned()))?;

    verify_bytes(&manifest_resp.body, sig_str, public_keys)?;

    let manifest: UpdateManifest = serde_json::from_slice(&manifest_resp.body).map_err(|e| {
        UpdaterError::InvalidManifest(format!("解析 update-manifest.json 失败：{e}"))
    })?;
    let remote_ver = manifest.validate(repo)?;

    if remote_ver.is_newer_than(current) {
        Ok(CheckOutcome::Available { manifest, etag })
    } else {
        Ok(CheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: Some(manifest.version),
            etag,
        })
    }
}

#[derive(Debug, Deserialize)]
struct ApiRelease {
    tag_name: String,
    draft: bool,
    assets: Vec<ApiAsset>,
}

#[derive(Debug, Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

fn check_prerelease_via_api(
    transport: &dyn HttpTransport,
    endpoints: &UpdaterEndpoints,
    current: &SemVer,
    mirror_prefix: Option<&str>,
    cached_etag: Option<&str>,
    public_keys: &[&str],
) -> Result<CheckOutcome> {
    let resp = transport.get_bytes(
        &endpoints.releases_api_url,
        None,
        cached_etag,
        "application/vnd.github+json",
    )?;
    if resp.status == 304 {
        return Ok(CheckOutcome::NotModified {
            etag: resp.etag.or_else(|| cached_etag.map(str::to_owned)),
        });
    }

    let releases: Vec<ApiRelease> = serde_json::from_slice(&resp.body).map_err(|e| {
        UpdaterError::InvalidManifest(format!("解析 GitHub Releases API 失败：{e}"))
    })?;

    let mut best: Option<(SemVer, String, String)> = None;
    for release in releases {
        if release.draft {
            continue;
        }
        let ver_str = release.tag_name.trim_start_matches(['v', 'V']);
        let Ok(ver) = SemVer::parse(ver_str) else {
            continue;
        };
        let manifest_asset = release
            .assets
            .iter()
            .find(|a| a.name == "update-manifest.json");
        let sig_asset = release
            .assets
            .iter()
            .find(|a| a.name == "update-manifest.json.sig");
        let (Some(m), Some(s)) = (manifest_asset, sig_asset) else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(best_ver, _, _)| ver.is_newer_than(best_ver))
        {
            best = Some((
                ver,
                m.browser_download_url.clone(),
                s.browser_download_url.clone(),
            ));
        }
    }

    let Some((_, manifest_origin, sig_origin)) = best else {
        return Ok(CheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: None,
            etag: resp.etag,
        });
    };

    let manifest_url = apply_mirror_prefix(&manifest_origin, mirror_prefix)?;
    let sig_url = apply_mirror_prefix(&sig_origin, mirror_prefix)?;
    fetch_verify_and_compare(
        transport,
        &manifest_url,
        &sig_url,
        &endpoints.repo,
        current,
        mirror_prefix,
        resp.etag,
        public_keys,
    )
}

/// Download `origin_url` with HTTP `Range` resume support, enforcing `expected_size`
/// and full-file `expected_sha256` before atomically renaming into `dest_path`.
pub fn download_asset_resumable<F>(
    origin_url: &str,
    expected_size: u64,
    expected_sha256: &str,
    dest_path: &Path,
    mirror_prefix: Option<&str>,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<()>
where
    F: FnMut(u64, u64),
{
    download_asset_with_transport(
        &ReqwestTransport,
        origin_url,
        expected_size,
        expected_sha256,
        dest_path,
        mirror_prefix,
        cancel,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn download_asset_with_transport<F>(
    transport: &dyn HttpTransport,
    origin_url: &str,
    expected_size: u64,
    expected_sha256: &str,
    dest_path: &Path,
    mirror_prefix: Option<&str>,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(u64, u64),
{
    if cancel.load(Ordering::Relaxed) {
        return Err(UpdaterError::Cancelled);
    }
    if dest_path.is_file() {
        if verify_file_size_and_sha256(dest_path, expected_size, expected_sha256).is_ok() {
            on_progress(expected_size, expected_size);
            return Ok(());
        }
        let _ = fs::remove_file(dest_path);
    }

    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let part_path = part_path_for(dest_path);
    let mut existing_len = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
    if existing_len >= expected_size && expected_size > 0 {
        if verify_file_size_and_sha256(&part_path, expected_size, expected_sha256).is_ok() {
            on_progress(expected_size, expected_size);
            fs::rename(&part_path, dest_path)?;
            return Ok(());
        }
        let _ = fs::remove_file(&part_path);
        existing_len = 0;
    }

    let download_url = apply_mirror_prefix(origin_url, mirror_prefix)?;
    let mut offset = existing_len;
    let mut stream = transport.open_download_stream(&download_url, mirror_prefix, offset)?;
    if stream.status == 416 {
        let _ = fs::remove_file(&part_path);
        offset = 0;
        stream = transport.open_download_stream(&download_url, mirror_prefix, 0)?;
    }

    let append = stream.status == 206 && offset > 0;
    let mut file = if append {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part_path)?
    } else {
        offset = 0;
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)?
    };

    let reported_total = if expected_size > 0 {
        expected_size
    } else {
        stream
            .content_length
            .map(|len| if append { offset + len } else { len })
            .unwrap_or(0)
    };
    let mut downloaded = offset;
    on_progress(downloaded, reported_total);

    let mut reader = stream.reader;
    let mut buf = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(UpdaterError::Cancelled);
        }
        let read_n = reader
            .read(&mut buf)
            .map_err(|e| UpdaterError::Network(format!("读取安装包数据流失败：{e}")))?;
        if read_n == 0 {
            break;
        }
        file.write_all(&buf[..read_n])?;
        downloaded += read_n as u64;
        on_progress(downloaded, reported_total);
    }
    file.flush()?;
    drop(file);

    if let Err(err) = verify_file_size_and_sha256(&part_path, expected_size, expected_sha256) {
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }

    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(&part_path, dest_path)?;
    Ok(())
}

fn part_path_for(dest_path: &Path) -> std::path::PathBuf {
    let mut name = dest_path.as_os_str().to_os_string();
    name.push(".part");
    std::path::PathBuf::from(name)
}

/// Verify exact byte length and lowercase SHA-256 digest of a file on disk.
pub fn verify_file_size_and_sha256(
    path: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<()> {
    let meta = fs::metadata(path)?;
    if meta.len() != expected_size {
        return Err(UpdaterError::SizeMismatch {
            expected: expected_size,
            actual: meta.len(),
        });
    }
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; DOWNLOAD_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut actual = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut actual, "{b:02x}");
    }
    if !actual.eq_ignore_ascii_case(expected_sha256.trim()) {
        return Err(UpdaterError::HashMismatch {
            expected: expected_sha256.to_owned(),
            actual,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::fs;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use sha2::{Digest, Sha256};

    use super::{
        check_for_update_with_transport, download_asset_with_transport, CheckOutcome,
        DownloadStream, HttpResponseData, HttpTransport, UpdaterEndpoints,
    };
    use crate::crypto::{generate_keypair, sign_bytes};
    use crate::error::{Result, UpdaterError};
    use crate::manifest::{
        AssetEntry, PlatformAssets, UpdateChannel, UpdateManifest, MANIFEST_SCHEMA_VERSION,
    };
    use crate::test_tempdir;

    type MockHttpResponse = std::result::Result<(u16, Option<String>, Vec<u8>), UpdaterError>;

    #[derive(Default)]
    struct FakeTransport {
        responses: HashMap<String, MockHttpResponse>,
        download_payload: Vec<u8>,
        seen_ranges: Arc<Mutex<Vec<u64>>>,
        force_416_once: AtomicBool,
    }

    impl HttpTransport for FakeTransport {
        fn get_bytes(
            &self,
            url: &str,
            _mirror_prefix: Option<&str>,
            if_none_match: Option<&str>,
            _accept: &str,
        ) -> Result<HttpResponseData> {
            if url.contains("/releases?per_page=10") && if_none_match == Some("\"etag-v1\"") {
                return Ok(HttpResponseData {
                    status: 304,
                    etag: Some("\"etag-v1\"".to_owned()),
                    body: Vec::new(),
                });
            }
            match self.responses.get(url) {
                Some(Ok((status, etag, body))) => Ok(HttpResponseData {
                    status: *status,
                    etag: etag.clone(),
                    body: body.clone(),
                }),
                Some(Err(UpdaterError::HttpStatus { status, context })) => {
                    Err(UpdaterError::HttpStatus {
                        status: *status,
                        context: context.clone(),
                    })
                }
                Some(Err(e)) => Err(UpdaterError::Network(e.to_string())),
                None => Err(UpdaterError::HttpStatus {
                    status: 404,
                    context: format!("missing mock url {url}"),
                }),
            }
        }

        fn open_download_stream(
            &self,
            _url: &str,
            _mirror_prefix: Option<&str>,
            offset: u64,
        ) -> Result<DownloadStream> {
            self.seen_ranges.lock().unwrap().push(offset);
            if self.force_416_once.swap(false, Ordering::SeqCst) {
                return Ok(DownloadStream {
                    status: 416,
                    content_length: None,
                    reader: Box::new(Cursor::new(Vec::new())),
                });
            }
            if offset > 0 && (offset as usize) < self.download_payload.len() {
                let slice = self.download_payload[offset as usize..].to_vec();
                let len = slice.len() as u64;
                Ok(DownloadStream {
                    status: 206,
                    content_length: Some(len),
                    reader: Box::new(Cursor::new(slice)),
                })
            } else {
                let full = self.download_payload.clone();
                let len = full.len() as u64;
                Ok(DownloadStream {
                    status: 200,
                    content_length: Some(len),
                    reader: Box::new(Cursor::new(full)),
                })
            }
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        format!("{:x}", h.finalize())
    }

    fn make_manifest(version: &str, channel: UpdateChannel) -> UpdateManifest {
        let mut platforms = BTreeMap::new();
        platforms.insert(
            "windows-x86_64".to_owned(),
            PlatformAssets {
                nsis: Some(AssetEntry {
                    file_name: format!("inflow_{version}_x64-setup.exe"),
                    url: format!("https://github.com/belowthetree/inflow/releases/download/v{version}/inflow_{version}_x64-setup.exe"),
                    size: 100,
                    sha256: "a".repeat(64),
                }),
                msi: None,
                portable: None,
                ..Default::default()
            },
        );
        UpdateManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            version: version.to_owned(),
            tag: format!("v{version}"),
            channel,
            published_at: "2026-12-15T00:00:00Z".to_owned(),
            release_url: format!("https://github.com/belowthetree/inflow/releases/tag/v{version}"),
            notes: "Changelog body".to_owned(),
            notes_by_locale: BTreeMap::new(),
            platforms,
        }
    }

    #[test]
    fn stable_and_prerelease_api_fallback_and_signature_validation() {
        let (priv_k, pub_k) = generate_keypair().unwrap();
        let endpoints = UpdaterEndpoints::for_repo("belowthetree/inflow");

        let stable_json =
            serde_json::to_vec(&make_manifest("0.1.6", UpdateChannel::Stable)).unwrap();
        let stable_sig = sign_bytes(&priv_k, &stable_json).unwrap();

        let pre_json =
            serde_json::to_vec(&make_manifest("0.2.0-beta.2", UpdateChannel::Prerelease)).unwrap();
        let pre_sig = sign_bytes(&priv_k, &pre_json).unwrap();

        let mut transport = FakeTransport::default();
        transport.responses.insert(
            endpoints.stable_manifest_url.clone(),
            Ok((200, None, stable_json.clone())),
        );
        transport.responses.insert(
            endpoints.stable_sig_url.clone(),
            Ok((200, None, stable_sig.into_bytes())),
        );

        // 1. Stable update available.
        let out = check_for_update_with_transport(
            &transport,
            &endpoints,
            "0.1.5",
            UpdateChannel::Stable,
            None,
            None,
            &[pub_k.as_str()],
        )
        .unwrap();
        assert!(matches!(out, CheckOutcome::Available { .. }));

        // 2. Stable already up to date.
        let out_same = check_for_update_with_transport(
            &transport,
            &endpoints,
            "0.1.6",
            UpdateChannel::Stable,
            None,
            None,
            &[pub_k.as_str()],
        )
        .unwrap();
        assert!(matches!(out_same, CheckOutcome::UpToDate { .. }));

        // 3. Invalid signature rejected before trusting manifest.
        transport.responses.insert(
            endpoints.stable_sig_url.clone(),
            Ok((200, None, b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==".to_vec())),
        );
        assert!(matches!(
            check_for_update_with_transport(
                &transport,
                &endpoints,
                "0.1.5",
                UpdateChannel::Stable,
                None,
                None,
                &[pub_k.as_str()],
            ),
            Err(UpdaterError::SignatureInvalid(_))
        ));

        // 4. Prerelease primary HTTP error falls back to GitHub Releases API + ETag 304.
        transport.responses.insert(
            endpoints.prerelease_manifest_url.clone(),
            Err(UpdaterError::HttpStatus {
                status: 404,
                context: "raw not ready".to_owned(),
            }),
        );
        let api_m_url = "https://github.com/belowthetree/inflow/releases/download/v0.2.0-beta.2/update-manifest.json".to_owned();
        let api_s_url = format!("{api_m_url}.sig");
        let api_json = serde_json::to_vec(&serde_json::json!([
            {
                "tag_name": "v0.2.0-beta.2",
                "draft": false,
                "assets": [
                    { "name": "update-manifest.json", "browser_download_url": api_m_url },
                    { "name": "update-manifest.json.sig", "browser_download_url": api_s_url }
                ]
            }
        ]))
        .unwrap();
        transport.responses.insert(
            endpoints.releases_api_url.clone(),
            Ok((200, Some("\"etag-v1\"".to_owned()), api_json)),
        );
        transport
            .responses
            .insert(api_m_url, Ok((200, None, pre_json)));
        transport
            .responses
            .insert(api_s_url, Ok((200, None, pre_sig.into_bytes())));

        let pre_out = check_for_update_with_transport(
            &transport,
            &endpoints,
            "0.1.6",
            UpdateChannel::Prerelease,
            None,
            None,
            &[pub_k.as_str()],
        )
        .unwrap();
        assert!(matches!(pre_out, CheckOutcome::Available { .. }));

        let not_mod = check_for_update_with_transport(
            &transport,
            &endpoints,
            "0.2.0-beta.2",
            UpdateChannel::Prerelease,
            None,
            Some("\"etag-v1\""),
            &[pub_k.as_str()],
        )
        .unwrap();
        assert!(matches!(not_mod, CheckOutcome::NotModified { .. }));
    }

    #[test]
    fn resumable_download_supports_range_416_cancel_and_hash_rejection() {
        let tmp = test_tempdir();
        let payload = b"hello-inflow-installer-payload-bytes".to_vec();
        let hash = sha256_hex(&payload);
        let url = "https://github.com/belowthetree/inflow/releases/download/v0.1.6/inflow_0.1.6_x64-setup.exe";

        let transport = FakeTransport {
            download_payload: payload.clone(),
            ..Default::default()
        };
        let dest = tmp.path().join("setup.exe");
        let part = tmp.path().join("setup.exe.part");
        fs::write(&part, &payload[..10]).unwrap();

        let cancel = AtomicBool::new(false);
        let mut last_progress = (0u64, 0u64);
        download_asset_with_transport(
            &transport,
            url,
            payload.len() as u64,
            &hash,
            &dest,
            None,
            &cancel,
            |d, t| last_progress = (d, t),
        )
        .unwrap();
        assert_eq!(*transport.seen_ranges.lock().unwrap(), vec![10]);
        assert_eq!(fs::read(&dest).unwrap(), payload);
        assert!(!part.exists());
        assert_eq!(last_progress, (payload.len() as u64, payload.len() as u64));

        // 416 fallback to 0.
        let dest2 = tmp.path().join("setup2.exe");
        let part2 = tmp.path().join("setup2.exe.part");
        fs::write(&part2, &payload[..5]).unwrap();
        transport.seen_ranges.lock().unwrap().clear();
        transport.force_416_once.store(true, Ordering::SeqCst);
        download_asset_with_transport(
            &transport,
            url,
            payload.len() as u64,
            &hash,
            &dest2,
            None,
            &cancel,
            |_, _| {},
        )
        .unwrap();
        assert_eq!(*transport.seen_ranges.lock().unwrap(), vec![5, 0]);
        assert_eq!(fs::read(&dest2).unwrap(), payload);

        // Hash mismatch deletes `.part` and rejects payload.
        let dest3 = tmp.path().join("setup3.exe");
        let part3 = tmp.path().join("setup3.exe.part");
        let err = download_asset_with_transport(
            &transport,
            url,
            payload.len() as u64,
            &"0".repeat(64),
            &dest3,
            None,
            &cancel,
            |_, _| {},
        );
        assert!(matches!(err, Err(UpdaterError::HashMismatch { .. })));
        assert!(!dest3.exists());
        assert!(!part3.exists());

        // Pre-cancelled abort.
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            download_asset_with_transport(
                &transport,
                url,
                payload.len() as u64,
                &hash,
                &tmp.path().join("setup4.exe"),
                None,
                &cancel,
                |_, _| {},
            ),
            Err(UpdaterError::Cancelled)
        ));
    }
}
