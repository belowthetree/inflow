//! Service-level orchestration for agent questions.
//!
//! [`AgentService`] is the thin bridge between the core ports and the
//! tool-orchestration layer: it builds the real information tools with
//! [`build_info_tools`], owns the audit trail and one [`AgentEngine`], and runs
//! one of two paths through the *same* registry, policy and audit store:
//!
//! * **llm** — the bounded model tool loop with the configured
//!   [`ChatProvider`];
//! * **deterministic** — a fixed, fully offline plan: `info_search` first, then
//!   `info_ask(extractive)` only when the library actually returned evidence.
//!
//! [`AgentMode::Auto`] picks the LLM path only when a provider reports itself
//! available, so offline installations never depend on a model. An explicit
//! [`AgentMode::Llm`] without an available provider is an `llm_unavailable`
//! error (the Python `ChatError` semantics).
//!
//! Earlier conversation turns ([`AgentServiceOptions::history`]) are forwarded
//! to the LLM path only; they enter the model context after the system prompt
//! and before the current question. The deterministic path ignores them, so the
//! offline plan is byte-for-byte unchanged. History is never written to the
//! audit trail, retrieval or the vector index.
//!
//! An explicit [`AgentServiceOptions::system_prompt`] replaces the engine's
//! default prompt on the LLM path only; core uses it to append its bounded
//! memory brief. `None` leaves the engine default verbatim.
//!
//! ## Deterministic plan
//!
//! Every step goes through [`ToolRegistry::invoke`], so scope checks,
//! confirmation, output limiting and audit writes are identical to the LLM
//! path. The plan emits `tool` start/end events around each step and one final
//! `text` event with the answer. Cancellation is polled before the plan, after
//! the search and before the answer; a cancelled plan returns status
//! `cancelled` while keeping the steps already performed. An empty search is
//! never reported as an answer: the run returns `no_answer` with the fixed
//! [`NO_ANSWER_TEXT`] and no citations.
//!
//! ## Payloads
//!
//! The LLM path returns `{"mode": "llm", ...}` plus the JSON-safe
//! [`AgentRunResult`] fields (`status`, `answer`, `steps`, `tool_trace`,
//! `session_id`, `messages`). The deterministic path returns
//! `{mode, status, answer, citations, steps, tool_trace, session_id}`, matching
//! the Python service payload exactly.

use std::collections::BTreeSet;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use inflow_domain::models::JsonMap;
use inflow_domain::{effective_ai_locale, AiOutputLanguage, ErrorCode, IwError, Locale, Result};
use inflow_rag::{no_answer_text, ChatProvider};
use serde_json::{json, Value};

use crate::audit::{AgentAuditStore, AuditRecord, DEFAULT_AUDIT_LIMIT};
use crate::contracts::{
    AgentEvent, AgentMode, AgentPolicy, AgentRunResult, InfoPort, MemoryReadPort, MemoryWritePort,
    PresentationPort, ToolCallRecord, ToolContext, ToolPhase, MAX_SCOPE_CHARS,
    MAX_SESSION_ID_CHARS,
};
use crate::engine::{AgentEngine, AgentRunOptions, MAX_PROMPT_CHARS};
use crate::registry::ToolRegistry;
use crate::tools::{
    build_info_tools, register_presentation_tools, MEMORY_READ_SCOPE, MEMORY_WRITE_SCOPE,
    READ_SCOPE, UI_PRESENT_SCOPE, WRITE_SCOPE,
};

/// Default retrieval budget of one agent question (matches Python).
pub const DEFAULT_AGENT_LIMIT: u32 = 8;
/// Maximum retrieval budget of one agent question (matches Python).
pub const MAX_AGENT_LIMIT: u32 = 20;

/// Number of planned steps reported by the deterministic plan, matching the
/// Python service (the search-only `no_answer` path reports 2 as well).
const DETERMINISTIC_STEPS: u32 = 2;
/// Maximum citations copied into a deterministic answer payload.
const MAX_PAYLOAD_CITATIONS: usize = 12;

/// Optional per-run behaviour that is not part of the frozen contracts.
pub struct AgentServiceOptions<'a> {
    /// `auto` (default), `llm`, or `deterministic`.
    pub mode: AgentMode,
    /// Retrieval budget for this question; 1–20, default 8.
    pub limit: u32,
    /// Tool names the caller explicitly confirmed for this run.
    pub confirmed_tools: BTreeSet<String>,
    /// Receives text/tool events in arrival order. Callback panics are ignored.
    pub on_event: Option<&'a mut dyn FnMut(&AgentEvent)>,
    /// Cooperative cancellation flag polled between deterministic steps and
    /// forwarded to the model provider.
    pub cancel: Option<&'a dyn Fn() -> bool>,
    /// Earlier conversation turns passed to the LLM path, oldest first.
    ///
    /// Each entry is a `{role, content}` map in the engine's history shape; the
    /// engine filters and bounds it. The deterministic path ignores it.
    pub history: Vec<JsonMap>,
    /// Replaces the engine's default system prompt for the LLM path when set.
    ///
    /// `None` (the default) keeps `DEFAULT_SYSTEM_PROMPT` verbatim. The
    /// deterministic path ignores it.
    pub system_prompt: Option<String>,
    /// Library-scoped AI output language preference.
    pub ai_output_language: AiOutputLanguage,
    /// Active desktop/CLI interface locale used as fallback or for `FollowUi`.
    pub ui_locale: Locale,
}

impl<'a> AgentServiceOptions<'a> {
    /// Options for the service default: `auto`, limit 8, nothing confirmed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Default for AgentServiceOptions<'_> {
    fn default() -> Self {
        Self {
            mode: AgentMode::Auto,
            limit: DEFAULT_AGENT_LIMIT,
            confirmed_tools: BTreeSet::new(),
            on_event: None,
            cancel: None,
            history: Vec::new(),
            system_prompt: None,
            ai_output_language: AiOutputLanguage::default(),
            ui_locale: Locale::default(),
        }
    }
}

/// Run LLM-driven or deterministic tool plans against one pair of core ports.
///
/// Construction is cheap and side-effect free: it registers the tool specs,
/// builds the frozen default policy, and keeps the audit store. No port method
/// is called until [`AgentService::run`] (or `run_with_options`) is invoked.
pub struct AgentService {
    engine: AgentEngine,
    audit: AgentAuditStore,
    policy: AgentPolicy,
    provider: Option<Arc<dyn ChatProvider>>,
}

impl fmt::Debug for AgentService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AgentService")
            .field("tools", &self.engine.registry().names())
            .field("policy", &self.policy)
            .field("provider", &self.provider.is_some())
            .finish()
    }
}

impl AgentService {
    /// Build a service around the core information and memory ports.
    ///
    /// `allow_writes` registers `info_capture`/`info_update` and grants the
    /// `info:write` scope; writes are still denied by the registry until the
    /// policy's `allow_writes` is true (it is, for this service) *and* a
    /// high-risk `info_update` call is explicitly confirmed. Supplying a
    /// `memory` port opts into the `memory:read` scope and registers the
    /// read-only memory tools; without one they are not visible to the model.
    ///
    /// Supplying a `memory_write` port registers `memory_upsert` /
    /// `memory_feedback` and grants the `memory:write` scope. Those tools are
    /// `high_write` with `require_confirmation`, so a read-only policy still
    /// denies them (`write_not_allowed`) and an unconfirmed call is rejected
    /// (`confirmation_required`) before the port is reached.
    ///
    /// # Errors
    ///
    /// `internal_error` when a static tool definition is malformed (a
    /// programming error, not caller input).
    pub fn new(
        info: Arc<dyn InfoPort>,
        memory: Option<Arc<dyn MemoryReadPort>>,
        memory_write: Option<Arc<dyn MemoryWritePort>>,
        provider: Option<Arc<dyn ChatProvider>>,
        audit: AgentAuditStore,
        allow_writes: bool,
    ) -> Result<Self> {
        let allow_memory = memory.is_some();
        let allow_memory_write = memory_write.is_some();
        let registry = build_info_tools(info, memory, memory_write, allow_writes, allow_memory)?;
        let mut allowed_scopes = BTreeSet::from([READ_SCOPE.to_owned()]);
        if allow_writes {
            allowed_scopes.insert(WRITE_SCOPE.to_owned());
        }
        if allow_memory {
            allowed_scopes.insert(MEMORY_READ_SCOPE.to_owned());
        }
        if allow_memory_write {
            allowed_scopes.insert(MEMORY_WRITE_SCOPE.to_owned());
        }
        let policy = AgentPolicy {
            allowed_scopes,
            allow_writes,
            ..AgentPolicy::default()
        };
        let engine = AgentEngine::new(registry, Some(audit.clone()));
        Ok(Self {
            engine,
            audit,
            policy,
            provider,
        })
    }

    /// The registry every tool call is routed through.
    #[must_use]
    pub fn registry(&self) -> &ToolRegistry {
        self.engine.registry()
    }

    /// The base policy this service applies to every run.
    #[must_use]
    pub fn policy(&self) -> &AgentPolicy {
        &self.policy
    }

    /// Attach the desktop UI presentation tool (`ui_present`) and grant `ui:present`.
    pub fn attach_presentation(&mut self, port: Arc<dyn PresentationPort>) -> Result<()> {
        register_presentation_tools(self.engine.registry_mut(), port)?;
        self.policy
            .allowed_scopes
            .insert(UI_PRESENT_SCOPE.to_owned());
        Ok(())
    }

    /// Validate the request fields shared by every entry point.
    ///
    /// The mode is already a typed [`AgentMode`] here; wire callers parse it
    /// with [`AgentMode::parse`] and keep the same `validation_error` shape.
    /// Returns the trimmed `(question, session_id)` and the checked limit.
    ///
    /// # Errors
    ///
    /// `validation_error` for an empty/oversized question, an empty/oversized
    /// session id, or a limit outside 1–20.
    pub fn validate_request(
        question: &str,
        session_id: &str,
        limit: u32,
    ) -> Result<(String, String, u32)> {
        Ok((
            validated_question(question)?,
            validated_session_id(session_id)?,
            validated_limit(limit)?,
        ))
    }

    /// Answer `question` with the default options (`auto`, limit 8).
    ///
    /// # Errors
    ///
    /// `validation_error` for invalid input; `llm_unavailable` when `auto`
    /// resolves to the LLM path but no provider is available; domain errors
    /// from a failed deterministic tool step (never swallowed).
    pub fn run(&self, question: &str, session_id: &str) -> Result<Value> {
        self.run_with_options(question, session_id, AgentServiceOptions::default())
    }

    /// Answer `question` with explicit options.
    ///
    /// # Errors
    ///
    /// Same as [`AgentService::run`].
    pub fn run_with_options(
        &self,
        question: &str,
        session_id: &str,
        options: AgentServiceOptions<'_>,
    ) -> Result<Value> {
        let (question, session_id, limit) =
            Self::validate_request(question, session_id, options.limit)?;
        let AgentServiceOptions {
            mode,
            confirmed_tools,
            on_event,
            cancel,
            history,
            system_prompt,
            ai_output_language,
            ui_locale,
            ..
        } = options;
        let confirmed = normalize_confirmed_tools(&confirmed_tools)?;
        match mode {
            AgentMode::Llm => {
                if !self.provider_available() {
                    return Err(llm_unavailable_error(self.provider.as_deref()));
                }
                self.run_llm(
                    &question,
                    &session_id,
                    &confirmed,
                    history,
                    system_prompt.as_deref(),
                    ai_output_language,
                    ui_locale,
                    on_event,
                    cancel,
                )
            }
            AgentMode::Auto => {
                if self.provider_available() {
                    self.run_llm(
                        &question,
                        &session_id,
                        &confirmed,
                        history,
                        system_prompt.as_deref(),
                        ai_output_language,
                        ui_locale,
                        on_event,
                        cancel,
                    )
                } else {
                    self.run_deterministic(
                        &question,
                        &session_id,
                        limit,
                        &confirmed,
                        ai_output_language,
                        ui_locale,
                        on_event,
                        cancel,
                    )
                }
            }
            AgentMode::Deterministic => self.run_deterministic(
                &question,
                &session_id,
                limit,
                &confirmed,
                ai_output_language,
                ui_locale,
                on_event,
                cancel,
            ),
        }
    }

    /// Return recent tool-audit rows (newest first, default limit 50).
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid session id; `storage_error` when
    /// SQLite fails.
    pub fn audit(&self, session_id: Option<&str>) -> Result<Vec<AuditRecord>> {
        self.audit_with_limit(session_id, DEFAULT_AUDIT_LIMIT)
    }

    /// Return recent tool-audit rows with an explicit limit (1–200, clamped).
    ///
    /// # Errors
    ///
    /// Same as [`AgentService::audit`].
    pub fn audit_with_limit(
        &self,
        session_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<AuditRecord>> {
        self.audit.list(session_id, limit)
    }

    // ------------------------------------------------------------------
    // LLM path
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn run_llm<'a>(
        &self,
        question: &str,
        session_id: &str,
        confirmed_tools: &BTreeSet<String>,
        history: Vec<JsonMap>,
        system_prompt: Option<&str>,
        ai_output_language: AiOutputLanguage,
        ui_locale: Locale,
        on_event: Option<&'a mut dyn FnMut(&AgentEvent)>,
        cancel: Option<&'a dyn Fn() -> bool>,
    ) -> Result<Value> {
        let policy = AgentPolicy {
            confirmed_tools: confirmed_tools.clone(),
            ..self.policy.clone()
        };
        let mut context = ToolContext::new(session_id)?;
        context.confirmed_tools = confirmed_tools.clone();
        // `AgentRunOptions` carries the history slice and the observer under one
        // lifetime, and the history is owned by this call, so the caller's
        // observer is forwarded through a local adapter with the same borrow.
        let mut on_event = on_event;
        let mut forward = |event: &AgentEvent| {
            if let Some(callback) = on_event.as_mut() {
                callback(event);
            }
        };
        let result = self.engine.run_with_options(
            question,
            self.provider.as_deref(),
            &context,
            &policy,
            AgentRunOptions {
                system_prompt,
                on_event: Some(&mut forward),
                cancel,
                history: &history,
                ai_output_language,
                ui_locale,
                ..AgentRunOptions::default()
            },
        )?;
        let mut payload = JsonMap::new();
        payload.insert(
            "mode".to_owned(),
            Value::String(AgentMode::Llm.as_str().to_owned()),
        );
        if let Value::Object(result_fields) = run_result_json(&result) {
            payload.extend(result_fields);
        }
        Ok(Value::Object(payload))
    }

    // ------------------------------------------------------------------
    // Deterministic path
    // ------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn run_deterministic(
        &self,
        question: &str,
        session_id: &str,
        limit: u32,
        confirmed_tools: &BTreeSet<String>,
        ai_output_language: AiOutputLanguage,
        ui_locale: Locale,
        on_event: Option<&mut dyn FnMut(&AgentEvent)>,
        cancel: Option<&dyn Fn() -> bool>,
    ) -> Result<Value> {
        let policy = AgentPolicy {
            confirmed_tools: confirmed_tools.clone(),
            ..self.policy.clone()
        };
        let mut context = ToolContext::new(session_id)?;
        context.confirmed_tools = confirmed_tools.clone();
        let mut on_event = on_event;
        let mut trace: Vec<ToolCallRecord> = Vec::new();

        if cancellation_requested(cancel) {
            return Ok(deterministic_cancelled(&context, &trace));
        }

        let search_arguments = deterministic_arguments("query", question, limit, "hybrid");
        let search_output = self.invoke_step(
            "info_search",
            &search_arguments,
            &context,
            &policy,
            &mut trace,
            &mut on_event,
        )?;
        let count = search_output
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if count == 0 {
            let no_answer =
                no_answer_text(effective_ai_locale(question, ai_output_language, ui_locale));
            emit(&mut on_event, &AgentEvent::text(no_answer));
            return Ok(deterministic_payload(
                "no_answer",
                Value::String(no_answer.to_owned()),
                Vec::new(),
                DETERMINISTIC_STEPS,
                &trace,
                &context,
            ));
        }

        if cancellation_requested(cancel) {
            return Ok(deterministic_cancelled(&context, &trace));
        }

        let ask_arguments = deterministic_arguments("question", question, limit, "extractive");
        let ask_output = self.invoke_step(
            "info_ask",
            &ask_arguments,
            &context,
            &policy,
            &mut trace,
            &mut on_event,
        )?;
        let status = deterministic_status(&ask_output);
        let citations: Vec<Value> = ask_output
            .get("citations")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| item.is_object())
                    .take(MAX_PAYLOAD_CITATIONS)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let answer_text = ask_output
            .get("answer")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let payload = deterministic_payload(
            &status,
            ask_output.get("answer").cloned().unwrap_or(Value::Null),
            citations,
            DETERMINISTIC_STEPS,
            &trace,
            &context,
        );
        if !answer_text.is_empty() {
            emit(&mut on_event, &AgentEvent::text(answer_text));
        }
        Ok(payload)
    }

    /// Invoke one deterministic tool through the registry, emitting its
    /// start/end events and keeping its trace record.
    fn invoke_step(
        &self,
        tool: &str,
        arguments: &JsonMap,
        context: &ToolContext,
        policy: &AgentPolicy,
        trace: &mut Vec<ToolCallRecord>,
        on_event: &mut Option<&mut dyn FnMut(&AgentEvent)>,
    ) -> Result<Value> {
        emit(on_event, &AgentEvent::tool(ToolPhase::Start, tool, None));
        let outcome =
            self.engine
                .registry()
                .invoke(tool, arguments, context, policy, Some(&self.audit));
        emit(
            on_event,
            &AgentEvent::tool(ToolPhase::End, tool, Some(outcome.ok)),
        );
        trace.push(
            self.engine
                .registry()
                .trace_record(tool, arguments, context, policy, &outcome),
        );
        if outcome.ok {
            Ok(outcome.output)
        } else {
            Err(outcome
                .error
                .unwrap_or_else(|| IwError::new(ErrorCode::ToolError, format!("{tool} failed"))))
        }
    }

    fn provider_available(&self) -> bool {
        let Some(provider) = self.provider.as_deref() else {
            return false;
        };
        catch_unwind(AssertUnwindSafe(|| provider.available())).unwrap_or(false)
    }
}

// ----------------------------------------------------------------------
// Payload builders
// ----------------------------------------------------------------------

fn run_result_json(result: &AgentRunResult) -> Value {
    json!({
        "status": result.status.as_str(),
        "answer": result.answer,
        "steps": result.steps,
        "tool_trace": trace_json(&result.tool_trace),
        "session_id": result.session_id,
        "messages": result.messages,
    })
}

fn deterministic_payload(
    status: &str,
    answer: Value,
    citations: Vec<Value>,
    steps: u32,
    trace: &[ToolCallRecord],
    context: &ToolContext,
) -> Value {
    json!({
        "mode": "deterministic",
        "status": status,
        "answer": answer,
        "citations": citations,
        "steps": steps,
        "tool_trace": trace_json(trace),
        "session_id": context.session_id,
    })
}

fn deterministic_cancelled(context: &ToolContext, trace: &[ToolCallRecord]) -> Value {
    deterministic_payload(
        "cancelled",
        Value::Null,
        Vec::new(),
        trace.len() as u32,
        trace,
        context,
    )
}

fn deterministic_arguments(field: &str, value: &str, limit: u32, mode: &str) -> JsonMap {
    let mut arguments = JsonMap::new();
    arguments.insert(field.to_owned(), Value::String(value.to_owned()));
    arguments.insert("limit".to_owned(), Value::from(limit));
    arguments.insert("mode".to_owned(), Value::String(mode.to_owned()));
    arguments
}

/// Map the `info_ask` tool result to a deterministic run status.
///
/// `answered`/`no_answer` pass through; anything else falls back to whether
/// the tool actually produced a non-empty answer (Python truthiness).
fn deterministic_status(output: &Value) -> String {
    match output.get("status").and_then(Value::as_str) {
        Some(status) if status == "answered" || status == "no_answer" => status.to_owned(),
        _ => {
            let answered = match output.get("answer") {
                Some(Value::String(text)) => !text.is_empty(),
                Some(Value::Null) | None => false,
                Some(_other) => true,
            };
            if answered { "answered" } else { "no_answer" }.to_owned()
        }
    }
}

fn trace_json(trace: &[ToolCallRecord]) -> Value {
    Value::Array(trace.iter().map(trace_record_json).collect())
}

fn trace_record_json(record: &ToolCallRecord) -> Value {
    json!({
        "name": record.name,
        "ok": record.ok,
        "error_code": record.error_code,
        "confirmed": record.confirmed,
        "arguments": Value::Object(record.arguments.clone()),
        "risk": record.risk.as_str(),
    })
}

// ----------------------------------------------------------------------
// Events and cancellation
// ----------------------------------------------------------------------

/// Deliver one event, swallowing observer panics (progress reporting is best
/// effort and must never abort or change a run).
fn emit(on_event: &mut Option<&mut dyn FnMut(&AgentEvent)>, event: &AgentEvent) {
    let Some(callback) = on_event.as_mut() else {
        return;
    };
    let callback: &mut dyn FnMut(&AgentEvent) = &mut **callback;
    let _ = catch_unwind(AssertUnwindSafe(move || callback(event)));
}

/// Poll the caller's cancellation flag; a panicking flag counts as "no".
fn cancellation_requested(cancel: Option<&dyn Fn() -> bool>) -> bool {
    let Some(cancel) = cancel else {
        return false;
    };
    catch_unwind(AssertUnwindSafe(cancel)).unwrap_or(false)
}

// ----------------------------------------------------------------------
// Validation and small helpers
// ----------------------------------------------------------------------

fn validated_question(question: &str) -> Result<String> {
    let cleaned = question.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            "question",
            "question must not be empty",
        ));
    }
    if cleaned.chars().count() > MAX_PROMPT_CHARS {
        return Err(IwError::validation(
            "question",
            format!("question must be at most {MAX_PROMPT_CHARS} characters"),
        )
        .with_detail("max_length", MAX_PROMPT_CHARS));
    }
    Ok(cleaned.to_owned())
}

fn validated_session_id(session_id: &str) -> Result<String> {
    let cleaned = session_id.trim();
    if cleaned.is_empty() {
        return Err(IwError::validation(
            "session_id",
            "session_id must not be empty",
        ));
    }
    if cleaned.chars().count() > MAX_SESSION_ID_CHARS {
        return Err(IwError::validation(
            "session_id",
            format!("session_id must be at most {MAX_SESSION_ID_CHARS} characters"),
        )
        .with_detail("max_length", MAX_SESSION_ID_CHARS));
    }
    Ok(cleaned.to_owned())
}

fn validated_limit(limit: u32) -> Result<u32> {
    if !(1..=MAX_AGENT_LIMIT).contains(&limit) {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {MAX_AGENT_LIMIT}"),
        ));
    }
    Ok(limit)
}

fn normalize_confirmed_tools(tools: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let mut normalized = BTreeSet::new();
    for name in tools {
        let cleaned = name.trim();
        if cleaned.is_empty() || cleaned.chars().count() > MAX_SCOPE_CHARS {
            return Err(IwError::validation(
                "confirmed_tools",
                "confirmed_tools must contain non-empty names",
            ));
        }
        normalized.insert(cleaned.to_owned());
    }
    Ok(normalized)
}

fn llm_unavailable_error(provider: Option<&dyn ChatProvider>) -> IwError {
    let provider_id = provider.map_or_else(
        || "none".to_owned(),
        |provider| provider.provider_id().to_owned(),
    );
    IwError::new(ErrorCode::LlmUnavailable, "chat provider is unavailable")
        .with_detail("provider", provider_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_auto_with_the_python_limit() {
        let options = AgentServiceOptions::default();
        assert_eq!(options.mode, AgentMode::Auto);
        assert_eq!(options.limit, DEFAULT_AGENT_LIMIT);
        assert!(options.confirmed_tools.is_empty());
        assert!(options.on_event.is_none());
        assert!(options.cancel.is_none());
        assert!(options.history.is_empty());
        assert!(options.system_prompt.is_none());
    }

    #[test]
    fn request_validation_trims_and_bounds() {
        let (question, session, limit) =
            AgentService::validate_request("  hi  ", "  s1  ", 8).expect("valid");
        assert_eq!(question, "hi");
        assert_eq!(session, "s1");
        assert_eq!(limit, 8);
        assert!(AgentService::validate_request("  ", "s1", 8).is_err());
        assert!(AgentService::validate_request("q", " ", 8).is_err());
        for limit in [0, MAX_AGENT_LIMIT + 1] {
            let error = AgentService::validate_request("q", "s1", limit).expect_err("limit");
            assert_eq!(error.code(), ErrorCode::ValidationError);
            assert_eq!(
                error.details().get("field").and_then(Value::as_str),
                Some("limit")
            );
        }
        let long_question = "q".repeat(MAX_PROMPT_CHARS + 1);
        let error = AgentService::validate_request(&long_question, "s1", 8)
            .expect_err("oversized question");
        assert_eq!(
            error.details().get("field").and_then(Value::as_str),
            Some("question")
        );
    }

    #[test]
    fn deterministic_status_prefers_reported_status_then_answer_truthiness() {
        for status in ["answered", "no_answer"] {
            let output = json!({"status": status, "answer": Value::Null});
            assert_eq!(deterministic_status(&output), status);
        }
        assert_eq!(
            deterministic_status(&json!({"status": "weird", "answer": "yes"})),
            "answered"
        );
        assert_eq!(
            deterministic_status(&json!({"status": Value::Null, "answer": Value::Null})),
            "no_answer"
        );
        assert_eq!(
            deterministic_status(&json!({"status": "weird", "answer": ""})),
            "no_answer"
        );
    }

    #[test]
    fn confirmed_tools_are_trimmed_and_reject_blank_names() {
        let tools = BTreeSet::from([" info_update ".to_owned()]);
        let normalized = normalize_confirmed_tools(&tools).expect("normalized");
        assert_eq!(normalized, BTreeSet::from(["info_update".to_owned()]));
        assert!(normalize_confirmed_tools(&BTreeSet::from(["  ".to_owned()])).is_err());
    }

    #[test]
    fn deterministic_arguments_keep_the_python_shape() {
        let arguments = deterministic_arguments("query", "budget", 8, "hybrid");
        assert_eq!(
            Value::Object(arguments),
            json!({"query": "budget", "limit": 8, "mode": "hybrid"})
        );
    }
}
