//! Controlled whisper.cpp (ggml) model acquisition.
//!
//! `whisper-cli` ships no weights, so the desktop and the CLI must produce a
//! local ggml file before speech transcription can work. This module is the one
//! place that validates, downloads, imports and selects that file:
//!
//! * **User-specified path** — an existing local file is checked (regular file,
//!   non-empty, within the size budget) and stored in the existing
//!   `parsing_settings.asr_model` field; nothing is copied.
//! * **In-app download** — the caller may only name a profile id from the
//!   compiled-in catalog. The URL is derived from the fixed Hugging Face
//!   `ggerganov/whisper.cpp` prefix, must be `https` (loopback `http` exists
//!   only so tests can use a local server), and the target file name is derived
//!   from the profile id. Bytes stream into `<data>/models/whisper/`, are
//!   length- and SHA1-verified against the frozen profile, and only then renamed
//!   atomically. A cancelled or interrupted transfer keeps a `.part` file and a
//!   later run resumes with a `Range` request (or safely restarts when the
//!   server ignores the range).
//! * **Offline import** — a user-selected ggml file is copied into the managed
//!   directory with a one-pass SHA1 copy, verified and atomically renamed; the
//!   source file is only ever read. A file whose name matches a frozen profile
//!   must also match that profile's length and SHA1.
//!
//! Security rules: callers never pass a URL, only a profile id; absolute paths
//! are never put into errors or log-safe DTOs; the model status carries only the
//! file name, size and origin. The download is bounded by an explicit total
//! timeout and by the profile's exact byte length. The design intentionally
//! implements SHA1 locally (RFC 3174) instead of adding a new dependency: the
//! workspace already pins `sha2`/`reqwest`, and the hash is only used to compare
//! against the model card, not for authenticated encryption.
//!
//! Known limitation: the in-process registry admits one download at a time and
//! the deterministic `.part` file makes a killed process resumable, but two
//! *processes* downloading the same profile to the same data directory are not
//! serialised. They can waste bandwidth, yet the length/SHA1 check runs before
//! the atomic rename, so an interleaved file can never be committed as valid.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use iw_domain::limits;
use iw_domain::{ErrorCode, IwError, Result};
use iw_parsing::{build_parsing_status, load_settings, merge_settings, save_settings};
use serde_json::Value;

use crate::core::IwCore;
use crate::dto::{
    ParsingStatus, WhisperDownloadCancelResult, WhisperDownloadProgress, WhisperModelInfo,
    WhisperModelOrigin, WhisperModelProfileInfo, WhisperModelStatus,
};

/// Directory below `<data>/models` holding managed whisper.cpp weights.
pub const WHISPER_MODEL_SUBDIR: &str = "whisper";

/// Suppression-free `ggml` magic that opens every whisper.cpp legacy model.
pub const WHISPER_GGML_MAGIC: [u8; 4] = *b"ggml";
/// Newer whisper.cpp models can carry the GGUF container magic instead.
pub const WHISPER_GGUF_MAGIC: [u8; 4] = *b"GGUF";

/// Largest model file accepted by either acquisition strategy (4 GiB).
///
/// `ggml-large-v3.bin` is 3,095,033,483 bytes, so the frozen catalog fits while
/// a runaway stream cannot fill the data volume.
pub const MAX_WHISPER_MODEL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Total wall-clock budget of one download request (resumable across attempts).
pub const WHISPER_DOWNLOAD_TIMEOUT_SECONDS: u64 = 3600;

/// Connect budget of one download request.
pub const WHISPER_DOWNLOAD_CONNECT_TIMEOUT_SECONDS: u64 = 30;

/// User-Agent sent with a model download.
pub const WHISPER_DOWNLOAD_USER_AGENT: &str = "InfoWorld/0.1 (desktop model download)";

/// The only non-loopback origin the application may download weights from.
pub const WHISPER_MODEL_URL_PREFIX: &str =
    "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";

/// Streaming chunk used by hashing, copying and downloading.
const IO_CHUNK_BYTES: usize = 64 * 1024;

/// Maximum fetch attempts of one download call (initial + resume/restart).
const MAX_DOWNLOAD_ATTEMPTS: u32 = 3;

/// Longest accepted profile id.
const MAX_PROFILE_ID_CHARS: usize = 64;

/// Longest accepted managed model file name.
const MAX_MODEL_FILE_NAME_CHARS: usize = 128;

/// One fixed, downloadable whisper.cpp model.
///
/// Every field is derived from the compiled-in catalog (or from a test catalog);
/// the user can only choose an `id`. The struct is public so integration tests
/// can build a loopback catalog, but the shipped application always uses
/// [`WhisperModelCatalog::builtin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhisperModelProfile {
    pub id: String,
    pub label: String,
    pub file_name: String,
    pub url: String,
    pub sha1: String,
    pub size_bytes: u64,
}

impl WhisperModelProfile {
    /// Build a profile from the canonical `<id> → ggml-<id>.bin` mapping.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        sha1: impl Into<String>,
        size_bytes: u64,
    ) -> Self {
        let id = id.into();
        let file_name = format!("ggml-{id}.bin");
        let url = format!("{WHISPER_MODEL_URL_PREFIX}{file_name}");
        Self {
            id,
            label: label.into(),
            file_name,
            url,
            sha1: sha1.into(),
            size_bytes,
        }
    }

    /// Replace the fixed Hugging Face URL (test-only seam for a loopback server).
    #[must_use]
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = url.into();
        self
    }

    fn info(&self) -> WhisperModelProfileInfo {
        WhisperModelProfileInfo {
            id: self.id.clone(),
            file_name: self.file_name.clone(),
            label: self.label.clone(),
            size_bytes: self.size_bytes,
        }
    }
}

/// The frozen download catalog plus the accepted model-size budget.
#[derive(Debug, Clone)]
pub struct WhisperModelCatalog {
    profiles: Vec<WhisperModelProfile>,
    max_bytes: u64,
}

impl WhisperModelCatalog {
    /// The shipped catalog: seven fixed whisper.cpp profiles with the SHA1
    /// values published on the Hugging Face model card.
    #[must_use]
    pub fn builtin() -> Self {
        let profiles = [
            (
                "tiny",
                "tiny（75 MiB，兜底，中文质量差）",
                77_691_713_u64,
                "bd577a113a864445d4c299885e0cb97d4ba92b5f",
            ),
            (
                "base",
                "base（142 MiB，勉强可用）",
                147_951_465_u64,
                "465707469ff3a37a2b9b8d8f89f2f99de7299dac",
            ),
            (
                "small",
                "small（466 MiB，中文可用起点）",
                487_601_967_u64,
                "55356645c2b361a969dfd0ef2c5a50d530afd8d5",
            ),
            (
                "medium",
                "medium（1.5 GiB，质量优先）",
                1_533_763_059_u64,
                "fd9727b6e1217c2f614f9b698455c4ffd82463b4",
            ),
            (
                "large-v3",
                "large-v3（2.9 GiB，最高质量）",
                3_095_033_483_u64,
                "ad82bf6a9043ceed055076d0fd39f5f186ff8062",
            ),
            (
                "large-v3-turbo",
                "large-v3-turbo（1.5 GiB，速度优先）",
                1_624_555_275_u64,
                "4af2b29d7ec73d781377bfd1758ca957a807e941",
            ),
            (
                "large-v3-turbo-q5_0",
                "large-v3-turbo-q5_0（547 MiB，推荐折中）",
                574_041_195_u64,
                "e050f7970618a659205450ad97eb95a18d69c9ee",
            ),
        ]
        .into_iter()
        .map(|(id, label, size_bytes, sha1)| WhisperModelProfile::new(id, label, sha1, size_bytes))
        .collect();
        Self {
            profiles,
            max_bytes: MAX_WHISPER_MODEL_BYTES,
        }
    }

    /// Build a catalog from explicit profiles.
    ///
    /// This is the loopback-test seam: production code only calls
    /// [`WhisperModelCatalog::builtin`], so no user input can reach a profile
    /// definition.
    #[must_use]
    pub fn from_profiles(profiles: Vec<WhisperModelProfile>) -> Self {
        Self {
            profiles,
            max_bytes: MAX_WHISPER_MODEL_BYTES,
        }
    }

    /// Override the maximum accepted model bytes (tests use a tiny budget).
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// The catalog entries in stable order.
    #[must_use]
    pub fn profiles(&self) -> &[WhisperModelProfile] {
        &self.profiles
    }

    /// The accepted model-size budget.
    #[must_use]
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }
}

/// One streaming response returned by a [`WhisperDownloadTransport`].
///
/// The body is read incrementally by the installer; it is never buffered whole,
/// so a 3 GiB model cannot exhaust memory.
pub struct WhisperFetch {
    pub status: u16,
    pub content_range_start: Option<u64>,
    pub content_length: Option<u64>,
    pub body: Box<dyn Read + Send>,
}

impl WhisperFetch {
    /// Build one synthetic response (loopback/fake transports in tests).
    #[must_use]
    pub fn new(
        status: u16,
        content_range_start: Option<u64>,
        content_length: Option<u64>,
        body: Box<dyn Read + Send>,
    ) -> Self {
        Self {
            status,
            content_range_start,
            content_length,
            body,
        }
    }
}

/// The one replaceable HTTP boundary of the model downloader.
///
/// Tests provide a loopback or in-memory implementation; the shipped build uses
/// [`ReqwestWhisperTransport`]. The fetch never receives an unchecked URL: the
/// installer validates the fixed profile before calling it.
pub trait WhisperDownloadTransport: Send + Sync {
    /// Fetch `url` starting at byte `offset`.
    ///
    /// # Errors
    ///
    /// `model_http_error` for transport or HTTP-status failures,
    /// `llm_cancelled` when `cancel` is set before sending the request.
    fn fetch(&self, url: &str, offset: u64, cancel: &dyn Fn() -> bool) -> Result<WhisperFetch>;
}

/// Production transport backed by `reqwest::blocking`.
///
/// A client is built per download call (there is at most one active download and
/// the client is cheap); the Rustls `ring` provider is installed exactly once.
pub struct ReqwestWhisperTransport;

impl WhisperDownloadTransport for ReqwestWhisperTransport {
    fn fetch(&self, url: &str, offset: u64, cancel: &dyn Fn() -> bool) -> Result<WhisperFetch> {
        if cancel() {
            return Err(cancelled_error());
        }
        install_crypto_provider();
        let client = reqwest::blocking::Client::builder()
            .user_agent(WHISPER_DOWNLOAD_USER_AGENT)
            .connect_timeout(Duration::from_secs(
                WHISPER_DOWNLOAD_CONNECT_TIMEOUT_SECONDS,
            ))
            .build()
            .map_err(|_| download_error("client", "cannot create the model download client"))?;
        let mut request = client
            .get(url)
            .timeout(Duration::from_secs(WHISPER_DOWNLOAD_TIMEOUT_SECONDS))
            .header(reqwest::header::ACCEPT, "application/octet-stream");
        if offset > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let response = request.send().map_err(|error| request_error(&error))?;
        if url.starts_with("https://") && response.url().scheme() != "https" {
            return Err(IwError::security_violation(
                "the model download was redirected outside https",
            ));
        }
        let status = response.status().as_u16();
        if status != 200 && status != 206 && status != 416 {
            return Err(
                download_error("http_status", "the model download returned an HTTP error")
                    .with_detail("status", status),
            );
        }
        let content_length = header_u64(&response, reqwest::header::CONTENT_LENGTH);
        let content_range_start = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_content_range_start);
        Ok(WhisperFetch::new(
            status,
            content_range_start,
            content_length,
            Box::new(response),
        ))
    }
}

/// Install the Rustls `ring` provider once before the first client exists.
///
/// A provider installed by `iw-rag` makes this a no-op; the failure is
/// deliberately ignored because a second install is a normal, safe outcome.
fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Controlled model acquisition over one managed model directory.
///
/// The type owns no database handle: the [`IwCore`] facade below composes it
/// with the persisted OCR/ASR settings, so the model service itself has no way
/// to read or write unrelated application state.
pub struct WhisperModels {
    root: PathBuf,
    catalog: WhisperModelCatalog,
    transport: Arc<dyn WhisperDownloadTransport>,
    downloads: Mutex<Option<ActiveDownload>>,
}

impl std::fmt::Debug for WhisperModels {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WhisperModels")
            .field("root_chars", &self.root.to_string_lossy().chars().count())
            .field("profiles", &self.catalog.profiles().len())
            .finish()
    }
}

/// The one in-flight download, visible to the cancel/progress facades.
struct ActiveDownload {
    profile_id: String,
    total_bytes: u64,
    control: Arc<DownloadControl>,
}

/// Shared cancellation/progress state of the in-flight download.
struct DownloadControl {
    cancelled: AtomicBool,
    downloaded_bytes: AtomicU64,
}

impl DownloadControl {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            downloaded_bytes: AtomicU64::new(0),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn set_downloaded(&self, bytes: u64) {
        self.downloaded_bytes.store(bytes, Ordering::SeqCst);
    }

    fn downloaded(&self) -> u64 {
        self.downloaded_bytes.load(Ordering::SeqCst)
    }
}

impl WhisperModels {
    /// Build the production service rooted at `<data>/models/whisper`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_catalog(
            root,
            WhisperModelCatalog::builtin(),
            Arc::new(ReqwestWhisperTransport),
        )
    }

    /// Build a service over an explicit catalog/transport (loopback tests).
    #[must_use]
    pub fn with_catalog(
        root: impl Into<PathBuf>,
        catalog: WhisperModelCatalog,
        transport: Arc<dyn WhisperDownloadTransport>,
    ) -> Self {
        Self {
            root: root.into(),
            catalog,
            transport,
            downloads: Mutex::new(None),
        }
    }

    /// The managed model directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The accepted model-size budget.
    #[must_use]
    pub fn max_bytes(&self) -> u64 {
        self.catalog.max_bytes()
    }

    /// The fixed catalog in stable order.
    #[must_use]
    pub fn profiles(&self) -> &[WhisperModelProfile] {
        self.catalog.profiles()
    }

    /// Safe profile list for the settings page and the CLI.
    #[must_use]
    pub fn profile_infos(&self) -> Vec<WhisperModelProfileInfo> {
        self.catalog
            .profiles()
            .iter()
            .map(WhisperModelProfile::info)
            .collect()
    }

    /// Resolve one profile id, rejecting everything outside the catalog.
    ///
    /// # Errors
    ///
    /// `validation_error(field = "profile")` for an unknown id.
    pub fn profile(&self, profile_id: &str) -> Result<&WhisperModelProfile> {
        let id = profile_id.trim();
        if let Some(profile) = self
            .catalog
            .profiles()
            .iter()
            .find(|profile| profile.id == id)
        {
            return Ok(profile);
        }
        let allowed: Vec<Value> = self
            .catalog
            .profiles()
            .iter()
            .map(|profile| Value::String(profile.id.clone()))
            .collect();
        Err(
            IwError::validation("profile", "unknown whisper model profile")
                .with_detail("allowed", Value::Array(allowed)),
        )
    }

    /// The managed path of one catalog profile (the parent directory is not
    /// created here).
    ///
    /// # Errors
    ///
    /// The same unknown-profile error as [`WhisperModels::profile`].
    pub fn managed_path(&self, profile_id: &str) -> Result<PathBuf> {
        Ok(self.root.join(&self.profile(profile_id)?.file_name))
    }

    /// Describe the model path currently stored in the ASR settings.
    ///
    /// Returns `None` for a blank, missing, non-regular, empty or oversized
    /// file. The file name and size are safe to render; the directory is never
    /// included.
    #[must_use]
    pub fn describe_configured(&self, configured_path: &str) -> Option<WhisperModelInfo> {
        let raw = configured_path.trim();
        if raw.is_empty() || raw.contains('\0') {
            return None;
        }
        let path = Path::new(raw);
        let metadata = fs::metadata(path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let size_bytes = metadata.len();
        if size_bytes == 0 || size_bytes > self.catalog.max_bytes() {
            return None;
        }
        Some(WhisperModelInfo {
            name: model_file_name(path),
            size_bytes,
            origin: self.origin_for(path),
        })
    }

    /// Validate a user-specified local model path and describe it.
    ///
    /// The path is never echoed in an error; failures only carry the stable
    /// field (`path`) and, for the size budget, the numeric maximum.
    ///
    /// # Errors
    ///
    /// `validation_error` for a blank/path-shaped/absent/directory/empty input,
    /// `input_too_large` above the budget, `filesystem_error` when metadata
    /// cannot be read.
    pub fn validate_model_path(&self, raw: &str) -> Result<(PathBuf, WhisperModelInfo)> {
        let path = absolute_model_path(raw, "path", limits::MAX_SETTING_MODEL_CHARS)?;
        let metadata = model_metadata(&path)?;
        let size_bytes = metadata.len();
        if size_bytes == 0 {
            return Err(IwError::validation("path", "the model file is empty"));
        }
        check_model_size(size_bytes, self.catalog.max_bytes())?;
        let info = WhisperModelInfo {
            name: model_file_name(&path),
            size_bytes,
            origin: self.origin_for(&path),
        };
        Ok((path, info))
    }

    /// Download, verify and atomically install one catalog model.
    ///
    /// `cancel` is polled between chunks; `progress(downloaded, total)` receives
    /// the current offset (including a resumed prefix). A cancelled or
    /// interrupted transfer keeps the deterministic `.part` file so the next
    /// call resumes; a length/SHA1/format failure deletes it.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown profile, `job_state_error` when another
    /// download is already running, `model_http_error` for transport/status/
    /// verification failures, `input_too_large` above the budget,
    /// `llm_cancelled` when cancelled and `filesystem_error` for local writes.
    pub fn download(
        &self,
        profile_id: &str,
        cancel: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<WhisperModelInfo> {
        let profile = self.profile(profile_id)?.clone();
        validate_profile(&profile, &self.catalog)?;
        let control = self.begin_download(&profile)?;
        let guard = DownloadGuard { models: self };
        let combined_cancel = || cancel() || control.is_cancelled();
        let mut combined_progress = |downloaded: u64, total: u64| {
            control.set_downloaded(downloaded);
            progress(downloaded, total);
        };
        let info = self.install_profile(&profile, &combined_cancel, &mut combined_progress)?;
        drop(guard);
        Ok(info)
    }

    /// Ask the in-flight download to stop at its next chunk boundary.
    #[must_use]
    pub fn cancel_download(&self) -> bool {
        let guard = lock_downloads(&self.downloads);
        match guard.as_ref() {
            Some(active) => {
                active.control.cancel();
                true
            }
            None => false,
        }
    }

    /// Progress of the in-flight download (inactive when none is running).
    #[must_use]
    pub fn download_progress(&self) -> WhisperDownloadProgress {
        let guard = lock_downloads(&self.downloads);
        match guard.as_ref() {
            Some(active) => WhisperDownloadProgress {
                active: true,
                profile_id: active.profile_id.clone(),
                downloaded_bytes: active.control.downloaded(),
                total_bytes: active.total_bytes,
            },
            None => WhisperDownloadProgress::default(),
        }
    }

    /// Copy one user-selected ggml file into the managed directory.
    ///
    /// The source file is read only. A file name matching a frozen profile must
    /// match that profile's length and SHA1 before it is committed; any other
    /// safe `*.bin` name is accepted after the ggml/GGUF magic, size and budget
    /// checks.
    ///
    /// # Errors
    ///
    /// `validation_error` for a bad/absent/non-ggml/short-named file or a
    /// profile content mismatch, `input_too_large` above the budget,
    /// `filesystem_error` for local read/write failures.
    pub fn import(&self, source: &str) -> Result<WhisperModelInfo> {
        let source_path = absolute_model_path(source, "path", limits::MAX_SETTING_PATH_CHARS)?;
        let metadata = model_metadata(&source_path)?;
        let source_bytes = metadata.len();
        if source_bytes == 0 {
            return Err(IwError::validation("path", "the model file is empty"));
        }
        check_model_size(source_bytes, self.catalog.max_bytes())?;
        ensure_model_magic(&source_path)?;
        self.ensure_root()?;
        let file_name = import_file_name(&source_path)?;
        let target = self.root.join(&file_name);
        let expected = self
            .catalog
            .profiles()
            .iter()
            .find(|profile| profile.file_name == file_name);
        if same_file(&source_path, &target) {
            if let Some(profile) = expected {
                verify_profile_file(&target, profile, import_mismatch)?;
            }
            return Ok(WhisperModelInfo {
                name: file_name,
                size_bytes: source_bytes,
                origin: WhisperModelOrigin::Managed,
            });
        }
        let temporary = self.root.join(format!(".{file_name}.{}", unique_suffix()));
        let copied = copy_with_sha1(&source_path, &temporary, self.catalog.max_bytes());
        let (size_bytes, sha1) = match copied {
            Ok(copied) => copied,
            Err(error) => {
                remove_file_quietly(&temporary);
                return Err(error);
            }
        };
        if let Some(profile) = expected {
            if size_bytes != profile.size_bytes {
                remove_file_quietly(&temporary);
                return Err(import_mismatch("length_mismatch"));
            }
            if !sha1.eq_ignore_ascii_case(&profile.sha1) {
                remove_file_quietly(&temporary);
                return Err(import_mismatch("sha1_mismatch"));
            }
        }
        if fs::rename(&temporary, &target).is_err() {
            remove_file_quietly(&temporary);
            return Err(filesystem_error("cannot install the whisper model file"));
        }
        Ok(WhisperModelInfo {
            name: file_name,
            size_bytes,
            origin: WhisperModelOrigin::Managed,
        })
    }

    /// Verify the profile URL/file-name policy before any socket is opened.
    fn begin_download(&self, profile: &WhisperModelProfile) -> Result<Arc<DownloadControl>> {
        let mut guard = lock_downloads(&self.downloads);
        if let Some(active) = guard.as_ref() {
            let message = format!(
                "a whisper model download is already running ({})",
                active.profile_id
            );
            return Err(IwError::new(ErrorCode::JobStateError, message));
        }
        let control = Arc::new(DownloadControl::new());
        *guard = Some(ActiveDownload {
            profile_id: profile.id.clone(),
            total_bytes: profile.size_bytes,
            control: Arc::clone(&control),
        });
        Ok(control)
    }

    /// Ensure the managed directory exists and is a directory.
    fn ensure_root(&self) -> Result<()> {
        if fs::create_dir_all(&self.root).is_err() {
            return Err(filesystem_error(
                "cannot create the whisper model directory",
            ));
        }
        if !self.root.is_dir() {
            return Err(filesystem_error(
                "the whisper model directory is not a directory",
            ));
        }
        Ok(())
    }

    /// Whether one path lives directly in the managed model directory.
    fn origin_for(&self, path: &Path) -> WhisperModelOrigin {
        let Ok(actual) = fs::canonicalize(path) else {
            return WhisperModelOrigin::Custom;
        };
        let Ok(directory) = fs::canonicalize(&self.root) else {
            return WhisperModelOrigin::Custom;
        };
        if actual.parent() == Some(directory.as_path()) {
            WhisperModelOrigin::Managed
        } else {
            WhisperModelOrigin::Custom
        }
    }

    /// The streaming download/verify/rename pipeline.
    fn install_profile(
        &self,
        profile: &WhisperModelProfile,
        cancel: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<WhisperModelInfo> {
        self.ensure_root()?;
        let final_path = self.root.join(&profile.file_name);
        if final_path.is_file()
            && verify_profile_file(&final_path, profile, profile_mismatch).is_ok()
        {
            return Ok(WhisperModelInfo {
                name: profile.file_name.clone(),
                size_bytes: profile.size_bytes,
                origin: WhisperModelOrigin::Managed,
            });
        }
        let part_path = self.root.join(format!(".{}.part", profile.file_name));
        let mut offset = match fs::metadata(&part_path) {
            Ok(metadata) if metadata.is_file() && metadata.len() <= profile.size_bytes => {
                metadata.len()
            }
            Ok(_) => {
                remove_file_quietly(&part_path);
                0
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(_) => {
                return Err(filesystem_error(
                    "cannot read the partial whisper model download",
                ))
            }
        };
        progress(offset, profile.size_bytes);
        // A previous run may have already written every byte (for example it was
        // killed after the final chunk): verify and install without opening the
        // network or sending an unsatisfiable range request.
        if offset < profile.size_bytes {
            download_missing_bytes(
                &self.transport,
                profile,
                &part_path,
                &mut offset,
                cancel,
                progress,
            )?;
        }
        match verify_profile_file(&part_path, profile, profile_mismatch) {
            Ok(()) => {}
            Err(error) => {
                remove_file_quietly(&part_path);
                return Err(error);
            }
        }
        if fs::rename(&part_path, &final_path).is_err() {
            remove_file_quietly(&part_path);
            return Err(filesystem_error("cannot install the whisper model file"));
        }
        Ok(WhisperModelInfo {
            name: profile.file_name.clone(),
            size_bytes: profile.size_bytes,
            origin: WhisperModelOrigin::Managed,
        })
    }
}

/// Clears the in-flight registry on every exit path of a download.
struct DownloadGuard<'a> {
    models: &'a WhisperModels,
}

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        let mut guard = lock_downloads(&self.models.downloads);
        *guard = None;
    }
}

/// Lock the download registry without ever failing on a poisoned mutex.
fn lock_downloads(
    downloads: &Mutex<Option<ActiveDownload>>,
) -> std::sync::MutexGuard<'_, Option<ActiveDownload>> {
    match downloads.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Fetch and stream the missing bytes into the part file.
///
/// The loop retries a truncated body (up to [`MAX_DOWNLOAD_ATTEMPTS`]) and
/// restarts from zero when the server ignores or mislabels the byte range. A
/// cancelled or interrupted transfer returns an error and keeps the prefix for
/// the next resume; verification happens in the caller once every byte exists.
fn download_missing_bytes(
    transport: &Arc<dyn WhisperDownloadTransport>,
    profile: &WhisperModelProfile,
    part_path: &Path,
    offset: &mut u64,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        if attempt > MAX_DOWNLOAD_ATTEMPTS {
            return Err(download_error(
                "incomplete",
                "the whisper model download did not complete",
            ));
        }
        if cancel() {
            return Err(cancelled_error());
        }
        let fetch = transport.fetch(&profile.url, *offset, cancel)?;
        let start = match fetch.status {
            206 => match fetch.content_range_start {
                Some(start) if start == *offset && *offset > 0 => start,
                _ => {
                    // A server that answers with an inconsistent range is
                    // treated like a server without range support: drop the
                    // prefix and restart the transfer from zero.
                    remove_file_quietly(part_path);
                    *offset = 0;
                    progress(0, profile.size_bytes);
                    continue;
                }
            },
            200 => {
                if *offset != 0 {
                    progress(0, profile.size_bytes);
                }
                0
            }
            416 => {
                remove_file_quietly(part_path);
                *offset = 0;
                progress(0, profile.size_bytes);
                continue;
            }
            status => {
                return Err(download_error(
                    "http_status",
                    "the model download returned an unexpected HTTP status",
                )
                .with_detail("status", status))
            }
        };
        if let Some(declared) = fetch.content_length {
            if start.saturating_add(declared) > profile.size_bytes {
                remove_file_quietly(part_path);
                return Err(model_size_error(profile.size_bytes));
            }
        }
        let mut file = match open_part(part_path, start) {
            Ok(file) => file,
            Err(_) => {
                remove_file_quietly(part_path);
                return Err(filesystem_error("cannot write the whisper model file"));
            }
        };
        let mut body = fetch.body;
        let copy = copy_body(
            &mut body,
            &mut file,
            start,
            profile.size_bytes,
            cancel,
            progress,
        );
        let flush = file.flush().and_then(|()| file.sync_all());
        drop(file);
        drop(body);
        let outcome = match copy {
            Ok(outcome) => outcome,
            Err(error) => {
                if error.code() == ErrorCode::FilesystemError {
                    remove_file_quietly(part_path);
                }
                // A failed body read keeps the readable prefix for resume.
                return Err(error);
            }
        };
        if flush.is_err() {
            remove_file_quietly(part_path);
            return Err(filesystem_error("cannot finish the whisper model file"));
        }
        if outcome.over_limit {
            remove_file_quietly(part_path);
            return Err(model_size_error(profile.size_bytes));
        }
        if outcome.cancelled {
            return Err(cancelled_error());
        }
        *offset = start + outcome.written;
        if *offset >= profile.size_bytes {
            return Ok(());
        }
    }
}

/// What one streaming body copy did.
struct CopyOutcome {
    written: u64,
    cancelled: bool,
    over_limit: bool,
}

/// Stream one response body into the open part file.
///
/// Cancellation is checked before every read. A read error is a
/// `model_http_error` (the prefix is kept for resume); a write error is a
/// `filesystem_error` (the caller deletes the part file).
fn copy_body(
    body: &mut dyn Read,
    file: &mut File,
    start: u64,
    total: u64,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<CopyOutcome> {
    let mut buffer = vec![0_u8; IO_CHUNK_BYTES];
    let mut written: u64 = 0;
    loop {
        if cancel() {
            return Ok(CopyOutcome {
                written,
                cancelled: true,
                over_limit: false,
            });
        }
        let read = match body.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                return Err(download_error(
                    "io",
                    "the whisper model download stream failed",
                ))
            }
        };
        if read == 0 {
            return Ok(CopyOutcome {
                written,
                cancelled: false,
                over_limit: false,
            });
        }
        let next = written.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        if start.saturating_add(next) > total {
            return Ok(CopyOutcome {
                written,
                cancelled: false,
                over_limit: true,
            });
        }
        if file.write_all(&buffer[..read]).is_err() {
            return Err(filesystem_error("cannot write the whisper model file"));
        }
        written = next;
        progress(start.saturating_add(written), total);
    }
}

/// Open the part file for append (resume) or truncate/create (fresh start).
fn open_part(path: &Path, start: u64) -> io::Result<File> {
    if start == 0 {
        return File::create(path);
    }
    let file = OpenOptions::new().append(true).open(path)?;
    let length = file.metadata()?.len();
    if length == start {
        Ok(file)
    } else {
        Err(io::Error::other("partial model length changed"))
    }
}

/// Verify one complete model file: magic, exact length and SHA1.
///
/// `mismatch` chooses the error family: a downloaded payload is a verification
/// failure (`model_http_error`), an imported user file is invalid input
/// (`validation_error`).
fn verify_profile_file(
    path: &Path,
    profile: &WhisperModelProfile,
    mismatch: fn(&str) -> IwError,
) -> Result<()> {
    if !model_has_magic(path)? {
        return Err(mismatch("invalid_model"));
    }
    let metadata = model_metadata(path)?;
    if metadata.len() != profile.size_bytes {
        return Err(mismatch("length_mismatch"));
    }
    let sha1 = sha1_file(path)?;
    if !sha1.eq_ignore_ascii_case(&profile.sha1) {
        return Err(mismatch("sha1_mismatch"));
    }
    Ok(())
}

/// Validate one catalog profile before any file or socket is touched.
fn validate_profile(profile: &WhisperModelProfile, catalog: &WhisperModelCatalog) -> Result<()> {
    let id = profile.id.trim();
    if id.is_empty()
        || id.chars().count() > MAX_PROFILE_ID_CHARS
        || !id.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_' | '.')
        })
    {
        return Err(IwError::validation(
            "profile",
            "the whisper model id is not valid",
        ));
    }
    if profile.file_name != format!("ggml-{id}.bin") {
        return Err(IwError::validation(
            "profile",
            "the whisper model file name does not match its id",
        ));
    }
    if profile.size_bytes == 0 || profile.size_bytes > catalog.max_bytes() {
        return Err(IwError::validation(
            "profile",
            "the whisper model size is outside the accepted budget",
        ));
    }
    if profile.sha1.len() != 40
        || !profile
            .sha1
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    {
        return Err(IwError::validation(
            "profile",
            "the whisper model checksum is not a SHA1 hex digest",
        ));
    }
    validate_download_url(&profile.url, &profile.file_name)
}

/// Enforce the fixed-URL policy.
///
/// Only the exact Hugging Face whisper.cpp resolution prefix is accepted over
/// `https`; a loopback `http` origin is allowed solely so tests can drive a
/// local server. Credentials, query strings, fragments and arbitrary hosts are
/// refused before `reqwest` is constructed.
fn validate_download_url(url: &str, file_name: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| IwError::security_violation("the whisper model download URL is not valid"))?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(IwError::security_violation(
            "the whisper model download URL must not carry credentials or query text",
        ));
    }
    let path = parsed.path();
    match parsed.scheme() {
        "https" => {
            if url != format!("{WHISPER_MODEL_URL_PREFIX}{file_name}") {
                return Err(IwError::security_violation(
                    "whisper models are only downloaded from the fixed whisper.cpp catalog",
                ));
            }
            Ok(())
        }
        "http" => {
            let loopback = matches!(
                parsed.host_str(),
                Some("127.0.0.1" | "::1" | "[::1]" | "localhost")
            );
            if !loopback || !path.ends_with(&format!("/{file_name}")) {
                return Err(IwError::security_violation(
                    "plain-http whisper model downloads are limited to a loopback test server",
                ));
            }
            Ok(())
        }
        _ => Err(IwError::security_violation(
            "whisper model downloads must use the https whisper.cpp catalog",
        )),
    }
}

/// Absolute, bounded caller-supplied path; the raw text is never echoed.
fn absolute_model_path(raw: &str, field: &str, maximum: usize) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IwError::validation(
            field,
            "the model path must not be empty",
        ));
    }
    if trimmed.contains('\0') || trimmed.chars().count() > maximum {
        return Err(IwError::validation(field, "the model path is not valid"));
    }
    std::path::absolute(Path::new(trimmed))
        .map_err(|_| IwError::validation(field, "the model path is not valid"))
}

/// Metadata of one existing model path, with path-free failure messages.
fn model_metadata(path: &Path) -> Result<fs::Metadata> {
    let metadata = fs::metadata(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => IwError::validation("path", "the model file does not exist"),
        io::ErrorKind::PermissionDenied => filesystem_error("cannot read the model file metadata"),
        _ => filesystem_error("cannot read the model file metadata"),
    })?;
    if !metadata.is_file() {
        return Err(IwError::validation(
            "path",
            "the model path is not a regular file",
        ));
    }
    Ok(metadata)
}

/// Enforce the model-size budget.
fn check_model_size(size_bytes: u64, maximum: u64) -> Result<()> {
    if size_bytes > maximum {
        return Err(IwError::new(
            ErrorCode::InputTooLarge,
            "the model file is larger than the accepted budget",
        )
        .with_detail("max_bytes", maximum));
    }
    Ok(())
}

/// Require the ggml/GGUF magic at the start of an imported candidate file.
fn ensure_model_magic(path: &Path) -> Result<()> {
    if model_has_magic(path)? {
        Ok(())
    } else {
        Err(IwError::validation(
            "path",
            "the model file is not a ggml whisper model",
        ))
    }
}

/// Whether the file starts with a supported whisper.cpp container magic.
fn model_has_magic(path: &Path) -> Result<bool> {
    let mut file =
        File::open(path).map_err(|_| filesystem_error("cannot read the whisper model file"))?;
    let mut magic = [0_u8; 4];
    match file.read_exact(&mut magic) {
        Ok(()) => Ok(magic == WHISPER_GGML_MAGIC || magic == WHISPER_GGUF_MAGIC),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(_) => Err(filesystem_error("cannot read the whisper model file")),
    }
}

/// The managed target name for one import source file.
fn import_file_name(source: &Path) -> Result<String> {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| IwError::validation("path", "the model file name is not valid"))?;
    let invalid = name.is_empty()
        || name.chars().count() > MAX_MODEL_FILE_NAME_CHARS
        || name.starts_with('.')
        || name.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
        })
        || !name.ends_with(".bin");
    if invalid {
        return Err(IwError::validation(
            "path",
            "the model file name must be a plain .bin name",
        ));
    }
    Ok(name.to_owned())
}

/// Copy `source` into `destination` while computing its SHA1 in one pass.
fn copy_with_sha1(source: &Path, destination: &Path, maximum: u64) -> Result<(u64, String)> {
    let mut input =
        File::open(source).map_err(|_| filesystem_error("cannot read the model file"))?;
    let mut output = File::create(destination)
        .map_err(|_| filesystem_error("cannot write the whisper model file"))?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0_u8; IO_CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        let read = match input.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(filesystem_error("cannot read the model file")),
        };
        if read == 0 {
            break;
        }
        total = total.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        if total > maximum {
            drop(output);
            remove_file_quietly(destination);
            return Err(IwError::new(
                ErrorCode::InputTooLarge,
                "the model file is larger than the accepted budget",
            )
            .with_detail("max_bytes", maximum));
        }
        hasher.update(&buffer[..read]);
        if output.write_all(&buffer[..read]).is_err() {
            drop(output);
            remove_file_quietly(destination);
            return Err(filesystem_error("cannot write the whisper model file"));
        }
    }
    if output.flush().and_then(|()| output.sync_all()).is_err() {
        drop(output);
        remove_file_quietly(destination);
        return Err(filesystem_error("cannot finish the whisper model file"));
    }
    Ok((total, hasher.hex_digest()))
}

/// Whether two paths point at the same file (best effort).
fn same_file(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// File name of one model path, never the directory.
fn model_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "model".to_owned())
}

/// Best-effort removal used on every failure/cleanup path.
fn remove_file_quietly(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Process-unique temporary suffix without adding a UUID dependency.
fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{sequence}", std::process::id())
}

/// Parse `bytes <start>-<end>/<total>` and return the start offset.
fn parse_content_range_start(value: &str) -> Option<u64> {
    let rest = value.trim().strip_prefix("bytes")?.trim_start();
    let start = rest.split('-').next()?;
    start.trim().parse().ok()
}

/// Read one numeric response header.
fn header_u64(
    response: &reqwest::blocking::Response,
    name: reqwest::header::HeaderName,
) -> Option<u64> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}

/// Map a `reqwest` send failure without echoing the URL or headers.
fn request_error(error: &reqwest::Error) -> IwError {
    let reason = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection"
    } else {
        "request"
    };
    download_error(reason, "the whisper model download failed")
}

fn download_error(reason: &str, message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::ModelHttpError, message).with_detail("reason", reason)
}

fn profile_mismatch(reason: &str) -> IwError {
    download_error(reason, "the whisper model file failed verification")
}

fn import_mismatch(reason: &str) -> IwError {
    IwError::validation("path", "the model file failed verification").with_detail("reason", reason)
}

fn model_size_error(maximum: u64) -> IwError {
    IwError::new(
        ErrorCode::InputTooLarge,
        "the model download is larger than the accepted budget",
    )
    .with_detail("max_bytes", maximum)
}

fn cancelled_error() -> IwError {
    IwError::new(ErrorCode::LlmCancelled, "whisper model download cancelled")
}

fn filesystem_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::FilesystemError, message)
}

impl IwCore {
    /// The controlled model service (crate-private: callers use the facades).
    fn whisper_models(&self) -> &WhisperModels {
        self.models_service()
    }

    /// The safe whisper model/ASR status for the settings page and the CLI.
    ///
    /// # Errors
    ///
    /// Storage failures while reading the persisted settings, plus
    /// `iw-parsing` engine-construction failures for the status payload.
    pub fn whisper_model_status(&self) -> Result<WhisperModelStatus> {
        let settings = load_settings(self.db())?;
        let payload = build_parsing_status(&settings)?;
        let status: ParsingStatus = serde_json::from_value(payload)
            .map_err(|_| IwError::internal("parsing status contract mismatch"))?;
        Ok(WhisperModelStatus {
            engine: status.asr.engine,
            mode: status.asr.mode,
            configured: !settings.asr_model().trim().is_empty(),
            available: status.asr.available,
            detail: status.asr.detail,
            model: self
                .whisper_models()
                .describe_configured(settings.asr_model()),
            profiles: self.whisper_models().profile_infos(),
        })
    }

    /// The fixed whisper model catalog for `models list` style output.
    #[must_use]
    pub fn whisper_model_profiles(&self) -> Vec<WhisperModelProfileInfo> {
        self.whisper_models().profile_infos()
    }

    /// Download one fixed model and store it in the ASR settings.
    ///
    /// # Errors
    ///
    /// The same errors as [`WhisperModels::download`], plus settings persistence
    /// failures from the ASR settings write.
    pub fn download_whisper_model(&self, profile_id: &str) -> Result<WhisperModelStatus> {
        self.whisper_models()
            .download(profile_id, &|| false, &mut |_downloaded, _total| {})?;
        let path = self.whisper_models().managed_path(profile_id)?;
        self.select_whisper_model(&path)?;
        self.whisper_model_status()
    }

    /// Ask the in-flight model download to stop (safe when nothing runs).
    #[must_use]
    pub fn cancel_whisper_model_download(&self) -> WhisperDownloadCancelResult {
        WhisperDownloadCancelResult {
            cancelled: self.whisper_models().cancel_download(),
        }
    }

    /// Progress of the in-flight model download.
    #[must_use]
    pub fn whisper_model_download_progress(&self) -> WhisperDownloadProgress {
        self.whisper_models().download_progress()
    }

    /// Import one local ggml file into the managed directory and select it.
    ///
    /// # Errors
    ///
    /// The same errors as [`WhisperModels::import`], plus settings persistence
    /// failures from the ASR settings write.
    pub fn import_whisper_model(&self, source: &str) -> Result<WhisperModelStatus> {
        let info = self.whisper_models().import(source)?;
        let path = self.whisper_models().root().join(&info.name);
        self.select_whisper_model(&path)?;
        self.whisper_model_status()
    }

    /// Validate and select an existing local model path in the ASR settings.
    ///
    /// # Errors
    ///
    /// The same errors as [`WhisperModels::validate_model_path`], plus settings
    /// persistence failures from the ASR settings write.
    pub fn set_whisper_model_path(&self, path: &str) -> Result<WhisperModelStatus> {
        let (absolute, _info) = self.whisper_models().validate_model_path(path)?;
        self.select_whisper_model(&absolute)?;
        self.whisper_model_status()
    }

    /// Persist one validated model path as `parsing_settings.asr_model`.
    fn select_whisper_model(&self, path: &Path) -> Result<()> {
        let current = load_settings(self.db())?;
        let mut patch = iw_domain::models::JsonMap::new();
        patch.insert(
            "asr_model".to_owned(),
            Value::String(path.to_string_lossy().into_owned()),
        );
        let merged = merge_settings(&current, &patch)?;
        save_settings(self.db(), &merged)
    }
}

// ---------------------------------------------------------------------------
// SHA1 (RFC 3174), local by design: the workspace has sha2, not sha1, and the
// model card publishes SHA1 digests.
// ---------------------------------------------------------------------------

/// Streaming SHA1 state.
struct Sha1 {
    state: [u32; 5],
    buffer: [u8; 64],
    buffered: usize,
    length_bytes: u64,
}

impl Sha1 {
    fn new() -> Self {
        Self {
            state: [
                0x6745_2301,
                0xEFCD_AB89,
                0x98BA_DCFE,
                0x1032_5476,
                0xC3D2_E1F0,
            ],
            buffer: [0_u8; 64],
            buffered: 0,
            length_bytes: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.length_bytes = self.length_bytes.wrapping_add(data.len() as u64);
        if self.buffered > 0 {
            let take = (64 - self.buffered).min(data.len());
            self.buffer[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let (block, rest) = data.split_at(64);
            self.compress(block);
            data = rest;
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    fn hex_digest(mut self) -> String {
        let bit_length = self.length_bytes.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buffered != 56 {
            self.update(&[0]);
        }
        // `update` counted the padding bytes; write the real length manually so
        // the appended padding never changes the encoded message length.
        let mut tail = [0_u8; 8];
        tail.copy_from_slice(&bit_length.to_be_bytes());
        self.buffer[56..64].copy_from_slice(&tail);
        let block = self.buffer;
        self.compress(&block);
        let mut digest = String::with_capacity(40);
        for word in self.state {
            for byte in word.to_be_bytes() {
                use std::fmt::Write as _;
                let _ = write!(digest, "{byte:02x}");
            }
        }
        digest
    }

    fn compress(&mut self, block: &[u8]) {
        const K: [u32; 4] = [0x5A82_7999, 0x6ED9_EBA1, 0x8F1B_BCDC, 0xCA62_C1D6];
        let mut words = [0_u32; 80];
        for (index, chunk) in block.chunks(4).enumerate() {
            let mut bytes = [0_u8; 4];
            bytes.copy_from_slice(chunk);
            words[index] = u32::from_be_bytes(bytes);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (index, word) in words.iter().enumerate() {
            let (function, constant) = match index / 20 {
                0 => ((b & c) | (!b & d), K[0]),
                1 => (b ^ c ^ d, K[1]),
                2 => ((b & c) | (b & d) | (c & d), K[2]),
                _ => (b ^ c ^ d, K[3]),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(function)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
    }
}

/// Hash one file in bounded chunks.
fn sha1_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).map_err(|_| filesystem_error("cannot read the whisper model file"))?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0_u8; IO_CHUNK_BYTES];
    loop {
        let read = match file.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(filesystem_error("cannot read the whisper model file")),
        };
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.hex_digest())
}

/// Compute one lowercase RFC 3174 SHA1 digest.
///
/// Exposed so integration tests (and future import tooling) can build an
/// expected profile from real bytes without adding a hash dependency.
#[must_use]
pub fn sha1_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(bytes);
    hasher.hex_digest()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(bytes: &[u8]) -> String {
        sha1_hex(bytes)
    }

    #[test]
    fn sha1_matches_the_rfc_3174_vectors() {
        assert_eq!(digest(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(digest(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        let million = vec![b'a'; 1_000_000];
        assert_eq!(digest(&million), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    #[test]
    fn sha1_chunk_boundaries_do_not_change_the_digest() {
        let payload: Vec<u8> = (0..5_000_u32).map(|value| (value % 251) as u8).collect();
        let mut hasher = Sha1::new();
        for chunk in payload.chunks(7) {
            hasher.update(chunk);
        }
        assert_eq!(hasher.hex_digest(), digest(&payload));
    }

    #[test]
    fn builtin_catalog_is_fixed_https_and_uses_the_model_card_checksums() {
        let catalog = WhisperModelCatalog::builtin();
        assert_eq!(catalog.profiles().len(), 7);
        let expected_ids = [
            "tiny",
            "base",
            "small",
            "medium",
            "large-v3",
            "large-v3-turbo",
            "large-v3-turbo-q5_0",
        ];
        for (profile, id) in catalog.profiles().iter().zip(expected_ids) {
            assert_eq!(profile.id, id);
            assert_eq!(profile.file_name, format!("ggml-{id}.bin"));
            assert_eq!(
                profile.url,
                format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{id}.bin")
            );
            assert_eq!(profile.sha1.len(), 40);
            assert!(profile.size_bytes > 0);
            assert!(validate_profile(profile, &catalog).is_ok());
        }
    }

    #[test]
    fn download_url_policy_rejects_arbitrary_hosts_and_plain_http() {
        assert!(validate_download_url(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin",
            "ggml-tiny.bin"
        )
        .is_ok());
        let rejected = [
            "http://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin",
            "https://evil.example/ggml-tiny.bin",
            "https://huggingface.co/other/repo/resolve/main/ggml-tiny.bin",
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin",
            "https://user:pass@huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin",
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.bin?token=x",
            "file:///C:/models/ggml-tiny.bin",
            "not a url",
        ];
        for url in rejected {
            let error = validate_download_url(url, "ggml-tiny.bin")
                .expect_err("untrusted URL must be refused");
            assert_eq!(error.code(), ErrorCode::SecurityViolation, "{url}");
            assert!(!error.message().contains("huggingface.co"));
            assert!(!error.message().contains("evil"));
        }
        assert!(validate_download_url("http://127.0.0.1:9/ggml-tiny.bin", "ggml-tiny.bin").is_ok());
    }

    #[test]
    fn profile_ids_and_checksums_are_validated() {
        let catalog = WhisperModelCatalog::builtin();
        let bad_id = WhisperModelProfile::new("../escape", "bad", "a".repeat(40), 10);
        assert_eq!(
            validate_profile(&bad_id, &catalog)
                .expect_err("path-like id")
                .code(),
            ErrorCode::ValidationError
        );
        let mut bad_sha = WhisperModelProfile::new("tiny", "bad", "abc", 10);
        bad_sha.url = format!("{WHISPER_MODEL_URL_PREFIX}{}", bad_sha.file_name);
        assert_eq!(
            validate_profile(&bad_sha, &catalog)
                .expect_err("short sha")
                .code(),
            ErrorCode::ValidationError
        );
    }

    #[test]
    fn mismatched_content_range_headers_are_rejected() {
        assert_eq!(parse_content_range_start("bytes 128-255/256"), Some(128));
        assert_eq!(parse_content_range_start("bytes */256"), None);
        assert_eq!(parse_content_range_start("garbage"), None);
    }

    #[test]
    fn download_limits_are_finite_and_bounded() {
        const { assert!(WHISPER_DOWNLOAD_TIMEOUT_SECONDS >= 60) };
        const { assert!(WHISPER_DOWNLOAD_TIMEOUT_SECONDS <= 7200) };
        const { assert!(WHISPER_DOWNLOAD_CONNECT_TIMEOUT_SECONDS > 0) };
        const { assert!(WHISPER_DOWNLOAD_CONNECT_TIMEOUT_SECONDS < WHISPER_DOWNLOAD_TIMEOUT_SECONDS) };
        const { assert!(MAX_WHISPER_MODEL_BYTES == 4 * 1024 * 1024 * 1024) };
        // Streaming copies and hashes use one fixed 64 KiB buffer, never the
        // whole model.
        const { assert!(IO_CHUNK_BYTES == 64 * 1024) };
        assert!(WhisperModelCatalog::builtin()
            .profiles()
            .iter()
            .all(|profile| profile.size_bytes <= MAX_WHISPER_MODEL_BYTES));
    }

    /// In-memory transport for facade unit tests (the loopback server lives in
    /// the integration suite, where the real reqwest transport is exercised).
    struct FakeTransport {
        payload: Vec<u8>,
    }

    impl WhisperDownloadTransport for FakeTransport {
        fn fetch(
            &self,
            _url: &str,
            offset: u64,
            cancel: &dyn Fn() -> bool,
        ) -> Result<WhisperFetch> {
            assert!(!cancel(), "the fake fetch is never pre-cancelled");
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let body = self.payload.get(start..).unwrap_or_default().to_vec();
            let length = body.len() as u64;
            Ok(WhisperFetch::new(
                if offset == 0 { 200 } else { 206 },
                (offset > 0).then_some(offset),
                Some(length),
                Box::new(std::io::Cursor::new(body)),
            ))
        }
    }

    #[test]
    fn facade_download_installs_and_selects_the_verified_model() {
        let directory = iw_testkit::TempDataDir::new();
        let mut core = IwCore::open(Some(directory.path())).expect("open the core");
        let payload = b"ggml-facade-test-payload".to_vec();
        let profile = WhisperModelProfile::new(
            "facade-test",
            "facade test",
            digest(&payload),
            u64::try_from(payload.len()).expect("small payload"),
        )
        .with_url("http://127.0.0.1:9/ggml-facade-test.bin");
        let catalog = WhisperModelCatalog::from_profiles(vec![profile]);
        core.replace_models_for_tests(WhisperModels::with_catalog(
            directory.join("models").join(WHISPER_MODEL_SUBDIR),
            catalog,
            Arc::new(FakeTransport { payload }),
        ));

        let status = core
            .download_whisper_model("facade-test")
            .expect("download the model");
        assert!(status.configured);
        let model = status.model.clone().expect("the managed model is selected");
        assert_eq!(model.name, "ggml-facade-test.bin");
        assert_eq!(model.origin, WhisperModelOrigin::Managed);
        assert!(!model.name.contains('\\') && !model.name.contains('/'));
        let settings = load_settings(core.db()).expect("stored settings");
        assert!(settings.asr_model().ends_with("ggml-facade-test.bin"));
        assert!(Path::new(settings.asr_model()).is_file());

        // A second download is idempotent and does not create a temp file.
        let second = core
            .download_whisper_model("facade-test")
            .expect("idempotent download");
        assert_eq!(second.model, status.model);
        assert!(!directory
            .join("models")
            .join(WHISPER_MODEL_SUBDIR)
            .join(".ggml-facade-test.bin.part")
            .exists());

        // The user-specified path strategy persists the same validated file.
        let selected = core
            .set_whisper_model_path(settings.asr_model())
            .expect("select the managed path");
        assert_eq!(
            selected.model.as_ref().map(|info| info.origin),
            Some(WhisperModelOrigin::Managed)
        );
    }
}
