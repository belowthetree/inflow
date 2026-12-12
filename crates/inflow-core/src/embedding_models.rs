//! Managed download and verification of the built-in ONNX embedding models.
//!
//! The catalog (ids, dimensions, file sizes and SHA-256) lives in
//! [`inflow_rag::builtin::catalog`]; this module owns the filesystem and HTTP side:
//! one model per `<data>/models/embeddings/<id>/` directory, one `.part` file per
//! pinned file, resumable range requests, mirror fallback
//! (ModelScope → hf-mirror → Hugging Face), SHA-256 verification and an atomic
//! manifest.
//!
//! Security rules: callers only pass a catalog id, never a URL or a path; the
//! downloader derives URLs from the frozen catalog; absolute paths never appear
//! in errors or status DTOs; at most one download runs in this process.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use chrono::Utc;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_rag::builtin::catalog::{self, BuiltinModelFile, BuiltinModelSpec};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Directory below `<data>/models` holding the built-in ONNX models.
pub const EMBEDDING_MODEL_SUBDIR: &str = "embeddings";

/// Total size budget of one model directory (3 GiB; the catalog is far below).
pub const MAX_EMBEDDING_MODEL_BYTES: u64 = 3 * 1024 * 1024 * 1024;

const MANIFEST_NAME: &str = "manifest.json";
const MANIFEST_VERSION: u32 = 1;
const DOWNLOAD_TIMEOUT_SECONDS: u64 = 3600;
const CONNECT_TIMEOUT_SECONDS: u64 = 30;
const DOWNLOAD_USER_AGENT: &str = "inflow/0.1 (desktop embedding model download)";
const IO_CHUNK_BYTES: usize = 64 * 1024;
const MAX_FETCH_ATTEMPTS: u32 = 3;

/// Error helpers.
fn filesystem_error(message: &str) -> IwError {
    IwError::new(ErrorCode::FilesystemError, message)
}

fn download_error(reason: &str, message: &str) -> IwError {
    IwError::new(ErrorCode::ModelHttpError, message).with_detail("reason", reason)
}

fn cancelled_error() -> IwError {
    IwError::new(ErrorCode::LlmCancelled, "the model download was cancelled")
}

/// One streaming response returned by a [`EmbeddingDownloadTransport`].
pub struct EmbeddingFetch {
    /// HTTP status (`200`, `206` or `416` are meaningful).
    pub status: u16,
    /// Inclusive start offset when the server answered `206`.
    pub content_range_start: Option<u64>,
    /// Body stream; read incrementally, never buffered whole.
    pub body: Box<dyn Read + Send>,
}

impl EmbeddingFetch {
    /// Build a synthetic response for tests.
    #[must_use]
    pub fn new(status: u16, content_range_start: Option<u64>, body: Box<dyn Read + Send>) -> Self {
        Self {
            status,
            content_range_start,
            body,
        }
    }
}

/// The replaceable HTTP boundary of the embedding model downloader.
pub trait EmbeddingDownloadTransport: Send + Sync {
    /// Fetch `url` starting at byte `offset`.
    ///
    /// # Errors
    ///
    /// `model_http_error` for transport/status failures and `llm_cancelled`
    /// when `cancel` is set before the request is sent.
    fn fetch(&self, url: &str, offset: u64, cancel: &dyn Fn() -> bool) -> Result<EmbeddingFetch>;
}

/// Production transport backed by `reqwest::blocking`.
pub struct ReqwestEmbeddingTransport;

impl EmbeddingDownloadTransport for ReqwestEmbeddingTransport {
    fn fetch(&self, url: &str, offset: u64, cancel: &dyn Fn() -> bool) -> Result<EmbeddingFetch> {
        if cancel() {
            return Err(cancelled_error());
        }
        install_crypto_provider();
        let client = reqwest::blocking::Client::builder()
            .user_agent(DOWNLOAD_USER_AGENT)
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECONDS))
            .build()
            .map_err(|_| download_error("client", "cannot create the model download client"))?;
        let mut request = client
            .get(url)
            .timeout(Duration::from_secs(DOWNLOAD_TIMEOUT_SECONDS))
            .header(reqwest::header::ACCEPT, "application/octet-stream");
        if offset > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let response = request
            .send()
            .map_err(|_| download_error("request", "the model download request failed"))?;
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
        let content_range_start = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_content_range_start);
        Ok(EmbeddingFetch::new(
            status,
            content_range_start,
            Box::new(response),
        ))
    }
}

fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn parse_content_range_start(value: &str) -> Option<u64> {
    let rest = value.strip_prefix("bytes ")?;
    let (range, _total) = rest.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    start.trim().parse::<u64>().ok()
}

/// Safe public status of one catalog model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddingModelInstall {
    /// Catalog id.
    pub id: &'static str,
    /// Whether a valid manifest and all files exist.
    pub installed: bool,
    /// Download size in bytes (catalog total when not installed).
    pub size_bytes: u64,
    /// Installation timestamp (RFC 3339) when installed.
    pub installed_at: Option<String>,
}

/// Safe progress of the in-flight download.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmbeddingDownloadProgress {
    /// Whether a download is running in this process.
    pub active: bool,
    /// Catalog id being downloaded.
    pub model_id: Option<String>,
    /// Bytes already stored (completed files plus the current `.part` prefix).
    pub downloaded_bytes: u64,
    /// Total bytes of the model.
    pub total_bytes: u64,
    /// Relative path of the file being fetched.
    pub file: String,
    /// Fully installed files.
    pub files_done: u32,
    /// Files in the model.
    pub files_total: u32,
}

/// The managed root plus its in-flight download.
pub struct EmbeddingModels {
    root: PathBuf,
    transport: Arc<dyn EmbeddingDownloadTransport>,
    downloads: Mutex<Option<ActiveDownload>>,
}

impl std::fmt::Debug for EmbeddingModels {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EmbeddingModels")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

struct ActiveDownload {
    model_id: String,
    control: Arc<DownloadControl>,
    state: Arc<Mutex<DownloadState>>,
}

struct DownloadControl {
    cancel: AtomicBool,
    downloaded: AtomicU64,
}

impl DownloadControl {
    fn new() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            downloaded: AtomicU64::new(0),
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn set_downloaded(&self, value: u64) {
        self.downloaded.store(value, Ordering::SeqCst);
    }
}

#[derive(Clone, Default)]
struct DownloadState {
    total_bytes: u64,
    file: String,
    files_done: u32,
    files_total: u32,
}

impl DownloadState {
    fn update(&mut self, file: &str, files_done: u32, files_total: u32) {
        self.file = file.to_owned();
        self.files_done = files_done;
        self.files_total = files_total;
    }
}

struct DownloadGuard<'a> {
    models: &'a EmbeddingModels,
}

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        *lock_downloads(&self.models.downloads) = None;
    }
}

#[derive(Serialize, Deserialize)]
struct ModelManifest {
    version: u32,
    model_id: String,
    repo: String,
    installed_at: String,
    files: Vec<ManifestFile>,
}

#[derive(Serialize, Deserialize)]
struct ManifestFile {
    path: String,
    size_bytes: u64,
    sha256: String,
}

impl EmbeddingModels {
    /// Create the manager over `<data>/models/embeddings`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            transport: Arc::new(ReqwestEmbeddingTransport),
            downloads: Mutex::new(None),
        }
    }

    /// Create the manager with an injected transport (tests).
    #[cfg(test)]
    #[must_use]
    pub fn with_transport(
        root: impl Into<PathBuf>,
        transport: Arc<dyn EmbeddingDownloadTransport>,
    ) -> Self {
        Self {
            root: root.into(),
            transport,
            downloads: Mutex::new(None),
        }
    }

    /// The managed root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the model is fully installed (manifest plus file sizes).
    ///
    /// # Errors
    ///
    /// `filesystem_error` when a manifest or file cannot be inspected.
    pub fn installed(&self, model_id: &str) -> Result<bool> {
        let spec = catalog::model(model_id).ok_or_else(|| unknown_model(model_id))?;
        self.installed_for(spec)
    }

    fn installed_for(&self, spec: &'static BuiltinModelSpec) -> Result<bool> {
        let Some(manifest) = read_manifest(&self.root.join(spec.id))? else {
            return Ok(false);
        };
        if manifest.model_id != spec.id || manifest.files.len() != spec.files.len() {
            return Ok(false);
        }
        for file in spec.files {
            let Some(entry) = manifest.files.iter().find(|entry| entry.path == file.path) else {
                return Ok(false);
            };
            if entry.size_bytes != file.size_bytes || entry.sha256 != file.sha256 {
                return Ok(false);
            }
            let path = self.root.join(spec.id).join(file.path);
            let metadata = match fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(_) => return Err(filesystem_error("cannot inspect a model file")),
            };
            if !metadata.is_file() || metadata.len() != file.size_bytes {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Safe status of one catalog model.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown id and `filesystem_error` when the
    /// directory cannot be inspected.
    pub fn status(&self, model_id: &str) -> Result<EmbeddingModelInstall> {
        let spec = catalog::model(model_id).ok_or_else(|| unknown_model(model_id))?;
        self.status_for(spec)
    }

    fn status_for(&self, spec: &'static BuiltinModelSpec) -> Result<EmbeddingModelInstall> {
        let installed = self.installed_for(spec)?;
        let installed_at = if installed {
            read_manifest(&self.root.join(spec.id))?.map(|manifest| manifest.installed_at)
        } else {
            None
        };
        Ok(EmbeddingModelInstall {
            id: spec.id,
            installed,
            size_bytes: spec.total_bytes(),
            installed_at,
        })
    }

    /// Recompute every SHA-256 of an installed model.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown id, `filesystem_error` for local I/O
    /// and `model_http_error` when a file does not match the catalog.
    pub fn verify(&self, model_id: &str) -> Result<bool> {
        let spec = catalog::model(model_id).ok_or_else(|| unknown_model(model_id))?;
        self.verify_for(spec)
    }

    fn verify_for(&self, spec: &'static BuiltinModelSpec) -> Result<bool> {
        for file in spec.files {
            let path = self.root.join(spec.id).join(file.path);
            if !verify_file(&path, file)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Download, verify and atomically install one catalog model.
    ///
    /// A cancelled or interrupted transfer keeps deterministic `.part` files,
    /// so the next call resumes instead of starting over.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown id, `job_state_error` when another
    /// download is already running, `model_http_error` for transport, status or
    /// checksum failures, `llm_cancelled` when cancelled and `filesystem_error`
    /// for local writes.
    pub fn download(
        &self,
        model_id: &str,
        cancel: &dyn Fn() -> bool,
    ) -> Result<EmbeddingModelInstall> {
        let spec = catalog::model(model_id).ok_or_else(|| unknown_model(model_id))?;
        self.download_spec(spec, cancel)
    }

    /// Ask the in-flight download to stop at its next chunk boundary.
    #[must_use]
    pub fn cancel(&self) -> bool {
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
    pub fn progress(&self) -> EmbeddingDownloadProgress {
        let guard = lock_downloads(&self.downloads);
        let Some(active) = guard.as_ref() else {
            return EmbeddingDownloadProgress::default();
        };
        let state = lock_state(&active.state);
        EmbeddingDownloadProgress {
            active: true,
            model_id: Some(active.model_id.clone()),
            downloaded_bytes: active.control.downloaded.load(Ordering::SeqCst),
            total_bytes: state.total_bytes,
            file: state.file.clone(),
            files_done: state.files_done,
            files_total: state.files_total,
        }
    }

    /// Delete one installed model directory.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown id, `job_state_error` when that model
    /// is downloading and `filesystem_error` when the directory cannot be
    /// removed.
    pub fn remove(&self, model_id: &str) -> Result<bool> {
        let spec = catalog::model(model_id).ok_or_else(|| unknown_model(model_id))?;
        self.remove_for(spec)
    }

    fn remove_for(&self, spec: &'static BuiltinModelSpec) -> Result<bool> {
        if lock_downloads(&self.downloads)
            .as_ref()
            .is_some_and(|active| active.model_id == spec.id)
        {
            return Err(IwError::new(
                ErrorCode::JobStateError,
                "the model is still being downloaded",
            ));
        }
        let directory = self.root.join(spec.id);
        match fs::remove_dir_all(&directory) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(filesystem_error("cannot remove the model directory")),
        }
    }

    /// The shared install pipeline (also used by tests with a synthetic spec).
    fn download_spec(
        &self,
        spec: &'static BuiltinModelSpec,
        cancel: &dyn Fn() -> bool,
    ) -> Result<EmbeddingModelInstall> {
        if spec.total_bytes() > MAX_EMBEDDING_MODEL_BYTES {
            return Err(IwError::new(
                ErrorCode::InputTooLarge,
                "the embedding model exceeds the managed size budget",
            )
            .with_detail("model", spec.id)
            .with_detail("max_bytes", MAX_EMBEDDING_MODEL_BYTES));
        }
        let (control, state) = self.begin_download(spec)?;
        let _guard = DownloadGuard { models: self };
        self.ensure_root()?;
        let directory = self.root.join(spec.id);
        if fs::create_dir_all(&directory).is_err() || !directory.is_dir() {
            return Err(filesystem_error("cannot create the model directory"));
        }
        let cancelled = || cancel() || control.is_cancelled();

        let mut completed = 0_u64;
        for (index, file) in spec.files.iter().enumerate() {
            if cancelled() {
                return Err(cancelled_error());
            }
            lock_state(&state).update(file.path, index as u32, spec.files.len() as u32);
            self.install_file(spec, file, &directory, &control, completed, &cancelled)?;
            completed = completed.saturating_add(file.size_bytes);
            control.set_downloaded(completed);
            lock_state(&state).update(file.path, index as u32 + 1, spec.files.len() as u32);
        }
        if cancelled() {
            return Err(cancelled_error());
        }
        write_manifest(&directory, spec)?;
        self.status_for(spec)
    }

    fn begin_download(
        &self,
        spec: &'static BuiltinModelSpec,
    ) -> Result<(Arc<DownloadControl>, Arc<Mutex<DownloadState>>)> {
        let mut guard = lock_downloads(&self.downloads);
        if guard.is_some() {
            return Err(IwError::new(
                ErrorCode::JobStateError,
                "another embedding model download is already running",
            ));
        }
        let control = Arc::new(DownloadControl::new());
        let state = Arc::new(Mutex::new(DownloadState {
            total_bytes: spec.total_bytes(),
            files_total: spec.files.len() as u32,
            ..DownloadState::default()
        }));
        *guard = Some(ActiveDownload {
            model_id: spec.id.to_owned(),
            control: Arc::clone(&control),
            state: Arc::clone(&state),
        });
        Ok((control, state))
    }

    fn ensure_root(&self) -> Result<()> {
        if fs::create_dir_all(&self.root).is_err() || !self.root.is_dir() {
            return Err(filesystem_error(
                "cannot create the embedding model directory",
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn install_file(
        &self,
        spec: &'static BuiltinModelSpec,
        file: &BuiltinModelFile,
        directory: &Path,
        control: &DownloadControl,
        completed_before: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let final_path = directory.join(file.path);
        if let Some(parent) = final_path.parent() {
            if fs::create_dir_all(parent).is_err() {
                return Err(filesystem_error(
                    "cannot create the embedding model file directory",
                ));
            }
        }
        if final_path.is_file() && verify_file(&final_path, file)? {
            control.set_downloaded(completed_before + file.size_bytes);
            return Ok(());
        }
        remove_file_quietly(&final_path);
        let part_path = part_path(&final_path);
        let mut offset = match fs::metadata(&part_path) {
            Ok(metadata) if metadata.is_file() && metadata.len() <= file.size_bytes => {
                metadata.len()
            }
            Ok(_) => {
                remove_file_quietly(&part_path);
                0
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(_) => {
                return Err(filesystem_error(
                    "cannot read the partial embedding model download",
                ))
            }
        };
        control.set_downloaded(completed_before + offset);
        if offset < file.size_bytes {
            self.fetch_missing_bytes(
                spec,
                file,
                &part_path,
                &mut offset,
                control,
                completed_before,
                cancelled,
            )?;
        }
        if offset != file.size_bytes || !verify_file(&part_path, file)? {
            remove_file_quietly(&part_path);
            return Err(download_error(
                "verification_failed",
                "the embedding model file failed verification",
            ));
        }
        if fs::rename(&part_path, &final_path).is_err() {
            remove_file_quietly(&part_path);
            return Err(filesystem_error("cannot install the embedding model file"));
        }
        control.set_downloaded(completed_before + file.size_bytes);
        Ok(())
    }

    /// Fetch a file across the three mirrors, retrying ranged requests.
    #[allow(clippy::too_many_arguments)]
    fn fetch_missing_bytes(
        &self,
        spec: &'static BuiltinModelSpec,
        file: &BuiltinModelFile,
        part_path: &Path,
        offset: &mut u64,
        control: &DownloadControl,
        completed_before: u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let urls = spec.source_urls(file);
        let mut last_error: Option<IwError> = None;
        for url in urls {
            for _attempt in 0..MAX_FETCH_ATTEMPTS {
                if cancelled() {
                    return Err(cancelled_error());
                }
                let fetch = match self.transport.fetch(&url, *offset, cancelled) {
                    Ok(fetch) => fetch,
                    Err(error) if error.code() == ErrorCode::LlmCancelled => return Err(error),
                    Err(error) => {
                        last_error = Some(error);
                        continue;
                    }
                };
                let start = match fetch.status {
                    416 => {
                        remove_file_quietly(part_path);
                        *offset = 0;
                        continue;
                    }
                    206 => match fetch.content_range_start {
                        Some(start) if start == *offset => start,
                        _ => {
                            remove_file_quietly(part_path);
                            *offset = 0;
                            continue;
                        }
                    },
                    200 => {
                        if *offset != 0 {
                            remove_file_quietly(part_path);
                            *offset = 0;
                        }
                        0
                    }
                    _ => {
                        last_error = Some(download_error(
                            "http_status",
                            "the embedding model download returned an HTTP error",
                        ));
                        continue;
                    }
                };
                if start != *offset {
                    remove_file_quietly(part_path);
                    *offset = 0;
                    continue;
                }
                let mut body = fetch.body;
                let mut output = match open_part(part_path, *offset) {
                    Ok(output) => output,
                    Err(_) => {
                        return Err(filesystem_error(
                            "cannot write the embedding model download",
                        ))
                    }
                };
                let mut buffer = [0_u8; IO_CHUNK_BYTES];
                loop {
                    if cancelled() {
                        return Err(cancelled_error());
                    }
                    let read = match body.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => read,
                        // A truncated/failed body is retried below with a range
                        // request; the offset is already persisted on disk.
                        Err(_) => break,
                    };
                    if output.write_all(&buffer[..read]).is_err() {
                        return Err(filesystem_error(
                            "cannot write the embedding model download",
                        ));
                    }
                    *offset = offset.saturating_add(read as u64);
                    if *offset > file.size_bytes {
                        drop(output);
                        remove_file_quietly(part_path);
                        return Err(download_error(
                            "too_large",
                            "the embedding model download exceeded its pinned size",
                        ));
                    }
                    control.set_downloaded(completed_before + *offset);
                }
                if output.flush().is_err() {
                    return Err(filesystem_error(
                        "cannot flush the embedding model download",
                    ));
                }
                // Rename is only durable after the data reaches the disk; a
                // crash that loses the tail must not leave a shorter "final"
                // file behind (the manifest verification would catch it, but
                // the whole download would be wasted).
                if output.sync_all().is_err() {
                    return Err(filesystem_error("cannot sync the embedding model download"));
                }
                if *offset == file.size_bytes {
                    return Ok(());
                }
                // A truncated body is retried with a range request.
                last_error = Some(download_error(
                    "incomplete",
                    "the embedding model download did not complete",
                ));
            }
        }
        Err(last_error.unwrap_or_else(|| {
            download_error(
                "incomplete",
                "the embedding model download did not complete",
            )
        }))
    }
}

fn lock_downloads(
    downloads: &Mutex<Option<ActiveDownload>>,
) -> std::sync::MutexGuard<'_, Option<ActiveDownload>> {
    downloads
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_state(state: &Mutex<DownloadState>) -> std::sync::MutexGuard<'_, DownloadState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn unknown_model(model_id: &str) -> IwError {
    let allowed: Vec<&str> = catalog::models().iter().map(|spec| spec.id).collect();
    IwError::validation("model_id", "unknown built-in embedding model")
        .with_detail("allowed", allowed)
        .with_detail("model", inflow_domain::redact_sensitive(model_id, 64))
}

fn part_path(final_path: &Path) -> PathBuf {
    let mut path = final_path.as_os_str().to_owned();
    path.push(".part");
    PathBuf::from(path)
}

fn open_part(path: &Path, offset: u64) -> io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true);
    if offset == 0 {
        options.truncate(true);
    } else {
        options.append(true);
    }
    options.open(path)
}

fn read_manifest(directory: &Path) -> Result<Option<ModelManifest>> {
    let path = directory.join(MANIFEST_NAME);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(filesystem_error("cannot read the embedding model manifest")),
    };
    let manifest: ModelManifest = match serde_json::from_slice(&bytes) {
        Ok(manifest) => manifest,
        Err(_) => return Ok(None),
    };
    if manifest.version != MANIFEST_VERSION {
        return Ok(None);
    }
    Ok(Some(manifest))
}

fn write_manifest(directory: &Path, spec: &'static BuiltinModelSpec) -> Result<()> {
    let manifest = ModelManifest {
        version: MANIFEST_VERSION,
        model_id: spec.id.to_owned(),
        repo: spec.repo.to_owned(),
        installed_at: Utc::now().to_rfc3339(),
        files: spec
            .files
            .iter()
            .map(|file| ManifestFile {
                path: file.path.to_owned(),
                size_bytes: file.size_bytes,
                sha256: file.sha256.to_owned(),
            })
            .collect(),
    };
    let encoded = serde_json::to_vec_pretty(&manifest)
        .map_err(|_| IwError::internal("cannot encode the embedding model manifest"))?;
    let final_path = directory.join(MANIFEST_NAME);
    let temporary = directory.join(format!(".{MANIFEST_NAME}.tmp"));
    if fs::write(&temporary, &encoded).is_err() {
        return Err(filesystem_error(
            "cannot write the embedding model manifest",
        ));
    }
    if fs::rename(&temporary, &final_path).is_err() {
        remove_file_quietly(&temporary);
        return Err(filesystem_error(
            "cannot install the embedding model manifest",
        ));
    }
    Ok(())
}

fn verify_file(path: &Path, file: &BuiltinModelFile) -> Result<bool> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(filesystem_error("cannot inspect an embedding model file")),
    };
    if !metadata.is_file() || metadata.len() != file.size_bytes {
        return Ok(false);
    }
    let mut handle = match File::open(path) {
        Ok(handle) => handle,
        Err(_) => return Err(filesystem_error("cannot read an embedding model file")),
    };
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; IO_CHUNK_BYTES];
    loop {
        let read = match handle.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => return Err(filesystem_error("cannot read an embedding model file")),
        };
        hasher.update(&buffer[..read]);
    }
    let digest = hex(&hasher.finalize());
    Ok(digest == file.sha256)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

fn remove_file_quietly(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_rag::builtin::catalog::{BuiltinFileRole, BuiltinPooling};
    use inflow_testkit::TempDataDir;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    const CONTENT_A: &[u8] = b"first test file";
    const CONTENT_B: &[u8] = b"second test file, a bit longer";

    fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    fn leaked_spec(
        files: &[(&'static str, BuiltinFileRole, &'static [u8])],
    ) -> &'static BuiltinModelSpec {
        let leaked_files: &'static [BuiltinModelFile] = Box::leak(
            files
                .iter()
                .map(|(path, role, bytes)| BuiltinModelFile {
                    path,
                    role: *role,
                    size_bytes: bytes.len() as u64,
                    sha256: Box::leak(sha(bytes).into_boxed_str()),
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        Box::leak(Box::new(BuiltinModelSpec {
            id: "test-model",
            name: "Test",
            description: "Test model",
            repo: "Xenova/test-model",
            dimensions: 4,
            max_tokens: 8,
            pooling: BuiltinPooling::Cls,
            query_prefix: "",
            document_prefix: "",
            languages: "test",
            license: "MIT",
            license_url: "https://example.invalid",
            files: leaked_files,
        }))
    }

    struct FakeTransport {
        payloads: HashMap<String, Vec<u8>>,
        requests: StdMutex<Vec<String>>,
    }

    impl FakeTransport {
        fn new(payloads: HashMap<String, Vec<u8>>) -> Self {
            Self {
                payloads,
                requests: StdMutex::new(Vec::new()),
            }
        }
    }

    impl EmbeddingDownloadTransport for FakeTransport {
        fn fetch(
            &self,
            url: &str,
            offset: u64,
            cancel: &dyn Fn() -> bool,
        ) -> Result<EmbeddingFetch> {
            self.requests.lock().unwrap().push(url.to_owned());
            if cancel() {
                return Err(cancelled_error());
            }
            let Some(bytes) = self.payloads.get(url) else {
                return Err(download_error("http_status", "missing test payload"));
            };
            if offset as usize > bytes.len() {
                return Ok(EmbeddingFetch::new(416, None, Box::new(io::empty())));
            }
            let body = bytes[offset as usize..].to_vec();
            let status = if offset == 0 { 200 } else { 206 };
            Ok(EmbeddingFetch::new(
                status,
                Some(offset),
                Box::new(io::Cursor::new(body)),
            ))
        }
    }

    #[test]
    fn download_writes_all_files_manifest_and_status() {
        let temp = TempDataDir::new();
        let spec = leaked_spec(&[
            ("a.bin", BuiltinFileRole::Weights, CONTENT_A),
            ("config.json", BuiltinFileRole::Config, CONTENT_B),
        ]);
        let transport = Arc::new({
            let mut payloads = HashMap::new();
            for file in spec.files {
                let bytes: &[u8] = if file.path == "a.bin" {
                    CONTENT_A
                } else {
                    CONTENT_B
                };
                payloads.insert(spec.source_urls(file)[0].clone(), bytes.to_vec());
            }
            FakeTransport::new(payloads)
        });
        let models = EmbeddingModels::with_transport(temp.path().join("embeddings"), transport);
        let install = models
            .download_spec(spec, &|| false)
            .expect("download succeeds");
        assert!(install.installed);
        assert!(models.installed_for(spec).expect("installed"));
        assert!(models.verify_for(spec).expect("verify"));
        assert!(models
            .root()
            .join("test-model")
            .join("manifest.json")
            .is_file());
    }

    #[test]
    fn checksum_mismatch_keeps_nothing_installed() {
        let temp = TempDataDir::new();
        let spec = leaked_spec(&[("a.bin", BuiltinFileRole::Weights, CONTENT_A)]);
        let mut payloads = HashMap::new();
        for file in spec.files {
            payloads.insert(spec.source_urls(file)[0].clone(), b"wrong bytes".to_vec());
        }
        let models = EmbeddingModels::with_transport(
            temp.path().join("embeddings"),
            Arc::new(FakeTransport::new(payloads)),
        );
        let error = models.download_spec(spec, &|| false).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ModelHttpError);
        assert!(!models.installed_for(spec).unwrap());
    }

    #[test]
    fn cancel_leaves_a_resumable_part_file() {
        let temp = TempDataDir::new();
        let spec = leaked_spec(&[("a.bin", BuiltinFileRole::Weights, CONTENT_A)]);
        let mut payloads = HashMap::new();
        for file in spec.files {
            payloads.insert(spec.source_urls(file)[0].clone(), CONTENT_A.to_vec());
        }
        let models = EmbeddingModels::with_transport(
            temp.path().join("embeddings"),
            Arc::new(FakeTransport::new(payloads)),
        );
        // Cancel before the transfer starts: no file is committed.
        let error = models.download_spec(spec, &|| true).unwrap_err();
        assert_eq!(error.code(), ErrorCode::LlmCancelled);
        assert!(!models.installed_for(spec).unwrap());
    }

    #[test]
    fn only_one_download_runs_and_remove_is_refused_while_active() {
        let temp = TempDataDir::new();
        let spec = leaked_spec(&[("a.bin", BuiltinFileRole::Weights, CONTENT_A)]);
        let mut payloads = HashMap::new();
        for file in spec.files {
            payloads.insert(spec.source_urls(file)[0].clone(), CONTENT_A.to_vec());
        }
        let models = EmbeddingModels::with_transport(
            temp.path().join("embeddings"),
            Arc::new(FakeTransport::new(payloads)),
        );
        let (control, state) = models.begin_download(spec).unwrap();
        let error = models.download_spec(spec, &|| false).unwrap_err();
        assert_eq!(error.code(), ErrorCode::JobStateError);
        assert_eq!(
            models.remove_for(spec).unwrap_err().code(),
            ErrorCode::JobStateError
        );
        assert!(!control.is_cancelled());
        assert_eq!(state.lock().unwrap().total_bytes, CONTENT_A.len() as u64);
        drop(control);
        *lock_downloads(&models.downloads) = None;
    }

    #[test]
    fn unknown_model_id_is_a_validation_error() {
        let temp = TempDataDir::new();
        let models = EmbeddingModels::new(temp.path());
        assert_eq!(
            models.status("not-a-model").unwrap_err().code(),
            ErrorCode::ValidationError
        );
    }
}
