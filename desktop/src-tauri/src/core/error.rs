//! Stable, JSON-serialisable errors for the desktop -> local core bridge.
//!
//! Tauri serialises the `Err` value of a command as the rejection payload, so
//! this type is what `TauriDesktopBridge` receives in TypeScript.  Messages must
//! never contain the runtime token or raw connection-file contents.

use serde::Serialize;
use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, Serialize)]
pub struct CoreError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl CoreError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            details: None,
        }
    }

    /// Core cannot be reached, is not installed, timed out, or has a stale
    /// connection file.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new("core_unavailable", message)
    }

    /// The wire response was malformed or violated the IPC contract.
    pub fn ipc(message: impl Into<String>) -> Self {
        Self::new("ipc_error", message)
    }

    /// A domain validation error (empty text, invalid query, ...).
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid_input", message)
    }

    /// A stable domain "not found" error.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    /// The core rejected the request token.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new("unauthorized", message)
    }

    /// Any other application/storage failure reported by the core.
    pub fn core_error(message: impl Into<String>) -> Self {
        Self::new("core_error", message)
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CoreError {}

pub type CoreResult<T> = Result<T, CoreError>;
