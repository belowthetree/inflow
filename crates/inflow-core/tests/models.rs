//! whisper.cpp model acquisition regression tests over temporary directories.
//!
//! Downloads are exercised against a local loopback HTTP server with the real
//! `reqwest` transport, so byte ranges, streaming, cancellation, resume,
//! verification failures and atomic renames are all real; no test opens an
//! external connection. Import and user-specified paths use temporary files
//! only. The real user data directory and real whisper models are never touched.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use inflow_core::dto::{CaptureFileInput, ParsingSettings};
use inflow_core::models::{
    sha1_hex, ReqwestWhisperTransport, WhisperDownloadTransport, WhisperFetch, WhisperModelCatalog,
    WhisperModelProfile, WhisperModels,
};
use inflow_core::{ErrorCode, IwCore};
use inflow_testkit::TempDataDir;

const GGML: &[u8] = b"ggml";
const IO_CHUNK: usize = 16 * 1024;

// ---------------------------------------------------------------------------
// Loopback HTTP server
// ---------------------------------------------------------------------------

/// One parsed request handed to a test handler.
struct LoopbackRequest {
    index: usize,
    range_start: Option<u64>,
}

/// One response a test handler writes back.
struct LoopbackResponse {
    status: u16,
    content_range: Option<(u64, u64, u64)>,
    /// Explicit `Content-Length` (defaults to the actual body length).
    declared_length: Option<u64>,
    body: Vec<u8>,
    delay: Duration,
}

impl LoopbackResponse {
    fn full(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            content_range: None,
            declared_length: None,
            body,
            delay: Duration::ZERO,
        }
    }

    fn slice(full: &[u8], start: usize) -> Self {
        let body = full.get(start..).unwrap_or_default().to_vec();
        let total = full.len() as u64;
        let content_range = (start > 0).then(|| {
            let start = start as u64;
            (start, total.saturating_sub(1), total)
        });
        Self {
            status: if start > 0 { 206 } else { 200 },
            content_range,
            declared_length: None,
            body,
            delay: Duration::ZERO,
        }
    }

    fn slow(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

struct ServerState {
    handler: Box<dyn Fn(&LoopbackRequest) -> LoopbackResponse + Send + Sync>,
    requests: Arc<Mutex<Vec<Option<u64>>>>,
}

struct TestServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<Option<u64>>>>,
    handle: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&LoopbackRequest) -> LoopbackResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the loopback server");
        listener
            .set_nonblocking(true)
            .expect("use a nonblocking loopback listener");
        let port = listener
            .local_addr()
            .expect("read the loopback address")
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(ServerState {
            handler: Box::new(handler),
            requests: Arc::clone(&requests),
        });
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => serve_connection(stream, &state),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            requests,
            handle: Some(handle),
        }
    }

    fn url(&self, file_name: &str) -> String {
        format!("{}/{file_name}", self.base_url)
    }

    fn request_count(&self) -> usize {
        lock(&self.requests).len()
    }

    fn ranges(&self) -> Vec<Option<u64>> {
        lock(&self.requests).clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn serve_connection(stream: TcpStream, state: &ServerState) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(read_side) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_side);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || !request_line.starts_with("GET ") {
        return;
    }
    let mut range = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return,
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        let lowered = line.to_ascii_lowercase();
        if let Some(value) = lowered.strip_prefix("range:") {
            range = parse_range_start(value);
        }
    }
    let index = {
        let mut requests = lock(&state.requests);
        requests.push(range);
        requests.len() - 1
    };
    let response = (state.handler)(&LoopbackRequest {
        index,
        range_start: range,
    });
    write_response(stream, &response);
}

fn parse_range_start(value: &str) -> Option<u64> {
    let rest = value.trim().strip_prefix("bytes=")?;
    rest.split('-').next()?.trim().parse().ok()
}

fn write_response(mut stream: TcpStream, response: &LoopbackResponse) {
    let mut head = format!("HTTP/1.1 {} OK\r\n", response.status);
    head.push_str("Connection: close\r\nAccept-Ranges: bytes\r\n");
    if let Some((start, end, total)) = response.content_range {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{total}\r\n"));
    }
    let length = response
        .declared_length
        .unwrap_or(response.body.len() as u64);
    head.push_str(&format!("Content-Length: {length}\r\n\r\n"));
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    for piece in response.body.chunks(IO_CHUNK) {
        if stream.write_all(piece).is_err() {
            return;
        }
        if !response.delay.is_zero() {
            thread::sleep(response.delay);
        }
    }
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn payload(len: usize, salt: u8) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(len);
    bytes.extend_from_slice(GGML);
    for index in 0..len.saturating_sub(GGML.len()) {
        bytes.push((index as u8).wrapping_mul(31).wrapping_add(salt));
    }
    bytes
}

fn profile_for(id: &str, bytes: &[u8], url: String) -> WhisperModelProfile {
    WhisperModelProfile::new(id, "loopback test", sha1_hex(bytes), bytes.len() as u64).with_url(url)
}

fn service_for(directory: &TempDataDir, profiles: Vec<WhisperModelProfile>) -> Arc<WhisperModels> {
    Arc::new(WhisperModels::with_catalog(
        directory.join("models").join("whisper"),
        WhisperModelCatalog::from_profiles(profiles),
        Arc::new(ReqwestWhisperTransport),
    ))
}

fn part_path(models: &WhisperModels, profile: &WhisperModelProfile) -> PathBuf {
    models.root().join(format!(".{}.part", profile.file_name))
}

fn final_path(models: &WhisperModels, profile: &WhisperModelProfile) -> PathBuf {
    models.root().join(&profile.file_name)
}

fn directory_entries(directory: &Path) -> Vec<String> {
    match std::fs::read_dir(directory) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if check() {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    check()
}

fn reason(error: &inflow_core::IwError) -> &str {
    error
        .details()
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

fn open_core(directory: &TempDataDir) -> IwCore {
    IwCore::open(Some(directory.path())).expect("open the embedded core")
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

#[test]
fn download_verifies_sha1_and_commits_atomically() {
    let model = payload(320 * 1024, 1);
    let server_payload = model.clone();
    let server = TestServer::start(move |_request| {
        LoopbackResponse::full(server_payload.clone()).slow(Duration::from_millis(4))
    });
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-normal",
        &model,
        server.url("ggml-loopback-normal.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    let final_file = final_path(&models, &profile);
    let part_file = part_path(&models, &profile);
    let progress = Arc::new(AtomicU64::new(0));

    let worker = {
        let models = Arc::clone(&models);
        let profile_id = profile.id.clone();
        let progress = Arc::clone(&progress);
        thread::spawn(move || {
            models.download(&profile_id, &|| false, &mut |downloaded, _total| {
                progress.store(downloaded, Ordering::SeqCst);
            })
        })
    };
    assert!(
        wait_until(Duration::from_secs(10), || progress.load(Ordering::SeqCst)
            > 0),
        "the download must start delivering bytes"
    );
    assert!(
        !final_file.exists(),
        "the final model file must not appear before verification"
    );
    assert!(
        part_file.is_file(),
        "the in-flight download writes a .part file"
    );

    let info = worker
        .join()
        .expect("join the download")
        .expect("download the model");
    assert_eq!(info.name, profile.file_name);
    assert_eq!(info.size_bytes, model.len() as u64);
    assert_eq!(
        std::fs::read(&final_file).expect("read the installed model"),
        model
    );
    assert!(!part_file.exists(), "the .part file is renamed away");
    assert_eq!(
        directory_entries(models.root()),
        vec![profile.file_name.clone()],
        "only the verified model remains"
    );
    assert_eq!(
        server.ranges(),
        vec![None],
        "a fresh download sends no Range"
    );
    assert_eq!(progress.load(Ordering::SeqCst), model.len() as u64);

    // A second explicit download is idempotent: no second network request.
    let second = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect("idempotent download");
    assert_eq!(second, info);
    assert_eq!(
        server.request_count(),
        1,
        "an installed model is not re-fetched"
    );
}

#[test]
fn cancelled_download_keeps_the_part_and_resumes_with_a_range() {
    let model = payload(1024 * 1024, 2);
    let server_payload = model.clone();
    let server = TestServer::start(move |request| match request.range_start {
        Some(start) => {
            LoopbackResponse::slice(&server_payload, usize::try_from(start).unwrap_or(0))
                .slow(Duration::from_millis(8))
        }
        None => LoopbackResponse::full(server_payload.clone()).slow(Duration::from_millis(8)),
    });
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-resume",
        &model,
        server.url("ggml-loopback-resume.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    let final_file = final_path(&models, &profile);
    let part_file = part_path(&models, &profile);
    let progress = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));

    let worker = {
        let models = Arc::clone(&models);
        let progress = Arc::clone(&progress);
        let cancel = Arc::clone(&cancel);
        let profile_id = profile.id.clone();
        thread::spawn(move || {
            models.download(&profile_id, &|| cancel.load(Ordering::SeqCst), &mut {
                |downloaded, _total| progress.store(downloaded, Ordering::SeqCst)
            })
        })
    };
    assert!(
        wait_until(Duration::from_secs(10), || {
            progress.load(Ordering::SeqCst) >= 128 * 1024
        }),
        "the download must make progress before cancellation"
    );
    cancel.store(true, Ordering::SeqCst);
    let error = worker
        .join()
        .expect("join the cancelled download")
        .expect_err("cancellation must surface");
    assert_eq!(error.code(), ErrorCode::LlmCancelled);
    assert!(!final_file.exists());
    let partial_len = std::fs::metadata(&part_file)
        .expect("the cancelled download keeps the .part file")
        .len();
    assert!(partial_len > 0);
    assert!(partial_len < model.len() as u64);

    let resumed = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect("resume the download");
    assert_eq!(resumed.name, profile.file_name);
    assert_eq!(
        std::fs::read(&final_file).expect("read the resumed model"),
        model
    );
    assert!(!part_file.exists());
    let ranges = server.ranges();
    assert_eq!(ranges.len(), 2, "the resume opened a second request");
    assert_eq!(ranges[0], None);
    assert_eq!(
        ranges[1],
        Some(partial_len),
        "the resumed request must ask for the retained bytes"
    );
}

#[test]
fn server_ignoring_range_restarts_from_zero_safely() {
    let model = payload(384 * 1024, 3);
    let server_payload = model.clone();
    let server = TestServer::start(move |_request| {
        LoopbackResponse::full(server_payload.clone()).slow(Duration::from_millis(8))
    });
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-norange",
        &model,
        server.url("ggml-loopback-norange.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    let final_file = final_path(&models, &profile);
    let part_file = part_path(&models, &profile);
    let progress = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));

    let worker = {
        let models = Arc::clone(&models);
        let progress = Arc::clone(&progress);
        let cancel = Arc::clone(&cancel);
        let profile_id = profile.id.clone();
        thread::spawn(move || {
            models.download(&profile_id, &|| cancel.load(Ordering::SeqCst), &mut {
                |downloaded, _total| progress.store(downloaded, Ordering::SeqCst)
            })
        })
    };
    assert!(wait_until(Duration::from_secs(10), || {
        progress.load(Ordering::SeqCst) >= 64 * 1024
    }));
    cancel.store(true, Ordering::SeqCst);
    worker
        .join()
        .expect("join the cancelled download")
        .expect_err("cancellation must surface");
    let partial_len = std::fs::metadata(&part_file)
        .expect("the cancelled download keeps a part")
        .len();

    let resumed = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect("resume against a server without Range support");
    assert_eq!(resumed.size_bytes, model.len() as u64);
    assert_eq!(
        std::fs::read(&final_file).expect("read the restarted model"),
        model,
        "a 200 response must truncate the partial file and download again"
    );
    assert!(!part_file.exists());
    let ranges = server.ranges();
    assert_eq!(ranges.len(), 2);
    assert_eq!(
        ranges[1],
        Some(partial_len),
        "the client still offers the retained bytes before the safe restart"
    );
}

#[test]
fn truncated_transfer_keeps_the_part_and_a_retry_finishes() {
    let model = payload(256 * 1024, 4);
    let server_payload = model.clone();
    let truncate = Arc::new(AtomicBool::new(true));
    let handler_truncate = Arc::clone(&truncate);
    let server = TestServer::start(move |request| {
        let start = usize::try_from(request.range_start.unwrap_or(0)).unwrap_or(0);
        let remaining = server_payload.get(start..).unwrap_or_default();
        if handler_truncate.load(Ordering::SeqCst) {
            // Announce the remaining length but send only the first half (the
            // first request) or nothing (the internal retry): every attempt is
            // truncated, so the call fails with the readable prefix retained.
            let body = if request.index == 0 {
                remaining[..remaining.len() / 2].to_vec()
            } else {
                Vec::new()
            };
            return LoopbackResponse {
                status: if start > 0 { 206 } else { 200 },
                content_range: (start > 0).then(|| {
                    let start = start as u64;
                    (
                        start,
                        server_payload.len() as u64 - 1,
                        server_payload.len() as u64,
                    )
                }),
                declared_length: Some(remaining.len() as u64),
                body,
                delay: Duration::from_millis(2),
            };
        }
        if start > 0 {
            LoopbackResponse::slice(&server_payload, start)
        } else {
            LoopbackResponse::full(server_payload.clone())
        }
    });
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-truncated",
        &model,
        server.url("ggml-loopback-truncated.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    let part_file = part_path(&models, &profile);
    let final_file = final_path(&models, &profile);

    let error = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect_err("a truncated body is an error");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert!(
        part_file.is_file(),
        "the readable prefix is kept for resume"
    );
    assert!(!final_file.exists());
    let partial_len = std::fs::metadata(&part_file)
        .expect("the retained prefix")
        .len();
    assert!(partial_len > 0);

    truncate.store(false, Ordering::SeqCst);
    let resumed = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect("finish the interrupted download");
    assert_eq!(resumed.size_bytes, model.len() as u64);
    assert_eq!(
        std::fs::read(&final_file).expect("read the finished model"),
        model
    );
    assert!(!part_file.exists());
    assert_eq!(
        server.ranges().last().copied(),
        Some(Some(partial_len)),
        "the retry resumes at the retained prefix"
    );
}

#[test]
fn sha1_mismatch_is_not_committed_and_cleans_the_temp_file() {
    let expected = payload(128 * 1024, 5);
    let mut served = expected.clone();
    // Keep the length and the ggml magic, change the payload: only the SHA1 can
    // catch this.
    if let Some(byte) = served.last_mut() {
        *byte = byte.wrapping_add(1);
    }
    let server = TestServer::start(move |_request| LoopbackResponse::full(served.clone()));
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-badsha",
        &expected,
        server.url("ggml-loopback-badsha.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);

    let error = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect_err("a checksum mismatch must fail");
    assert_eq!(error.code(), ErrorCode::ModelHttpError);
    assert_eq!(reason(&error), "sha1_mismatch");
    assert!(!final_path(&models, &profile).exists());
    assert!(!part_path(&models, &profile).exists());
    assert!(directory_entries(models.root()).is_empty());

    // The error must never leak the model directory or file path.
    let rendered = format!("{error:?} {}", error.message());
    assert!(!rendered.contains(directory.path().to_string_lossy().as_ref()));
}

#[test]
fn oversize_downloads_are_rejected_before_committing_bytes() {
    let expected = payload(1024, 6);
    let served = payload(64 * 1024, 6);
    let server = TestServer::start(move |_request| LoopbackResponse::full(served.clone()));
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-oversize",
        &expected,
        server.url("ggml-loopback-oversize.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    let error = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect_err("an oversized model must be refused");
    assert_eq!(error.code(), ErrorCode::InputTooLarge);
    assert!(!final_path(&models, &profile).exists());
    assert!(!part_path(&models, &profile).exists());
}

#[test]
fn inconsistent_content_range_restarts_from_zero() {
    let model = payload(128 * 1024, 21);
    let server_payload = model.clone();
    let server = TestServer::start(move |request| {
        if request.index == 0 {
            let start = usize::try_from(request.range_start.unwrap_or(0)).unwrap_or(0);
            return LoopbackResponse {
                status: 206,
                // A range that does not start at the requested offset.
                content_range: Some((
                    0,
                    server_payload.len() as u64 - 1,
                    server_payload.len() as u64,
                )),
                declared_length: None,
                body: server_payload.get(start..).unwrap_or_default().to_vec(),
                delay: Duration::ZERO,
            };
        }
        LoopbackResponse::full(server_payload.clone())
    });
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-badrange",
        &model,
        server.url("ggml-loopback-badrange.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    std::fs::create_dir_all(models.root()).expect("create the model directory");
    let partial_len = 32 * 1024;
    std::fs::write(part_path(&models, &profile), &model[..partial_len])
        .expect("write a plausible retained prefix");

    let info = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect("restart after an inconsistent range");
    assert_eq!(info.size_bytes, model.len() as u64);
    assert_eq!(
        std::fs::read(final_path(&models, &profile)).expect("read the installed model"),
        model
    );
    assert_eq!(
        server.ranges(),
        vec![Some(partial_len as u64), None],
        "the client retried without a range after discarding the prefix"
    );
    assert!(!part_path(&models, &profile).exists());
}

#[test]
fn a_completed_part_is_verified_and_installed_without_a_request() {
    let model = payload(64 * 1024, 22);
    let server_payload = model.clone();
    let server = TestServer::start(move |_request| LoopbackResponse::full(server_payload.clone()));
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-complete-part",
        &model,
        server.url("ggml-loopback-complete-part.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    std::fs::create_dir_all(models.root()).expect("create the model directory");
    std::fs::write(part_path(&models, &profile), &model).expect("write the complete part");

    let info = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect("install the complete part");
    assert_eq!(info.size_bytes, model.len() as u64);
    assert_eq!(
        std::fs::read(final_path(&models, &profile)).expect("read the installed model"),
        model
    );
    assert!(!part_path(&models, &profile).exists());
    assert_eq!(
        server.request_count(),
        0,
        "a complete verified prefix needs no network request"
    );
}

#[test]
fn the_size_budget_applies_to_user_paths_and_imports() {
    let directory = TempDataDir::new();
    let models = WhisperModels::with_catalog(
        directory.join("models").join("whisper"),
        WhisperModelCatalog::from_profiles(Vec::new()).with_max_bytes(1024),
        Arc::new(CountingTransport::default()),
    );
    let oversized = directory.join("oversized.bin");
    std::fs::write(&oversized, payload(4096, 20)).expect("write the oversized file");
    let error = models
        .validate_model_path(&oversized.to_string_lossy())
        .expect_err("a user path above the budget is refused");
    assert_eq!(error.code(), ErrorCode::InputTooLarge);
    let error = models
        .import(&oversized.to_string_lossy())
        .expect_err("an import above the budget is refused");
    assert_eq!(error.code(), ErrorCode::InputTooLarge);
    assert!(!models.root().join("oversized.bin").exists());
}

#[test]
fn concurrent_downloads_of_the_same_profile_are_rejected() {
    let model = payload(512 * 1024, 7);
    let server_payload = model.clone();
    let server = TestServer::start(move |request| match request.range_start {
        Some(start) => {
            LoopbackResponse::slice(&server_payload, usize::try_from(start).unwrap_or(0))
                .slow(Duration::from_millis(8))
        }
        None => LoopbackResponse::full(server_payload.clone()).slow(Duration::from_millis(8)),
    });
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-concurrent",
        &model,
        server.url("ggml-loopback-concurrent.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    let progress = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let first = {
        let models = Arc::clone(&models);
        let progress = Arc::clone(&progress);
        let cancel = Arc::clone(&cancel);
        let profile_id = profile.id.clone();
        thread::spawn(move || {
            models.download(&profile_id, &|| cancel.load(Ordering::SeqCst), &mut {
                |downloaded, _total| progress.store(downloaded, Ordering::SeqCst)
            })
        })
    };
    assert!(wait_until(Duration::from_secs(10), || {
        progress.load(Ordering::SeqCst) > 0
    }));

    let conflict = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect_err("a second concurrent download is refused");
    assert_eq!(conflict.code(), ErrorCode::JobStateError);
    assert_eq!(
        models.download_progress().profile_id,
        profile.id,
        "progress keeps reporting the running profile"
    );
    assert!(models.cancel_download());
    first
        .join()
        .expect("join the cancelled download")
        .expect_err("the first download is cancelled");
    assert!(!models.cancel_download(), "no download is left to cancel");
}

#[test]
fn download_rejects_unknown_profiles_and_untrusted_urls_before_fetching() {
    let directory = TempDataDir::new();
    let untrusted = WhisperModelProfile::new("untrusted", "untrusted", "a".repeat(40), 10)
        .with_url("https://evil.example/ggml-untrusted.bin");
    let mut bad_name = WhisperModelProfile::new("badname", "badname", "b".repeat(40), 10);
    bad_name.file_name = "../escape.bin".to_owned();
    bad_name.url =
        "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/../escape.bin".to_owned();
    let models = Arc::new(WhisperModels::with_catalog(
        directory.join("models").join("whisper"),
        WhisperModelCatalog::from_profiles(vec![untrusted, bad_name]),
        Arc::new(CountingTransport::default()),
    ));
    let unknown = models
        .download("nope", &|| false, &mut |_, _| {})
        .expect_err("an unknown profile id is refused");
    assert_eq!(unknown.code(), ErrorCode::ValidationError);
    assert_eq!(unknown.details()["field"], "profile");
    let untrusted_error = models
        .download("untrusted", &|| false, &mut |_, _| {})
        .expect_err("an arbitrary host is refused");
    assert_eq!(
        untrusted_error.code(),
        ErrorCode::SecurityViolation,
        "untrusted URL"
    );
    let name_error = models
        .download("badname", &|| false, &mut |_, _| {})
        .expect_err("a path-shaped file name is refused");
    assert_eq!(name_error.code(), ErrorCode::ValidationError);
}

#[test]
fn a_write_failure_is_reported_without_leaking_the_model_path() {
    let model = payload(32 * 1024, 8);
    let served = model.clone();
    let server = TestServer::start(move |_request| LoopbackResponse::full(served.clone()));
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-writefail",
        &model,
        server.url("ggml-loopback-writefail.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    // Occupy the deterministic part path with a directory so creating the file
    // fails exactly like a denied write would.
    std::fs::create_dir_all(part_path(&models, &profile)).expect("create the part blocker");
    let error = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect_err("the write must fail");
    assert_eq!(error.code(), ErrorCode::FilesystemError);
    let rendered = format!("{error:?} {}", error.message());
    assert!(!rendered.contains(directory.path().to_string_lossy().as_ref()));
    assert!(!final_path(&models, &profile).exists());
}

#[test]
fn a_read_only_part_file_surfaces_a_permission_failure() {
    let model = payload(48 * 1024, 23);
    let server_payload = model.clone();
    let server = TestServer::start(move |request| {
        let start = usize::try_from(request.range_start.unwrap_or(0)).unwrap_or(0);
        LoopbackResponse::slice(&server_payload, start)
    });
    let directory = TempDataDir::new();
    let profile = profile_for(
        "loopback-readonly",
        &model,
        server.url("ggml-loopback-readonly.bin"),
    );
    let models = service_for(&directory, vec![profile.clone()]);
    std::fs::create_dir_all(models.root()).expect("create the model directory");
    let part = part_path(&models, &profile);
    std::fs::write(&part, &model[..1024]).expect("write a retained prefix");
    let mut permissions = std::fs::metadata(&part)
        .expect("read the part metadata")
        .permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&part, permissions).expect("make the part read-only");

    let error = models
        .download(&profile.id, &|| false, &mut |_, _| {})
        .expect_err("a denied write is a local filesystem error");
    assert_eq!(error.code(), ErrorCode::FilesystemError);
    assert!(!final_path(&models, &profile).exists());
    let rendered = format!("{error:?} {}", error.message());
    assert!(!rendered.contains(directory.path().to_string_lossy().as_ref()));
}

// ---------------------------------------------------------------------------
// In-memory transport (no network)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CountingTransport {
    calls: AtomicU64,
}

impl WhisperDownloadTransport for CountingTransport {
    fn fetch(
        &self,
        _url: &str,
        _offset: u64,
        _cancel: &dyn Fn() -> bool,
    ) -> inflow_core::Result<WhisperFetch> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(WhisperFetch::new(
            200,
            None,
            Some(0),
            Box::new(io::Cursor::new(Vec::new())),
        ))
    }
}

// ---------------------------------------------------------------------------
// Import and user-specified path
// ---------------------------------------------------------------------------

#[test]
fn import_copies_a_custom_ggml_file_without_mutating_the_source() {
    let directory = TempDataDir::new();
    let models = WhisperModels::with_catalog(
        directory.join("models").join("whisper"),
        WhisperModelCatalog::from_profiles(Vec::new()),
        Arc::new(CountingTransport::default()),
    );
    let bytes = payload(48 * 1024, 9);
    let source = directory.join("custom-model.bin");
    std::fs::write(&source, &bytes).expect("write the import source");

    let info = models.import(&source.to_string_lossy()).expect("import");
    assert_eq!(info.name, "custom-model.bin");
    assert_eq!(info.size_bytes, bytes.len() as u64);
    assert_eq!(info.origin, inflow_core::dto::WhisperModelOrigin::Managed);
    assert_eq!(
        std::fs::read(models.root().join("custom-model.bin")).expect("read the copy"),
        bytes
    );
    assert_eq!(
        std::fs::read(&source).expect("read the untouched source"),
        bytes
    );
    assert_eq!(
        directory_entries(models.root()),
        vec!["custom-model.bin".to_owned()],
        "the import leaves no temporary file"
    );
}

#[test]
fn import_verifies_a_profile_matched_file_and_rejects_bad_content() {
    let directory = TempDataDir::new();
    let bytes = payload(24 * 1024, 10);
    let profile = WhisperModelProfile::new(
        "import-ok",
        "import profile",
        sha1_hex(&bytes),
        bytes.len() as u64,
    );
    let models = WhisperModels::with_catalog(
        directory.join("models").join("whisper"),
        WhisperModelCatalog::from_profiles(vec![profile.clone()]),
        Arc::new(CountingTransport::default()),
    );
    let source = directory.join(&profile.file_name);
    std::fs::write(&source, &bytes).expect("write the matching profile file");
    let info = models.import(&source.to_string_lossy()).expect("import");
    assert_eq!(info.name, profile.file_name);
    assert_eq!(
        std::fs::read(models.root().join(&profile.file_name)).expect("read the managed copy"),
        bytes
    );

    // Same length, same magic, different bytes: the SHA1 must refuse the
    // import and leave neither a final file nor a temporary file behind.
    let mut tampered = bytes.clone();
    if let Some(byte) = tampered.last_mut() {
        *byte = byte.wrapping_add(1);
    }
    let tampered_source = directory.join("tampered.bin");
    std::fs::write(&tampered_source, &tampered).expect("write the tampered file");
    std::fs::rename(&tampered_source, directory.join(&profile.file_name))
        .expect("replace the profile-named source");
    std::fs::remove_file(models.root().join(&profile.file_name))
        .expect("remove the installed copy");
    let error = models
        .import(&directory.join(&profile.file_name).to_string_lossy())
        .expect_err("a checksum mismatch must fail");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(reason(&error), "sha1_mismatch");
    assert!(!models.root().join(&profile.file_name).exists());
    assert!(directory_entries(models.root()).is_empty());
}

#[test]
fn import_rejects_non_ggml_and_unsafe_file_names() {
    let directory = TempDataDir::new();
    let models = WhisperModels::with_catalog(
        directory.join("models").join("whisper"),
        WhisperModelCatalog::from_profiles(Vec::new()),
        Arc::new(CountingTransport::default()),
    );
    let not_ggml = directory.join("not-a-model.bin");
    std::fs::write(&not_ggml, b"plain text payload").expect("write the non-model file");
    let error = models
        .import(&not_ggml.to_string_lossy())
        .expect_err("the magic check must fail");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert!(!error
        .message()
        .contains(directory.path().to_string_lossy().as_ref()));

    let bad_name = directory.join("model.ggml");
    std::fs::write(&bad_name, payload(4096, 11)).expect("write the bad-name file");
    let name_error = models
        .import(&bad_name.to_string_lossy())
        .expect_err("the file name must be a plain .bin name");
    assert_eq!(name_error.code(), ErrorCode::ValidationError);
    assert!(directory_entries(models.root()).is_empty());
}

#[test]
fn concurrent_imports_commit_one_valid_file() {
    let directory = TempDataDir::new();
    let bytes = payload(64 * 1024, 12);
    let profile = WhisperModelProfile::new(
        "concurrent-import",
        "concurrent import",
        sha1_hex(&bytes),
        bytes.len() as u64,
    );
    let models = Arc::new(WhisperModels::with_catalog(
        directory.join("models").join("whisper"),
        WhisperModelCatalog::from_profiles(vec![profile.clone()]),
        Arc::new(CountingTransport::default()),
    ));
    let source = directory.join(&profile.file_name);
    std::fs::write(&source, &bytes).expect("write the import source");
    let first = {
        let models = Arc::clone(&models);
        let source = source.clone();
        thread::spawn(move || models.import(&source.to_string_lossy()))
    };
    let second = {
        let models = Arc::clone(&models);
        let source = source.clone();
        thread::spawn(move || models.import(&source.to_string_lossy()))
    };
    first
        .join()
        .expect("join the first import")
        .expect("first import");
    second
        .join()
        .expect("join the second import")
        .expect("second import");
    assert_eq!(
        std::fs::read(models.root().join(&profile.file_name)).expect("read the final model"),
        bytes
    );
    assert_eq!(
        directory_entries(models.root()),
        vec![profile.file_name.clone()],
        "no temporary files survive concurrent imports"
    );
}

// ---------------------------------------------------------------------------
// Facade, status and ASR-missing semantics
// ---------------------------------------------------------------------------

#[test]
fn user_specified_path_is_validated_persisted_and_reported_safely() {
    let directory = TempDataDir::new();
    let core = open_core(&directory);
    let initial = core.whisper_model_status().expect("initial status");
    assert!(!initial.configured);
    assert!(initial.model.is_none());
    assert_eq!(initial.profiles.len(), 7);
    assert!(initial.engine.is_empty() || !initial.engine.contains('\\'));
    assert_eq!(
        initial.profiles.first().map(|profile| profile.id.as_str()),
        Some("tiny")
    );

    let model = payload(12 * 1024, 13);
    let source = directory.join("my-model.bin");
    std::fs::write(&source, &model).expect("write the user model");
    let selected = core
        .set_whisper_model_path(&source.to_string_lossy())
        .expect("select the user model");
    assert!(selected.configured);
    let info = selected
        .model
        .clone()
        .expect("the selected model is reported");
    assert_eq!(info.name, "my-model.bin");
    assert_eq!(info.size_bytes, model.len() as u64);
    assert_eq!(info.origin, inflow_core::dto::WhisperModelOrigin::Custom);
    assert!(!info.name.contains('\\') && !info.name.contains('/'));
    let stored = core.desktop_parsing_settings().expect("stored settings");
    assert!(stored.asr_model.ends_with("my-model.bin"));
    assert_eq!(
        core.desktop_parsing_settings().expect("reread").asr_model,
        stored.asr_model
    );

    // Invalid inputs never echo the caller's path.
    let missing = directory.join("missing-model.bin");
    let error = core
        .set_whisper_model_path(&missing.to_string_lossy())
        .expect_err("a missing model is refused");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    let rendered = format!("{error:?} {}", error.message());
    assert!(!rendered.contains(directory.path().to_string_lossy().as_ref()));
    assert!(!rendered.contains("missing-model.bin"));
    assert_eq!(error.details()["field"], "path");

    let empty = directory.join("empty.bin");
    std::fs::write(&empty, b"").expect("write the empty model");
    let error = core
        .set_whisper_model_path(&empty.to_string_lossy())
        .expect_err("an empty model is refused");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    let error = core
        .set_whisper_model_path(directory.path().to_string_lossy().as_ref())
        .expect_err("a directory is refused");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    let error = core
        .set_whisper_model_path("bad\0path")
        .expect_err("a NUL path is refused");
    assert_eq!(error.code(), ErrorCode::ValidationError);
}

#[test]
fn facade_import_selects_the_managed_copy() {
    let directory = TempDataDir::new();
    let core = open_core(&directory);
    let model = payload(16 * 1024, 14);
    let source = directory.join("imported-model.bin");
    std::fs::write(&source, &model).expect("write the import source");
    let status = core
        .import_whisper_model(&source.to_string_lossy())
        .expect("import the model");
    assert!(status.configured);
    let info = status
        .model
        .clone()
        .expect("the imported model is selected");
    assert_eq!(info.name, "imported-model.bin");
    assert_eq!(info.origin, inflow_core::dto::WhisperModelOrigin::Managed);
    assert_eq!(
        std::fs::read(
            core.data_dir()
                .join("models")
                .join("whisper")
                .join("imported-model.bin")
        )
        .expect("read the managed copy"),
        model
    );
    assert_eq!(
        std::fs::read(&source).expect("read the untouched source"),
        model
    );
    let stored = core.desktop_parsing_settings().expect("stored settings");
    assert!(stored.asr_model.ends_with("imported-model.bin"));
}

#[test]
fn missing_model_keeps_transcription_honestly_unavailable() {
    let directory = TempDataDir::new();
    let core = open_core(&directory);

    // A real existing binary plus a missing model file: the engine is
    // constructible but reports unavailable, and the media job must fail with
    // `transcription_unavailable` instead of inventing a transcript.
    let fake_binary = directory.join("fake-whisper-cli.exe");
    std::fs::write(&fake_binary, b"stub").expect("write the binary stub");
    let missing_model = directory.join("absent-ggml-small.bin");
    let mut settings: ParsingSettings = core.desktop_parsing_settings().expect("settings");
    settings.asr_engine = "whisper_cpp".to_owned();
    settings.asr_command = fake_binary.to_string_lossy().into_owned();
    settings.asr_model = missing_model.to_string_lossy().into_owned();
    let saved = core
        .desktop_update_parsing_settings(&settings)
        .expect("save ASR settings");
    assert_eq!(saved.asr_engine, "whisper_cpp");

    let status = core.whisper_model_status().expect("status");
    assert!(status.configured);
    assert!(status.model.is_none());
    assert!(!status.available);
    assert!(!status.detail.contains("absent-ggml-small"));

    let media = directory.join("voice.wav");
    std::fs::write(
        &media,
        include_bytes!("../../inflow-parsing/tests/fixtures/media/tone_16k_mono.wav"),
    )
    .expect("write the media fixture");
    let captured = core
        .capture_file(CaptureFileInput {
            path: media.to_string_lossy().into_owned(),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture the media file");
    let processed = core.process_jobs(10).expect("process the parse job");
    assert!(!processed.is_empty());
    let jobs = core.desktop_list_jobs(None, 50).expect("task rows");
    let job = jobs
        .iter()
        .find(|job| job.item_id == captured.item.id)
        .expect("the media parse job is listed");
    assert_eq!(job.status, inflow_core::dto::JobStatus::Failed);
    assert_eq!(job.error_code.as_deref(), Some("transcription_unavailable"));
    let item = core
        .get_item(&captured.item.id)
        .expect("detail")
        .expect("the item still exists");
    assert!(item.content.is_empty(), "a failed ASR must not fake text");
}
