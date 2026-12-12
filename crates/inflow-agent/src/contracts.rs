//! Shared policy, tool and streaming contracts for the Agent layer.
//!
//! The registry is the only path from a model/deterministic plan to a handler.
//! This module contains values and validation only; no database, network or
//! desktop dependency lives here.

use std::collections::BTreeSet;

use inflow_domain::ids::AgentRunId;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_rag::{AnswerCitation, RagAnswer};
use serde_json::Value;

pub const MAX_SESSION_ID_CHARS: usize = 200;
pub const MAX_ACTOR_CHARS: usize = 100;
pub const MAX_TOOL_NAME_CHARS: usize = 64;
pub const MAX_SCOPE_CHARS: usize = 200;
pub const MAX_TRACE_NAME_CHARS: usize = 200;
pub const DEFAULT_MAX_STEPS: u32 = 8;
pub const MAX_STEPS: u32 = 20;
pub const DEFAULT_MAX_TOOL_OUTPUT_CHARS: usize = 12_000;
pub const MIN_TOOL_OUTPUT_CHARS: usize = 256;
pub const DEFAULT_MAX_ARGUMENT_STRING_CHARS: usize = 20_000;
pub const DEFAULT_MAX_ARGUMENT_ITEMS: usize = 100;
pub const DEFAULT_SUMMARY_STRING_CHARS: usize = 200;
pub const DEFAULT_SUMMARY_JSON_CHARS: usize = 1_000;
pub const MAX_AUDIT_PAGE_LIMIT: u32 = 200;
pub const MAX_RUNS: usize = 32;
pub const RUN_RETENTION_SECONDS: u64 = 5 * 60;
pub const MAX_EVENTS_PER_RUN: usize = 2_000;
pub const MAX_TEXT_CHARS_PER_RUN: usize = 100_000;
pub const MAX_RESULT_BYTES: usize = 512 * 1024;

macro_rules! wire_enum {
    ($name:ident, $field:literal, { $($variant:ident => $wire:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name { $($variant),+ }

        impl $name {
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $wire),+ }
            }

            pub fn parse(value: &str) -> Result<Self> {
                match value.trim().to_ascii_lowercase().as_str() {
                    $($wire => Ok(Self::$variant)),+,
                    _ => Err(IwError::validation($field, concat!("invalid ", $field))),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

wire_enum!(Risk, "risk", {
    Read => "read",
    LowWrite => "low_write",
    HighWrite => "high_write",
});
wire_enum!(RunStatus, "status", {
    Answered => "answered",
    NoAnswer => "no_answer",
    MaxSteps => "max_steps",
    LlmUnavailable => "llm_unavailable",
    PolicyDenied => "policy_denied",
    EmptyReply => "empty_reply",
    Cancelled => "cancelled",
});
wire_enum!(AuditOutcome, "outcome", {
    Ok => "ok",
    Error => "error",
    Denied => "denied",
    NeedsConfirmation => "needs_confirmation",
});
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum AgentMode {
    #[default]
    Auto,
    Llm,
    Deterministic,
}
wire_enum!(EventType, "type", {
    Text => "text",
    Tool => "tool",
    Presentation => "presentation",
});
wire_enum!(ToolPhase, "phase", {
    Start => "start",
    End => "end",
});

impl AgentMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Llm => "llm",
            Self::Deterministic => "deterministic",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "llm" => Ok(Self::Llm),
            "deterministic" => Ok(Self::Deterministic),
            _ => Err(IwError::validation("mode", "invalid mode")),
        }
    }
}

impl std::fmt::Display for AgentMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One callable tool description; parameters are a JSON-Schema object subset.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub risk: Risk,
    pub scopes: BTreeSet<String>,
    pub parameters: JsonMap,
    pub require_confirmation: bool,
    pub audit_arguments: Option<BTreeSet<String>>,
    pub audit_error_details: Option<BTreeSet<String>>,
}

impl ToolSpec {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        risk: Risk,
        scopes: impl IntoIterator<Item = impl Into<String>>,
        parameters: JsonMap,
    ) -> Result<Self> {
        let name = name.into().trim().to_owned();
        let mut chars = name.chars();
        if !(chars.next().is_some_and(|first| first.is_ascii_lowercase())
            && chars.all(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
            }))
            || name.chars().count() > MAX_TOOL_NAME_CHARS
        {
            return Err(IwError::validation("name", "invalid tool name"));
        }
        let description = description.into().trim().to_owned();
        if description.is_empty() {
            return Err(IwError::validation(
                "description",
                "description must not be empty",
            ));
        }
        let scopes = normalized_scopes(scopes)?;
        if parameters.get("type").and_then(Value::as_str) != Some("object") {
            return Err(IwError::validation(
                "parameters",
                "parameters must be a JSON Schema object",
            ));
        }
        Ok(Self {
            name,
            description,
            risk,
            scopes,
            parameters,
            require_confirmation: false,
            audit_arguments: None,
            audit_error_details: None,
        })
    }
}

/// Per-run permission bounds; writes and high-risk tools are opt-in.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentPolicy {
    pub allowed_scopes: BTreeSet<String>,
    pub allow_writes: bool,
    pub require_confirmation: BTreeSet<Risk>,
    pub max_steps: u32,
    pub max_tool_output_chars: usize,
    pub confirmed_tools: BTreeSet<String>,
}

impl Default for AgentPolicy {
    fn default() -> Self {
        Self {
            allowed_scopes: BTreeSet::from(["info:read".to_owned()]),
            allow_writes: false,
            require_confirmation: BTreeSet::from([Risk::HighWrite]),
            max_steps: DEFAULT_MAX_STEPS,
            max_tool_output_chars: DEFAULT_MAX_TOOL_OUTPUT_CHARS,
            confirmed_tools: BTreeSet::new(),
        }
    }
}

impl AgentPolicy {
    pub fn validate(&self) -> Result<()> {
        if !(1..=MAX_STEPS).contains(&self.max_steps) {
            return Err(IwError::validation(
                "max_steps",
                "max_steps must be between 1 and 20",
            ));
        }
        if self.max_tool_output_chars < MIN_TOOL_OUTPUT_CHARS {
            return Err(IwError::validation(
                "max_tool_output_chars",
                "max_tool_output_chars must be at least 256",
            ));
        }
        normalized_scopes(self.allowed_scopes.iter().cloned())?;
        Ok(())
    }
}

/// Identity and explicit confirmation for one invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolContext {
    pub session_id: String,
    pub actor: String,
    pub confirmed_tools: BTreeSet<String>,
    /// Whether the active provider sends requests outside loopback (`true` blocks `local_only` assets).
    pub provider_is_remote: bool,
    /// Whether image preview tools may attach visual inputs for the active model.
    pub vision_enabled: bool,
}

impl ToolContext {
    pub fn new(session_id: impl Into<String>) -> Result<Self> {
        let session_id = session_id.into().trim().to_owned();
        if session_id.is_empty() || session_id.chars().count() > MAX_SESSION_ID_CHARS {
            return Err(IwError::validation("session_id", "invalid session id"));
        }
        Ok(Self {
            session_id,
            actor: "agent".to_owned(),
            confirmed_tools: BTreeSet::new(),
            provider_is_remote: true,
            vision_enabled: true,
        })
    }
}

/// Ephemeral base64 image preview returned out-of-band from a vision read tool.
///
/// Kept out of `ToolOutcome.output` so audit logs, persisted run history and
/// trace summaries never retain base64 image bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAttachment {
    pub item_id: String,
    pub entry_id: Option<String>,
    pub detail: String,
    pub media_type: String,
    pub base64_data: String,
    pub byte_len: usize,
    pub width: u32,
    pub height: u32,
    pub label: String,
}

/// One audit-friendly summary of an attempted tool invocation.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallRecord {
    pub name: String,
    pub ok: bool,
    pub error_code: Option<String>,
    pub confirmed: bool,
    pub arguments: JsonMap,
    pub risk: Risk,
}

/// Controlled result returned to the model after policy and output checks.
#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub ok: bool,
    pub output: Value,
    pub error: Option<IwError>,
    pub attachments: Vec<ImageAttachment>,
}

impl ToolOutcome {
    #[must_use]
    pub fn success(output: Value) -> Self {
        Self {
            ok: true,
            output,
            error: None,
            attachments: Vec::new(),
        }
    }

    #[must_use]
    pub fn failure(error: IwError) -> Self {
        Self {
            ok: false,
            output: Value::Null,
            error: Some(error),
            attachments: Vec::new(),
        }
    }
}

/// Terminal outcome and diagnostic trace of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRunResult {
    pub status: RunStatus,
    pub answer: Option<String>,
    pub steps: u32,
    pub tool_trace: Vec<ToolCallRecord>,
    pub session_id: String,
    pub messages: Vec<JsonMap>,
}

/// One text/tool/presentation event emitted in arrival order.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentEvent {
    pub event_type: EventType,
    pub text: Option<String>,
    pub phase: Option<ToolPhase>,
    pub name: Option<String>,
    pub ok: Option<bool>,
    pub presentation: Option<Value>,
}

impl AgentEvent {
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            event_type: EventType::Text,
            text: Some(text.into()),
            phase: None,
            name: None,
            ok: None,
            presentation: None,
        }
    }

    #[must_use]
    pub fn tool(phase: ToolPhase, name: impl Into<String>, ok: Option<bool>) -> Self {
        Self {
            event_type: EventType::Tool,
            text: None,
            phase: Some(phase),
            name: Some(name.into()),
            ok,
            presentation: None,
        }
    }

    #[must_use]
    pub fn presentation(payload: Value) -> Self {
        Self {
            event_type: EventType::Presentation,
            text: None,
            phase: None,
            name: None,
            ok: None,
            presentation: Some(payload),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStartResult {
    pub run_id: AgentRunId,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentRunPage {
    pub run_id: AgentRunId,
    pub cursor: u64,
    pub events: Vec<AgentEvent>,
    pub done: bool,
    pub result: Option<AgentRunResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentCancelResult {
    pub cancelled: bool,
}

/// Core capability seam consumed by the info tools; implemented by inflow-core.
pub trait InfoPort: Send + Sync {
    fn search_hybrid(
        &self,
        query: &str,
        limit: u32,
        mode: inflow_rag::SearchMode,
        filters: &inflow_domain::retrieval::SearchFilters,
    ) -> Result<Value>;

    fn ask(
        &self,
        question: &str,
        limit: u32,
        mode: inflow_rag::AnswerMode,
        filters: &inflow_domain::retrieval::SearchFilters,
    ) -> Result<Value>;

    fn get_item(&self, item_id: &str) -> Result<Value>;
    fn job_status(&self, job_id: &str) -> Result<Value>;
    fn capture_text(&self, text: &str, title: Option<&str>) -> Result<Value>;
    fn update_item(&self, item_id: &str, expected_revision: u32, patch: &JsonMap) -> Result<Value>;

    /// Every category with at least one visible item, largest first.
    ///
    /// Returns `{"categories": [{"name", "count"}]}` ordered by `count` DESC,
    /// `name` ASC. Reading never classifies, rebuilds or calls a model.
    fn list_categories(&self) -> Result<Value>;

    /// Every narrative that contains `item_id`.
    ///
    /// Returns `{"item_id", "narratives": [{"id", "title", "purpose_key",
    /// "purpose", "summary", "status", "item_count", "item_ids"}]}`, where
    /// `item_count` is the total membership and `item_ids` is truncated to the
    /// first 12 members. A well-formed unknown id is an empty list, while a
    /// malformed id keeps the domain `validation_error`.
    fn narratives_for_item(&self, item_id: &str) -> Result<Value>;

    /// Every relation that has `item_id` on either end.
    ///
    /// Returns `{"item_id", "relations": [{"relation_id", "other_item_id",
    /// "kind", "score", "shared_category", "shared_tags"}]}` ordered by
    /// `score` DESC, `other_item_id` ASC. A well-formed unknown id is an empty
    /// list, a malformed id keeps the domain `validation_error`.
    fn relations_for_item(&self, item_id: &str) -> Result<Value>;

    /// Semantic search over the pipeline entities (categories, tags,
    /// narratives) that already carry vectors.
    ///
    /// `kind` is `category`, `tag` or `narrative`; `limit` is the caller's
    /// budget. The payload is the core `semantic_entity_search` shape
    /// (`query` / `kind` / `provider_id` / `model` / `dimensions` / `total` /
    /// `hits` / `degraded` / `degraded_reason`).
    fn semantic_entity_search(&self, query: &str, kind: &str, limit: u32) -> Result<Value>;

    /// Batch-enrich search hits with compact folder summaries, matching folder
    /// children, source labels and lightweight visual preview handles.
    fn enrich_search_hits(
        &self,
        _item_ids: &[String],
        _query: &str,
        _allow_local_only: bool,
    ) -> Result<Value> {
        Ok(serde_json::json!({ "items": {} }))
    }

    /// List or search entries inside one scanned folder item.
    fn list_folder_entries(
        &self,
        _item_id: &str,
        _query: Option<&str>,
        _entry_type: Option<&str>,
        _limit: u32,
        _offset: u32,
    ) -> Result<Value> {
        Err(IwError::new(
            ErrorCode::ToolError,
            "folder entry listing is not available",
        ))
    }

    /// Read a bounded JPEG preview of an item image or scanned folder image entry.
    fn view_image(
        &self,
        _item_id: &str,
        _entry_id: Option<&str>,
        _detail: &str,
        _allow_local_only: bool,
    ) -> Result<ImageAttachment> {
        Err(IwError::new(
            ErrorCode::ToolError,
            "image preview viewing is not available",
        ))
    }
}

/// Optional read-only memory seam; M6 supplies the production implementation.
pub trait MemoryReadPort: Send + Sync {
    fn find(&self, query: &str, limit: u32, offset: u32) -> Result<Value>;
    fn read(&self, reference: &str) -> Result<Value>;

    /// The 7/30/90-day demand projection used by the retrieval boost.
    ///
    /// `windows` is the caller's window list; empty means the default 7/30/90
    /// set owned by the memory layer. `limit` bounds how many entries are
    /// returned. The audience is always `"local"`: the boost only ever ranks
    /// locally rendered retrieval results, never a model request. The payload
    /// is the memory facade's `demands` JSON (`{"demands": [...], "count", ...}`);
    /// callers must tolerate unknown members because only `status`, `subject`
    /// and `windows[].decayed_score` are read.
    fn demands(&self, windows: &[u32], limit: u32) -> Result<Value>;
}

/// Optional agent memory-write seam; core supplies the production implementation.
///
/// Both methods act as the `agent` actor: [`Self::upsert`] only ever creates a
/// `candidate` `preference`/`note` entry and [`Self::feedback`] is limited to
/// `confirm`/`pin`, so an agent can never reject, unpin or rewrite what the user
/// stored. The transport layer is responsible for asking the user before a call.
pub trait MemoryWritePort: Send + Sync {
    fn upsert(&self, kind: &str, title: &str, content: &str, intent: Option<&str>)
        -> Result<Value>;
    fn feedback(&self, entry_id: &str, action: &str, expected_revision: u32) -> Result<Value>;
}

/// Optional rich-presentation seam consumed by desktop `ui_present`; implemented
/// by `inflow-core` to validate semantic recommendations and ground item/folder ids
/// against SQLite.
pub trait PresentationPort: Send + Sync {
    /// Validate and ground a semantic presentation payload.
    fn validate_presentation(&self, arguments: &JsonMap) -> Result<Value>;
}

/// Compact answer view used by the deterministic plan; full RAG evidence is
/// retained in the original RagAnswer rather than copied into a second format.
pub fn answer_citations(answer: &RagAnswer) -> &[AnswerCitation] {
    &answer.citations
}

fn normalized_scopes(
    scopes: impl IntoIterator<Item = impl Into<String>>,
) -> Result<BTreeSet<String>> {
    let mut normalized = BTreeSet::new();
    for scope in scopes {
        let scope = scope.into().trim().to_owned();
        if scope.is_empty() || scope.chars().count() > MAX_SCOPE_CHARS || !scope.contains(':') {
            return Err(IwError::validation("scopes", "invalid tool scope"));
        }
        normalized.insert(scope);
    }
    if normalized.is_empty() {
        return Err(IwError::validation(
            "scopes",
            "at least one scope is required",
        ));
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_offline_and_policy_bounded() {
        let policy = AgentPolicy::default();
        assert!(!policy.allow_writes);
        assert!(policy.require_confirmation.contains(&Risk::HighWrite));
        assert_eq!(policy.max_steps, 8);
        assert_eq!(AgentMode::default(), AgentMode::Auto);
        assert!(ToolContext::new(" ").is_err());
    }

    #[test]
    fn specs_require_a_safe_name_scope_and_object_schema() {
        assert!(ToolSpec::new(
            "Bad",
            "description",
            Risk::Read,
            ["info:read"],
            JsonMap::new()
        )
        .is_err());
        let mut schema = JsonMap::new();
        schema.insert("type".to_owned(), Value::String("object".to_owned()));
        let spec = ToolSpec::new(
            "info_search",
            "Search the library",
            Risk::Read,
            ["info:read"],
            schema,
        )
        .expect("valid spec");
        assert_eq!(spec.name, "info_search");
        assert_eq!(spec.risk.as_str(), "read");
    }
}
