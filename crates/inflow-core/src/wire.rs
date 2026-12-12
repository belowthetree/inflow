//! Typed snake_case wire payloads for the model use cases.
//!
//! The model facades historically built their public `serde_json::Value`
//! payloads with `json!` and the desktop layer decoded those payloads back into
//! the camelCase DTOs of [`crate::dto`]. The structs here are the single source
//! of truth for that wire shape: the public facades serialize one of them
//! ([`to_value`]), and the desktop facades convert the same value into a DTO
//! through [`From`], with no second JSON round-trip.
//!
//! Every field name is the frozen snake_case key asserted by
//! `crates/inflow-core/tests/wire_contract.rs`, so no `serde` rename (or rename_all)
//! attribute may be added. The enum fields reuse the DTO enums, whose
//! `Serialize` tokens are exactly the existing wire strings; the domain
//! conversions below keep one mapping table instead of a `json!` per call site.

use serde::Serialize;
use serde_json::Value;

use inflow_agent::{
    format_timestamp, AgentEvent, AgentMode, AgentRunResult,
    AgentSessionDetail as TypedSessionDetail, AgentSessionList as TypedSessionList,
    AgentSessionMessage as TypedSessionMessage, AgentSessionSummary as TypedSessionSummary,
    EventType, Risk, RunStatus, ToolCallRecord, ToolPhase,
};
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use inflow_rag::settings::{ApiKeySource as DomainApiKeySource, ProviderKind};

use crate::dto::{
    AgentAskResult, AgentCancelResult, AgentCitation, AgentRunPage, AgentRunStarted,
    AgentSessionDetail, AgentSessionList, AgentSessionMessage, AgentSessionSummary,
    AgentStreamEvent, ApiKeySource, ModelList, ModelProbe, ModelProviderKind,
    ModelProviderSettings, ModelSettings,
};

/// One provider entry of the model-settings payload.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelProviderWire {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) kind: ModelProviderKind,
    pub(crate) model: String,
    pub(crate) enabled_models: Vec<String>,
    pub(crate) base_url: String,
    pub(crate) api_key_env: String,
    pub(crate) reasoning_effort: String,
    pub(crate) vision_enabled: bool,
    pub(crate) api_key_configured: bool,
    pub(crate) api_key_source: ApiKeySource,
    pub(crate) available: bool,
}

/// The complete, secret-free model-settings payload.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelSettingsWire {
    pub(crate) active_provider: String,
    pub(crate) available: bool,
    pub(crate) providers: Vec<ModelProviderWire>,
}

/// The model-discovery payload (`provider` plus the advertised model names).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelListWire {
    pub(crate) provider: ModelProviderKind,
    pub(crate) models: Vec<String>,
}

/// The connection-probe payload (provider kind, model and its reply).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelProbeWire {
    pub(crate) provider: ModelProviderKind,
    pub(crate) model: String,
    pub(crate) reply: String,
}

impl From<ProviderKind> for ModelProviderKind {
    fn from(kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::OpencodeGo => Self::OpencodeGo,
            ProviderKind::OpenAiCompatible => Self::OpenAiCompatible,
            ProviderKind::Ollama => Self::Ollama,
        }
    }
}

impl From<DomainApiKeySource> for ApiKeySource {
    fn from(source: DomainApiKeySource) -> Self {
        match source {
            DomainApiKeySource::Store => Self::Store,
            DomainApiKeySource::Environment => Self::Environment,
            DomainApiKeySource::None => Self::None,
        }
    }
}

impl From<ModelProviderWire> for ModelProviderSettings {
    fn from(wire: ModelProviderWire) -> Self {
        Self {
            id: wire.id,
            label: wire.label,
            kind: wire.kind,
            model: wire.model,
            enabled_models: wire.enabled_models,
            base_url: wire.base_url,
            api_key_env: wire.api_key_env,
            reasoning_effort: wire.reasoning_effort,
            vision_enabled: wire.vision_enabled,
            api_key_configured: wire.api_key_configured,
            api_key_source: wire.api_key_source,
            available: wire.available,
        }
    }
}

impl From<ModelSettingsWire> for ModelSettings {
    fn from(wire: ModelSettingsWire) -> Self {
        Self {
            active_provider: wire.active_provider,
            available: wire.available,
            providers: wire.providers.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<ModelListWire> for ModelList {
    fn from(wire: ModelListWire) -> Self {
        Self {
            provider: wire.provider,
            models: wire.models,
        }
    }
}

impl From<ModelProbeWire> for ModelProbe {
    fn from(wire: ModelProbeWire) -> Self {
        Self {
            provider: wire.provider,
            model: wire.model,
            reply: wire.reply,
        }
    }
}

// ----------------------------------------------------------------------
// Agent answer, streaming and history wire payloads
// ----------------------------------------------------------------------

/// One numbered citation in the frozen snake_case answer/history shape.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentCitationWire {
    pub(crate) index: u64,
    pub(crate) item_id: String,
    pub(crate) document_id: String,
    pub(crate) chunk_id: String,
    pub(crate) title: String,
    pub(crate) source_locator: Option<String>,
    pub(crate) snippet: String,
}

impl AgentCitationWire {
    /// Read one citation from the canonical core map.
    ///
    /// Core citations are typed, so a missing required field is an internal
    /// contract bug, never user input; the error never echoes a value.
    fn from_map(map: &JsonMap) -> Result<Self> {
        Ok(Self {
            index: map.get("index").and_then(Value::as_u64).ok_or_else(|| {
                IwError::internal("the agent citation wire payload is missing index")
            })?,
            item_id: citation_text(map, "item_id")?,
            document_id: citation_text(map, "document_id")?,
            chunk_id: citation_text(map, "chunk_id")?,
            title: citation_text(map, "title")?,
            source_locator: map
                .get("source_locator")
                .and_then(Value::as_str)
                .map(str::to_owned),
            snippet: citation_text(map, "snippet")?,
        })
    }
}

fn citation_text(map: &JsonMap, key: &str) -> Result<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            IwError::internal(format!("the agent citation wire payload is missing {key}"))
        })
}

impl From<AgentCitationWire> for AgentCitation {
    fn from(wire: AgentCitationWire) -> Self {
        Self {
            index: wire.index,
            item_id: wire.item_id,
            document_id: wire.document_id,
            chunk_id: wire.chunk_id,
            title: wire.title,
            source_locator: wire.source_locator,
            snippet: wire.snippet,
        }
    }
}

/// One tool-call record of the answer wire (the frozen `tool_trace` element).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentToolTraceWire {
    pub(crate) name: String,
    pub(crate) ok: bool,
    pub(crate) error_code: Option<String>,
    pub(crate) confirmed: bool,
    pub(crate) arguments: JsonMap,
    pub(crate) risk: String,
}

impl From<&ToolCallRecord> for AgentToolTraceWire {
    fn from(record: &ToolCallRecord) -> Self {
        Self {
            name: record.name.clone(),
            ok: record.ok,
            error_code: record.error_code.clone(),
            confirmed: record.confirmed,
            arguments: record.arguments.clone(),
            risk: record.risk.as_str().to_owned(),
        }
    }
}

impl AgentToolTraceWire {
    /// Read one record from the service trace map (lenient like `typed_result`).
    fn from_map(map: &JsonMap) -> Self {
        Self {
            name: map
                .get("name")
                .and_then(Value::as_str)
                .map_or_else(String::new, str::to_owned),
            ok: map.get("ok").and_then(Value::as_bool).unwrap_or(false),
            error_code: map
                .get("error_code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            confirmed: map
                .get("confirmed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            arguments: match map.get("arguments") {
                Some(Value::Object(arguments)) => arguments.clone(),
                _other => JsonMap::new(),
            },
            risk: map
                .get("risk")
                .and_then(Value::as_str)
                .map_or_else(|| Risk::Read.as_str().to_owned(), str::to_owned),
        }
    }
}

/// The terminal result wire shared by `agent_ask` and the run page.
///
/// `messages` is skipped when the producing path does not carry it (the
/// deterministic payload has no `messages` key), which keeps the frozen key set
/// while the LLM path keeps its transcript messages.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentResultWire {
    pub(crate) mode: String,
    pub(crate) status: String,
    pub(crate) answer: Option<String>,
    pub(crate) steps: u32,
    pub(crate) citations: Vec<AgentCitationWire>,
    pub(crate) tool_trace: Vec<AgentToolTraceWire>,
    pub(crate) session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) messages: Option<Vec<JsonMap>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) presentation: Option<Value>,
}

impl AgentResultWire {
    /// Convert one service payload into the typed result wire.
    ///
    /// A payload `mode` (the path actually taken, for example `deterministic`
    /// for an `auto` request) wins over the fallback request `mode`, so the
    /// public value keeps its historical semantics.
    ///
    /// # Errors
    ///
    /// `internal_error` when the payload has no known `status` or when a
    /// citation is malformed. Service payloads are typed, so this only fires on
    /// a programming bug.
    pub(crate) fn from_payload(payload: &Value, mode: AgentMode, session_id: &str) -> Result<Self> {
        let mode = payload
            .get("mode")
            .and_then(Value::as_str)
            .map_or_else(|| mode.as_str().to_owned(), str::to_owned);
        let status = payload
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| IwError::internal("the agent result payload is missing status"))?;
        let status = RunStatus::parse(status).map_err(|_| {
            IwError::internal("the agent result payload contains an unknown status")
        })?;
        let citations = match payload.get("citations") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_object)
                .map(AgentCitationWire::from_map)
                .collect::<Result<Vec<_>>>()?,
            _other => Vec::new(),
        };
        let tool_trace = match payload.get("tool_trace") {
            Some(Value::Array(records)) => records
                .iter()
                .filter_map(Value::as_object)
                .map(AgentToolTraceWire::from_map)
                .collect(),
            _other => Vec::new(),
        };
        Ok(Self {
            mode,
            status: status.as_str().to_owned(),
            answer: payload
                .get("answer")
                .and_then(Value::as_str)
                .map(str::to_owned),
            steps: payload
                .get("steps")
                .and_then(Value::as_u64)
                .and_then(|value| u32::try_from(value).ok())
                .unwrap_or(0),
            citations,
            tool_trace,
            session_id: payload
                .get("session_id")
                .and_then(Value::as_str)
                .map_or_else(|| session_id.to_owned(), str::to_owned),
            messages: payload.get("messages").map(|value| match value {
                Value::Array(items) => items.iter().filter_map(Value::as_object).cloned().collect(),
                _other => Vec::new(),
            }),
            presentation: payload
                .get("presentation")
                .cloned()
                .filter(Value::is_object),
        })
    }

    /// Rebuild the wire from the frozen typed result (the run worker panicked
    /// before it could store its final payload). The registry result never
    /// carries citations, so this keeps the historical empty list.
    pub(crate) fn from_typed(result: &AgentRunResult, mode: AgentMode) -> Self {
        Self {
            mode: mode.as_str().to_owned(),
            status: result.status.as_str().to_owned(),
            answer: result.answer.clone(),
            steps: result.steps,
            citations: Vec::new(),
            tool_trace: result
                .tool_trace
                .iter()
                .map(AgentToolTraceWire::from)
                .collect(),
            session_id: result.session_id.clone(),
            messages: Some(result.messages.clone()),
            presentation: None,
        }
    }

    /// The stable `llm_unavailable` wire used when a run fails unexpectedly.
    pub(crate) fn failure(session_id: &str, mode: AgentMode) -> Self {
        Self {
            mode: mode.as_str().to_owned(),
            status: RunStatus::LlmUnavailable.as_str().to_owned(),
            answer: None,
            steps: 0,
            citations: Vec::new(),
            tool_trace: Vec::new(),
            session_id: session_id.to_owned(),
            messages: None,
            presentation: None,
        }
    }
}

impl From<AgentResultWire> for AgentAskResult {
    fn from(wire: AgentResultWire) -> Self {
        Self {
            session_id: wire.session_id,
            mode: wire.mode,
            status: wire.status,
            answer: wire.answer,
            steps: u64::from(wire.steps),
            citations: wire.citations.into_iter().map(Into::into).collect(),
            presentation: wire.presentation,
        }
    }
}

/// One streamed event in the frozen `{type,text}`, `{type,phase,name[,ok]}`
/// or `{type:"presentation",presentation}` shape. Unused optional fields are
/// skipped instead of serialized as `null`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentEventWire {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) presentation: Option<Value>,
}

impl From<&AgentEvent> for AgentEventWire {
    fn from(event: &AgentEvent) -> Self {
        match event.event_type {
            EventType::Text => Self {
                kind: EventType::Text.as_str().to_owned(),
                text: event.text.clone(),
                phase: None,
                name: None,
                ok: None,
                presentation: None,
            },
            EventType::Tool => Self {
                kind: EventType::Tool.as_str().to_owned(),
                text: None,
                phase: event.phase.map(|phase| phase.as_str().to_owned()),
                name: event.name.clone(),
                // Only the matching end event carries the outcome; a start
                // event stays in its own frozen key variant.
                ok: match (event.phase, event.ok) {
                    (Some(ToolPhase::End), Some(ok)) => Some(ok),
                    _other => None,
                },
                presentation: None,
            },
            EventType::Presentation => Self {
                kind: EventType::Presentation.as_str().to_owned(),
                text: None,
                phase: None,
                name: None,
                ok: None,
                presentation: event.presentation.clone(),
            },
        }
    }
}

impl From<AgentEventWire> for AgentStreamEvent {
    fn from(wire: AgentEventWire) -> Self {
        Self {
            kind: wire.kind,
            text: wire.text,
            phase: wire.phase,
            name: wire.name,
            ok: wire.ok,
            presentation: wire.presentation,
        }
    }
}

/// Events after a caller-supplied cursor plus the optional terminal result.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentRunPageWire {
    pub(crate) run_id: String,
    pub(crate) cursor: u64,
    pub(crate) events: Vec<AgentEventWire>,
    pub(crate) done: bool,
    pub(crate) result: Option<AgentResultWire>,
}

impl From<AgentRunPageWire> for AgentRunPage {
    fn from(wire: AgentRunPageWire) -> Self {
        Self {
            run_id: wire.run_id,
            cursor: wire.cursor,
            events: wire.events.into_iter().map(Into::into).collect(),
            done: wire.done,
            result: wire.result.map(Into::into),
        }
    }
}

/// The immediate streaming-run receipt.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentRunStartedWire {
    pub(crate) run_id: String,
    pub(crate) session_id: String,
}

impl From<AgentRunStartedWire> for AgentRunStarted {
    fn from(wire: AgentRunStartedWire) -> Self {
        Self {
            run_id: wire.run_id,
            session_id: wire.session_id,
        }
    }
}

/// The result of asking one streaming run to stop.
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct AgentCancelWire {
    pub(crate) cancelled: bool,
}

impl From<AgentCancelWire> for AgentCancelResult {
    fn from(wire: AgentCancelWire) -> Self {
        Self {
            cancelled: wire.cancelled,
        }
    }
}

/// One persisted Agent session in the history list.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentSessionSummaryWire {
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) message_count: u64,
}

impl From<&TypedSessionSummary> for AgentSessionSummaryWire {
    fn from(summary: &TypedSessionSummary) -> Self {
        Self {
            session_id: summary.session_id.clone(),
            title: summary.title.clone(),
            created_at: format_timestamp(summary.created_at),
            updated_at: format_timestamp(summary.updated_at),
            message_count: summary.message_count,
        }
    }
}

impl From<AgentSessionSummaryWire> for AgentSessionSummary {
    fn from(wire: AgentSessionSummaryWire) -> Self {
        Self {
            session_id: wire.session_id,
            title: wire.title,
            created_at: wire.created_at,
            updated_at: wire.updated_at,
            message_count: wire.message_count,
        }
    }
}

/// One page of persisted Agent sessions plus the exact total count.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentSessionListWire {
    pub(crate) sessions: Vec<AgentSessionSummaryWire>,
    pub(crate) total: u64,
}

impl From<&TypedSessionList> for AgentSessionListWire {
    fn from(page: &TypedSessionList) -> Self {
        Self {
            sessions: page
                .sessions
                .iter()
                .map(AgentSessionSummaryWire::from)
                .collect(),
            total: page.total,
        }
    }
}

impl From<AgentSessionListWire> for AgentSessionList {
    fn from(wire: AgentSessionListWire) -> Self {
        Self {
            sessions: wire.sessions.into_iter().map(Into::into).collect(),
            total: wire.total,
        }
    }
}

/// One persisted message of a historical Agent session.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentSessionMessageWire {
    pub(crate) id: String,
    pub(crate) role: String,
    pub(crate) content: String,
    pub(crate) status: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) steps: Option<u32>,
    pub(crate) citations: Vec<AgentCitationWire>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) presentation: Option<Value>,
    pub(crate) created_at: String,
}

impl TryFrom<&TypedSessionMessage> for AgentSessionMessageWire {
    type Error = IwError;

    fn try_from(message: &TypedSessionMessage) -> Result<Self> {
        Ok(Self {
            id: message.id.clone(),
            role: message.role.as_str().to_owned(),
            content: message.content.clone(),
            status: message.status.clone(),
            mode: message.mode.clone(),
            steps: message.steps,
            citations: message
                .citations
                .iter()
                .map(AgentCitationWire::from_map)
                .collect::<Result<Vec<_>>>()?,
            presentation: message.presentation.clone(),
            created_at: format_timestamp(message.created_at),
        })
    }
}

impl From<AgentSessionMessageWire> for AgentSessionMessage {
    fn from(wire: AgentSessionMessageWire) -> Self {
        Self {
            id: wire.id,
            role: wire.role,
            content: wire.content,
            status: wire.status,
            mode: wire.mode,
            steps: wire.steps.map(u64::from),
            citations: wire.citations.into_iter().map(Into::into).collect(),
            presentation: wire.presentation,
            created_at: wire.created_at,
        }
    }
}

/// A persisted Agent session with all of its messages in sequence order.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentSessionDetailWire {
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) messages: Vec<AgentSessionMessageWire>,
}

impl TryFrom<&TypedSessionDetail> for AgentSessionDetailWire {
    type Error = IwError;

    fn try_from(detail: &TypedSessionDetail) -> Result<Self> {
        Ok(Self {
            session_id: detail.session_id.clone(),
            title: detail.title.clone(),
            created_at: format_timestamp(detail.created_at),
            updated_at: format_timestamp(detail.updated_at),
            messages: detail
                .messages
                .iter()
                .map(AgentSessionMessageWire::try_from)
                .collect::<Result<Vec<_>>>()?,
        })
    }
}

impl From<AgentSessionDetailWire> for AgentSessionDetail {
    fn from(wire: AgentSessionDetailWire) -> Self {
        Self {
            session_id: wire.session_id,
            title: wire.title,
            created_at: wire.created_at,
            updated_at: wire.updated_at,
            messages: wire.messages.into_iter().map(Into::into).collect(),
        }
    }
}

/// Serialize one typed wire payload into its public `Value` shape.
///
/// These structs only hold strings, booleans and enum tokens, so failure is a
/// programming error; the mapped error deliberately names the payload but never
/// echoes a value.
pub(crate) fn to_value<T: Serialize>(label: &str, wire: &T) -> Result<Value> {
    serde_json::to_value(wire)
        .map_err(|_| IwError::internal(format!("the {label} payload cannot be serialized")))
}
