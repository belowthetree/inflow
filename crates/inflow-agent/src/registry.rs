//! Tool registration, permission checks, JSON-Schema validation, output
//! limiting and audit writes.
//!
//! The registry is the *only* place tools are invoked. A model or a
//! deterministic plan asks for a tool by name; the registry validates the
//! request against the [`AgentPolicy`], validates the arguments against the
//! tool's JSON-Schema subset, calls the handler, bounds the result size, and
//! writes one audit row for every attempt (including denials).
//!
//! ## Denials are data
//!
//! Policy denials and argument errors never become Rust errors. They return a
//! [`ToolOutcome`] with `ok == false`, a frozen domain [`IwError`] in
//! `error`, and a Python-compatible envelope in `output`:
//!
//! ```json
//! {"ok": false, "error": {"code": "tool_not_found", "message": "...",
//!                         "details": {}, "operation": "..."}}
//! ```
//!
//! The envelope `code` is one of the stable tool codes
//! ([`CODE_TOOL_NOT_FOUND`], [`CODE_SCOPE_NOT_ALLOWED`],
//! [`CODE_WRITE_NOT_ALLOWED`], [`CODE_CONFIRMATION_REQUIRED`],
//! [`CODE_INVALID_ARGUMENTS`], [`CODE_INTERNAL_ERROR`]) or the handler's own
//! domain code. These tool codes are *outcome* codes, not `inflow-domain`
//! `ErrorCode` variants (see `crates/inflow-domain/ERROR_CODES.md`), which is why
//! the envelope carries them while `error` uses the closest frozen domain code
//! (`tool_error` for denials, `validation_error` for arguments,
//! `internal_error` for a failed result, and the original domain error for a
//! handler failure).

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use inflow_domain::models::JsonMap;
use inflow_domain::{redact_sensitive, ErrorCode, IwError, Result};
use serde_json::Value;

use crate::audit::{AgentAuditStore, AuditEntry};
use crate::contracts::{
    AgentPolicy, AuditOutcome, ImageAttachment, Risk, ToolCallRecord, ToolContext, ToolOutcome,
    ToolSpec, DEFAULT_MAX_ARGUMENT_ITEMS, DEFAULT_MAX_ARGUMENT_STRING_CHARS,
    DEFAULT_SUMMARY_JSON_CHARS, DEFAULT_SUMMARY_STRING_CHARS, MAX_ACTOR_CHARS, MAX_SCOPE_CHARS,
    MAX_SESSION_ID_CHARS, MAX_TOOL_NAME_CHARS, MAX_TRACE_NAME_CHARS,
};

/// Stable outcome code for an unregistered tool.
pub const CODE_TOOL_NOT_FOUND: &str = "tool_not_found";
/// Stable outcome code for a tool whose scopes are not fully allowed.
pub const CODE_SCOPE_NOT_ALLOWED: &str = "scope_not_allowed";
/// Stable outcome code for a write tool when the policy disallows writes.
pub const CODE_WRITE_NOT_ALLOWED: &str = "write_not_allowed";
/// Stable outcome code for a risk level that needs explicit confirmation.
pub const CODE_CONFIRMATION_REQUIRED: &str = "confirmation_required";
/// Stable outcome code for arguments that fail the JSON-Schema subset.
pub const CODE_INVALID_ARGUMENTS: &str = "invalid_arguments";
/// Stable outcome code for any unexpected handler failure.
pub const CODE_INTERNAL_ERROR: &str = "internal_error";

/// Maximum nesting depth validated recursively in arguments and schemas.
pub const MAX_ARGUMENT_SCHEMA_DEPTH: usize = 12;

/// Keys whose string values are never shortened by the output limiter.
const EXEMPT_RESULT_KEYS: [&str; 4] = ["ok", "code", "id", "item_id"];

/// Argument names whose values never reach an audit row (any depth).
const SENSITIVE_ARGUMENT_KEYS: [&str; 4] = ["api_key", "token", "password", "secret"];

/// Maximum characters kept for one audited argument string.
const MAX_SUMMARY_STRING_CHARS: usize = DEFAULT_SUMMARY_STRING_CHARS;
/// Maximum characters kept for the encoded argument summary.
const MAX_SUMMARY_JSON_CHARS: usize = DEFAULT_SUMMARY_JSON_CHARS;
/// Maximum characters kept for an error message copied into diagnostics.
const MAX_ERROR_MESSAGE_CHARS: usize = 2_000;
/// Maximum characters kept for one sanitised error-detail string.
const MAX_ERROR_DETAIL_CHARS: usize = 2_000;
/// Maximum characters kept for an error-code string read from handler output.
const MAX_ERROR_CODE_CHARS: usize = 200;
/// Maximum nesting depth summarised for audit (deeper values become text).
const MAX_SUMMARY_DEPTH: usize = 10;

/// Identity-safe handler result accepted by [`ToolRegistry::register`].
///
/// Handlers may return a [`JsonMap`] (the Python shape) or a raw
/// [`serde_json::Value`]; both are wrapped into the `outcome.output` field.
/// Output returned by a tool handler: JSON envelope plus optional out-of-band images.
#[derive(Debug, Clone)]
pub struct ToolHandlerOutput {
    pub output: Value,
    pub attachments: Vec<ImageAttachment>,
}

impl ToolHandlerOutput {
    /// Wrap a plain JSON result with no out-of-band attachments.
    #[must_use]
    pub fn json(output: Value) -> Self {
        Self {
            output,
            attachments: Vec::new(),
        }
    }
}

/// Output accepted from a registered handler closure.
pub trait IntoHandlerOutput {
    /// Convert this handler result into the JSON envelope and optional attachments of a [`ToolOutcome`].
    fn into_output(self) -> ToolHandlerOutput;
}

impl IntoHandlerOutput for Value {
    fn into_output(self) -> ToolHandlerOutput {
        ToolHandlerOutput::json(self)
    }
}

impl IntoHandlerOutput for JsonMap {
    fn into_output(self) -> ToolHandlerOutput {
        ToolHandlerOutput::json(Value::Object(self))
    }
}

impl IntoHandlerOutput for ToolHandlerOutput {
    fn into_output(self) -> ToolHandlerOutput {
        self
    }
}

type Handler = Arc<dyn Fn(&JsonMap, &ToolContext) -> Result<ToolHandlerOutput> + Send + Sync>;

struct RegistryEntry {
    spec: ToolSpec,
    handler: Handler,
}

/// An ordered, name-unique collection of tool specs bound to their handlers.
///
/// Registration order is the stable listing order. The registry owns the only
/// reference to a handler, so the model can never call one directly: every
/// invocation goes through [`ToolRegistry::invoke`].
pub struct ToolRegistry {
    entries: Vec<RegistryEntry>,
    index: HashMap<String, usize>,
    audit: Option<AgentAuditStore>,
}

impl fmt::Debug for ToolRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToolRegistry")
            .field("tools", &self.names())
            .field("audit", &self.audit.is_some())
            .finish()
    }
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    /// Create an empty registry without an audit sink.
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: HashMap::new(),
            audit: None,
        }
    }

    /// Create an empty registry that writes every attempt to `audit`.
    #[must_use]
    pub fn with_audit(audit: AgentAuditStore) -> Self {
        Self {
            audit: Some(audit),
            ..Self::new()
        }
    }

    /// Replace (or remove) the registry-level audit sink.
    pub fn set_audit(&mut self, audit: Option<AgentAuditStore>) {
        self.audit = audit;
    }

    /// The registry-level audit sink, if one is configured.
    #[must_use]
    pub fn audit(&self) -> Option<&AgentAuditStore> {
        self.audit.as_ref()
    }

    // ------------------------------------------------------------------
    // Registration and lookup
    // ------------------------------------------------------------------

    /// Register `spec` with `handler`, rejecting invalid specs and duplicates.
    ///
    /// A duplicate name fails with the stable `duplicate_tool` domain code and
    /// leaves the existing registration untouched. The handler may return a
    /// [`JsonMap`] or a [`Value`]; see [`IntoHandlerOutput`].
    ///
    /// # Errors
    ///
    /// `validation_error` when the spec's name, description, scopes, JSON
    /// Schema shape or audit whitelists are invalid; `duplicate_tool` when the
    /// name is already registered.
    pub fn register<F, O>(&mut self, spec: ToolSpec, handler: F) -> Result<()>
    where
        F: Fn(&JsonMap, &ToolContext) -> Result<O> + Send + Sync + 'static,
        O: IntoHandlerOutput,
    {
        validate_tool_spec(&spec)?;
        if self.index.contains_key(&spec.name) {
            return Err(IwError::new(
                ErrorCode::DuplicateTool,
                format!("tool already registered: {}", spec.name),
            )
            .with_detail("tool", spec.name.clone())
            .with_detail("field", "name"));
        }
        let wrapped: Handler = Arc::new(move |arguments, context| {
            handler(arguments, context).map(IntoHandlerOutput::into_output)
        });
        let position = self.entries.len();
        self.index.insert(spec.name.clone(), position);
        self.entries.push(RegistryEntry {
            spec,
            handler: wrapped,
        });
        Ok(())
    }

    /// Return the tool named `name`, or `None` when it is unknown.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ToolSpec> {
        self.entry(name).map(|entry| &entry.spec)
    }

    /// Registered tool names in stable registration order.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|entry| entry.spec.name.as_str())
            .collect()
    }

    /// Registered specs in stable registration order.
    #[must_use]
    pub fn specs(&self) -> Vec<&ToolSpec> {
        self.entries.iter().map(|entry| &entry.spec).collect()
    }

    /// OpenAI-style function definitions for every registered tool.
    ///
    /// Each definition deep-copies the spec's parameter schema, so a provider
    /// adapter cannot mutate the registry's contract.
    #[must_use]
    pub fn parameters_schemas(&self) -> Vec<Value> {
        self.specs().into_iter().map(parameters_schema).collect()
    }

    /// Number of registered tools.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no tools are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn entry(&self, name: &str) -> Option<&RegistryEntry> {
        self.index
            .get(name)
            .and_then(|position| self.entries.get(*position))
    }

    // ------------------------------------------------------------------
    // Invocation
    // ------------------------------------------------------------------

    /// Validate and run one tool call, returning a controlled outcome.
    ///
    /// Fixed order: tool exists → every scope allowed → non-read tools need
    /// `allow_writes` → a required confirmation is present → JSON-Schema
    /// argument validation → handler. The handler is never called for an
    /// unknown, unauthorised, unconfirmed, or invalid request.
    ///
    /// `audit` overrides the registry-level sink for this call (the engine
    /// forwards the store it was constructed with). Denials are data: every
    /// tool-level failure is returned as `ok == false` with a frozen domain
    /// error and a Python-compatible envelope in `output`.
    ///
    /// A fully invalid [`AgentPolicy`] or [`ToolContext`] is a caller contract
    /// error: it returns `ok == false` with a `validation_error` domain error
    /// and no handler call, and is not audited.
    #[must_use]
    pub fn invoke(
        &self,
        name: &str,
        arguments: &JsonMap,
        context: &ToolContext,
        policy: &AgentPolicy,
        audit: Option<&AgentAuditStore>,
    ) -> ToolOutcome {
        if let Err(error) = validate_tool_context(context) {
            return ToolOutcome::failure(error);
        }
        if let Err(error) = validate_agent_policy(policy) {
            return ToolOutcome::failure(error);
        }
        let store = audit.or(self.audit.as_ref());
        let lookup_name = clipped_name(name);
        let tool_name = redact_sensitive(&lookup_name, MAX_TRACE_NAME_CHARS);

        let Some(entry) = self.entry(&lookup_name) else {
            let attempt = AttemptAudit::unknown(
                context,
                &tool_name,
                arguments,
                AuditOutcome::Denied,
                Some(CODE_TOOL_NOT_FOUND),
            );
            self.write_audit(store, &attempt);
            let details = detail_map([("tool", Value::String(tool_name.clone()))]);
            return failure_outcome(
                CODE_TOOL_NOT_FOUND,
                format!("tool is not registered: {tool_name}"),
                details,
                &tool_name,
                ErrorCode::ToolError,
            );
        };
        let spec = &entry.spec;

        // 1. Scope check: every scope required by the tool must be allowed.
        let missing: Vec<String> = spec
            .scopes
            .iter()
            .filter(|scope| !policy.allowed_scopes.contains(*scope))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let mut attempt = AttemptAudit::known(
                context,
                spec,
                &tool_name,
                arguments,
                AuditOutcome::Denied,
                Some(CODE_SCOPE_NOT_ALLOWED),
            );
            attempt.confirmed = false;
            self.write_audit(store, &attempt);
            let details = detail_map([
                ("tool", Value::String(tool_name.clone())),
                ("required_scopes", string_array(spec.scopes.iter())),
                ("missing_scopes", string_array(missing.iter())),
            ]);
            return failure_outcome(
                CODE_SCOPE_NOT_ALLOWED,
                "tool requires scopes that the policy does not allow",
                details,
                &tool_name,
                ErrorCode::ToolError,
            );
        }

        // 2. Write check: any non-read tool needs `allow_writes`.
        if spec.risk != Risk::Read && !policy.allow_writes {
            let mut attempt = AttemptAudit::known(
                context,
                spec,
                &tool_name,
                arguments,
                AuditOutcome::Denied,
                Some(CODE_WRITE_NOT_ALLOWED),
            );
            attempt.confirmed = false;
            self.write_audit(store, &attempt);
            let details = detail_map([
                ("tool", Value::String(tool_name.clone())),
                ("risk", Value::String(spec.risk.as_str().to_owned())),
            ]);
            return failure_outcome(
                CODE_WRITE_NOT_ALLOWED,
                "tool writes are disabled by policy",
                details,
                &tool_name,
                ErrorCode::ToolError,
            );
        }

        // 3. Confirmation check: a high-risk policy level or an explicit
        //    `spec.require_confirmation` needs a matching confirmation.
        let needs_confirmation = needs_confirmation(spec, policy);
        let confirmed = needs_confirmation && is_confirmed(&tool_name, context, policy);
        if needs_confirmation && !confirmed {
            let mut attempt = AttemptAudit::known(
                context,
                spec,
                &tool_name,
                arguments,
                AuditOutcome::NeedsConfirmation,
                Some(CODE_CONFIRMATION_REQUIRED),
            );
            attempt.confirmed = false;
            self.write_audit(store, &attempt);
            let details = detail_map([
                ("risk", Value::String(spec.risk.as_str().to_owned())),
                ("tool", Value::String(tool_name.clone())),
            ]);
            return failure_outcome(
                CODE_CONFIRMATION_REQUIRED,
                "tool requires explicit confirmation",
                details,
                &tool_name,
                ErrorCode::ToolError,
            );
        }

        // 4. Argument shape and JSON-Schema subset validation.
        if let Some(problem) = validate_arguments(arguments, &spec.parameters) {
            let mut attempt = AttemptAudit::known(
                context,
                spec,
                &tool_name,
                arguments,
                AuditOutcome::Error,
                Some(CODE_INVALID_ARGUMENTS),
            );
            attempt.confirmed = confirmed;
            self.write_audit(store, &attempt);
            return failure_outcome(
                CODE_INVALID_ARGUMENTS,
                problem.message,
                problem.details,
                &tool_name,
                ErrorCode::ValidationError,
            );
        }

        // 5. Call the handler. It only has a read-only borrow of the caller's
        //    arguments, so it cannot rewrite them behind the registry's back.
        let handler = Arc::clone(&entry.handler);
        let result = catch_unwind(AssertUnwindSafe(|| handler(arguments, context)));
        match result {
            Ok(Ok(ToolHandlerOutput {
                output: Value::Object(mut output),
                attachments,
            })) => {
                if !output.contains_key("ok") {
                    output.insert("ok".to_owned(), Value::Bool(true));
                }
                // The limiter walks the whole result; a malformed deep value
                // must become a controlled internal error, not a panic.
                let limited = catch_unwind(AssertUnwindSafe(|| {
                    limit_result(output, policy.max_tool_output_chars)
                }));
                let Ok(output) = limited else {
                    return self.internal_error_outcome(
                        store, context, spec, &tool_name, arguments, confirmed,
                    );
                };
                let ok = output.get("ok").and_then(Value::as_bool) != Some(false);
                if ok {
                    let mut attempt = AttemptAudit::known(
                        context,
                        spec,
                        &tool_name,
                        arguments,
                        AuditOutcome::Ok,
                        None,
                    );
                    attempt.confirmed = confirmed;
                    self.write_audit(store, &attempt);
                    ToolOutcome {
                        ok: true,
                        output: Value::Object(output),
                        error: None,
                        attachments,
                    }
                } else {
                    let error_code = result_error_code(&output);
                    let error = reported_failure_error(&output, spec.audit_error_details.as_ref());
                    let mut attempt = AttemptAudit::known(
                        context,
                        spec,
                        &tool_name,
                        arguments,
                        AuditOutcome::Error,
                        error_code.as_deref(),
                    );
                    attempt.confirmed = confirmed;
                    self.write_audit(store, &attempt);
                    ToolOutcome {
                        ok: false,
                        output: Value::Object(output),
                        error: Some(error),
                        attachments: Vec::new(),
                    }
                }
            }
            Ok(Ok(_other)) => {
                self.internal_error_outcome(store, context, spec, &tool_name, arguments, confirmed)
            }
            Ok(Err(error)) => {
                let code = error.code().as_str();
                let message = redact_sensitive(error.message(), MAX_ERROR_MESSAGE_CHARS);
                let details =
                    sanitize_error_details(error.details(), spec.audit_error_details.as_ref());
                let output = error_envelope(code, &message, &details, &tool_name);
                let mut safe_error = IwError::new(error.code(), message);
                for (key, value) in &details {
                    safe_error = safe_error.with_detail(key.clone(), value.clone());
                }
                let mut attempt = AttemptAudit::known(
                    context,
                    spec,
                    &tool_name,
                    arguments,
                    AuditOutcome::Error,
                    Some(code),
                );
                attempt.confirmed = confirmed;
                self.write_audit(store, &attempt);
                ToolOutcome {
                    ok: false,
                    output,
                    error: Some(safe_error),
                    attachments: Vec::new(),
                }
            }
            Err(_panic) => {
                let mut attempt = AttemptAudit::known(
                    context,
                    spec,
                    &tool_name,
                    arguments,
                    AuditOutcome::Error,
                    Some(CODE_INTERNAL_ERROR),
                );
                attempt.confirmed = confirmed;
                self.write_audit(store, &attempt);
                failure_outcome(
                    CODE_INTERNAL_ERROR,
                    "internal error",
                    JsonMap::new(),
                    &tool_name,
                    ErrorCode::InternalError,
                )
            }
        }
    }

    /// Build the audit-friendly [`ToolCallRecord`] for one attempt.
    ///
    /// Used by the engine's `tool_trace`. Arguments are summarised with the
    /// same masking/clipping rules as the audit log, so a trace never stores a
    /// secret or absolute path verbatim. Unknown tools use risk `read`, which
    /// matches the Python trace fallback.
    #[must_use]
    pub fn trace_record(
        &self,
        name: &str,
        arguments: &JsonMap,
        context: &ToolContext,
        policy: &AgentPolicy,
        outcome: &ToolOutcome,
    ) -> ToolCallRecord {
        let lookup_name = clipped_name(name);
        let spec = self.get(&lookup_name);
        let confirmed = spec.is_some_and(|spec| {
            needs_confirmation(spec, policy)
                && (context.confirmed_tools.contains(&spec.name)
                    || policy.confirmed_tools.contains(&spec.name))
        });
        ToolCallRecord {
            name: redact_sensitive(&lookup_name, MAX_TRACE_NAME_CHARS),
            ok: outcome.ok,
            error_code: outcome_error_code(outcome)
                .map(|code| redact_sensitive(code, MAX_TRACE_NAME_CHARS)),
            confirmed,
            arguments: summarize_arguments(arguments),
            risk: spec.map_or(Risk::Read, |spec| spec.risk),
        }
    }

    fn internal_error_outcome(
        &self,
        store: Option<&AgentAuditStore>,
        context: &ToolContext,
        spec: &ToolSpec,
        tool_name: &str,
        arguments: &JsonMap,
        confirmed: bool,
    ) -> ToolOutcome {
        let mut attempt = AttemptAudit::known(
            context,
            spec,
            tool_name,
            arguments,
            AuditOutcome::Error,
            Some(CODE_INTERNAL_ERROR),
        );
        attempt.confirmed = confirmed;
        self.write_audit(store, &attempt);
        failure_outcome(
            CODE_INTERNAL_ERROR,
            "tool returned an invalid result",
            JsonMap::new(),
            tool_name,
            ErrorCode::InternalError,
        )
    }

    fn write_audit(&self, store: Option<&AgentAuditStore>, attempt: &AttemptAudit<'_>) {
        let Some(store) = store else {
            return;
        };
        let summary = summarize_for_audit(attempt.arguments, attempt.audit_arguments);
        let entry = AuditEntry {
            session_id: &attempt.context.session_id,
            tool: attempt.tool,
            risk: attempt.risk,
            scopes: &attempt.scopes,
            arguments: &summary,
            outcome: attempt.outcome,
            error_code: attempt.error_code,
            confirmed: attempt.confirmed,
            actor: &attempt.context.actor,
        };
        // Best effort, exactly like Python: an audit failure must never change
        // the outcome of the invocation being audited.
        let _ = store.record(&entry);
    }
}

/// One pending audit row for an invocation attempt.
struct AttemptAudit<'a> {
    context: &'a ToolContext,
    tool: &'a str,
    risk: &'a str,
    scopes: Vec<String>,
    arguments: &'a JsonMap,
    outcome: AuditOutcome,
    error_code: Option<&'a str>,
    confirmed: bool,
    audit_arguments: Option<&'a BTreeSet<String>>,
}

impl<'a> AttemptAudit<'a> {
    fn unknown(
        context: &'a ToolContext,
        tool: &'a str,
        arguments: &'a JsonMap,
        outcome: AuditOutcome,
        error_code: Option<&'a str>,
    ) -> Self {
        Self {
            context,
            tool,
            risk: "unknown",
            scopes: Vec::new(),
            arguments,
            outcome,
            error_code,
            confirmed: false,
            audit_arguments: None,
        }
    }

    fn known(
        context: &'a ToolContext,
        spec: &'a ToolSpec,
        tool: &'a str,
        arguments: &'a JsonMap,
        outcome: AuditOutcome,
        error_code: Option<&'a str>,
    ) -> Self {
        Self {
            context,
            tool,
            risk: spec.risk.as_str(),
            scopes: spec.scopes.iter().cloned().collect(),
            arguments,
            outcome,
            error_code,
            confirmed: false,
            audit_arguments: spec.audit_arguments.as_ref(),
        }
    }
}

// ----------------------------------------------------------------------
// Public helpers
// ----------------------------------------------------------------------

/// Return the stable outcome code of a failed [`ToolOutcome`].
///
/// The code comes from the Python-compatible error envelope in `output`; when
/// no envelope is present (caller contract errors such as an invalid policy)
/// the domain error code is used instead. Successful outcomes return `None`.
#[must_use]
pub fn outcome_error_code(outcome: &ToolOutcome) -> Option<&str> {
    if outcome.ok {
        return None;
    }
    let from_envelope = outcome
        .output
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str);
    from_envelope.or_else(|| outcome.error.as_ref().map(|error| error.code().as_str()))
}

/// Return `spec` as an OpenAI-style tool definition.
///
/// The parameter schema is deep-copied, so mutating the returned JSON never
/// changes the registered spec.
#[must_use]
pub fn parameters_schema(spec: &ToolSpec) -> Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": spec.name,
            "description": spec.description,
            "parameters": Value::Object(spec.parameters.clone()),
        },
    })
}

/// Build the bounded, desensitised argument summary used for auditing.
///
/// String values are redacted with [`inflow_domain::redact_sensitive`] and clipped,
/// values under `api_key`/`token`/`password`/`secret` keys (case-insensitive,
/// at any depth) become `"***"`, and the final encoded JSON is capped at
/// [`DEFAULT_SUMMARY_JSON_CHARS`]. The return value is always JSON-safe.
#[must_use]
pub fn summarize_arguments(arguments: &JsonMap) -> JsonMap {
    let mut summary = JsonMap::new();
    for (key, value) in arguments {
        summary.insert(key.clone(), summarize_entry(key, value, 0));
    }
    cap_summary(summary)
}

fn summarize_for_audit(arguments: &JsonMap, allowed: Option<&BTreeSet<String>>) -> JsonMap {
    match allowed {
        None => summarize_arguments(arguments),
        Some(allowed) => {
            let filtered: JsonMap = arguments
                .iter()
                .filter(|(key, _value)| allowed.contains(*key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            summarize_arguments(&filtered)
        }
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let lowered = key.to_lowercase();
    SENSITIVE_ARGUMENT_KEYS.contains(&lowered.as_str())
}

fn summarize_entry(key: &str, value: &Value, depth: usize) -> Value {
    if is_sensitive_key(key) {
        return Value::String("***".to_owned());
    }
    summarize_value(value, depth)
}

fn summarize_value(value: &Value, depth: usize) -> Value {
    if depth > MAX_SUMMARY_DEPTH {
        return Value::String(redact_sensitive(
            &value.to_string(),
            MAX_SUMMARY_STRING_CHARS,
        ));
    }
    match value {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, item)| (key.clone(), summarize_entry(key, item, depth + 1)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| summarize_value(item, depth + 1))
                .collect(),
        ),
        Value::String(text) => Value::String(redact_sensitive(text, MAX_SUMMARY_STRING_CHARS)),
        other => other.clone(),
    }
}

fn cap_summary(summary: JsonMap) -> JsonMap {
    let Ok(encoded) = serde_json::to_string(&summary) else {
        return JsonMap::new();
    };
    if encoded.chars().count() <= MAX_SUMMARY_JSON_CHARS {
        return summary;
    }
    let mut preview: String = encoded.chars().take(MAX_SUMMARY_JSON_CHARS).collect();
    loop {
        let mut wrapper = JsonMap::new();
        wrapper.insert("_truncated".to_owned(), Value::Bool(true));
        wrapper.insert("preview".to_owned(), Value::String(preview.clone()));
        let Ok(encoded_wrapper) = serde_json::to_string(&wrapper) else {
            return truncation_marker();
        };
        let length = encoded_wrapper.chars().count();
        if length <= MAX_SUMMARY_JSON_CHARS {
            return wrapper;
        }
        let overflow = length - MAX_SUMMARY_JSON_CHARS;
        let keep = preview.chars().count().saturating_sub(overflow + 4);
        preview = preview.chars().take(keep).collect();
        if preview.is_empty() {
            return truncation_marker();
        }
    }
}

fn truncation_marker() -> JsonMap {
    let mut marker = JsonMap::new();
    marker.insert("_truncated".to_owned(), Value::Bool(true));
    marker
}

// ----------------------------------------------------------------------
// Policy, context and spec validation
// ----------------------------------------------------------------------

fn validate_tool_context(context: &ToolContext) -> Result<()> {
    validate_canonical_text(&context.session_id, "session_id", MAX_SESSION_ID_CHARS)?;
    validate_canonical_text(&context.actor, "actor", MAX_ACTOR_CHARS)?;
    for name in &context.confirmed_tools {
        validate_scope_like(name, "confirmed_tools")?;
    }
    Ok(())
}

fn validate_agent_policy(policy: &AgentPolicy) -> Result<()> {
    policy.validate()?;
    for name in &policy.confirmed_tools {
        validate_scope_like(name, "confirmed_tools")?;
    }
    Ok(())
}

fn validate_canonical_text(value: &str, field: &str, maximum: usize) -> Result<()> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed != value {
        return Err(IwError::validation(field, format!("invalid {field}")));
    }
    if value.chars().count() > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be at most {maximum} characters"),
        )
        .with_detail("max_length", maximum));
    }
    Ok(())
}

fn validate_scope_like(value: &str, field: &str) -> Result<()> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed != value || value.chars().count() > MAX_SCOPE_CHARS {
        return Err(IwError::validation(field, format!("invalid {field} value")));
    }
    Ok(())
}

fn valid_tool_name(name: &str) -> bool {
    let mut characters = name.chars();
    let first_ok = characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase());
    first_ok
        && characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        })
        && name.chars().count() <= MAX_TOOL_NAME_CHARS
}

fn validate_tool_spec(spec: &ToolSpec) -> Result<()> {
    if !valid_tool_name(&spec.name) {
        return Err(IwError::validation("name", "invalid tool name"));
    }
    if spec.description.trim().is_empty() {
        return Err(IwError::validation(
            "description",
            "description must not be empty",
        ));
    }
    if spec.scopes.is_empty() {
        return Err(IwError::validation(
            "scopes",
            "at least one scope is required",
        ));
    }
    for scope in &spec.scopes {
        let trimmed = scope.trim();
        if trimmed.is_empty()
            || trimmed != scope
            || scope.chars().count() > MAX_SCOPE_CHARS
            || !scope.contains(':')
        {
            return Err(IwError::validation("scopes", "invalid tool scope"));
        }
    }
    validate_parameters_schema(&spec.parameters)?;
    validate_audit_fields(spec.audit_arguments.as_ref(), "audit_arguments")?;
    validate_audit_fields(spec.audit_error_details.as_ref(), "audit_error_details")?;
    Ok(())
}

fn validate_parameters_schema(parameters: &JsonMap) -> Result<()> {
    if parameters.get("type").and_then(Value::as_str) != Some("object") {
        return Err(IwError::validation(
            "parameters",
            "parameters must be a JSON Schema with type 'object'",
        ));
    }
    if let Some(properties) = parameters.get("properties") {
        if !properties.is_object() {
            return Err(IwError::validation(
                "parameters",
                "parameters.properties must be an object",
            ));
        }
    }
    if let Some(required) = parameters.get("required") {
        let Some(items) = required.as_array() else {
            return Err(IwError::validation(
                "parameters",
                "parameters.required must be a list of strings",
            ));
        };
        if items.iter().any(|item| !item.is_string()) {
            return Err(IwError::validation(
                "parameters",
                "parameters.required must be a list of strings",
            ));
        }
    }
    if let Some(additional) = parameters.get("additionalProperties") {
        if !additional.is_boolean() && !additional.is_object() {
            return Err(IwError::validation(
                "parameters",
                "parameters.additionalProperties must be a boolean or object",
            ));
        }
    }
    Ok(())
}

fn validate_audit_fields(fields: Option<&BTreeSet<String>>, field: &str) -> Result<()> {
    let Some(fields) = fields else {
        return Ok(());
    };
    for entry in fields {
        let trimmed = entry.trim();
        if trimmed.is_empty() || trimmed != entry || entry.chars().count() > MAX_SCOPE_CHARS {
            return Err(IwError::validation(field, format!("invalid {field} value")));
        }
    }
    Ok(())
}

fn needs_confirmation(spec: &ToolSpec, policy: &AgentPolicy) -> bool {
    spec.require_confirmation || policy.require_confirmation.contains(&spec.risk)
}

fn is_confirmed(name: &str, context: &ToolContext, policy: &AgentPolicy) -> bool {
    context.confirmed_tools.contains(name) || policy.confirmed_tools.contains(name)
}

// ----------------------------------------------------------------------
// Argument validation (bounded JSON-Schema subset)
// ----------------------------------------------------------------------

struct ArgumentProblem {
    message: String,
    details: JsonMap,
}

fn validate_arguments(arguments: &JsonMap, schema: &JsonMap) -> Option<ArgumentProblem> {
    validate_object(arguments, schema, "", 0)
}

fn validate_object(
    arguments: &JsonMap,
    schema: &JsonMap,
    prefix: &str,
    depth: usize,
) -> Option<ArgumentProblem> {
    if depth > MAX_ARGUMENT_SCHEMA_DEPTH {
        return Some(too_deep(prefix));
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required {
            let Some(name) = name.as_str() else {
                continue;
            };
            if !arguments.contains_key(name) {
                let field = joined_field(prefix, name);
                return Some(ArgumentProblem {
                    message: format!("missing required argument: {field}"),
                    details: detail_map([
                        ("field", Value::String(field)),
                        ("reason", Value::String("required".to_owned())),
                    ]),
                });
            }
        }
    }
    let additional_allowed = schema.get("additionalProperties") == Some(&Value::Bool(true));
    if !additional_allowed {
        for key in arguments.keys() {
            let known = properties.is_some_and(|properties| properties.contains_key(key));
            if !known {
                let field = joined_field(prefix, key);
                return Some(ArgumentProblem {
                    message: format!("unknown argument: {field}"),
                    details: detail_map([
                        ("field", Value::String(field)),
                        ("reason", Value::String("unknown_property".to_owned())),
                    ]),
                });
            }
        }
    }
    for (key, value) in arguments {
        let Some(property) = properties.and_then(|properties| properties.get(key)) else {
            continue;
        };
        let Some(property) = property.as_object() else {
            continue;
        };
        let field = joined_field(prefix, key);
        if let Some(problem) = validate_value(value, property, &field, depth) {
            return Some(problem);
        }
    }
    None
}

fn validate_value(
    value: &Value,
    schema: &JsonMap,
    field: &str,
    depth: usize,
) -> Option<ArgumentProblem> {
    if depth > MAX_ARGUMENT_SCHEMA_DEPTH {
        return Some(too_deep(field));
    }
    let expected = expected_types(schema);
    if !expected.is_empty()
        && !expected
            .iter()
            .any(|expected_type| value_has_type(value, expected_type))
    {
        return Some(ArgumentProblem {
            message: format!("argument {field} must be a {}", expected.join(" or ")),
            details: detail_map([
                ("field", Value::String(field.to_owned())),
                (
                    "expected",
                    Value::Array(
                        expected
                            .iter()
                            .map(|item| Value::String(item.clone()))
                            .collect(),
                    ),
                ),
            ]),
        });
    }
    match value {
        Value::String(text) => {
            let maximum = schema_limit(schema, "maxLength", DEFAULT_MAX_ARGUMENT_STRING_CHARS);
            if text.chars().count() > maximum {
                return Some(ArgumentProblem {
                    message: format!("argument {field} must be at most {maximum} characters"),
                    details: detail_map([
                        ("field", Value::String(field.to_owned())),
                        ("max_length", Value::from(maximum)),
                    ]),
                });
            }
        }
        Value::Array(items) => {
            let maximum = schema_limit(schema, "maxItems", DEFAULT_MAX_ARGUMENT_ITEMS);
            if items.len() > maximum {
                return Some(ArgumentProblem {
                    message: format!("argument {field} must have at most {maximum} items"),
                    details: detail_map([
                        ("field", Value::String(field.to_owned())),
                        ("max_items", Value::from(maximum)),
                    ]),
                });
            }
            if let Some(items_schema) = schema.get("items").and_then(Value::as_object) {
                for (index, item) in items.iter().enumerate() {
                    let item_field = format!("{field}[{index}]");
                    if let Some(problem) =
                        validate_value(item, items_schema, &item_field, depth + 1)
                    {
                        return Some(problem);
                    }
                }
            }
        }
        Value::Object(object) => {
            let has_object_rules = schema.contains_key("properties")
                || schema.contains_key("required")
                || schema.contains_key("additionalProperties");
            if has_object_rules {
                if let Some(problem) = validate_object(object, schema, field, depth + 1) {
                    return Some(problem);
                }
            }
        }
        _other => {}
    }
    None
}

fn too_deep(field: &str) -> ArgumentProblem {
    let field = if field.is_empty() { "arguments" } else { field };
    ArgumentProblem {
        message: "argument nesting is too deep".to_owned(),
        details: detail_map([
            ("field", Value::String(field.to_owned())),
            ("reason", Value::String("too_deep".to_owned())),
        ]),
    }
}

fn joined_field(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

fn expected_types(schema: &JsonMap) -> Vec<String> {
    match schema.get("type") {
        Some(Value::String(name)) => vec![name.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn value_has_type(value: &Value, expected: &str) -> bool {
    match expected {
        "string" => value.is_string(),
        "integer" => value
            .as_number()
            .is_some_and(|number| number.is_i64() || number.is_u64()),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn schema_limit(schema: &JsonMap, key: &str, default: usize) -> usize {
    schema
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(default)
}

// ----------------------------------------------------------------------
// Output size limiting
// ----------------------------------------------------------------------

fn encoded_size(value: &Value) -> usize {
    match serde_json::to_string_pretty(value) {
        Ok(encoded) => encoded.chars().count(),
        Err(_) => usize::MAX,
    }
}

fn result_encoded_size(result: &JsonMap) -> usize {
    encoded_size(&Value::Object(result.clone()))
}

fn limit_result(result: JsonMap, limit: usize) -> JsonMap {
    if result_encoded_size(&result) <= limit {
        return result;
    }
    let mut flagged = result.clone();
    flagged.insert("output_truncated".to_owned(), Value::Bool(true));

    let trimmed = truncate_long_strings(&flagged, limit);
    if result_encoded_size(&trimmed) <= limit {
        return trimmed;
    }
    let dropped = drop_list_items(trimmed, limit);
    if result_encoded_size(&dropped) <= limit {
        return dropped;
    }
    fallback_fit(&result, limit)
}

fn truncate_long_strings(root: &JsonMap, limit: usize) -> JsonMap {
    let mut cap = (limit / 4).clamp(64, 2_000);
    let mut current = map_strings(&Value::Object(root.clone()), cap, None);
    for _ in 0..10 {
        if encoded_size(&current) <= limit {
            break;
        }
        if cap <= 16 {
            break;
        }
        cap = (cap / 2).max(16);
        current = map_strings(&Value::Object(root.clone()), cap, None);
    }
    match current {
        Value::Object(object) => object,
        _other => JsonMap::new(),
    }
}

fn map_strings(value: &Value, cap: usize, key: Option<&str>) -> Value {
    match value {
        Value::String(text) => {
            let exempt = key.is_some_and(|key| EXEMPT_RESULT_KEYS.contains(&key));
            if exempt {
                Value::String(text.clone())
            } else {
                Value::String(text.chars().take(cap).collect())
            }
        }
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(name, item)| (name.clone(), map_strings(item, cap, Some(name))))
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| map_strings(item, cap, None))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[derive(Debug, Clone)]
enum PathStep {
    Key(String),
    Index(usize),
}

fn drop_list_items(root: JsonMap, limit: usize) -> JsonMap {
    let mut tree = Value::Object(root);
    loop {
        let size = encoded_size(&tree);
        if size <= limit {
            break;
        }
        let mut path = Vec::new();
        let Some((target_path, item_count, target_size)) = largest_array(&tree, &mut path) else {
            break;
        };
        let average = (target_size / item_count).max(1);
        let drop = ((size - limit) / average + 1).min(item_count).max(1);
        let Some(Value::Array(items)) = value_at_path_mut(&mut tree, &target_path) else {
            break;
        };
        let keep = items.len().saturating_sub(drop);
        items.truncate(keep);
    }
    match tree {
        Value::Object(object) => object,
        _other => JsonMap::new(),
    }
}

fn largest_array(value: &Value, path: &mut Vec<PathStep>) -> Option<(Vec<PathStep>, usize, usize)> {
    let mut best: Option<(Vec<PathStep>, usize, usize)> = None;
    match value {
        Value::Array(items) => {
            if !items.is_empty() {
                best = Some((path.clone(), items.len(), encoded_size(value)));
            }
            for (index, item) in items.iter().enumerate() {
                path.push(PathStep::Index(index));
                let candidate = largest_array(item, path);
                path.pop();
                if let Some(candidate) = candidate {
                    best = better_array(best, candidate);
                }
            }
        }
        Value::Object(object) => {
            for (key, item) in object {
                path.push(PathStep::Key(key.clone()));
                let candidate = largest_array(item, path);
                path.pop();
                if let Some(candidate) = candidate {
                    best = better_array(best, candidate);
                }
            }
        }
        _other => {}
    }
    best
}

fn better_array(
    current: Option<(Vec<PathStep>, usize, usize)>,
    candidate: (Vec<PathStep>, usize, usize),
) -> Option<(Vec<PathStep>, usize, usize)> {
    match current {
        Some(current) if current.1 >= candidate.1 => Some(current),
        _ => Some(candidate),
    }
}

fn value_at_path_mut<'a>(root: &'a mut Value, path: &[PathStep]) -> Option<&'a mut Value> {
    let mut current = root;
    for step in path {
        current = match step {
            PathStep::Key(key) => current.as_object_mut()?.get_mut(key)?,
            PathStep::Index(index) => current.as_array_mut()?.get_mut(*index)?,
        };
    }
    Some(current)
}

fn fallback_fit(original: &JsonMap, limit: usize) -> JsonMap {
    let mut fallback = JsonMap::new();
    fallback.insert("output_truncated".to_owned(), Value::Bool(true));
    if let Some(value @ Value::Bool(_)) = original.get("ok") {
        fallback.insert("ok".to_owned(), value.clone());
    }
    for key in ["code", "id", "item_id"] {
        if let Some(Value::String(value)) = original.get(key) {
            if value.chars().count() <= 200 {
                fallback.insert(key.to_owned(), Value::String(value.clone()));
            }
        }
    }
    for key in ["id", "item_id", "code", "ok"] {
        if result_encoded_size(&fallback) <= limit {
            break;
        }
        fallback.remove(key);
    }
    if result_encoded_size(&fallback) > limit {
        return truncation_marker();
    }
    fallback
}

// ----------------------------------------------------------------------
// Envelope helpers
// ----------------------------------------------------------------------

fn clipped_name(name: &str) -> String {
    let clipped: String = name.trim().chars().take(MAX_TRACE_NAME_CHARS).collect();
    if clipped.is_empty() {
        "unknown".to_owned()
    } else {
        clipped
    }
}

fn detail_map<const N: usize>(entries: [(&str, Value); N]) -> JsonMap {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn string_array<'a>(items: impl Iterator<Item = &'a String>) -> Value {
    Value::Array(items.map(|item| Value::String(item.clone())).collect())
}

fn error_envelope(code: &str, message: &str, details: &JsonMap, operation: &str) -> Value {
    let error = detail_map([
        ("code", Value::String(code.to_owned())),
        ("message", Value::String(message.to_owned())),
        ("details", Value::Object(details.clone())),
        ("operation", Value::String(operation.to_owned())),
    ]);
    Value::Object(detail_map([
        ("ok", Value::Bool(false)),
        ("error", Value::Object(error)),
    ]))
}

fn failure_outcome(
    code: &str,
    message: impl Into<String>,
    details: JsonMap,
    operation: &str,
    domain_code: ErrorCode,
) -> ToolOutcome {
    let details = sanitize_error_details(&details, None);
    let message = redact_sensitive(&message.into(), MAX_ERROR_MESSAGE_CHARS);
    let output = error_envelope(code, &message, &details, operation);
    let mut error = IwError::new(domain_code, message);
    for (key, value) in details {
        error = error.with_detail(key, value);
    }
    ToolOutcome {
        ok: false,
        output,
        error: Some(error),
        attachments: Vec::new(),
    }
}

/// Sanitise error details: strings are redacted/bounded and, when a whitelist
/// is declared, only flat whitelisted keys survive (an empty whitelist records
/// nothing). This keeps paths, secrets and free-text payloads out of both the
/// model-visible envelope and the audit row.
fn sanitize_error_details(details: &JsonMap, allowed: Option<&BTreeSet<String>>) -> JsonMap {
    let sanitized = safe_detail_value(&Value::Object(details.clone()), 0);
    let Some(object) = sanitized.as_object() else {
        return JsonMap::new();
    };
    match allowed {
        None => object.clone(),
        Some(allowed) => object
            .iter()
            .filter(|(key, value)| {
                allowed.contains(*key) && !value.is_object() && !value.is_array()
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    }
}

fn safe_detail_value(value: &Value, depth: usize) -> Value {
    if depth > MAX_SUMMARY_DEPTH {
        return Value::String(redact_sensitive(&value.to_string(), MAX_ERROR_DETAIL_CHARS));
    }
    match value {
        Value::String(text) => Value::String(redact_sensitive(text, MAX_ERROR_DETAIL_CHARS)),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, item)| {
                    let item = if is_sensitive_key(key) {
                        Value::String("***".to_owned())
                    } else {
                        safe_detail_value(item, depth + 1)
                    };
                    (key.clone(), item)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| safe_detail_value(item, depth + 1))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn result_error_code(output: &JsonMap) -> Option<String> {
    let code = output
        .get("error")
        .and_then(Value::as_object)
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)?;
    let code = code.trim();
    if code.is_empty() {
        return None;
    }
    Some(redact_sensitive(code, MAX_ERROR_CODE_CHARS))
}

/// Build the domain error for a handler that returned `ok == false`.
///
/// The handler's own envelope stays in `output`; this error only carries a
/// controlled summary so a caller that looks at `error` still sees a frozen
/// domain code. The declared `audit_error_details` whitelist also applies here.
fn reported_failure_error(output: &JsonMap, allowed: Option<&BTreeSet<String>>) -> IwError {
    let Some(error) = output.get("error").and_then(Value::as_object) else {
        return IwError::new(ErrorCode::ToolError, "tool reported a failure");
    };
    let message = error.get("message").and_then(Value::as_str).map_or_else(
        || "tool reported a failure".to_owned(),
        |message| redact_sensitive(message, MAX_ERROR_MESSAGE_CHARS),
    );
    let details = error
        .get("details")
        .and_then(Value::as_object)
        .map_or_else(JsonMap::new, |details| {
            sanitize_error_details(details, allowed)
        });
    let mut safe_error = IwError::new(ErrorCode::ToolError, message);
    for (key, value) in details {
        safe_error = safe_error.with_detail(key, value);
    }
    safe_error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(parameters: JsonMap) -> ToolSpec {
        ToolSpec::new(
            "search",
            "Search the local library",
            Risk::Read,
            ["info:read"],
            parameters,
        )
        .expect("valid spec")
    }

    #[test]
    fn parameters_schema_is_openai_shaped_and_deep_copied() {
        let parameters = detail_map([
            ("type", Value::String("object".to_owned())),
            (
                "properties",
                Value::Object(detail_map([(
                    "query",
                    Value::Object(detail_map([("type", Value::String("string".to_owned()))])),
                )])),
            ),
        ]);
        let spec = spec(parameters);
        let schema = parameters_schema(&spec);
        assert_eq!(schema["type"], "function");
        assert_eq!(schema["function"]["name"], "search");
        assert_eq!(schema["function"]["parameters"]["type"], "object");
        let mut schema = schema;
        schema["function"]["parameters"]["properties"]["query"]["type"] =
            Value::String("integer".to_owned());
        assert_eq!(
            spec.parameters["properties"]["query"]["type"],
            Value::String("string".to_owned())
        );
    }

    #[test]
    fn clipping_keeps_names_bounded_and_audit_safe() {
        assert_eq!(clipped_name("  "), "unknown");
        let long = "a".repeat(300);
        assert_eq!(clipped_name(&long).chars().count(), MAX_TRACE_NAME_CHARS);
    }

    #[test]
    fn sensitive_argument_keys_are_masked_at_any_depth() {
        let arguments = detail_map([
            ("API_KEY", Value::String("sk-live".to_owned())),
            (
                "nested",
                Value::Object(detail_map([
                    ("token", Value::String("secret-token".to_owned())),
                    ("value", Value::String("kept".to_owned())),
                ])),
            ),
            ("count", Value::from(3)),
        ]);
        let summary = summarize_arguments(&arguments);
        assert_eq!(summary["API_KEY"], "***");
        assert_eq!(summary["nested"]["token"], "***");
        assert_eq!(summary["nested"]["value"], "kept");
        assert_eq!(summary["count"], 3);
    }

    #[test]
    fn summaries_redact_paths_and_bound_encoded_size() {
        let arguments = detail_map([(
            "path",
            Value::String(r"C:\Users\private\db.sqlite".to_owned()),
        )]);
        let summary = summarize_arguments(&arguments);
        assert_eq!(summary["path"], "<path>");

        let mut wide = JsonMap::new();
        for index in 0..100 {
            wide.insert(format!("field_{index}"), Value::String("v".repeat(50)));
        }
        let bounded = summarize_arguments(&wide);
        let encoded = serde_json::to_string(&bounded).expect("summary is json");
        assert!(encoded.chars().count() <= MAX_SUMMARY_JSON_CHARS);
        assert_eq!(bounded["_truncated"], true);
    }

    #[test]
    fn exempt_output_keys_are_not_clipped() {
        let value = map_strings(
            &serde_json::json!({"ok": true, "code": "c", "id": "i", "item_id": "x", "text": "y"}),
            1,
            None,
        );
        assert_eq!(value["id"], "i");
        assert_eq!(value["item_id"], "x");
        assert_eq!(value["text"], "y");
    }
}
