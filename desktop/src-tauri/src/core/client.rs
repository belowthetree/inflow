//! Minimal Windows named-pipe JSON-RPC client.
//!
//! Frame layout: `4-byte unsigned big-endian length + UTF-8 JSON`.  One
//! connection carries exactly one request and one response, then both sides
//! close.  The client enforces the 8 MiB frame limit, request IDs, timeouts and
//! the stable error mapping from `docs/ipc-contract.md`.
//!
//! Only `std` is used for transport: a Windows named pipe is opened as a normal
//! file path.  Connect/read/write calls run on a short-lived worker thread so a
//! hung core can never block the Tauri command forever.  A timed-out blocking
//! OS call may leave its worker thread alive until the process exits; commands
//! themselves still return at the deadline.

use super::connection::{
    CoreConnection, CONNECT_TIMEOUT, IO_TIMEOUT, MAX_FRAME_BYTES, PROTOCOL_VERSION,
};
use super::error::{CoreError, CoreResult};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static REQUEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Send one JSON-RPC request and return its `result` value.
pub fn call(connection: &CoreConnection, method: &str, params: Value) -> CoreResult<Value> {
    call_with_timeouts(connection, method, params, CONNECT_TIMEOUT, IO_TIMEOUT)
}

/// Send one request with the normal connect deadline and a caller-specific I/O
/// deadline. Long-running agent/model calls use this without changing the
/// latency budget of ordinary library operations.
pub fn call_with_io_timeout(
    connection: &CoreConnection,
    method: &str,
    params: Value,
    io_timeout: Duration,
) -> CoreResult<Value> {
    call_with_timeouts(connection, method, params, CONNECT_TIMEOUT, io_timeout)
}

/// Ask a core to stop through the protocol, with short deadlines.
///
/// Used only for a sidecar this desktop process started itself; the caller
/// verifies that the discovery file belongs to the child or a descendant.  The
/// core writes its response before stopping, so a bounded wait is enough;
/// callers still fall back to terminating the child if it does not exit in
/// time.
pub fn shutdown(connection: &CoreConnection) -> CoreResult<()> {
    let result = call_with_timeouts(
        connection,
        "core.shutdown",
        json!({ "confirm": true }),
        Duration::from_secs(2),
        Duration::from_secs(5),
    )?;
    if result.get("stopping").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(CoreError::ipc("本地核心没有确认停止请求。"))
    }
}

fn call_with_timeouts(
    connection: &CoreConnection,
    method: &str,
    params: Value,
    connect_timeout: Duration,
    io_timeout: Duration,
) -> CoreResult<Value> {
    let request_id = next_request_id();
    let request = json!({
        "jsonrpc": "2.0",
        "id": request_id.clone(),
        "method": method,
        "params": params,
        "infoworld_token": connection.token.clone(),
    });
    let frame =
        serde_json::to_vec(&request).map_err(|_| CoreError::ipc("无法序列化本地核心请求。"))?;
    if frame.len() > MAX_FRAME_BYTES {
        return Err(CoreError::ipc("请求超过本地核心的 8 MiB 帧限制。"));
    }

    let pipe_name = connection.pipe_name.clone();
    let file = run_with_timeout(connect_timeout, move || {
        open_pipe(&pipe_name, connect_timeout)
    })?;
    let response = run_with_timeout(io_timeout, move || exchange(file, frame))?;

    if response.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(CoreError::ipc("本地核心响应缺少 JSON-RPC 2.0 标识。"));
    }
    if response.get("id").and_then(Value::as_str) != Some(request_id.as_str()) {
        return Err(CoreError::ipc("本地核心响应 ID 与请求不匹配。"));
    }
    if let Some(error) = response.get("error") {
        if !error.is_null() {
            return Err(map_rpc_error(error));
        }
    }

    response
        .get("result")
        .cloned()
        .ok_or_else(|| CoreError::ipc("本地核心响应缺少 result 字段。"))
}

/// Verify that the discovered core is alive and speaks the expected protocol.
pub fn ping(connection: &CoreConnection) -> CoreResult<()> {
    let result = call(connection, "ping", json!({}))?;
    let pong = result.get("pong").and_then(Value::as_bool) == Some(true);
    let version = result.get("protocol_version").and_then(Value::as_u64);
    if pong && version == Some(PROTOCOL_VERSION) {
        Ok(())
    } else {
        Err(CoreError::ipc("本地核心 ping 响应不符合协议。"))
    }
}

fn next_request_id() -> String {
    let sequence = REQUEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    format!("desktop-{}-{}-{}", std::process::id(), timestamp, sequence)
}

#[cfg(windows)]
fn open_pipe(pipe_name: &str, connect_timeout: Duration) -> CoreResult<std::fs::File> {
    // A busy pipe has no free server instance (ERROR_PIPE_BUSY = 231) or hit a
    // semaphore timeout (121).  Retry within the overall connect deadline;
    // ERROR_FILE_NOT_FOUND means no core is listening, so fail immediately.
    let deadline = Instant::now() + connect_timeout;
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe_name)
        {
            Ok(file) => return Ok(file),
            Err(error) => {
                let retryable = matches!(error.raw_os_error(), Some(121) | Some(231));
                if !retryable || Instant::now() >= deadline {
                    return Err(CoreError::unavailable(
                        "无法连接本地核心命名管道；请确认核心正在运行。",
                    ));
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[cfg(not(windows))]
fn open_pipe(_pipe_name: &str, _connect_timeout: Duration) -> CoreResult<std::fs::File> {
    Err(CoreError::unavailable(
        "当前平台不支持 InfoWorld 本地核心的 Windows 命名管道。",
    ))
}

fn exchange(mut file: std::fs::File, frame: Vec<u8>) -> CoreResult<Value> {
    let length =
        u32::try_from(frame.len()).map_err(|_| CoreError::ipc("本地核心请求长度超出限制。"))?;

    file.write_all(&length.to_be_bytes())
        .and_then(|_| file.write_all(&frame))
        .and_then(|_| file.flush())
        .map_err(|_| CoreError::unavailable("写入本地核心请求失败。"))?;

    let mut header = [0_u8; 4];
    file.read_exact(&mut header)
        .map_err(|_| CoreError::unavailable("读取本地核心响应失败。"))?;
    let response_length = u32::from_be_bytes(header) as usize;
    if response_length == 0 || response_length > MAX_FRAME_BYTES {
        return Err(CoreError::ipc("本地核心返回了无效的帧长度。"));
    }

    let mut body = vec![0_u8; response_length];
    file.read_exact(&mut body)
        .map_err(|_| CoreError::unavailable("读取本地核心响应失败。"))?;

    let value: Value =
        serde_json::from_slice(&body).map_err(|_| CoreError::ipc("本地核心返回了无效的 JSON。"))?;
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心响应的 JSON 不是对象。"));
    }
    Ok(value)
}

fn map_rpc_error(error: &Value) -> CoreError {
    let rpc_code = error.get("code").and_then(Value::as_i64);
    let data = error.get("data");
    let domain_code = data
        .and_then(|value| value.get("code"))
        .and_then(Value::as_str);
    let message = data
        .and_then(|value| value.get("message"))
        .and_then(Value::as_str)
        .or_else(|| error.get("message").and_then(Value::as_str))
        .unwrap_or("本地核心请求失败。");

    match rpc_code {
        Some(-32001) => CoreError::unauthorized(
            "本地核心拒绝了本次请求（令牌无效或核心已重启），请重试或重启本地核心。",
        ),
        Some(-32601) => CoreError::ipc("本地核心不支持该操作，请确认桌面端与核心版本一致。"),
        Some(-32700) | Some(-32600) => CoreError::ipc("本地核心拒绝了请求格式。"),
        _ => match domain_code {
            Some("validation_error")
            | Some("invalid_query")
            | Some("invalid_url")
            | Some("invalid_params")
            | Some("security_violation")
            | Some("secret_not_supported") => CoreError::invalid_input(message),
            Some("item_not_found")
            | Some("job_not_found")
            | Some("agent_session_not_found")
            | Some("agent_run_not_found") => CoreError::not_found(message),
            Some("service_closed") => {
                CoreError::unavailable("本地核心服务已关闭，请重启本地核心。")
            }
            _ => CoreError::core_error(message),
        },
    }
}

fn run_with_timeout<T, F>(timeout: Duration, task: F) -> CoreResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> CoreResult<T> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("infoworld-core-io".to_string())
        .spawn(move || {
            let _ = sender.send(task());
        })
        .map_err(|_| CoreError::unavailable("无法创建本地核心通信线程。"))?;

    match receiver.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(CoreError::unavailable(format!(
            "本地核心通信超时（{} 秒）。",
            timeout.as_secs()
        ))),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(CoreError::ipc("本地核心通信异常中止。")),
    }
}
