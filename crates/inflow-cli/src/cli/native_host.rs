//! Chrome/Firefox MV3 Native Messaging stdio host (`inflow native-host`).
//!
//! Browsers launch `inflow` directly according to the registered Native
//! Messaging manifest (passing `chrome-extension://<id>/` on Chromium or the
//! manifest path + extension id on Firefox), communicate over `u32` little-endian
//! length-prefixed UTF-8 JSON frames on binary stdio, and expect responses
//! strictly under `1 MiB` (`< 4 KiB` here).
//!
//! Images are streamed in `1 MiB` raw chunks (`image_begin` / `image_chunk` /
//! `image_commit`) and forwarded to the running desktop's `IFW1` loopback
//! ingress with zero Base64 bloat. When the desktop is offline, the host
//! safely falls back to a one-shot `IwCore::open` transaction without starting
//! the background worker.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use inflow_core::dto::{
    CaptureImageInput, CaptureImageMeta, CaptureImageUrlInput, CaptureTextInput, CaptureUrlInput,
};
use inflow_core::ingress::{
    self, resolve_ingress_data_dir, IngressRequest, IngressResponse, IngressSendOutcome,
    StartupLock, INGRESS_PROTOCOL_VERSION, MAX_IMAGE_INPUT_BYTES,
};
use inflow_core::{IwCore, IwError};
use serde::{Deserialize, Serialize};

use crate::contracts::{exit_code_for, ExitCode};

/// Maximum accepted incoming JSON frame length (4 MiB covers 1 MiB chunk base64 + meta).
pub(crate) const MAX_INCOMING_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
/// Default idle timeout before an incomplete chunked upload is garbage-collected.
pub(crate) const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONCURRENT_TRANSFERS: usize = 8;
const MAX_TRANSFER_ID_BYTES: usize = 128;
const PING_TIMEOUT: Duration = Duration::from_millis(500);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(15);
const IMAGE_URL_CAPTURE_TIMEOUT: Duration = Duration::from_secs(65);
const OFFLINE_STARTUP_LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_TEXT_CHARS: usize = 380;

const CHROMIUM_ORIGIN_PREFIX: &str = "chrome-extension://";
const MOZ_ORIGIN_PREFIX: &str = "moz-extension://";
const PARENT_WINDOW_PREFIX: &str = "--parent-window=";
const FIREFOX_MANIFEST_SUFFIX: &str = "com.inflow.desktop.firefox.json";
const SHARED_MANIFEST_SUFFIX: &str = "com.inflow.desktop.json";

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum NativeRequest {
    Ping,
    ImageBegin {
        #[serde(rename = "transferId")]
        transfer_id: String,
        #[serde(default)]
        meta: CaptureImageMeta,
        #[serde(rename = "totalBytes")]
        total_bytes: usize,
    },
    ImageChunk {
        #[serde(rename = "transferId")]
        transfer_id: String,
        seq: u32,
        #[serde(rename = "dataBase64")]
        data_base64: String,
    },
    ImageCommit {
        #[serde(rename = "transferId")]
        transfer_id: String,
    },
    ImageAbort {
        #[serde(rename = "transferId")]
        transfer_id: String,
    },
    CaptureImageUrl {
        input: CaptureImageUrlInput,
    },
    CaptureText {
        input: CaptureTextInput,
    },
    CaptureUrl {
        input: CaptureUrlInput,
    },
}

/// Compact `< 4 KiB` JSON response returned to the MV3 browser extension.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeResponse {
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) desktop_running: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) protocol_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) transfer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) seq: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) deduplicated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) queued_offline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message_key: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) message_params: Vec<String>,
}

impl NativeResponse {
    fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error_code: Some(code.into()),
            message: Some(truncate_text(&message.into(), MAX_RESPONSE_TEXT_CHARS)),
            ..Self::default()
        }
    }

    fn error_with_key(
        code: impl Into<String>,
        message: impl Into<String>,
        key: &'static str,
        params: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            ok: false,
            error_code: Some(code.into()),
            message: Some(truncate_text(&message.into(), MAX_RESPONSE_TEXT_CHARS)),
            message_key: Some(key.to_owned()),
            message_params: params
                .into_iter()
                .map(|param| truncate_text(&param, MAX_RESPONSE_TEXT_CHARS))
                .collect(),
            ..Self::default()
        }
    }

    fn from_iw_error(err: &IwError) -> Self {
        Self::error(err.code().as_str(), err.message())
    }
}

struct PendingTransfer {
    meta: CaptureImageMeta,
    total_bytes: usize,
    next_seq: u32,
    buffer: Vec<u8>,
    last_activity: Instant,
}

enum FrameRead {
    Eof,
    Message(Vec<u8>),
}

enum FrameError {
    TruncatedHeader,
    InvalidLength(usize),
    TruncatedBody,
    Io,
}

fn truncate_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let end = trimmed
        .char_indices()
        .nth(keep)
        .map_or(trimmed.len(), |(idx, _)| idx);
    format!("{}...", &trimmed[..end])
}

/// Detect whether CLI arguments represent a browser Native Messaging launch or
/// explicit `inflow native-host` invocation.
#[must_use]
pub fn parse_native_host_data_dir(argv: &[OsString]) -> Option<Option<PathBuf>> {
    let mut data_dir: Option<PathBuf> = None;
    let mut rest: Vec<String> = Vec::with_capacity(argv.len());
    let mut idx = 0;

    while idx < argv.len() {
        let arg = argv[idx].to_string_lossy();
        if matches!(arg.as_ref(), "--help" | "-h" | "--version" | "-V") {
            return None;
        }
        if arg == "--data-dir" {
            let next = argv.get(idx + 1)?;
            data_dir = Some(PathBuf::from(next));
            idx += 2;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--data-dir=") {
            data_dir = Some(PathBuf::from(value));
            idx += 1;
            continue;
        }
        rest.push(arg.into_owned());
        idx += 1;
    }

    let first = rest.first().map(String::as_str).unwrap_or("");
    if first == "native-host"
        || first.starts_with(CHROMIUM_ORIGIN_PREFIX)
        || first.starts_with(MOZ_ORIGIN_PREFIX)
    {
        return Some(data_dir);
    }

    let has_extension_origin = rest
        .iter()
        .any(|s| s.starts_with(CHROMIUM_ORIGIN_PREFIX) || s.starts_with(MOZ_ORIGIN_PREFIX));
    let has_parent_window = rest.iter().any(|s| s.starts_with(PARENT_WINDOW_PREFIX));
    if has_extension_origin && has_parent_window {
        return Some(data_dir);
    }

    let first_lower = first.to_ascii_lowercase();
    if first_lower.ends_with(FIREFOX_MANIFEST_SUFFIX)
        || first_lower.ends_with(SHARED_MANIFEST_SUFFIX)
    {
        return Some(data_dir);
    }

    None
}

/// Intercept browser Native Messaging invocations before locking CLI stdio or
/// initializing clap/MCP.
#[must_use]
pub fn run_native_host_if_requested(argv: &[OsString]) -> Option<ExitCode> {
    let data_dir = parse_native_host_data_dir(argv)?;
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let code = run_session(
        &mut stdin,
        &mut stdout,
        data_dir.as_deref(),
        DEFAULT_IDLE_TIMEOUT,
    );
    let _ = stdout.flush();
    Some(code)
}

/// Run one Native Messaging frame loop on injectable stdio streams.
pub(crate) fn run_session<R: Read + ?Sized, W: Write + ?Sized>(
    reader: &mut R,
    writer: &mut W,
    explicit_data_dir: Option<&Path>,
    idle_timeout: Duration,
) -> ExitCode {
    let mut transfers: HashMap<String, PendingTransfer> = HashMap::new();

    loop {
        match read_native_message(reader) {
            Ok(FrameRead::Eof) => return ExitCode::Ok,
            Ok(FrameRead::Message(payload)) => {
                prune_expired_transfers(&mut transfers, idle_timeout);
                let response = match serde_json::from_slice::<NativeRequest>(&payload) {
                    Ok(request) => handle_request(request, explicit_data_dir, &mut transfers),
                    Err(error) => NativeResponse::error_with_key(
                        "invalid_request",
                        format!("无法解析请求：{error}"),
                        "nativeErrInvalidRequest",
                        [error.to_string()],
                    ),
                };
                if write_native_message(writer, &response).is_err() {
                    return ExitCode::Failure;
                }
            }
            Err(FrameError::TruncatedHeader | FrameError::TruncatedBody) => {
                let _ = write_native_message(
                    writer,
                    &NativeResponse::error_with_key(
                        "invalid_frame",
                        "消息帧不完整",
                        "nativeErrFrameIncomplete",
                        [],
                    ),
                );
                return ExitCode::Invalid;
            }
            Err(FrameError::InvalidLength(len)) => {
                let _ = write_native_message(
                    writer,
                    &NativeResponse::error_with_key(
                        "input_too_large",
                        format!("单条消息长度超出允许范围：{len}"),
                        "nativeErrFrameTooLarge",
                        [len.to_string()],
                    ),
                );
                return ExitCode::Invalid;
            }
            Err(FrameError::Io) => return ExitCode::Failure,
        }
    }
}

fn read_native_message<R: Read + ?Sized>(reader: &mut R) -> Result<FrameRead, FrameError> {
    let mut header = [0u8; 4];
    let mut filled = 0;
    while filled < 4 {
        match reader.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Ok(FrameRead::Eof),
            Ok(0) => return Err(FrameError::TruncatedHeader),
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(FrameError::Io),
        }
    }

    let len = u32::from_le_bytes(header) as usize;
    if len == 0 || len > MAX_INCOMING_MESSAGE_BYTES {
        return Err(FrameError::InvalidLength(len));
    }

    let mut payload = vec![0u8; len];
    match reader.read_exact(&mut payload) {
        Ok(()) => Ok(FrameRead::Message(payload)),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Err(FrameError::TruncatedBody),
        Err(_) => Err(FrameError::Io),
    }
}

pub(crate) fn write_native_message<W: Write + ?Sized>(
    writer: &mut W,
    response: &NativeResponse,
) -> io::Result<()> {
    let json = serde_json::to_vec(response)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let len =
        u32::try_from(json.len()).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&json)?;
    writer.flush()
}

fn prune_expired_transfers(
    transfers: &mut HashMap<String, PendingTransfer>,
    idle_timeout: Duration,
) {
    transfers.retain(|_, entry| entry.last_activity.elapsed() <= idle_timeout);
}

fn handle_request(
    request: NativeRequest,
    explicit_data_dir: Option<&Path>,
    transfers: &mut HashMap<String, PendingTransfer>,
) -> NativeResponse {
    match request {
        NativeRequest::Ping => handle_ping(explicit_data_dir),
        NativeRequest::ImageBegin {
            transfer_id,
            meta,
            total_bytes,
        } => handle_image_begin(transfers, transfer_id, meta, total_bytes),
        NativeRequest::ImageChunk {
            transfer_id,
            seq,
            data_base64,
        } => handle_image_chunk(transfers, &transfer_id, seq, &data_base64),
        NativeRequest::ImageAbort { transfer_id } => {
            transfers.remove(transfer_id.trim());
            NativeResponse {
                ok: true,
                transfer_id: Some(transfer_id),
                ..NativeResponse::default()
            }
        }
        NativeRequest::ImageCommit { transfer_id } => {
            handle_image_commit(explicit_data_dir, transfers, &transfer_id)
        }
        NativeRequest::CaptureImageUrl { mut input } => {
            input.source_app = Some("browser_extension".to_owned());
            input.enqueue_parse = true;
            deliver_capture(
                explicit_data_dir,
                IngressRequest::CaptureImageUrl {
                    input: input.clone(),
                },
                Vec::new(),
                |core, _bin| {
                    let captured = core.capture_image_url(input)?;
                    Ok(OfflineCaptureOutcome {
                        item_id: captured.item.id,
                        title: captured.item.title,
                        deduplicated: captured.deduplicated,
                        message: if captured.deduplicated {
                            "图片已在信息流中".to_owned()
                        } else {
                            "已添加到信息流，下次打开桌面端后自动解析".to_owned()
                        },
                        message_key: if captured.deduplicated {
                            "nativeImageDeduplicated"
                        } else {
                            "nativeCapturedOffline"
                        },
                    })
                },
            )
        }
        NativeRequest::CaptureText { mut input } => {
            input.source_app = Some("browser_extension".to_owned());
            deliver_capture(
                explicit_data_dir,
                IngressRequest::CaptureText {
                    input: input.clone(),
                },
                Vec::new(),
                |core, _bin| {
                    let captured = core.desktop_capture_text(input)?;
                    Ok(OfflineCaptureOutcome {
                        item_id: captured.item.id,
                        title: captured.item.title,
                        deduplicated: false,
                        message: "已添加到信息流，下次打开桌面端后自动解析".to_owned(),
                        message_key: "nativeCapturedOffline",
                    })
                },
            )
        }
        NativeRequest::CaptureUrl { mut input } => {
            input.source_app = Some("browser_extension".to_owned());
            input.enqueue_fetch = true;
            deliver_capture(
                explicit_data_dir,
                IngressRequest::CaptureUrl {
                    input: input.clone(),
                },
                Vec::new(),
                |core, _bin| {
                    let captured = core.desktop_capture_url(input)?;
                    Ok(OfflineCaptureOutcome {
                        item_id: captured.item.id,
                        title: captured.item.title,
                        deduplicated: false,
                        message: "已添加到信息流，下次打开桌面端后自动解析".to_owned(),
                        message_key: "nativeCapturedOffline",
                    })
                },
            )
        }
    }
}

fn handle_ping(explicit_data_dir: Option<&Path>) -> NativeResponse {
    let data_dir = match resolve_ingress_data_dir(explicit_data_dir) {
        Ok(dir) => dir,
        Err(err) => return NativeResponse::from_iw_error(&err),
    };
    let desktop_running = matches!(
        ingress::try_send(&data_dir, &IngressRequest::Ping, &[], PING_TIMEOUT),
        IngressSendOutcome::Responded(IngressResponse::Pong { .. })
    );
    NativeResponse {
        ok: true,
        desktop_running: Some(desktop_running),
        version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        protocol_version: Some(INGRESS_PROTOCOL_VERSION),
        message: Some(if desktop_running {
            "桌面端运行中".to_owned()
        } else {
            "桌面端未运行（将使用离线队列）".to_owned()
        }),
        message_key: Some(
            if desktop_running {
                "nativePingOnline"
            } else {
                "nativePingOffline"
            }
            .to_owned(),
        ),
        ..NativeResponse::default()
    }
}

fn handle_image_begin(
    transfers: &mut HashMap<String, PendingTransfer>,
    transfer_id: String,
    meta: CaptureImageMeta,
    total_bytes: usize,
) -> NativeResponse {
    let trimmed_id = transfer_id.trim();
    if trimmed_id.is_empty() || trimmed_id.len() > MAX_TRANSFER_ID_BYTES {
        return NativeResponse::error_with_key(
            "validation_error",
            "transferId 长度不合法",
            "nativeErrInvalidTransferId",
            [],
        );
    }
    if transfers.contains_key(trimmed_id) {
        return NativeResponse::error_with_key(
            "duplicate_transfer",
            "传输会话已存在",
            "nativeErrDuplicateTransfer",
            [],
        );
    }
    if transfers.len() >= MAX_CONCURRENT_TRANSFERS {
        return NativeResponse::error_with_key(
            "too_many_transfers",
            "并发上传任务过多，请稍后重试",
            "nativeErrTooManyTransfers",
            [],
        );
    }
    if total_bytes == 0 || total_bytes > MAX_IMAGE_INPUT_BYTES {
        return NativeResponse::error_with_key(
            "input_too_large",
            format!("图片大小超出允许范围（最大 {MAX_IMAGE_INPUT_BYTES} 字节）"),
            "nativeErrImageTooLarge",
            [MAX_IMAGE_INPUT_BYTES.to_string()],
        );
    }

    transfers.insert(
        trimmed_id.to_owned(),
        PendingTransfer {
            meta,
            total_bytes,
            next_seq: 0,
            buffer: Vec::with_capacity(total_bytes.min(1024 * 1024)),
            last_activity: Instant::now(),
        },
    );
    NativeResponse {
        ok: true,
        transfer_id: Some(trimmed_id.to_owned()),
        ..NativeResponse::default()
    }
}

fn handle_image_chunk(
    transfers: &mut HashMap<String, PendingTransfer>,
    transfer_id: &str,
    seq: u32,
    data_base64: &str,
) -> NativeResponse {
    let trimmed_id = transfer_id.trim();
    let Some(expected_seq) = transfers.get(trimmed_id).map(|t| t.next_seq) else {
        return NativeResponse::error_with_key(
            "transfer_not_found",
            "未找到对应的分片传输会话",
            "nativeErrTransferNotFound",
            [],
        );
    };
    if seq != expected_seq {
        transfers.remove(trimmed_id);
        return NativeResponse::error_with_key(
            "invalid_chunk_sequence",
            format!("分片序号错误：期望 {expected_seq}，收到 {seq}"),
            "nativeErrInvalidChunkSeq",
            [expected_seq.to_string(), seq.to_string()],
        );
    }
    let Ok(decoded) = BASE64_STANDARD.decode(data_base64.trim()) else {
        transfers.remove(trimmed_id);
        return NativeResponse::error_with_key(
            "invalid_base64",
            "分片 Base64 数据解码失败",
            "nativeErrInvalidBase64",
            [],
        );
    };
    if decoded.is_empty() {
        transfers.remove(trimmed_id);
        return NativeResponse::error_with_key(
            "validation_error",
            "分片内容不能为空",
            "nativeErrEmptyChunk",
            [],
        );
    }

    let Some(entry) = transfers.get_mut(trimmed_id) else {
        return NativeResponse::error_with_key(
            "transfer_not_found",
            "未找到对应的分片传输会话",
            "nativeErrTransferNotFound",
            [],
        );
    };
    let next_len = entry.buffer.len().saturating_add(decoded.len());
    if next_len > entry.total_bytes {
        transfers.remove(trimmed_id);
        return NativeResponse::error_with_key(
            "chunk_overflow",
            "分片总字节数超过声明长度",
            "nativeErrChunkOverflow",
            [],
        );
    }

    entry.buffer.extend_from_slice(&decoded);
    entry.next_seq = entry.next_seq.saturating_add(1);
    entry.last_activity = Instant::now();

    NativeResponse {
        ok: true,
        transfer_id: Some(trimmed_id.to_owned()),
        seq: Some(seq),
        ..NativeResponse::default()
    }
}

fn handle_image_commit(
    explicit_data_dir: Option<&Path>,
    transfers: &mut HashMap<String, PendingTransfer>,
    transfer_id: &str,
) -> NativeResponse {
    let trimmed_id = transfer_id.trim();
    let Some(mut transfer) = transfers.remove(trimmed_id) else {
        return NativeResponse::error_with_key(
            "transfer_not_found",
            "未找到对应的分片传输会话",
            "nativeErrTransferNotFound",
            [],
        );
    };
    if transfer.buffer.len() != transfer.total_bytes {
        return NativeResponse::error_with_key(
            "incomplete_transfer",
            format!(
                "分片数据不完整：期望 {} 字节，实际 {} 字节",
                transfer.total_bytes,
                transfer.buffer.len()
            ),
            "nativeErrIncompleteTransfer",
            [
                transfer.total_bytes.to_string(),
                transfer.buffer.len().to_string(),
            ],
        );
    }

    transfer.meta.source_app = Some("browser_extension".to_owned());
    transfer.meta.enqueue_parse = true;
    let meta = transfer.meta;
    let bytes = transfer.buffer;

    deliver_capture(
        explicit_data_dir,
        IngressRequest::CaptureImage { meta: meta.clone() },
        bytes,
        move |core, bin| {
            let captured = core.capture_image_bytes(CaptureImageInput { bytes: bin, meta })?;
            Ok(OfflineCaptureOutcome {
                item_id: captured.item.id,
                title: captured.item.title,
                deduplicated: captured.deduplicated,
                message: if captured.deduplicated {
                    "图片已在信息流中".to_owned()
                } else {
                    "已添加到信息流，下次打开桌面端后自动解析".to_owned()
                },
                message_key: if captured.deduplicated {
                    "nativeImageDeduplicated"
                } else {
                    "nativeCapturedOffline"
                },
            })
        },
    )
}

struct OfflineCaptureOutcome {
    item_id: String,
    title: String,
    deduplicated: bool,
    message: String,
    message_key: &'static str,
}

fn online_capture_message_key(
    request: &IngressRequest,
    deduplicated: bool,
) -> Option<&'static str> {
    match request {
        IngressRequest::CaptureImage { .. } | IngressRequest::CaptureImageUrl { .. } => {
            Some(if deduplicated {
                "nativeImageDeduplicated"
            } else {
                "nativeCapturedImage"
            })
        }
        IngressRequest::CaptureText { .. } => Some("nativeCapturedText"),
        IngressRequest::CaptureUrl { .. } => Some("nativeCapturedWebpage"),
        _ => deduplicated.then_some("nativeImageDeduplicated"),
    }
}

fn deliver_online_request(
    data_dir: &Path,
    request: &IngressRequest,
    bin: &[u8],
    capture_timeout: Duration,
) -> NativeResponse {
    match ingress::try_send(data_dir, request, bin, capture_timeout) {
        IngressSendOutcome::Responded(IngressResponse::Ok {
            message,
            item_id,
            deduplicated,
            ..
        }) => NativeResponse {
            ok: true,
            item_id,
            deduplicated: Some(deduplicated),
            queued_offline: Some(false),
            message: Some(truncate_text(&message, MAX_RESPONSE_TEXT_CHARS)),
            message_key: online_capture_message_key(request, deduplicated).map(str::to_owned),
            ..NativeResponse::default()
        },
        IngressSendOutcome::Responded(IngressResponse::Err { code, message }) => {
            // Live desktop actively rejected this capture: surface its error
            // without duplicating work into an offline fallback transaction.
            NativeResponse::error(code, message)
        }
        IngressSendOutcome::Responded(IngressResponse::Pong { .. })
        | IngressSendOutcome::TransportError(_)
        | IngressSendOutcome::Unavailable => NativeResponse::error_with_key(
            "desktop_ipc_error",
            "桌面端处理超时或连接中断，为避免重复写入未执行离线保存，请在桌面端确认结果。",
            "nativeErrDesktopIpc",
            [],
        ),
    }
}

fn deliver_capture<F>(
    explicit_data_dir: Option<&Path>,
    request: IngressRequest,
    bin: Vec<u8>,
    offline_fn: F,
) -> NativeResponse
where
    F: FnOnce(&IwCore, Vec<u8>) -> Result<OfflineCaptureOutcome, IwError>,
{
    let capture_timeout = if matches!(request, IngressRequest::CaptureImageUrl { .. }) {
        IMAGE_URL_CAPTURE_TIMEOUT
    } else {
        CAPTURE_TIMEOUT
    };
    deliver_capture_with_timeouts(
        explicit_data_dir,
        request,
        bin,
        PING_TIMEOUT,
        capture_timeout,
        OFFLINE_STARTUP_LOCK_TIMEOUT,
        offline_fn,
    )
}

fn deliver_capture_with_timeouts<F>(
    explicit_data_dir: Option<&Path>,
    request: IngressRequest,
    bin: Vec<u8>,
    ping_timeout: Duration,
    capture_timeout: Duration,
    lock_timeout: Duration,
    offline_fn: F,
) -> NativeResponse
where
    F: FnOnce(&IwCore, Vec<u8>) -> Result<OfflineCaptureOutcome, IwError>,
{
    let data_dir = match resolve_ingress_data_dir(explicit_data_dir) {
        Ok(dir) => dir,
        Err(err) => return NativeResponse::from_iw_error(&err),
    };

    match ingress::try_send(&data_dir, &IngressRequest::Ping, &[], ping_timeout) {
        IngressSendOutcome::Responded(IngressResponse::Pong { .. }) => {
            return deliver_online_request(&data_dir, &request, &bin, capture_timeout);
        }
        IngressSendOutcome::Responded(IngressResponse::Err { code, message }) => {
            return NativeResponse::error(code, message);
        }
        IngressSendOutcome::TransportError(err) => return NativeResponse::from_iw_error(&err),
        IngressSendOutcome::Unavailable
        | IngressSendOutcome::Responded(IngressResponse::Ok { .. }) => {}
    }

    let Some(_lock) = StartupLock::acquire(&data_dir, lock_timeout) else {
        if matches!(
            ingress::try_send(&data_dir, &IngressRequest::Ping, &[], ping_timeout),
            IngressSendOutcome::Responded(IngressResponse::Pong { .. })
        ) {
            return deliver_online_request(&data_dir, &request, &bin, capture_timeout);
        }
        return NativeResponse::error_with_key(
            "desktop_starting",
            "桌面端正在启动中，请稍后重试。",
            "nativeErrDesktopStarting",
            [],
        );
    };

    // Re-probe inside StartupLock in case desktop finished binding just before lock acquisition.
    if matches!(
        ingress::try_send(&data_dir, &IngressRequest::Ping, &[], ping_timeout),
        IngressSendOutcome::Responded(IngressResponse::Pong { .. })
    ) {
        drop(_lock);
        return deliver_online_request(&data_dir, &request, &bin, capture_timeout);
    }

    let core = match IwCore::open(Some(&data_dir)) {
        Ok(core) => core,
        Err(err) => return NativeResponse::from_iw_error(&err),
    };
    let result = offline_fn(&core, bin);
    core.shutdown();

    match result {
        Ok(outcome) => NativeResponse {
            ok: true,
            item_id: Some(outcome.item_id),
            title: Some(truncate_text(&outcome.title, MAX_RESPONSE_TEXT_CHARS)),
            deduplicated: Some(outcome.deduplicated),
            queued_offline: Some(true),
            message: Some(truncate_text(&outcome.message, MAX_RESPONSE_TEXT_CHARS)),
            message_key: Some(outcome.message_key.to_owned()),
            ..NativeResponse::default()
        },
        Err(err) => NativeResponse::from_iw_error(&err),
    }
}

/// Convert exit code check for `run_session` convenience (kept alongside existing CLI).
#[allow(dead_code)]
fn _map_iw_error_exit(error: &IwError) -> ExitCode {
    exit_code_for(error)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use inflow_core::ingress::IngressServer;
    use inflow_testkit::TempDataDir;

    use super::*;

    const MINIMAL_1X1_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 144, 40, 187, 244,
        31, 0, 4, 106, 2, 96, 166, 234, 200, 235, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    fn encode_frames(messages: &[serde_json::Value]) -> Vec<u8> {
        let mut out = Vec::new();
        for msg in messages {
            let json = serde_json::to_vec(msg).expect("serialize test message");
            out.extend_from_slice(&(json.len() as u32).to_le_bytes());
            out.extend_from_slice(&json);
        }
        out
    }

    fn decode_frames(mut raw: &[u8]) -> Vec<NativeResponse> {
        let mut responses = Vec::new();
        while !raw.is_empty() {
            assert!(raw.len() >= 4, "truncated response header");
            let len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
            raw = &raw[4..];
            assert!(raw.len() >= len, "truncated response body");
            let frame = &raw[..len];
            assert!(
                frame.len() < 4096,
                "native response exceeded 4 KiB budget: {} bytes",
                frame.len()
            );
            let parsed: NativeResponse =
                serde_json::from_slice(frame).expect("decode response json");
            responses.push(parsed);
            raw = &raw[len..];
        }
        responses
    }

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn detects_explicit_chromium_and_firefox_native_host_invocations_only() {
        assert_eq!(
            parse_native_host_data_dir(&os_args(&["native-host"])),
            Some(None)
        );
        assert_eq!(
            parse_native_host_data_dir(&os_args(&["--data-dir", r"D:\data", "native-host"])),
            Some(Some(PathBuf::from(r"D:\data")))
        );
        assert_eq!(
            parse_native_host_data_dir(&os_args(&[
                "chrome-extension://aighemglggbcphhpfhmagdcjmmlfgdkn/",
                "--parent-window=12345"
            ])),
            Some(None)
        );
        assert_eq!(
            parse_native_host_data_dir(&os_args(&[
                "--parent-window=99",
                "chrome-extension://aighemglggbcphhpfhmagdcjmmlfgdkn/"
            ])),
            Some(None)
        );
        assert_eq!(
            parse_native_host_data_dir(&os_args(&[
                r"C:\Users\u\AppData\Roaming\inflow\native-messaging\com.inflow.desktop.firefox.json",
                "clipper@inflow.app"
            ])),
            Some(None)
        );

        assert_eq!(
            parse_native_host_data_dir(&os_args(&["native-host", "--help"])),
            None
        );
        assert_eq!(parse_native_host_data_dir(&os_args(&["list"])), None);
        assert_eq!(
            parse_native_host_data_dir(&os_args(&["add-text", "com.inflow.desktop.json"])),
            None
        );
    }

    #[test]
    fn chunked_image_transfer_rejects_oversize_out_of_order_overflow_and_incomplete() {
        let dir = TempDataDir::new();
        let reqs = [
            serde_json::json!({
                "type": "image_begin",
                "transferId": "oversize",
                "totalBytes": MAX_IMAGE_INPUT_BYTES + 1,
                "meta": {}
            }),
            serde_json::json!({
                "type": "image_begin",
                "transferId": "seq-bad",
                "totalBytes": 6,
                "meta": {}
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "seq-bad",
                "seq": 1,
                "dataBase64": BASE64_STANDARD.encode(b"abc")
            }),
            serde_json::json!({
                "type": "image_begin",
                "transferId": "overflow",
                "totalBytes": 4,
                "meta": {}
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "overflow",
                "seq": 0,
                "dataBase64": BASE64_STANDARD.encode(b"hello")
            }),
            serde_json::json!({
                "type": "image_begin",
                "transferId": "incomplete",
                "totalBytes": 10,
                "meta": {}
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "incomplete",
                "seq": 0,
                "dataBase64": BASE64_STANDARD.encode(b"abc")
            }),
            serde_json::json!({
                "type": "image_commit",
                "transferId": "incomplete"
            }),
        ];

        let raw_in = encode_frames(&reqs);
        let mut cursor = Cursor::new(raw_in);
        let mut out = Vec::new();
        let code = run_session(
            &mut cursor,
            &mut out,
            Some(dir.path()),
            DEFAULT_IDLE_TIMEOUT,
        );
        assert_eq!(code, ExitCode::Ok);

        let resps = decode_frames(&out);
        assert_eq!(resps.len(), 8);
        assert!(!resps[0].ok);
        assert_eq!(resps[0].error_code.as_deref(), Some("input_too_large"));
        assert!(resps[1].ok);
        assert!(!resps[2].ok);
        assert_eq!(
            resps[2].error_code.as_deref(),
            Some("invalid_chunk_sequence")
        );
        assert!(resps[3].ok);
        assert!(!resps[4].ok);
        assert_eq!(resps[4].error_code.as_deref(), Some("chunk_overflow"));
        assert!(resps[5].ok);
        assert!(resps[6].ok);
        assert!(!resps[7].ok);
        assert_eq!(resps[7].error_code.as_deref(), Some("incomplete_transfer"));
    }

    #[test]
    fn chunked_image_transfer_expires_after_idle_timeout() {
        let dir = TempDataDir::new();
        let begin = encode_frames(&[serde_json::json!({
            "type": "image_begin",
            "transferId": "stale-1",
            "totalBytes": 4,
            "meta": {}
        })]);
        let commit = encode_frames(&[serde_json::json!({
            "type": "image_commit",
            "transferId": "stale-1"
        })]);

        let mut transfers = HashMap::new();
        let mut out1 = Vec::new();
        let mut cur1 = Cursor::new(begin);
        assert_eq!(
            run_session_with_map(
                &mut cur1,
                &mut out1,
                Some(dir.path()),
                Duration::from_millis(20),
                &mut transfers
            ),
            ExitCode::Ok
        );
        assert_eq!(transfers.len(), 1);

        std::thread::sleep(Duration::from_millis(40));

        let mut out2 = Vec::new();
        let mut cur2 = Cursor::new(commit);
        assert_eq!(
            run_session_with_map(
                &mut cur2,
                &mut out2,
                Some(dir.path()),
                Duration::from_millis(20),
                &mut transfers
            ),
            ExitCode::Ok
        );
        assert!(transfers.is_empty());
        let resps = decode_frames(&out2);
        assert_eq!(resps.len(), 1);
        assert!(!resps[0].ok);
        assert_eq!(resps[0].error_code.as_deref(), Some("transfer_not_found"));
    }

    #[cfg(test)]
    fn run_session_with_map<R: Read, W: Write>(
        reader: &mut R,
        writer: &mut W,
        explicit_data_dir: Option<&Path>,
        idle_timeout: Duration,
        transfers: &mut HashMap<String, PendingTransfer>,
    ) -> ExitCode {
        loop {
            match read_native_message(reader) {
                Ok(FrameRead::Eof) => return ExitCode::Ok,
                Ok(FrameRead::Message(payload)) => {
                    prune_expired_transfers(transfers, idle_timeout);
                    let response = match serde_json::from_slice::<NativeRequest>(&payload) {
                        Ok(request) => handle_request(request, explicit_data_dir, transfers),
                        Err(err) => NativeResponse::error("invalid_request", err.to_string()),
                    };
                    if write_native_message(writer, &response).is_err() {
                        return ExitCode::Failure;
                    }
                }
                Err(_) => return ExitCode::Invalid,
            }
        }
    }

    #[test]
    fn delivers_image_online_through_ingress_server_with_zero_offline_queue() {
        let dir = TempDataDir::new();
        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
        let received_srv = std::sync::Arc::clone(&received);

        let mut server = IngressServer::bind(dir.path(), move |req, bin| match req {
            IngressRequest::Ping => IngressResponse::Pong {
                version: "0.1.18".to_owned(),
                protocol_version: INGRESS_PROTOCOL_VERSION,
                pid: 42,
            },
            IngressRequest::CaptureImage { meta } => {
                assert_eq!(meta.source_app.as_deref(), Some("browser_extension"));
                assert!(meta.enqueue_parse);
                if meta.file_name.as_deref() == Some("reject.png") {
                    return IngressResponse::Err {
                        code: "validation_error".to_owned(),
                        message: "已由运行中的桌面端拒绝".to_owned(),
                    };
                }
                received_srv.lock().unwrap().push(bin);
                IngressResponse::Ok {
                    message: "已收入「chart.png」".to_owned(),
                    item_id: Some("item-online-1".to_owned()),
                    deduplicated: false,
                    count: 1,
                }
            }
            _ => IngressResponse::Err {
                code: "unsupported".to_owned(),
                message: "unexpected".to_owned(),
            },
        })
        .expect("bind ingress server");

        let split = MINIMAL_1X1_PNG.len() / 2;
        let reqs = [
            serde_json::json!({ "type": "ping" }),
            serde_json::json!({
                "type": "image_begin",
                "transferId": "t-ok",
                "totalBytes": MINIMAL_1X1_PNG.len(),
                "meta": { "fileName": "chart.png", "sourceApp": "tampered" }
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "t-ok",
                "seq": 0,
                "dataBase64": BASE64_STANDARD.encode(&MINIMAL_1X1_PNG[..split])
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "t-ok",
                "seq": 1,
                "dataBase64": BASE64_STANDARD.encode(&MINIMAL_1X1_PNG[split..])
            }),
            serde_json::json!({
                "type": "image_commit",
                "transferId": "t-ok"
            }),
            serde_json::json!({
                "type": "image_begin",
                "transferId": "t-reject",
                "totalBytes": MINIMAL_1X1_PNG.len(),
                "meta": { "fileName": "reject.png" }
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "t-reject",
                "seq": 0,
                "dataBase64": BASE64_STANDARD.encode(MINIMAL_1X1_PNG)
            }),
            serde_json::json!({
                "type": "image_commit",
                "transferId": "t-reject"
            }),
        ];

        let mut cursor = Cursor::new(encode_frames(&reqs));
        let mut out = Vec::new();
        let code = run_session(
            &mut cursor,
            &mut out,
            Some(dir.path()),
            DEFAULT_IDLE_TIMEOUT,
        );
        server.shutdown();

        assert_eq!(code, ExitCode::Ok);
        let resps = decode_frames(&out);
        assert_eq!(resps.len(), 8);
        assert!(resps[0].ok);
        assert_eq!(resps[0].desktop_running, Some(true));
        assert!(resps[4].ok);
        assert_eq!(resps[4].item_id.as_deref(), Some("item-online-1"));
        assert_eq!(resps[4].queued_offline, Some(false));
        assert_eq!(received.lock().unwrap().as_slice(), &[MINIMAL_1X1_PNG]);

        // Live desktop rejection must surface without offline fallback.
        assert!(!resps[7].ok);
        assert_eq!(resps[7].error_code.as_deref(), Some("validation_error"));
        assert_eq!(resps[7].queued_offline, None);
    }

    #[test]
    fn delivers_image_and_text_offline_when_desktop_is_not_running() {
        let dir = TempDataDir::new();
        let split = 28;
        let reqs = [
            serde_json::json!({ "type": "ping" }),
            serde_json::json!({
                "type": "image_begin",
                "transferId": "offline-img",
                "totalBytes": MINIMAL_1X1_PNG.len(),
                "meta": {
                    "fileName": "diagram.png",
                    "sourceUrl": "https://example.com/post"
                }
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "offline-img",
                "seq": 0,
                "dataBase64": BASE64_STANDARD.encode(&MINIMAL_1X1_PNG[..split])
            }),
            serde_json::json!({
                "type": "image_chunk",
                "transferId": "offline-img",
                "seq": 1,
                "dataBase64": BASE64_STANDARD.encode(&MINIMAL_1X1_PNG[split..])
            }),
            serde_json::json!({
                "type": "image_commit",
                "transferId": "offline-img"
            }),
            serde_json::json!({
                "type": "capture_text",
                "input": {
                    "text": "浏览器选中的段落笔记",
                    "title": "网页选段"
                }
            }),
        ];

        let mut cursor = Cursor::new(encode_frames(&reqs));
        let mut out = Vec::new();
        let code = run_session(
            &mut cursor,
            &mut out,
            Some(dir.path()),
            DEFAULT_IDLE_TIMEOUT,
        );
        assert_eq!(code, ExitCode::Ok);

        let resps = decode_frames(&out);
        assert_eq!(resps.len(), 6);
        assert_eq!(resps[0].desktop_running, Some(false));
        assert!(resps[4].ok);
        assert_eq!(resps[4].queued_offline, Some(true));
        let img_id = resps[4].item_id.clone().expect("image item id");
        assert!(resps[5].ok);
        assert_eq!(resps[5].queued_offline, Some(true));
        let text_id = resps[5].item_id.clone().expect("text item id");

        let core = IwCore::open(Some(dir.path())).expect("open offline db");
        let img_item = core
            .get_item(&img_id)
            .expect("stored image")
            .expect("image exists");
        assert_eq!(img_item.primary_type.as_str(), "image");
        let text_item = core
            .get_item(&text_id)
            .expect("stored text")
            .expect("text exists");
        assert_eq!(text_item.source.label, "浏览器扩展");
        core.shutdown();
    }

    #[test]
    fn post_write_timeout_surfaces_ipc_error_without_offline_duplicate_write() {
        let dir = TempDataDir::new();
        let mut server = IngressServer::bind(dir.path(), |req, _| match req {
            IngressRequest::Ping => IngressResponse::Pong {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                protocol_version: INGRESS_PROTOCOL_VERSION,
                pid: std::process::id(),
            },
            IngressRequest::CaptureText { .. } => {
                std::thread::sleep(Duration::from_millis(350));
                IngressResponse::Ok {
                    message: "late-ok".to_owned(),
                    item_id: Some("late-1".to_owned()),
                    deduplicated: false,
                    count: 1,
                }
            }
            _ => IngressResponse::Err {
                code: "unsupported".to_owned(),
                message: "unexpected".to_owned(),
            },
        })
        .expect("bind slow server");

        let resp = deliver_capture_with_timeouts(
            Some(dir.path()),
            IngressRequest::CaptureText {
                input: CaptureTextInput {
                    text: "不要双写到离线库".to_owned(),
                    title: None,
                    item_type: None,
                    security_level: None,
                    cloud_policy: None,
                    source_app: Some("browser_extension".to_owned()),
                    metadata: None,
                },
            },
            Vec::new(),
            Duration::from_millis(500),
            Duration::from_millis(80),
            Duration::from_millis(200),
            |core, _| {
                let captured = core.capture_text(CaptureTextInput {
                    text: "不要双写到离线库".to_owned(),
                    title: None,
                    item_type: None,
                    security_level: None,
                    cloud_policy: None,
                    source_app: Some("browser_extension".to_owned()),
                    metadata: None,
                })?;
                Ok(OfflineCaptureOutcome {
                    item_id: captured.item.id,
                    title: captured.item.title,
                    deduplicated: false,
                    message: "offline".to_owned(),
                    message_key: "nativeCapturedOffline",
                })
            },
        );
        server.shutdown();

        assert!(!resp.ok);
        assert_eq!(resp.error_code.as_deref(), Some("desktop_ipc_error"));
        assert_eq!(resp.message_key.as_deref(), Some("nativeErrDesktopIpc"));
        assert!(resp.message_params.is_empty());

        let core = IwCore::open(Some(dir.path())).expect("open offline db");
        let items = core.list(20, 0).expect("list items");
        assert!(
            items.is_empty(),
            "timeout after dispatch must never write an offline fallback copy"
        );
        core.shutdown();
    }

    #[test]
    fn responses_include_message_keys_and_omit_empty_message_params() {
        let dir = TempDataDir::new();

        let ping = handle_ping(Some(dir.path()));
        assert!(ping.ok);
        assert_eq!(ping.desktop_running, Some(false));
        assert_eq!(ping.message_key.as_deref(), Some("nativePingOffline"));
        let ping_json = serde_json::to_value(&ping).expect("serialize ping");
        assert_eq!(ping_json["messageKey"], "nativePingOffline");
        assert!(
            ping_json.get("messageParams").is_none(),
            "empty messageParams should be omitted from JSON"
        );

        let mut transfers = HashMap::new();
        let bad_begin =
            handle_image_begin(&mut transfers, "tx-1".to_owned(), Default::default(), 0);
        assert!(!bad_begin.ok);
        assert_eq!(
            bad_begin.message_key.as_deref(),
            Some("nativeErrImageTooLarge")
        );
        assert_eq!(
            bad_begin.message_params,
            vec![MAX_IMAGE_INPUT_BYTES.to_string()]
        );
        let bad_begin_json = serde_json::to_value(&bad_begin).expect("serialize bad begin");
        assert_eq!(
            bad_begin_json["messageParams"],
            serde_json::json!([MAX_IMAGE_INPUT_BYTES.to_string()])
        );

        // Offline image capture + deduplicated capture keys.
        let begin_ok = handle_image_begin(
            &mut transfers,
            "tx-img".to_owned(),
            CaptureImageMeta {
                file_name: Some("pixel.png".to_owned()),
                ..Default::default()
            },
            MINIMAL_1X1_PNG.len(),
        );
        assert!(begin_ok.ok);
        let chunk_ok = handle_image_chunk(
            &mut transfers,
            "tx-img",
            0,
            &BASE64_STANDARD.encode(MINIMAL_1X1_PNG),
        );
        assert!(chunk_ok.ok);
        let commit_first = handle_image_commit(Some(dir.path()), &mut transfers, "tx-img");
        assert!(commit_first.ok);
        assert_eq!(commit_first.deduplicated, Some(false));
        assert_eq!(
            commit_first.message_key.as_deref(),
            Some("nativeCapturedOffline")
        );

        let _ = handle_image_begin(
            &mut transfers,
            "tx-img-2".to_owned(),
            Default::default(),
            MINIMAL_1X1_PNG.len(),
        );
        let _ = handle_image_chunk(
            &mut transfers,
            "tx-img-2",
            0,
            &BASE64_STANDARD.encode(MINIMAL_1X1_PNG),
        );
        let commit_dup = handle_image_commit(Some(dir.path()), &mut transfers, "tx-img-2");
        assert!(commit_dup.ok);
        assert_eq!(commit_dup.deduplicated, Some(true));
        assert_eq!(
            commit_dup.message_key.as_deref(),
            Some("nativeImageDeduplicated")
        );

        // Truncated frame returns nativeErrFrameIncomplete.
        let mut reader = Cursor::new(vec![10u8, 0, 0, 0, b'{']);
        let mut out = Vec::new();
        let exit = run_session(
            &mut reader,
            &mut out,
            Some(dir.path()),
            DEFAULT_IDLE_TIMEOUT,
        );
        assert_eq!(exit, ExitCode::Invalid);
        let frame_len = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
        let frame_resp: NativeResponse =
            serde_json::from_slice(&out[4..4 + frame_len]).expect("decode frame response");
        assert_eq!(
            frame_resp.message_key.as_deref(),
            Some("nativeErrFrameIncomplete")
        );
    }
}
