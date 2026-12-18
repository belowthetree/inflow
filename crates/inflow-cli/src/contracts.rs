//! CLI/MCP shared boundary contracts.
//!
//! The binary owns argument parsing, presentation and process exit codes. It
//! never opens SQLite directly: every business operation goes through IwCore.
//!
//! Wire shapes:
//!
//! * success: `{"ok": true, "data": ...}` on stdout;
//! * failure: `{"ok": false, "error": {"code", "message", "details",
//!   "operation"?}}` on stderr.

use inflow_core::{ErrorCode, IwError, Locale};
use serde_json::{json, Map, Value};

/// Successful `--json` envelope.
#[must_use]
pub fn success_envelope(data: Value) -> Value {
    let mut envelope = Map::new();
    envelope.insert("ok".to_owned(), Value::Bool(true));
    envelope.insert("data".to_owned(), data);
    Value::Object(envelope)
}

/// Stable process exit codes used by the command-line adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    Ok = 0,
    Failure = 1,
    Usage = 2,
    NotFound = 3,
    Invalid = 4,
    Denied = 5,
}

impl ExitCode {
    /// The numeric process exit status.
    #[must_use]
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Keep a core error structured without copying secrets or local paths.
#[must_use]
pub fn error_envelope(error: &IwError) -> Value {
    error_detail(error, None)
}

/// The complete failure envelope with an optional operation context.
#[must_use]
pub fn failure_envelope(error: &IwError, operation: Option<&str>) -> Value {
    json!({
        "ok": false,
        "error": error_detail(error, operation),
    })
}

/// Failure envelope for errors created at the CLI boundary (usage errors).
#[must_use]
pub fn generic_failure_envelope(code: &str, message: &str, operation: Option<&str>) -> Value {
    let mut detail = Map::new();
    detail.insert("code".to_owned(), Value::String(code.to_owned()));
    detail.insert("message".to_owned(), Value::String(message.to_owned()));
    detail.insert("details".to_owned(), Value::Object(Map::new()));
    if let Some(operation) = operation {
        detail.insert("operation".to_owned(), Value::String(operation.to_owned()));
    }
    json!({"ok": false, "error": Value::Object(detail)})
}

fn error_detail(error: &IwError, operation: Option<&str>) -> Value {
    let mut detail = Map::new();
    detail.insert(
        "code".to_owned(),
        Value::String(error.code().as_str().to_owned()),
    );
    detail.insert(
        "message".to_owned(),
        Value::String(error.message().to_owned()),
    );
    detail.insert("details".to_owned(), Value::Object(error.details().clone()));
    if let Some(operation) = operation {
        detail.insert("operation".to_owned(), Value::String(operation.to_owned()));
    }
    Value::Object(detail)
}

/// Map one structured core error to the documented process exit code.
///
/// The mapping follows the legacy Python `_exit_code_for`: not-found codes are
/// `3`, input/validation codes `4`, policy refusals `5` and everything else
/// (storage, filesystem, internal, provider) `1`.
#[must_use]
pub fn exit_code_for(error: &IwError) -> ExitCode {
    match error.code() {
        ErrorCode::ItemNotFound
        | ErrorCode::JobNotFound
        | ErrorCode::AgentSessionNotFound
        | ErrorCode::AgentRunNotFound
        | ErrorCode::MemoryNotFound
        | ErrorCode::MemorySnapshotNotFound
        | ErrorCode::SubscriptionNotFound => ExitCode::NotFound,
        ErrorCode::ValidationError
        | ErrorCode::InvalidQuery
        | ErrorCode::InvalidUrl
        | ErrorCode::InvalidParams
        | ErrorCode::JobStateError
        | ErrorCode::RevisionConflict
        | ErrorCode::MemoryInvalidQuery
        | ErrorCode::MemoryInvalidRef
        | ErrorCode::MemoryCursorExpired
        | ErrorCode::MemoryScopeChanged
        | ErrorCode::MemoryRevisionConflict
        | ErrorCode::MemorySourceChanged
        | ErrorCode::MemoryActionConflict => ExitCode::Invalid,
        ErrorCode::SecurityViolation
        | ErrorCode::SecretNotSupported
        | ErrorCode::UnsupportedOperation
        | ErrorCode::MemoryConfirmationRequired
        | ErrorCode::MemoryDisabled
        | ErrorCode::MemorySuppressed
        | ErrorCode::MemorySuppressionKeyMissing
        | ErrorCode::MemoryCloudDenied => ExitCode::Denied,
        _ => ExitCode::Failure,
    }
}

/// Whether an add-like command must tell the user to run an explicit worker (default Chinese).
#[must_use]
pub fn pending_job_hint(has_pending_job: bool) -> Option<&'static str> {
    pending_job_hint_for(has_pending_job, Locale::ZhCn)
}

/// Localized variant of [`pending_job_hint`].
#[must_use]
pub const fn pending_job_hint_for(has_pending_job: bool, locale: Locale) -> Option<&'static str> {
    if !has_pending_job {
        return None;
    }
    Some(match locale {
        Locale::ZhCn => "任务已保存，运行 `inflow process` 或启动桌面处理。",
        Locale::En => "Task saved. Run `inflow process` or launch the desktop app to process.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_envelope_has_the_stable_ok_shape() {
        let value = success_envelope(Value::String("ok".to_owned()));
        assert_eq!(value["ok"], true);
        assert_eq!(value["data"], "ok");
    }

    #[test]
    fn add_hint_is_only_for_pending_work() {
        assert!(pending_job_hint(true).is_some());
        assert!(pending_job_hint(false).is_none());
    }

    #[test]
    fn failure_envelope_keeps_code_message_details_and_operation() {
        let error =
            IwError::validation("limit", "limit must be between 1 and 200").with_detail("max", 200);
        let envelope = failure_envelope(&error, Some("list"));
        assert_eq!(envelope["ok"], false);
        assert_eq!(envelope["error"]["code"], "validation_error");
        assert_eq!(
            envelope["error"]["message"],
            "limit must be between 1 and 200"
        );
        assert_eq!(envelope["error"]["details"]["field"], "limit");
        assert_eq!(envelope["error"]["details"]["max"], 200);
        assert_eq!(envelope["error"]["operation"], "list");
    }

    #[test]
    fn exit_codes_follow_the_legacy_categories() {
        assert_eq!(
            exit_code_for(&IwError::item_not_found("x")),
            ExitCode::NotFound
        );
        assert_eq!(
            exit_code_for(&IwError::job_not_found("x")),
            ExitCode::NotFound
        );
        assert_eq!(
            exit_code_for(&IwError::validation("title", "bad")),
            ExitCode::Invalid
        );
        assert_eq!(
            exit_code_for(&IwError::invalid_query("query", "empty")),
            ExitCode::Invalid
        );
        assert_eq!(
            exit_code_for(&IwError::secret_not_supported("secret")),
            ExitCode::Denied
        );
        assert_eq!(
            exit_code_for(&IwError::unsupported_operation("nope")),
            ExitCode::Denied
        );
        assert_eq!(exit_code_for(&IwError::storage("disk")), ExitCode::Failure);
        assert_eq!(exit_code_for(&IwError::internal("bug")), ExitCode::Failure);
    }

    #[test]
    fn generic_envelope_has_no_core_details() {
        let envelope = generic_failure_envelope("usage_error", "unknown command", None);
        assert_eq!(envelope["ok"], false);
        assert_eq!(envelope["error"]["code"], "usage_error");
        assert_eq!(envelope["error"]["details"], json!({}));
        assert!(envelope["error"].get("operation").is_none());
    }
}
