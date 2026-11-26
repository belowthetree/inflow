//! Discovery and validation of the local core connection file.
//!
//! The desktop never generates or stores a fixed token.  Every request reads
//! `<data_dir>/runtime/core.json`, validates it against `docs/ipc-contract.md`,
//! and keeps the token only in memory.  Token values must never be logged or
//! included in errors.

use super::error::{CoreError, CoreResult};
use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const PROTOCOL_VERSION: u64 = 1;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
pub const IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

const PIPE_PREFIX: &str = r"\\.\pipe\infoworld-";
const MIN_TOKEN_BYTES: usize = 32;

/// Runtime connection details resolved from `runtime/core.json`.
///
/// Deliberately does not implement `Debug`, so accidental `{:?}` logging cannot
/// reveal the token.
#[derive(Clone)]
pub struct CoreConnection {
    pub pipe_name: String,
    pub token: String,
    /// PID of the core that published this connection file.  Used to make sure
    /// a desktop-started sidecar is only ever asked to shut down when the
    /// discovery file still belongs to that child or one of its descendants
    /// (a venv console launcher runs the real interpreter as a child process).
    pub pid: u32,
}

/// Resolve the data directory using the same rules as the Python core.
pub fn default_data_dir() -> PathBuf {
    if let Some(value) = env::var_os("INFOWORLD_DATA_DIR") {
        let path = PathBuf::from(value);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }

    if let Some(value) = env::var_os("LOCALAPPDATA") {
        let path = PathBuf::from(value);
        if !path.as_os_str().is_empty() {
            return path.join("InfoWorld").join("data");
        }
    }

    if let Some(value) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        let path = PathBuf::from(value);
        if !path.as_os_str().is_empty() {
            return path
                .join(".local")
                .join("share")
                .join("InfoWorld")
                .join("data");
        }
    }

    PathBuf::from("InfoWorld").join("data")
}

pub fn connection_path(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime").join("core.json")
}

/// Read and validate the connection file, returning a connection ready for use.
pub fn load_connection(data_dir: &Path) -> CoreResult<CoreConnection> {
    let path = connection_path(data_dir);
    let text = fs::read_to_string(&path).map_err(|_| {
        CoreError::unavailable(
            "本地核心连接文件不存在。请先启动本地核心，或为桌面端配置可执行文件。",
        )
    })?;

    let value: Value = serde_json::from_str(&text)
        .map_err(|_| CoreError::unavailable("本地核心连接文件不是有效 JSON。"))?;
    let object = value
        .as_object()
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件格式无效。"))?;

    let protocol_version = object
        .get("protocol_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件缺少协议版本。"))?;
    if protocol_version != PROTOCOL_VERSION {
        return Err(CoreError::unavailable(format!(
            "本地核心协议版本不兼容（需要 {}）。",
            PROTOCOL_VERSION
        )));
    }

    let pipe_name = object
        .get("pipe_name")
        .and_then(Value::as_str)
        .filter(|name| is_valid_pipe_name(name))
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件中的管道名无效。"))?;

    let token = object
        .get("token")
        .and_then(Value::as_str)
        .filter(|value| is_valid_token(value))
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件中的令牌无效。"))?;

    let pid = object
        .get("pid")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0 && *value <= u32::MAX as u64)
        .ok_or_else(|| CoreError::unavailable("本地核心连接文件中的进程号无效。"))?;

    Ok(CoreConnection {
        pipe_name: pipe_name.to_string(),
        token: token.to_string(),
        pid: pid as u32,
    })
}

fn is_valid_pipe_name(name: &str) -> bool {
    match name.strip_prefix(PIPE_PREFIX) {
        Some(fingerprint) => {
            fingerprint.len() == 16
                && fingerprint
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }
        None => false,
    }
}

fn is_valid_token(token: &str) -> bool {
    token.len() >= MIN_TOKEN_BYTES
        && token.len() <= 256
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'='))
}
