//! Desktop single-instance forwarding, early CLI argument parsing, and
//! debounced batch capture ingestion.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use inflow_core::dto::{CaptureImageInput, CaptureTextInput, CaptureUrlInput};
use inflow_core::ingress::{
    self, IngressRequest, IngressResponse, IngressSendOutcome, IngressServer, StartupLock,
    MAX_CONTEXT_MENU_BATCH,
};
use inflow_core::IwCore;
use tauri::{AppHandle, Manager, Runtime};

use crate::autostart::AUTOSTART_ARG;
use crate::capture_overlay::{CaptureOverlayManager, ExternalCaptureNotice};

const CAPTURE_PATH_ARG: &str = "--capture-path";
const DISABLE_SINGLE_INSTANCE_ENV: &str = "INFOWORLD_DISABLE_SINGLE_INSTANCE";
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_LOCK_TIMEOUT: Duration = Duration::from_secs(20);
const BATCH_DEBOUNCE: Duration = Duration::from_millis(300);
const BATCH_HARD_CAP: Duration = Duration::from_millis(1000);

/// Cleans Explorer directory-background `--capture-path` quirks such as
/// `%V\.` suffixes and legacy `"D:\"` -> `D:"` `CommandLineToArgvW` escapes.
pub(crate) fn normalize_captured_cli_path(raw: &str) -> String {
    let mut cleaned = raw.trim().to_owned();
    if cfg!(any(windows, test)) {
        let is_escaped_drive_root = cleaned.len() == 3
            && cleaned.as_bytes()[0].is_ascii_alphabetic()
            && &cleaned.as_bytes()[1..] == b":\"";
        let is_escaped_unc_root = cleaned.starts_with(r"\\") && cleaned.ends_with('"');
        if is_escaped_drive_root || is_escaped_unc_root {
            cleaned.pop();
            cleaned.push('\\');
        }
        if let Some(stem) = cleaned.strip_suffix(r"\.") {
            let trimmed_stem = stem.trim_end_matches('\\');
            if trimmed_stem.len() == 2
                && trimmed_stem.as_bytes()[0].is_ascii_alphabetic()
                && trimmed_stem.as_bytes()[1] == b':'
            {
                cleaned = format!(r"{trimmed_stem}\");
            } else if !trimmed_stem.is_empty() {
                cleaned = trimmed_stem.to_owned();
            }
        }
    }
    cleaned
}

/// Parsed startup invocation flags for `inflow-desktop`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LaunchArgs {
    pub(crate) autostart: bool,
    pub(crate) capture_paths: Vec<String>,
}

/// Parse `--autostart` and `--capture-path` (`--capture-path <p>` / `--capture-path=<p>`).
pub(crate) fn parse_launch_args<I, S>(args: I) -> LaunchArgs
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut out = LaunchArgs::default();
    let collected: Vec<OsString> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect();
    let mut idx = 0;
    while idx < collected.len() {
        let current = collected[idx].to_string_lossy();
        if current.eq_ignore_ascii_case(AUTOSTART_ARG) {
            out.autostart = true;
            idx += 1;
            continue;
        }
        if current.eq_ignore_ascii_case(CAPTURE_PATH_ARG) {
            if let Some(next) = collected.get(idx + 1) {
                let value = normalize_captured_cli_path(&next.to_string_lossy());
                if !value.is_empty() {
                    out.capture_paths.push(value);
                }
                idx += 2;
                continue;
            }
            idx += 1;
            continue;
        }
        if let Some((flag, value)) = current.split_once('=') {
            if flag.eq_ignore_ascii_case(CAPTURE_PATH_ARG) {
                let normalized = normalize_captured_cli_path(value);
                if !normalized.is_empty() {
                    out.capture_paths.push(normalized);
                }
                idx += 1;
                continue;
            }
        }
        idx += 1;
    }
    out
}

/// Outcome of the pre-WebView single-instance check.
pub(crate) enum SingleInstanceOutcome {
    /// Forwarded to an already running instance; caller should `exit(0)`.
    HandedOff,
    /// No running instance answered; caller holds the optional startup lock
    /// until its own `IngressServer` is bound and ready.
    Proceed(Option<StartupLock>),
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return false;
    }
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _guard = HandleGuard(handle);
    let mut exit_code = 0u32;
    unsafe { GetExitCodeProcess(handle, &mut exit_code) }.is_ok() && exit_code == 259
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    ingress::is_unix_pid_alive(pid)
}

#[cfg(not(any(windows, unix)))]
fn is_pid_alive(_pid: u32) -> bool {
    false
}

fn try_handoff_request_with_retry(data_dir: &Path, request: &IngressRequest) -> bool {
    const RETRY_DELAYS_MS: [u64; 5] = [50, 100, 200, 400, 800];
    let mut probe_only_next = false;

    for attempt in 0..=RETRY_DELAYS_MS.len() {
        let outcome = if probe_only_next {
            ingress::try_send(data_dir, &IngressRequest::Ping, &[], HANDOFF_TIMEOUT)
        } else {
            ingress::try_send(data_dir, request, &[], HANDOFF_TIMEOUT)
        };
        match outcome {
            IngressSendOutcome::Responded(_) if probe_only_next => {
                probe_only_next = false;
                if matches!(
                    ingress::try_send(data_dir, request, &[], HANDOFF_TIMEOUT),
                    IngressSendOutcome::Responded(_)
                ) {
                    return true;
                }
            }
            IngressSendOutcome::Responded(_) => return true,
            IngressSendOutcome::TransportError(_) => {
                probe_only_next = true;
            }
            IngressSendOutcome::Unavailable => {
                probe_only_next = false;
            }
        }
        let Some(&delay_ms) = RETRY_DELAYS_MS.get(attempt) else {
            break;
        };
        let peer_alive = ingress::read_endpoint(data_dir)
            .is_some_and(|ep| ep.pid != std::process::id() && is_pid_alive(ep.pid));
        if !peer_alive {
            break;
        }
        thread::sleep(Duration::from_millis(delay_ms));
    }
    false
}

/// Retry single-instance forwarding when `JobStateError` signals another active core.
pub(crate) fn try_handoff_only(args: &LaunchArgs) -> bool {
    let Ok(data_dir) = ingress::resolve_ingress_data_dir(None) else {
        return false;
    };
    let request = handoff_request(args);
    try_handoff_request_with_retry(&data_dir, &request)
}

/// Forward CLI arguments to an already-running desktop instance before Tauri/WebView2
/// initializes, or acquire the startup coordination lock to become the active instance.
pub(crate) fn try_handoff_or_lock(args: &LaunchArgs) -> SingleInstanceOutcome {
    let disabled = std::env::var(DISABLE_SINGLE_INSTANCE_ENV)
        .ok()
        .is_some_and(|val| val == "1" || val.eq_ignore_ascii_case("true"));
    if disabled {
        return SingleInstanceOutcome::Proceed(None);
    }

    let Ok(data_dir) = ingress::resolve_ingress_data_dir(None) else {
        return SingleInstanceOutcome::Proceed(None);
    };

    let request = handoff_request(args);
    if try_handoff_request_with_retry(&data_dir, &request) {
        return SingleInstanceOutcome::HandedOff;
    }

    let lock = StartupLock::acquire(&data_dir, STARTUP_LOCK_TIMEOUT);
    if try_handoff_request_with_retry(&data_dir, &request) {
        drop(lock);
        return SingleInstanceOutcome::HandedOff;
    }

    SingleInstanceOutcome::Proceed(lock)
}

fn handoff_request(args: &LaunchArgs) -> IngressRequest {
    if !args.capture_paths.is_empty() {
        IngressRequest::CapturePaths {
            paths: args.capture_paths.clone(),
            source_app: "os_context_menu".to_owned(),
        }
    } else if args.autostart {
        IngressRequest::Ping
    } else {
        IngressRequest::ShowMain { item_id: None }
    }
}

#[derive(Debug, Default)]
struct BatchState {
    pending: Vec<(String, String)>,
    first_enqueued_at: Option<Instant>,
    flush_at: Option<Instant>,
    shutdown: bool,
}

/// Owns the loopback `IngressServer` and the debounced path batch aggregator.
pub struct CaptureIngressManager {
    server: Mutex<Option<IngressServer>>,
    batch: Arc<(Mutex<BatchState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl CaptureIngressManager {
    /// Start listening for external `IFW1` requests and enqueue any initial
    /// `--capture-path` values passed on cold start.
    pub fn start<R: Runtime>(
        app: &AppHandle<R>,
        core: Arc<IwCore>,
        initial_paths: Vec<String>,
    ) -> Self {
        let batch = Arc::new((Mutex::new(BatchState::default()), Condvar::new()));
        let batch_for_thread = Arc::clone(&batch);
        let app_for_batch = app.clone();
        let core_for_batch = Arc::clone(&core);

        let worker = thread::Builder::new()
            .name("iw-capture-batch".to_owned())
            .spawn(move || run_batch_loop(&app_for_batch, &core_for_batch, &batch_for_thread))
            .ok();

        let app_for_server = app.clone();
        let core_for_server = Arc::clone(&core);
        let batch_for_server = Arc::clone(&batch);
        let server = IngressServer::bind(core.data_dir(), move |request, bin| {
            handle_ingress_request(
                &app_for_server,
                &core_for_server,
                &batch_for_server,
                request,
                bin,
            )
        })
        .ok();

        if !initial_paths.is_empty() {
            enqueue_batch_paths(&batch, initial_paths, "os_context_menu");
        }

        Self {
            server: Mutex::new(server),
            batch,
            worker: Mutex::new(worker),
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn enqueue_paths(&self, paths: Vec<String>, source_app: &str) {
        enqueue_batch_paths(&self.batch, paths, source_app);
    }

    /// Stop accepting external frames, delete `desktop-ingress.json`, and drain
    /// or join the batch worker thread.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.server.lock() {
            if let Some(mut server) = guard.take() {
                server.shutdown();
            }
        }
        {
            let (lock, condvar) = &*self.batch;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            condvar.notify_one();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CaptureIngressManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn handle_ingress_request<R: Runtime>(
    app: &AppHandle<R>,
    core: &Arc<IwCore>,
    batch: &Arc<(Mutex<BatchState>, Condvar)>,
    request: IngressRequest,
    bin: Vec<u8>,
) -> IngressResponse {
    match request {
        IngressRequest::Ping => IngressResponse::Pong {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol_version: ingress::INGRESS_PROTOCOL_VERSION,
            pid: std::process::id(),
        },
        IngressRequest::ShowMain { item_id } => {
            let app_for_main = app.clone();
            let id_for_main = item_id.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(overlay) = app_for_main.try_state::<CaptureOverlayManager>() {
                    let _ = overlay.open_item_in_main(&app_for_main, id_for_main);
                } else {
                    let _ = crate::tray::show_main_window(&app_for_main);
                }
            });
            IngressResponse::Ok {
                message: "已显示主窗口".to_owned(),
                item_id,
                deduplicated: false,
                count: 0,
            }
        }
        IngressRequest::CapturePaths { paths, source_app } => {
            let count = u32::try_from(paths.len()).unwrap_or(u32::MAX);
            enqueue_batch_paths(batch, paths, &source_app);
            IngressResponse::Ok {
                message: "已接收路径队列".to_owned(),
                item_id: None,
                deduplicated: false,
                count,
            }
        }
        IngressRequest::CaptureText { input } => handle_text_ingress(app, core, input),
        IngressRequest::CaptureUrl { input } => handle_url_ingress(app, core, input),
        IngressRequest::CaptureImage { meta } => handle_image_ingress(app, core, meta, bin),
        IngressRequest::CaptureImageUrl { input } => handle_image_url_ingress(app, core, input),
    }
}

pub(crate) fn handle_text_ingress<R: Runtime>(
    app: &AppHandle<R>,
    core: &IwCore,
    input: CaptureTextInput,
) -> IngressResponse {
    match core.desktop_capture_text(input) {
        Ok(captured) => {
            let is_webpage = captured.item.primary_type.as_str() == "webpage";
            let title = if is_webpage {
                "已添加网页"
            } else {
                "已添加信息"
            };
            let message = if is_webpage {
                format!(
                    "已添加网页「{}」· 后台正在抓取正文与图片",
                    captured.item.title
                )
            } else {
                format!("已收入「{}」", captured.item.title)
            };
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "success".to_owned(),
                    title: title.to_owned(),
                    message: message.clone(),
                    item_id: Some(captured.item.id.clone()),
                },
                true,
            );
            IngressResponse::Ok {
                message,
                item_id: Some(captured.item.id),
                deduplicated: false,
                count: 1,
            }
        }
        Err(error) => {
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "error".to_owned(),
                    title: "添加失败".to_owned(),
                    message: error.message().to_owned(),
                    item_id: None,
                },
                false,
            );
            IngressResponse::Err {
                code: error.code().as_str().to_owned(),
                message: error.message().to_owned(),
            }
        }
    }
}

pub(crate) fn handle_url_ingress<R: Runtime>(
    app: &AppHandle<R>,
    core: &IwCore,
    input: CaptureUrlInput,
) -> IngressResponse {
    match core.desktop_capture_url(input) {
        Ok(captured) => {
            let message = format!(
                "已添加网页「{}」· 后台正在抓取正文与图片",
                captured.item.title
            );
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "success".to_owned(),
                    title: "已添加网页".to_owned(),
                    message: message.clone(),
                    item_id: Some(captured.item.id.clone()),
                },
                true,
            );
            IngressResponse::Ok {
                message,
                item_id: Some(captured.item.id),
                deduplicated: false,
                count: 1,
            }
        }
        Err(error) => {
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "error".to_owned(),
                    title: "添加网页失败".to_owned(),
                    message: error.message().to_owned(),
                    item_id: None,
                },
                false,
            );
            IngressResponse::Err {
                code: error.code().as_str().to_owned(),
                message: error.message().to_owned(),
            }
        }
    }
}

pub(crate) fn handle_image_ingress<R: Runtime>(
    app: &AppHandle<R>,
    core: &IwCore,
    meta: inflow_core::dto::CaptureImageMeta,
    bytes: Vec<u8>,
) -> IngressResponse {
    match core.capture_image_bytes(CaptureImageInput { bytes, meta }) {
        Ok(captured) => {
            let (title, message) = if captured.deduplicated {
                (
                    "图片已在信息流中",
                    format!("「{}」已存在，已保留原条目", captured.item.title),
                )
            } else {
                (
                    "已添加图片",
                    format!("已收入图片「{}」· 后台正在解析", captured.item.title),
                )
            };
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "success".to_owned(),
                    title: title.to_owned(),
                    message: message.clone(),
                    item_id: Some(captured.item.id.clone()),
                },
                !captured.deduplicated,
            );
            IngressResponse::Ok {
                message,
                item_id: Some(captured.item.id),
                deduplicated: captured.deduplicated,
                count: 1,
            }
        }
        Err(error) => {
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "error".to_owned(),
                    title: "添加图片失败".to_owned(),
                    message: error.message().to_owned(),
                    item_id: None,
                },
                false,
            );
            IngressResponse::Err {
                code: error.code().as_str().to_owned(),
                message: error.message().to_owned(),
            }
        }
    }
}

fn handle_image_url_ingress<R: Runtime>(
    app: &AppHandle<R>,
    core: &IwCore,
    input: inflow_core::dto::CaptureImageUrlInput,
) -> IngressResponse {
    match core.capture_image_url(input) {
        Ok(captured) => {
            let (title, message) = if captured.deduplicated {
                (
                    "图片已在信息流中",
                    format!("「{}」已存在，已保留原条目", captured.item.title),
                )
            } else {
                (
                    "已添加图片",
                    format!("已收入图片「{}」· 后台正在解析", captured.item.title),
                )
            };
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "success".to_owned(),
                    title: title.to_owned(),
                    message: message.clone(),
                    item_id: Some(captured.item.id.clone()),
                },
                !captured.deduplicated,
            );
            IngressResponse::Ok {
                message,
                item_id: Some(captured.item.id),
                deduplicated: captured.deduplicated,
                count: 1,
            }
        }
        Err(error) => {
            notify_overlay(
                app,
                ExternalCaptureNotice {
                    tone: "error".to_owned(),
                    title: "添加图片失败".to_owned(),
                    message: error.message().to_owned(),
                    item_id: None,
                },
                false,
            );
            IngressResponse::Err {
                code: error.code().as_str().to_owned(),
                message: error.message().to_owned(),
            }
        }
    }
}

fn notify_overlay<R: Runtime>(app: &AppHandle<R>, notice: ExternalCaptureNotice, mutated: bool) {
    if let Some(overlay) = app.try_state::<CaptureOverlayManager>() {
        overlay.notify_external_capture(app, notice, mutated);
    }
}

fn enqueue_batch_paths(
    shared: &Arc<(Mutex<BatchState>, Condvar)>,
    paths: Vec<String>,
    source_app: &str,
) {
    let source_label = if source_app.trim().is_empty() {
        "os_context_menu".to_owned()
    } else {
        source_app.trim().to_owned()
    };
    let (lock, condvar) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.shutdown {
        return;
    }
    let now = Instant::now();
    for path in paths {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            guard
                .pending
                .push((trimmed.to_owned(), source_label.clone()));
        }
    }
    if guard.pending.is_empty() {
        return;
    }
    let first_at = *guard.first_enqueued_at.get_or_insert(now);
    let cap_deadline = first_at + BATCH_HARD_CAP;
    let next_flush = (now + BATCH_DEBOUNCE).min(cap_deadline);
    guard.flush_at = Some(next_flush);
    condvar.notify_one();
}

fn run_batch_loop<R: Runtime>(
    app: &AppHandle<R>,
    core: &IwCore,
    shared: &Arc<(Mutex<BatchState>, Condvar)>,
) {
    let (lock, condvar) = &**shared;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if guard.pending.is_empty() {
            if guard.shutdown {
                break;
            }
            guard = condvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        if !guard.shutdown {
            if let Some(deadline) = guard.flush_at {
                let now = Instant::now();
                if now < deadline {
                    let wait_for = deadline.saturating_duration_since(now);
                    let (next_guard, _) = condvar
                        .wait_timeout(guard, wait_for)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next_guard;
                    continue;
                }
            }
        }

        let batch = std::mem::take(&mut guard.pending);
        guard.first_enqueued_at = None;
        guard.flush_at = None;
        let shutting_down = guard.shutdown;
        drop(guard);

        process_path_batch(app, core, batch, !shutting_down);

        if shutting_down {
            break;
        }

        guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    }
}

/// Deduplicate paths within one burst and cap at `MAX_CONTEXT_MENU_BATCH`.
pub(crate) fn dedup_batch_paths(raw: Vec<(String, String)>) -> (Vec<(String, String)>, usize) {
    let mut seen: HashSet<String> = HashSet::with_capacity(raw.len());
    let mut unique = Vec::new();
    for (path, source_app) in raw {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }
        #[cfg(windows)]
        let key = trimmed.replace('/', "\\").to_ascii_lowercase();
        #[cfg(not(windows))]
        let key = trimmed.to_owned();
        if seen.insert(key) {
            unique.push((trimmed.to_owned(), source_app));
        }
    }
    let skipped = unique.len().saturating_sub(MAX_CONTEXT_MENU_BATCH);
    unique.truncate(MAX_CONTEXT_MENU_BATCH);
    (unique, skipped)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchOutcome {
    pub(crate) captured: usize,
    pub(crate) files_captured: usize,
    pub(crate) folders_captured: usize,
    pub(crate) deduplicated_folders: usize,
    pub(crate) failed: usize,
    pub(crate) skipped: usize,
    pub(crate) first_item_id: Option<String>,
    pub(crate) first_title: Option<String>,
    pub(crate) first_error: Option<String>,
}

pub(crate) fn summarize_batch_outcome(outcome: &BatchOutcome) -> ExternalCaptureNotice {
    let mut parts = Vec::new();
    if outcome.files_captured > 0 {
        parts.push(format!("{} 个文件", outcome.files_captured));
    }
    if outcome.folders_captured > 0 {
        let new_folders = outcome
            .folders_captured
            .saturating_sub(outcome.deduplicated_folders);
        if new_folders > 0 && outcome.deduplicated_folders > 0 {
            parts.push(format!(
                "{} 个新文件夹、{} 个已有文件夹",
                new_folders, outcome.deduplicated_folders
            ));
        } else if outcome.deduplicated_folders > 0 {
            parts.push(format!("{} 个已有文件夹", outcome.deduplicated_folders));
        } else {
            parts.push(format!("{} 个文件夹", outcome.folders_captured));
        }
    }
    let detail = if outcome.captured == 1 && outcome.first_title.is_some() {
        format!("已收入「{}」", outcome.first_title.as_deref().unwrap_or(""))
    } else if !parts.is_empty() {
        format!("已收入 {}", parts.join("与 "))
    } else {
        String::new()
    };

    if outcome.captured > 0 && outcome.failed == 0 && outcome.skipped == 0 {
        return ExternalCaptureNotice {
            tone: "success".to_owned(),
            title: "添加成功".to_owned(),
            message: detail,
            item_id: outcome.first_item_id.clone(),
        };
    }
    if outcome.captured > 0 {
        let mut suffix = Vec::new();
        if outcome.failed > 0 {
            suffix.push(format!(
                "另有 {} 项失败（{}）",
                outcome.failed,
                outcome.first_error.as_deref().unwrap_or("请稍后重试")
            ));
        }
        if outcome.skipped > 0 {
            suffix.push(format!(
                "超出单批 {MAX_CONTEXT_MENU_BATCH} 项上限的 {} 项已跳过",
                outcome.skipped
            ));
        }
        return ExternalCaptureNotice {
            tone: "error".to_owned(),
            title: "部分添加失败".to_owned(),
            message: format!("{detail}；{}", suffix.join("；")),
            item_id: outcome.first_item_id.clone(),
        };
    }
    if outcome.failed > 0 {
        return ExternalCaptureNotice {
            tone: "error".to_owned(),
            title: "添加失败".to_owned(),
            message: outcome
                .first_error
                .clone()
                .unwrap_or_else(|| format!("{} 项收入失败，请稍后重试。", outcome.failed)),
            item_id: None,
        };
    }
    ExternalCaptureNotice {
        tone: "error".to_owned(),
        title: "添加失败".to_owned(),
        message: format!("单批最多处理 {MAX_CONTEXT_MENU_BATCH} 个文件或文件夹。"),
        item_id: None,
    }
}

fn process_path_batch<R: Runtime>(
    app: &AppHandle<R>,
    core: &IwCore,
    raw: Vec<(String, String)>,
    notify: bool,
) {
    let (items, skipped) = dedup_batch_paths(raw);
    let mut outcome = BatchOutcome {
        skipped,
        ..BatchOutcome::default()
    };

    for (path, source_app) in items {
        match core.capture_path(&path, Some(source_app)) {
            Ok(result) => {
                outcome.captured += 1;
                if outcome.first_item_id.is_none() {
                    outcome.first_item_id = Some(result.item.id.clone());
                    outcome.first_title = Some(result.item.title.clone());
                }
                if result.kind == "folder" {
                    outcome.folders_captured += 1;
                    if result.deduplicated {
                        outcome.deduplicated_folders += 1;
                    }
                } else {
                    outcome.files_captured += 1;
                }
            }
            Err(error) => {
                outcome.failed += 1;
                if outcome.first_error.is_none() {
                    outcome.first_error = Some(error.message().to_owned());
                }
            }
        }
    }

    if !notify || (outcome.captured == 0 && outcome.failed == 0 && outcome.skipped == 0) {
        return;
    }

    let notice = summarize_batch_outcome(&outcome);
    notify_overlay(app, notice, outcome.captured > 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_launch_args_extracts_autostart_and_multiple_capture_paths() {
        let parsed = parse_launch_args([
            "--autostart",
            "--capture-path",
            r"C:\My Docs\report 2026.pdf",
            r"--capture-path=D:\资料\项目目录",
            "--capture-path",
            r"D:\.",
            "--capture-path",
            r"E:\.",
            "--capture-path",
            r#"C:""#,
            "--unknown-flag",
        ]);
        assert_eq!(
            parsed,
            LaunchArgs {
                autostart: true,
                capture_paths: vec![
                    r"C:\My Docs\report 2026.pdf".to_owned(),
                    r"D:\资料\项目目录".to_owned(),
                    r"D:\".to_owned(),
                    r"E:\".to_owned(),
                    r"C:\".to_owned(),
                ],
            }
        );

        assert_eq!(normalize_captured_cli_path(r"D:\."), r"D:\");
        assert_eq!(normalize_captured_cli_path(r"D:\\."), r"D:\");
        assert_eq!(normalize_captured_cli_path(r#"D:""#), r"D:\");
        assert_eq!(normalize_captured_cli_path(r"C:\Work\."), r"C:\Work");
        assert_eq!(
            normalize_captured_cli_path(r"\\server\share\."),
            r"\\server\share"
        );

        let empty = parse_launch_args::<[&str; 0], &str>([]);
        assert_eq!(empty, LaunchArgs::default());
    }

    #[test]
    fn dedup_batch_paths_and_summary_respect_batch_limit() {
        let mut raw = Vec::new();
        #[cfg(windows)]
        {
            raw.push((r"C:\Docs\A.pdf".to_owned(), "os_context_menu".to_owned()));
            raw.push((r"c:/docs/a.pdf".to_owned(), "os_context_menu".to_owned()));
        }
        #[cfg(not(windows))]
        {
            raw.push(("/tmp/docs/a.pdf".to_owned(), "os_context_menu".to_owned()));
            raw.push((
                "  /tmp/docs/a.pdf  ".to_owned(),
                "os_context_menu".to_owned(),
            ));
        }
        for i in 0..70 {
            raw.push((
                format!(r"C:\Docs\file_{i}.txt"),
                "os_context_menu".to_owned(),
            ));
        }
        let (unique, skipped) = dedup_batch_paths(raw);
        assert_eq!(unique.len(), MAX_CONTEXT_MENU_BATCH);
        assert_eq!(skipped, 7);

        let ok = summarize_batch_outcome(&BatchOutcome {
            captured: 1,
            files_captured: 1,
            first_item_id: Some("id-1".to_owned()),
            first_title: Some("A.pdf".to_owned()),
            ..BatchOutcome::default()
        });
        assert_eq!(ok.tone, "success");
        assert_eq!(ok.title, "添加成功");
        assert_eq!(ok.message, "已收入「A.pdf」");

        let partial = summarize_batch_outcome(&BatchOutcome {
            captured: 2,
            files_captured: 1,
            folders_captured: 1,
            failed: 1,
            first_item_id: Some("id-1".to_owned()),
            first_error: Some("不允许收入根目录".to_owned()),
            ..BatchOutcome::default()
        });
        assert_eq!(partial.tone, "error");
        assert_eq!(partial.title, "部分添加失败");
        assert!(partial.message.contains("另有 1 项失败"));
    }
}
