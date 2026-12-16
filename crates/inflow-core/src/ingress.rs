//! Local authenticated desktop ingress (`IFW1` binary framing over `127.0.0.1`).
//!
//! Keeps `IwCore` single-writer inside the running desktop process while
//! allowing concurrent OS context-menu invocations and `inflow native-host`
//! browser bridge processes to forward captures in milliseconds with zero
//! Base64 bloat on images and without triggering Windows Firewall dialogs or
//! opening the local port to arbitrary browser Fetch/XHR requests.

use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use inflow_domain::limits;
pub use inflow_domain::limits::{MAX_CONTEXT_MENU_BATCH, MAX_IMAGE_INPUT_BYTES};
use inflow_domain::{IwError, Result};
use inflow_storage::paths::resolve_data_dir;
use ring::hmac::{self, HMAC_SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::dto::{CaptureImageMeta, CaptureImageUrlInput, CaptureTextInput, CaptureUrlInput};

/// Four-byte non-HTTP magic prefix on every `IFW1` frame.
pub const INGRESS_MAGIC: [u8; 4] = *b"IFW1";
/// Discovery file schema version.
pub const INGRESS_PROTOCOL_VERSION: u32 = 1;
/// Length in bytes of the per-session random authentication token.
pub const INGRESS_TOKEN_LEN: usize = 32;
/// Fixed header size: magic (4) + token (32) + json_len (4) + bin_len (4).
pub const INGRESS_HEADER_LEN: usize = 4 + INGRESS_TOKEN_LEN + 4 + 4;
/// Discovery file name below `<data_dir>/tmp`.
pub const INGRESS_FILE_NAME: &str = "desktop-ingress.json";

const MAX_CONCURRENT_CONNECTIONS: usize = 16;
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// Endpoint discovery record persisted under `<data_dir>/tmp/desktop-ingress.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngressEndpoint {
    pub version: u32,
    pub pid: u32,
    pub port: u16,
    pub token_hex: String,
    pub data_dir_hash: String,
}

/// JSON envelope carried by an `IFW1` ingress request frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IngressRequest {
    Ping,
    ShowMain {
        #[serde(rename = "itemId", default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
    },
    CapturePaths {
        paths: Vec<String>,
        #[serde(rename = "sourceApp")]
        source_app: String,
    },
    CaptureText {
        input: CaptureTextInput,
    },
    CaptureUrl {
        input: CaptureUrlInput,
    },
    CaptureImage {
        meta: CaptureImageMeta,
    },
    CaptureImageUrl {
        input: CaptureImageUrlInput,
    },
}

/// JSON envelope carried by an `IFW1` ingress response frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IngressResponse {
    Pong {
        version: String,
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        pid: u32,
    },
    Ok {
        message: String,
        #[serde(rename = "itemId", default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        #[serde(default)]
        deduplicated: bool,
        #[serde(default)]
        count: u32,
    },
    Err {
        code: String,
        message: String,
    },
}

/// Resolve the active data directory without opening SQLite or acquiring locks.
pub fn resolve_ingress_data_dir(explicit: Option<&Path>) -> Result<PathBuf> {
    resolve_data_dir(explicit).map(|resolved| resolved.path().to_path_buf())
}

/// Path to `<data_dir>/tmp/desktop-ingress.json`.
#[must_use]
pub fn ingress_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tmp").join(INGRESS_FILE_NAME)
}

/// Deterministic 16-hex-character identifier for a data directory path.
#[must_use]
pub fn data_dir_hash(data_dir: &Path) -> String {
    let normalized = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut text = normalized.to_string_lossy().into_owned();
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{unc}");
    } else if let Some(stripped) = text.strip_prefix(r"\\?\") {
        text = stripped.to_owned();
    }
    #[cfg(windows)]
    let canonical_text = text.replace('/', "\\").to_ascii_lowercase();
    #[cfg(not(windows))]
    let canonical_text = text;

    let digest = Sha256::digest(canonical_text.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Running authenticated loopback ingress server inside the desktop process.
pub struct IngressServer {
    addr: SocketAddr,
    endpoint_path: PathBuf,
    endpoint: IngressEndpoint,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl IngressServer {
    /// Bind `127.0.0.1:0`, persist `<data_dir>/tmp/desktop-ingress.json`, and
    /// spawn the listener thread.
    pub fn bind<F>(data_dir: &Path, handler: F) -> Result<Self>
    where
        F: Fn(IngressRequest, Vec<u8>) -> IngressResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| {
            IwError::internal(format!("failed to bind desktop ingress: {error}"))
        })?;
        let addr = listener.local_addr().map_err(|error| {
            IwError::internal(format!("failed to read desktop ingress address: {error}"))
        })?;

        let mut token = [0u8; INGRESS_TOKEN_LEN];
        SystemRandom::new()
            .fill(&mut token)
            .map_err(|_| IwError::internal("failed to generate desktop ingress token"))?;

        let endpoint_path = ingress_file_path(data_dir);
        let endpoint = IngressEndpoint {
            version: INGRESS_PROTOCOL_VERSION,
            pid: std::process::id(),
            port: addr.port(),
            token_hex: hex_encode(&token),
            data_dir_hash: data_dir_hash(data_dir),
        };
        write_endpoint_atomic(&endpoint_path, &endpoint)?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_thread = Arc::clone(&shutdown);
        let active_connections = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(handler);

        let join = thread::Builder::new()
            .name("iw-capture-ingress".to_owned())
            .spawn(move || {
                for stream_result in listener.incoming() {
                    if shutdown_thread.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = stream_result else {
                        continue;
                    };
                    if active_connections.load(Ordering::Acquire) >= MAX_CONCURRENT_CONNECTIONS {
                        let _ = stream.shutdown(Shutdown::Both);
                        continue;
                    }
                    let guard_counter = Arc::clone(&active_connections);
                    let handler = Arc::clone(&handler);
                    guard_counter.fetch_add(1, Ordering::AcqRel);
                    let spawn_res = thread::Builder::new()
                        .name("iw-ingress-conn".to_owned())
                        .spawn(move || {
                            let _guard = ConnectionCounterGuard(guard_counter);
                            handle_connection(stream, &token, handler.as_ref());
                        });
                    if spawn_res.is_err() {
                        active_connections.fetch_sub(1, Ordering::AcqRel);
                    }
                }
            })
            .map_err(|error| {
                let _ = remove_own_endpoint_file(&endpoint_path, &endpoint);
                IwError::internal(format!("failed to spawn desktop ingress thread: {error}"))
            })?;

        Ok(Self {
            addr,
            endpoint_path,
            endpoint,
            shutdown,
            join: Some(join),
        })
    }

    /// Loopback TCP port bound by this server.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Stop accepting new frames, wake the accept loop, and remove the discovery file.
    pub fn shutdown(&mut self) {
        if !self.shutdown.swap(true, Ordering::AcqRel) {
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        let _ = remove_own_endpoint_file(&self.endpoint_path, &self.endpoint);
    }
}

impl Drop for IngressServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ConnectionCounterGuard(Arc<AtomicUsize>);

impl Drop for ConnectionCounterGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn handle_connection(
    mut stream: TcpStream,
    expected_token: &[u8; INGRESS_TOKEN_LEN],
    handler: &(dyn Fn(IngressRequest, Vec<u8>) -> IngressResponse + Send + Sync),
) {
    let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));

    let (json_bytes, bin_bytes) = match read_frame(&mut stream, expected_token) {
        Ok(parts) => parts,
        Err(FrameReadError::AuthOrProtocol) => {
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        Err(FrameReadError::BadRequest(message)) => {
            let response = IngressResponse::Err {
                code: "validation_error".to_owned(),
                message,
            };
            if let Ok(resp_json) = serde_json::to_vec(&response) {
                let _ = write_frame(&mut stream, expected_token, &resp_json, &[]);
            }
            return;
        }
    };

    let response = match serde_json::from_slice::<IngressRequest>(&json_bytes) {
        Ok(request) => handler(request, bin_bytes),
        Err(error) => IngressResponse::Err {
            code: "validation_error".to_owned(),
            message: format!("invalid ingress request json: {error}"),
        },
    };
    if let Ok(resp_json) = serde_json::to_vec(&response) {
        let _ = write_frame(&mut stream, expected_token, &resp_json, &[]);
    }
}

/// Probe and send one request to a running desktop ingress if available.
///
/// Returns `None` when the discovery file is missing/stale/mismatched or the
/// loopback port is unreachable, so callers can safely fall back to offline
/// startup or direct core execution.
pub fn try_send(
    data_dir: &Path,
    request: &IngressRequest,
    bin: &[u8],
    timeout: Duration,
) -> Option<Result<IngressResponse>> {
    let endpoint_path = ingress_file_path(data_dir);
    let raw = fs::read_to_string(&endpoint_path).ok()?;
    let endpoint = serde_json::from_str::<IngressEndpoint>(&raw).ok()?;
    if endpoint.version != INGRESS_PROTOCOL_VERSION {
        return None;
    }
    if endpoint.data_dir_hash != data_dir_hash(data_dir) {
        return None;
    }
    let token = decode_token_hex(&endpoint.token_hex)?;
    let addr = SocketAddr::from(([127, 0, 0, 1], endpoint.port));
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT.min(timeout)).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let json_bytes = match serde_json::to_vec(request) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Some(Err(IwError::internal(format!(
                "failed to serialize ingress request: {error}"
            ))));
        }
    };
    if let Err(error) = write_frame(&mut stream, &token, &json_bytes, bin) {
        return Some(Err(error));
    }
    let (resp_json, _) = match read_frame(&mut stream, &token) {
        Ok(parts) => parts,
        Err(FrameReadError::AuthOrProtocol) => return None,
        Err(FrameReadError::BadRequest(msg)) => {
            return Some(Err(IwError::internal(msg)));
        }
    };
    match serde_json::from_slice::<IngressResponse>(&resp_json) {
        Ok(response) => Some(Ok(response)),
        Err(error) => Some(Err(IwError::internal(format!(
            "failed to decode ingress response: {error}"
        )))),
    }
}

enum FrameReadError {
    AuthOrProtocol,
    BadRequest(String),
}

fn write_frame(
    writer: &mut impl Write,
    token: &[u8; INGRESS_TOKEN_LEN],
    json_bytes: &[u8],
    bin_bytes: &[u8],
) -> Result<()> {
    let total = json_bytes.len().saturating_add(bin_bytes.len());
    if total > limits::MAX_INGRESS_FRAME_BYTES {
        return Err(IwError::validation(
            "frame",
            "ingress payload exceeds maximum frame size",
        ));
    }
    let json_len = u32::try_from(json_bytes.len())
        .map_err(|_| IwError::validation("frame", "ingress json header too large"))?;
    let bin_len = u32::try_from(bin_bytes.len())
        .map_err(|_| IwError::validation("frame", "ingress binary payload too large"))?;

    let mut header = [0u8; INGRESS_HEADER_LEN];
    header[..4].copy_from_slice(&INGRESS_MAGIC);
    header[4..4 + INGRESS_TOKEN_LEN].copy_from_slice(token);
    header[36..40].copy_from_slice(&json_len.to_le_bytes());
    header[40..44].copy_from_slice(&bin_len.to_le_bytes());

    writer
        .write_all(&header)
        .and_then(|()| writer.write_all(json_bytes))
        .and_then(|()| writer.write_all(bin_bytes))
        .and_then(|()| writer.flush())
        .map_err(|error| IwError::internal(format!("failed writing ingress frame: {error}")))
}

fn read_frame(
    reader: &mut impl Read,
    expected_token: &[u8; INGRESS_TOKEN_LEN],
) -> std::result::Result<(Vec<u8>, Vec<u8>), FrameReadError> {
    let mut header = [0u8; INGRESS_HEADER_LEN];
    if reader.read_exact(&mut header).is_err() {
        return Err(FrameReadError::AuthOrProtocol);
    }
    if header[..4] != INGRESS_MAGIC {
        return Err(FrameReadError::AuthOrProtocol);
    }
    if !tokens_match(&header[4..4 + INGRESS_TOKEN_LEN], expected_token) {
        return Err(FrameReadError::AuthOrProtocol);
    }
    let json_len = u32::from_le_bytes([header[36], header[37], header[38], header[39]]) as usize;
    let bin_len = u32::from_le_bytes([header[40], header[41], header[42], header[43]]) as usize;
    if json_len == 0 || json_len.saturating_add(bin_len) > limits::MAX_INGRESS_FRAME_BYTES {
        return Err(FrameReadError::BadRequest(
            "ingress frame size out of bounds".to_owned(),
        ));
    }

    let mut json_buf = vec![0u8; json_len];
    if reader.read_exact(&mut json_buf).is_err() {
        return Err(FrameReadError::AuthOrProtocol);
    }
    let mut bin_buf = vec![0u8; bin_len];
    if bin_len > 0 && reader.read_exact(&mut bin_buf).is_err() {
        return Err(FrameReadError::AuthOrProtocol);
    }
    Ok((json_buf, bin_buf))
}

fn tokens_match(presented: &[u8], expected: &[u8; INGRESS_TOKEN_LEN]) -> bool {
    if presented.len() != INGRESS_TOKEN_LEN {
        return false;
    }
    let expected_key = hmac::Key::new(HMAC_SHA256, expected);
    let presented_key = hmac::Key::new(HMAC_SHA256, presented);
    let presented_tag = hmac::sign(&presented_key, &INGRESS_MAGIC);
    hmac::verify(&expected_key, &INGRESS_MAGIC, presented_tag.as_ref()).is_ok()
}

fn write_endpoint_atomic(path: &Path, endpoint: &IngressEndpoint) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            IwError::internal(format!("failed creating ingress directory: {error}"))
        })?;
    }
    let payload = serde_json::to_string_pretty(endpoint).map_err(|error| {
        IwError::internal(format!("failed serializing ingress endpoint: {error}"))
    })?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    write_restricted_file(&temp, payload.as_bytes())?;
    if let Err(rename_err) = fs::rename(&temp, path) {
        if path.exists() {
            let _ = fs::remove_file(path);
            if let Err(retry_err) = fs::rename(&temp, path) {
                let _ = fs::remove_file(&temp);
                return Err(IwError::internal(format!(
                    "failed saving ingress endpoint: {retry_err}"
                )));
            }
        } else {
            let _ = fs::remove_file(&temp);
            return Err(IwError::internal(format!(
                "failed saving ingress endpoint: {rename_err}"
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn write_restricted_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| IwError::internal(format!("failed opening ingress endpoint: {error}")))?;
    file.write_all(bytes)
        .map_err(|error| IwError::internal(format!("failed writing ingress endpoint: {error}")))
}

#[cfg(not(unix))]
fn write_restricted_file(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::write(path, bytes)
        .map_err(|error| IwError::internal(format!("failed writing ingress endpoint: {error}")))
}

fn remove_own_endpoint_file(path: &Path, expected: &IngressEndpoint) -> std::io::Result<()> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Ok(());
    };
    let Ok(current) = serde_json::from_str::<IngressEndpoint>(&raw) else {
        return Ok(());
    };
    if current.pid == expected.pid
        && current.port == expected.port
        && current.token_hex == expected.token_hex
    {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn decode_token_hex(raw: &str) -> Option<[u8; INGRESS_TOKEN_LEN]> {
    if raw.len() != INGRESS_TOKEN_LEN * 2 {
        return None;
    }
    let (chunks, remainder) = raw.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let mut out = [0u8; INGRESS_TOKEN_LEN];
    for (idx, chunk) in chunks.iter().enumerate() {
        let pair = std::str::from_utf8(chunk).ok()?;
        out[idx] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

/// Short-lived OS file lock serializing concurrent cold starts so multi-select
/// context-menu launches forward cleanly instead of racing on `jobs.worker.lock`.
///
/// Uses a zero-byte lock file in the per-user temp directory (with fallback to
/// writable test/parent roots when the OS temp dir is restricted by a sandbox)
/// keyed by `data_dir_hash`, leaving `<data_dir>` creation strictly to `prepare_data_dir`.
pub struct StartupLock {
    _file: fs::File,
}

fn startup_lock_candidates(data_dir: &Path, hash: &str) -> Vec<PathBuf> {
    let filename = format!("inflow-desktop-init-{hash}.lock");
    let mut dirs = vec![std::env::temp_dir()];
    if let Some(test_tmp) = std::env::var_os("INFOWORLD_TEST_TEMP") {
        dirs.push(PathBuf::from(test_tmp));
    }
    if let Some(cargo_tmp) = std::env::var_os("CARGO_TARGET_TMPDIR") {
        dirs.push(PathBuf::from(cargo_tmp));
    }
    if let Some(parent) = data_dir.parent().filter(|parent| parent.is_dir()) {
        dirs.push(parent.to_path_buf());
    }
    dirs.into_iter().map(|dir| dir.join(&filename)).collect()
}

impl StartupLock {
    /// Acquire the startup coordination lock for `data_dir`, waiting up to `timeout`.
    pub fn acquire(data_dir: &Path, timeout: Duration) -> Option<Self> {
        let hash = data_dir_hash(data_dir);
        let candidates = startup_lock_candidates(data_dir, &hash);
        let deadline = Instant::now() + timeout;

        for lock_path in candidates {
            match try_acquire_lock_at(&lock_path, deadline) {
                LockAttempt::Acquired(lock) => return Some(lock),
                LockAttempt::TimedOut => return None,
                LockAttempt::UnusableDir => continue,
            }
        }
        None
    }
}

enum LockAttempt {
    Acquired(StartupLock),
    TimedOut,
    UnusableDir,
}

fn try_acquire_lock_at(lock_path: &Path, deadline: Instant) -> LockAttempt {
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;

        loop {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(lock_path)
            {
                Ok(file) => return LockAttempt::Acquired(StartupLock { _file: file }),
                Err(error) if matches!(error.raw_os_error(), Some(32 | 33)) => {
                    if Instant::now() >= deadline {
                        return LockAttempt::TimedOut;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return LockAttempt::UnusableDir,
            }
        }
    }
    #[cfg(unix)]
    {
        use std::fs::OpenOptions;
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;

        let Ok(file) = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path)
        else {
            return LockAttempt::UnusableDir;
        };
        loop {
            // SAFETY: `file.as_raw_fd()` is an open descriptor owned by `file`.
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                return LockAttempt::Acquired(StartupLock { _file: file });
            }
            if Instant::now() >= deadline {
                return LockAttempt::TimedOut;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (lock_path, deadline);
        LockAttempt::UnusableDir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_testkit::TempDataDir;

    #[test]
    fn ingress_roundtrips_binary_image_and_rejects_http_and_bad_tokens() {
        let dir = TempDataDir::new();
        let data_dir = dir.path();

        let mut server = IngressServer::bind(data_dir, |req, bin| match req {
            IngressRequest::Ping => IngressResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                protocol_version: INGRESS_PROTOCOL_VERSION,
                pid: std::process::id(),
            },
            IngressRequest::CaptureImage { meta } => IngressResponse::Ok {
                message: format!("got {} bytes for {:?}", bin.len(), meta.file_name),
                item_id: Some("item-123".to_owned()),
                deduplicated: false,
                count: 1,
            },
            _ => IngressResponse::Err {
                code: "unsupported".to_owned(),
                message: "unexpected".to_owned(),
            },
        })
        .expect("bind ingress");

        let ping = try_send(data_dir, &IngressRequest::Ping, &[], Duration::from_secs(2))
            .expect("ingress available")
            .expect("ping ok");
        assert!(matches!(ping, IngressResponse::Pong { .. }));

        let img_resp = try_send(
            data_dir,
            &IngressRequest::CaptureImage {
                meta: CaptureImageMeta {
                    file_name: Some("pic.png".to_owned()),
                    ..CaptureImageMeta::default()
                },
            },
            &[1, 2, 3, 4],
            Duration::from_secs(2),
        )
        .expect("ingress available")
        .expect("image ok");
        assert_eq!(
            img_resp,
            IngressResponse::Ok {
                message: "got 4 bytes for Some(\"pic.png\")".to_owned(),
                item_id: Some("item-123".to_owned()),
                deduplicated: false,
                count: 1,
            }
        );

        // HTTP request gets dropped immediately on magic check.
        let mut http_stream = TcpStream::connect(("127.0.0.1", server.port())).expect("connect");
        http_stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("timeout");
        http_stream
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("write http");
        let mut buf = [0u8; 64];
        let n = http_stream.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "HTTP traffic must never receive a response");

        // Wrong token gets dropped immediately.
        let mut bad_token_stream =
            TcpStream::connect(("127.0.0.1", server.port())).expect("connect");
        bad_token_stream
            .set_read_timeout(Some(Duration::from_secs(1)))
            .expect("timeout");
        let bad_token = [0xAAu8; INGRESS_TOKEN_LEN];
        write_frame(
            &mut bad_token_stream,
            &bad_token,
            br#"{"kind":"ping"}"#,
            &[],
        )
        .expect("send bad token");
        let n = bad_token_stream.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "wrong token must be closed silently");

        // Mismatched dataDirHash is ignored.
        let other = TempDataDir::new();
        assert!(try_send(
            other.path(),
            &IngressRequest::Ping,
            &[],
            Duration::from_secs(1),
        )
        .is_none());

        server.shutdown();
        assert!(!ingress_file_path(data_dir).exists());
        assert!(try_send(data_dir, &IngressRequest::Ping, &[], Duration::from_secs(1),).is_none());
    }

    #[test]
    fn startup_lock_acquires_and_releases_cleanly() {
        let dir = TempDataDir::new();
        let lock = StartupLock::acquire(dir.path(), Duration::from_secs(2));
        assert!(lock.is_some());
        drop(lock);
        let lock2 = StartupLock::acquire(dir.path(), Duration::from_secs(2));
        assert!(lock2.is_some());
    }
}
