//! Structured, cloneable errors with stable machine-readable codes.
//!
//! Every failure that crosses a crate boundary in inflow carries an
//! [`ErrorCode`] plus an optional map of JSON details, so CLI, MCP and the
//! desktop UI can react without parsing message text (plan §9, invariant 19:
//! the stable code set only ever grows).
//!
//! [`IwError`] is a plain struct rather than a `thiserror` enum on purpose:
//! errors must stay `Clone` (they are handed to several callers, buffered in
//! streams and re-serialised) and a source chain cannot be cloned. The
//! underlying cause is mapped to a stable code at the call site and, when it
//! matters, kept as `details["reason"]`.
//!
//! The code table in `ERROR_CODES.md` is generated from the legacy Python code
//! base; regenerate it instead of editing it by hand.

use serde::Serialize;
use serde_json::{Map, Value};
use std::fmt;

/// Expand a C-style enum whose variants each carry one stable snake_case code.
///
/// The macro guarantees the 1:1 mapping required by §9 invariant 19: `ALL`,
/// `as_str()` and the serde wire form are all derived from the same pairs, so a
/// variant cannot drift from its code.
macro_rules! error_codes {
    ($($variant:ident => $code:literal),+ $(,)?) => {
        /// Stable machine-readable error code (wire form: snake_case string).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
        pub enum ErrorCode {
            $(
                #[serde(rename = $code)]
                $variant,
            )+
        }

        impl ErrorCode {
            /// Every stable code, in declaration order (alphabetical).
            pub const ALL: &'static [ErrorCode] = &[$(ErrorCode::$variant),+];

            /// The stable snake_case wire string for this code.
            pub fn as_str(&self) -> &'static str {
                match self {
                    $(Self::$variant => $code,)+
                }
            }
        }

        #[cfg(test)]
        impl ErrorCode {
            /// The variant identifiers, for the variant/code correspondence test.
            const VARIANT_NAMES: &'static [&'static str] = &[$(stringify!($variant)),+];
        }
    };
}

error_codes! {
    AgentRunNotFound => "agent_run_not_found",
    AgentSessionNotFound => "agent_session_not_found",
    AsrFailed => "asr_failed",
    AsrNoText => "asr_no_text",
    BinaryContent => "binary_content",
    DataDirectoryError => "data_directory_error",
    DatabaseClosed => "database_closed",
    DirectoryCaptureUnsupported => "directory_capture_unsupported",
    DocxNoText => "docx_no_text",
    DuplicateTool => "duplicate_tool",
    EmbeddingDimensionMismatch => "embedding_dimension_mismatch",
    EmbeddingError => "embedding_error",
    EmbeddingProviderError => "embedding_provider_error",
    EmbeddingUnavailable => "embedding_unavailable",
    FilesystemError => "filesystem_error",
    HtmlNoText => "html_no_text",
    ImageOcrUnavailable => "image_ocr_unavailable",
    InfoworldError => "infoworld_error",
    InputTooLarge => "input_too_large",
    InternalError => "internal_error",
    InvalidDocx => "invalid_docx",
    InvalidEmbeddingDimensions => "invalid_embedding_dimensions",
    InvalidHtml => "invalid_html",
    InvalidInput => "invalid_input",
    InvalidJson => "invalid_json",
    InvalidModel3d => "invalid_model3d",
    InvalidOfficePackage => "invalid_office_package",
    InvalidParams => "invalid_params",
    InvalidPdf => "invalid_pdf",
    InvalidPptx => "invalid_pptx",
    InvalidQuery => "invalid_query",
    InvalidRagSettings => "invalid_rag_settings",
    InvalidUrl => "invalid_url",
    InvalidXlsx => "invalid_xlsx",
    ItemNotFound => "item_not_found",
    JobError => "job_error",
    JobNotFound => "job_not_found",
    JobStateError => "job_state_error",
    JsonTooDeep => "json_too_deep",
    LlmCancelled => "llm_cancelled",
    LlmError => "llm_error",
    LlmProviderError => "llm_provider_error",
    LlmUnavailable => "llm_unavailable",
    LeaseExpired => "lease_expired",
    MemoryActionConflict => "memory_action_conflict",
    MemoryCloudDenied => "memory_cloud_denied",
    MemoryConfirmationRequired => "memory_confirmation_required",
    MemoryCursorExpired => "memory_cursor_expired",
    MemoryDisabled => "memory_disabled",
    MemoryError => "memory_error",
    MemoryInvalidQuery => "memory_invalid_query",
    MemoryInvalidRef => "memory_invalid_ref",
    MemoryNotFound => "memory_not_found",
    MemoryRevisionConflict => "memory_revision_conflict",
    MemoryScopeChanged => "memory_scope_changed",
    MemorySnapshotNotFound => "memory_snapshot_not_found",
    MemorySourceChanged => "memory_source_changed",
    MemorySuppressed => "memory_suppressed",
    MemorySuppressionKeyMissing => "memory_suppression_key_missing",
    Model3dEmpty => "model3d_empty",
    Model3dTooComplex => "model3d_too_complex",
    ModelHttpError => "model_http_error",
    ModelRenderFailed => "model_render_failed",
    ModelRendererUnavailable => "model_renderer_unavailable",
    ObjectStoreError => "object_store_error",
    OcrFailed => "ocr_failed",
    OcrNoText => "ocr_no_text",
    OcrUnavailable => "ocr_unavailable",
    OfficeArchiveTooComplex => "office_archive_too_complex",
    OfficeArchiveTooLarge => "office_archive_too_large",
    ParseFailed => "parse_failed",
    ParserContractError => "parser_contract_error",
    ParserDependencyMissing => "parser_dependency_missing",
    ParserRegistrationError => "parser_registration_error",
    PdfEncrypted => "pdf_encrypted",
    PdfNoText => "pdf_no_text",
    PdfRenderFailed => "pdf_render_failed",
    PdfRendererUnavailable => "pdf_renderer_unavailable",
    PptxNoText => "pptx_no_text",
    RevisionConflict => "revision_conflict",
    RuntimeAclError => "runtime_acl_error",
    SchemaError => "schema_error",
    SecretNotSupported => "secret_not_supported",
    SecretStoreError => "secret_store_error",
    SecurityViolation => "security_violation",
    ServiceClosed => "service_closed",
    StorageError => "storage_error",
    StorageUpdateForbidden => "storage_update_forbidden",
    SubscriptionAuthError => "subscription_auth_error",
    SubscriptionNotFound => "subscription_not_found",
    SubscriptionSyncError => "subscription_sync_error",
    TextEncodingError => "text_encoding_error",
    TextTooLarge => "text_too_large",
    ToolError => "tool_error",
    TranscriptionUnavailable => "transcription_unavailable",
    UnsupportedEncoding => "unsupported_encoding",
    UnsupportedFormat => "unsupported_format",
    UnsupportedOperation => "unsupported_operation",
    ValidationError => "validation_error",
    VectorIndexGenerationChanged => "vector_index_generation_changed",
    VectorIndexTooLarge => "vector_index_too_large",
    VectorIndexUnavailable => "vector_index_unavailable",
    XlsxNoText => "xlsx_no_text",
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An inflow error: a stable [`ErrorCode`], a human message and JSON details.
///
/// Wire shape (matches the legacy `InfoWorldError.to_dict()`):
///
/// ```json
/// {"code": "validation_error", "message": "title must not be empty", "details": {"field": "title"}}
/// ```
///
/// `details` is `{}` when empty. `Display` renders `"{code}: {message}"`,
/// matching the legacy `__str__`, and is safe to log. Messages must stay
/// log-safe: never embed secrets, tokens or absolute paths (plan §9,
/// invariant 10) — put the field name or a short reason in `details` instead.
///
/// `thiserror` provides the `Error`/`Display` impls; the type stays a plain
/// struct (not an enum) so it can be `Clone` and serialised.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct IwError {
    code: ErrorCode,
    message: String,
    details: Map<String, Value>,
}

impl IwError {
    /// Build an error from a code and a message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: Map::new(),
        }
    }

    /// Attach one JSON detail, replacing any previous value for `key`.
    #[must_use]
    pub fn with_detail(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.details.insert(key.into(), value.into());
        self
    }

    /// Build a field-scoped validation error (`details["field"] = field`).
    pub fn validation(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::field_scoped(ErrorCode::ValidationError, field, message)
    }

    /// Build an `invalid_url` error scoped to `field`.
    pub fn invalid_url(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::field_scoped(ErrorCode::InvalidUrl, field, message)
    }

    /// Build an `invalid_query` error scoped to `field`.
    pub fn invalid_query(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::field_scoped(ErrorCode::InvalidQuery, field, message)
    }

    /// Build an `invalid_params` error (bad or missing RPC/CLI arguments).
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParams, message)
    }

    /// Build an `unsupported_operation` error.
    pub fn unsupported_operation(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::UnsupportedOperation, message)
    }

    /// Build a `security_violation` error.
    pub fn security_violation(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::SecurityViolation, message)
    }

    /// Build a `service_closed` error.
    pub fn service_closed() -> Self {
        Self::new(ErrorCode::ServiceClosed, "service is closed")
    }

    /// Build an `item_not_found` error carrying `details["item_id"]`.
    pub fn item_not_found(id: impl fmt::Display) -> Self {
        let id = id.to_string();
        Self::new(ErrorCode::ItemNotFound, format!("item not found: {id}"))
            .with_detail("item_id", id)
    }

    /// Build a `job_not_found` error carrying `details["job_id"]`.
    pub fn job_not_found(id: impl fmt::Display) -> Self {
        let id = id.to_string();
        Self::new(ErrorCode::JobNotFound, format!("job not found: {id}")).with_detail("job_id", id)
    }

    /// Build an `agent_session_not_found` error carrying `details["session_id"]`.
    pub fn agent_session_not_found(id: impl fmt::Display) -> Self {
        let id = id.to_string();
        Self::new(
            ErrorCode::AgentSessionNotFound,
            format!("agent session not found: {id}"),
        )
        .with_detail("session_id", id)
    }

    /// Build an `agent_run_not_found` error carrying `details["run_id"]`.
    pub fn agent_run_not_found(id: impl fmt::Display) -> Self {
        let id = id.to_string();
        Self::new(
            ErrorCode::AgentRunNotFound,
            format!("agent run not found: {id}"),
        )
        .with_detail("run_id", id)
    }

    /// Build a `subscription_not_found` error carrying `details["subscription_id"]`.
    pub fn subscription_not_found(id: impl fmt::Display) -> Self {
        let id = id.to_string();
        Self::new(
            ErrorCode::SubscriptionNotFound,
            format!("subscription not found: {id}"),
        )
        .with_detail("subscription_id", id)
    }

    /// Build a `secret_not_supported` error.
    ///
    /// `detail` is the call-site explanation (the legacy code base used a
    /// different sentence per entry point, e.g. "secret items are not exposed
    /// through MCP"). Add `.with_detail("field", "security_level")` when the
    /// caller needs the legacy `details` shape.
    pub fn secret_not_supported(detail: impl fmt::Display) -> Self {
        Self::new(
            ErrorCode::SecretNotSupported,
            format!("secret content is not supported: {detail}"),
        )
    }

    /// Build a `storage_error` (SQLite / metadata store failure).
    pub fn storage(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::StorageError, message)
    }

    /// Build a `schema_error` (schema missing or newer than this application).
    pub fn schema(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::SchemaError, message)
    }

    /// Build an `object_store_error` (content-addressed object storage failed).
    pub fn object_store(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ObjectStoreError, message)
    }

    /// Build an `internal_error` (a bug or an impossible state, not user input).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InternalError, message)
    }

    /// The stable code.
    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// The human-readable message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The structured details (never contains secrets or absolute paths).
    pub fn details(&self) -> &Map<String, Value> {
        &self.details
    }

    /// Consume the error into its parts.
    pub fn into_parts(self) -> (ErrorCode, String, Map<String, Value>) {
        (self.code, self.message, self.details)
    }

    fn field_scoped(code: ErrorCode, field: impl Into<String>, message: impl Into<String>) -> Self {
        let mut error = Self::new(code, message);
        error
            .details
            .insert("field".to_owned(), Value::String(field.into()));
        error
    }
}

/// Crate-wide result alias.
pub type Result<T, E = IwError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Codes deleted by the M0 contract because the transport layer they
    /// describe no longer exists (pipes / connection files / JSON-RPC frames).
    const EXCLUDED: &[&str] = &[
        "ipc_error",
        "pipe_closed",
        "pipe_timeout",
        "pipe_unavailable",
        "pipe_access_denied",
        "pipe_create_failed",
        "pipe_event_failed",
        "pipe_io_error",
        "pipe_stopped",
        "invalid_frame",
        "empty_frame",
        "frame_too_large",
        "invalid_pipe_name",
        "named_pipe_unsupported",
        "method_not_found",
        "unsupported_protocol_version",
        "invalid_payload",
        "invalid_encoding",
        "invalid_response",
        "core_already_running",
        "core_not_running",
        "connection_file_error",
        "connection_file_write_failed",
        "connection_file_remove_failed",
        "invalid_connection_file",
        "instance_lock_error",
    ];

    #[test]
    fn all_codes_are_unique_and_bounded() {
        let mut seen = HashSet::new();
        for code in ErrorCode::ALL {
            assert!(seen.insert(code.as_str()), "duplicate code {code:?}");
        }
        assert_eq!(seen.len(), ErrorCode::ALL.len());
        // Keep in sync with crates/inflow-domain/ERROR_CODES.md.
        assert_eq!(ErrorCode::ALL.len(), 103);
    }

    #[test]
    fn as_str_matches_serde_wire_form() {
        for code in ErrorCode::ALL {
            let json = serde_json::to_string(code).expect("code must serialise");
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            let back: ErrorCode = serde_json::from_str(&json).expect("code must deserialise");
            assert_eq!(back, *code);
        }
    }

    #[test]
    fn variant_names_map_one_to_one_to_codes() {
        let to_snake = |name: &str| {
            let mut out = String::new();
            for (index, ch) in name.char_indices() {
                if ch.is_ascii_uppercase() {
                    if index != 0 {
                        out.push('_');
                    }
                    out.push(ch.to_ascii_lowercase());
                } else {
                    out.push(ch);
                }
            }
            out
        };

        assert_eq!(ErrorCode::VARIANT_NAMES.len(), ErrorCode::ALL.len());
        for (code, name) in ErrorCode::ALL.iter().zip(ErrorCode::VARIANT_NAMES) {
            assert_eq!(to_snake(name), code.as_str(), "{name} vs {code:?}");
            assert_eq!(format!("{code:?}"), *name);
        }
    }

    #[test]
    fn codes_are_snake_case_ascii() {
        for code in ErrorCode::ALL {
            let text = code.as_str();
            assert!(!text.is_empty());
            assert!(
                text.chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_'),
                "not snake_case: {text}"
            );
            assert!(!text.starts_with('_') && !text.ends_with('_'));
            assert!(!text.contains("__"));
        }
    }

    #[test]
    fn excluded_transport_codes_are_gone() {
        for excluded in EXCLUDED {
            assert!(
                !ErrorCode::ALL.iter().any(|code| code.as_str() == *excluded),
                "{excluded} must not be part of the stable set"
            );
            let wire = format!("\"{excluded}\"");
            assert!(
                serde_json::from_str::<ErrorCode>(&wire).is_err(),
                "{excluded} must not deserialise"
            );
        }
    }

    #[test]
    fn plan_mandated_domain_codes_exist() {
        const REQUIRED: &[&str] = &[
            "validation_error",
            "invalid_query",
            "invalid_url",
            "invalid_params",
            "security_violation",
            "item_not_found",
            "job_not_found",
            "agent_session_not_found",
            "agent_run_not_found",
            "secret_not_supported",
            "service_closed",
        ];
        for required in REQUIRED {
            assert!(
                ErrorCode::ALL.iter().any(|code| code.as_str() == *required),
                "missing {required}"
            );
        }
    }

    #[test]
    fn wire_shape_is_code_message_details() {
        let error = IwError::new(ErrorCode::ValidationError, "boom");
        assert_eq!(
            serde_json::to_string(&error).expect("serialise"),
            r#"{"code":"validation_error","message":"boom","details":{}}"#
        );

        let detailed = IwError::validation("title", "title must not be empty");
        assert_eq!(
            serde_json::to_string(&detailed).expect("serialise"),
            r#"{"code":"validation_error","message":"title must not be empty","details":{"field":"title"}}"#
        );
    }

    #[test]
    fn display_uses_code_prefix() {
        let error = IwError::validation("title", "title must not be empty");
        assert_eq!(
            error.to_string(),
            "validation_error: title must not be empty"
        );
        assert_eq!(ErrorCode::ItemNotFound.to_string(), "item_not_found");
        assert_eq!(
            IwError::service_closed().to_string(),
            "service_closed: service is closed"
        );
    }

    #[test]
    fn details_are_chained_and_typed() {
        let error = IwError::invalid_url("url", "url is malformed")
            .with_detail("reason", "port is not numeric")
            .with_detail("max_length", 4096)
            .with_detail("allowed", vec!["http", "https"]);

        assert_eq!(error.code(), ErrorCode::InvalidUrl);
        assert_eq!(error.message(), "url is malformed");
        assert_eq!(error.details()["field"], "url");
        assert_eq!(error.details()["reason"], "port is not numeric");
        assert_eq!(error.details()["max_length"], serde_json::json!(4096));
        assert_eq!(
            error.details()["allowed"],
            serde_json::json!(["http", "https"])
        );
    }

    #[test]
    fn field_scoped_constructors_set_field() {
        let cases = [
            IwError::validation("title", "bad"),
            IwError::invalid_url("url", "bad"),
            IwError::invalid_query("query", "bad"),
        ];
        let expected = [
            ErrorCode::ValidationError,
            ErrorCode::InvalidUrl,
            ErrorCode::InvalidQuery,
        ];
        for (error, code) in cases.into_iter().zip(expected) {
            assert_eq!(error.code(), code);
            assert!(error.details().get("field").is_some());
        }
        assert!(IwError::invalid_params("params must be an object")
            .details()
            .is_empty());
    }

    #[test]
    fn not_found_constructors_keep_the_id_in_details() {
        let item = IwError::item_not_found("123e4567-e89b-42d3-a456-426614174000");
        assert_eq!(item.code(), ErrorCode::ItemNotFound);
        assert_eq!(
            item.message(),
            "item not found: 123e4567-e89b-42d3-a456-426614174000"
        );
        assert_eq!(
            item.details()["item_id"],
            "123e4567-e89b-42d3-a456-426614174000"
        );

        let job = IwError::job_not_found("j-1");
        assert_eq!(job.code(), ErrorCode::JobNotFound);
        assert_eq!(job.details()["job_id"], "j-1");

        let session = IwError::agent_session_not_found("ses_1");
        assert_eq!(session.code(), ErrorCode::AgentSessionNotFound);
        assert_eq!(session.details()["session_id"], "ses_1");

        let run = IwError::agent_run_not_found("run-1");
        assert_eq!(run.code(), ErrorCode::AgentRunNotFound);
        assert_eq!(run.details()["run_id"], "run-1");

        let sub = IwError::subscription_not_found("123e4567-e89b-42d3-a456-426614174000");
        assert_eq!(sub.code(), ErrorCode::SubscriptionNotFound);
        assert_eq!(
            sub.details()["subscription_id"],
            "123e4567-e89b-42d3-a456-426614174000"
        );
    }

    #[test]
    fn secret_not_supported_keeps_the_call_site_detail() {
        let error = IwError::secret_not_supported("secret items are not exposed")
            .with_detail("field", "security_level");
        assert_eq!(error.code(), ErrorCode::SecretNotSupported);
        assert!(error.message().contains("secret items are not exposed"));
        assert_eq!(error.details()["field"], "security_level");
    }

    #[test]
    fn into_parts_returns_everything() {
        let error = IwError::schema("schema is newer").with_detail("found", 9);
        let (code, message, details) = error.into_parts();
        assert_eq!(code, ErrorCode::SchemaError);
        assert_eq!(message, "schema is newer");
        assert_eq!(details["found"], 9);
    }

    #[test]
    fn error_trait_object_is_usable_without_a_source_chain() {
        fn assert_error<E: std::error::Error + Send + Sync + 'static>() {}
        assert_error::<IwError>();

        let boxed: Box<dyn std::error::Error> = Box::new(IwError::internal("boom"));
        assert_eq!(boxed.to_string(), "internal_error: boom");
        assert!(boxed.source().is_none());
    }

    #[test]
    fn errors_are_cloneable() {
        let error = IwError::storage("disk full").with_detail("reason", "ENOSPC");
        let clone = error.clone();
        assert_eq!(clone.code(), error.code());
        assert_eq!(clone.message(), error.message());
        assert_eq!(clone.details(), error.details());
    }
}
