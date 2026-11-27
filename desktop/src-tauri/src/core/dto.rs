//! Mapping from the core's snake_case JSON payloads to the desktop DTOs.
//!
//! The desktop shape is defined in `desktop/src/bridge/types.ts`.  Missing
//! values are represented honestly: an item without a document has empty
//! content, tags and category come from the core's local classification and are
//! absent when the item is not classified yet, and no placeholder text or
//! synthetic items are created.

use super::error::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub primary_type: String,
    pub content: String,
    pub tags: Vec<String>,
    pub category: Option<String>,
    pub format: Option<String>,
    pub source: ItemSource,
    pub security_level: String,
    pub save_mode: String,
    pub created_at: String,
    pub updated_at: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemSource {
    pub kind: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTextResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFileResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchItemsResult {
    pub items: Vec<LibraryItem>,
    pub total: usize,
    pub query: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundJob {
    pub id: String,
    pub item_id: String,
    pub item_title: Option<String>,
    #[serde(rename = "type")]
    pub job_type: String,
    pub status: String,
    pub progress: u8,
    pub attempts: u32,
    pub max_attempts: u32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub next_attempt_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobCounts {
    pub queued: u64,
    pub running: u64,
    pub retry_wait: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsingSettings {
    pub ocr_engine: String,
    pub tesseract_path: String,
    pub ocr_languages: String,
    pub windows_ocr_language: String,
    pub asr_engine: String,
    pub asr_command: String,
    pub asr_model: String,
    pub asr_language: String,
    pub faster_whisper_model: String,
}

impl Default for ParsingSettings {
    fn default() -> Self {
        Self {
            ocr_engine: "auto".to_string(),
            tesseract_path: String::new(),
            ocr_languages: "chi_sim+eng".to_string(),
            windows_ocr_language: String::new(),
            asr_engine: "auto".to_string(),
            asr_command: String::new(),
            asr_model: String::new(),
            asr_language: "zh".to_string(),
            faster_whisper_model: "base".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsingEngineStatus {
    pub mode: String,
    pub engine: String,
    pub available: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsingStatus {
    pub settings: ParsingSettings,
    pub ocr: ParsingEngineStatus,
    pub asr: ParsingEngineStatus,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAskInput {
    pub question: String,
    pub session_id: Option<String>,
}

/// Input for starting one streaming Agent run.
///
/// All fields except `question` are optional and stay absent from the IPC
/// request unless the desktop supplied them, so the core keeps its own
/// defaults for session id, mode and step limit.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStartInput {
    pub question: String,
    pub session_id: Option<String>,
    pub mode: Option<String>,
    pub limit: Option<u32>,
}

/// Receipt returned immediately when a streaming run was registered.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunStarted {
    pub run_id: String,
    pub session_id: String,
}

/// One increment of a streaming Agent run.
///
/// Only `type` is always present.  A `text` event carries `text`; a `tool`
/// event carries `phase`, `name` and (for the matching end event) `ok`.
/// Unknown `type` values are forwarded verbatim; the frontend ignores events it
/// does not understand yet.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStreamEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: Option<String>,
    pub phase: Option<String>,
    pub name: Option<String>,
    pub ok: Option<bool>,
}

/// Events after a caller-supplied cursor plus the final result once finished.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunPage {
    pub run_id: String,
    pub cursor: u64,
    pub events: Vec<AgentStreamEvent>,
    pub done: bool,
    pub result: Option<AgentAskResult>,
}

/// Result of asking the core to stop a streaming run.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCancelResult {
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAskResult {
    pub session_id: String,
    pub mode: String,
    pub status: String,
    pub answer: Option<String>,
    pub steps: u64,
    pub citations: Vec<AgentCitation>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCitation {
    pub index: u64,
    pub item_id: String,
    pub document_id: String,
    pub chunk_id: String,
    pub title: String,
    pub source_locator: Option<String>,
    pub snippet: String,
}

/// One persisted Agent session in the history list.
///
/// `message_count` is a non-negative count computed by the core; a negative or
/// missing value is a contract violation instead of a silently empty session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionSummary {
    pub session_id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: u64,
}

/// One page of persisted Agent sessions plus the exact total count.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionList {
    pub sessions: Vec<AgentSessionSummary>,
    pub total: u64,
}

/// One persisted message of a historical Agent session.
///
/// `status`, `mode` and `steps` are only meaningful for Agent messages and are
/// `null` for user messages.  A missing or null `citations` is treated as an
/// empty list, matching the live `agent_ask` response mapping.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub status: Option<String>,
    pub mode: Option<String>,
    pub steps: Option<u64>,
    pub citations: Vec<AgentCitation>,
    pub created_at: String,
}

/// A persisted Agent session with all of its messages in sequence order.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionDetail {
    pub session_id: String,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    pub messages: Vec<AgentSessionMessage>,
}

/// Safe per-provider read DTO.
///
/// This is exactly the measured state of one configured provider.  It never
/// carries a secret: only `api_key_configured` and `api_key_source` describe
/// where the write-only key comes from.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderSettings {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub model: String,
    pub enabled_models: Vec<String>,
    pub base_url: String,
    pub api_key_env: String,
    pub api_key_configured: bool,
    pub api_key_source: String,
    pub available: bool,
}

/// Safe multi-provider model settings read DTO.
///
/// The core requires `providers` (possibly empty for offline mode) and
/// `active_provider`; a malformed payload is an IPC error rather than a
/// silently empty settings page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettings {
    pub active_provider: String,
    pub available: bool,
    pub providers: Vec<ModelProviderSettings>,
}

/// Non-secret provider configuration submitted by the desktop.
///
/// This type is safe to `Debug` because it has no secret field; it deliberately
/// does not implement `Serialize` because saving goes through the explicit
/// snake_case mapping below, which also guarantees no key is ever included.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderInput {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub model: String,
    #[serde(default)]
    pub enabled_models: Vec<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: String,
}

/// Full non-secret provider list plus the single active provider id.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProvidersPatch {
    pub providers: Vec<ModelProviderInput>,
    #[serde(default)]
    pub active_provider: String,
}

/// Write-only API-key patch for one saved provider.
///
/// This type deliberately implements neither `Debug` nor `Serialize`: the key
/// may only be copied into the private core request, never into logs or a
/// Tauri response.  `ModelSettings` is the only write response DTO.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderKeyInput {
    pub provider_id: String,
    pub api_key: Option<String>,
    pub clear_api_key: Option<bool>,
}

/// Model discovery request built from the settings draft.
///
/// Like `ModelProviderKeyInput`, this intentionally has no `Debug`/`Serialize`
/// implementation because it may carry a write-only API key.  `provider_id`
/// lets the core fall back to that saved provider's stored key.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelListInput {
    pub provider_id: Option<String>,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub api_key: Option<String>,
}

/// Safe model discovery response: provider ID plus advertised model names.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelList {
    pub provider: String,
    pub models: Vec<String>,
}

/// Connection-test request built from the settings draft.
///
/// Like `ModelProviderKeyInput`, this intentionally has no `Debug`/`Serialize`
/// implementation because it may carry a write-only API key.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProbeInput {
    pub provider_id: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    pub api_key: Option<String>,
}

/// Safe connection-test response: provider, model and the model's reply.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProbe {
    pub provider: String,
    pub model: String,
    pub reply: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSettings {
    pub data_dir: String,
    pub default_data_dir: String,
    pub configured_data_dir: String,
    pub source: String,
    pub can_update: bool,
    pub restart_required: bool,
}

/// Map an `ApplicationAPI.get` detail payload.
pub fn map_detail(detail: &Value) -> CoreResult<LibraryItem> {
    let content = latest_document_text(detail);
    let source = source_from(detail);
    let save_mode = save_mode_from(detail);
    build_item(detail, content, source, save_mode)
}

/// Map the `item` part of a `capture_text` result while a follow-up `get` is
/// unavailable.  `capture_text` stores the exact input as the first document, so
/// the supplied text is the real canonical content rather than a placeholder.
pub fn map_captured_text_item(item: &Value, text: &str) -> CoreResult<LibraryItem> {
    let id = required_str(item, "id")?;
    let source = ItemSource {
        kind: "text".to_string(),
        label: "手动输入".to_string(),
        // The core stores text sources as `inline:<item_id>`.
        location: Some(format!("inline:{}", id)),
    };
    build_item(item, text.to_string(), source, "inline".to_string())
}

/// Map the `item` part of a `capture_file` result when a follow-up `get` is
/// unavailable.  The canonical text is empty until the background parser
/// finishes, and the source is the exact user-selected path.
pub fn map_captured_file_item(item: &Value, path: &str) -> CoreResult<LibraryItem> {
    let source = ItemSource {
        kind: "file".to_string(),
        label: file_name(path).unwrap_or_else(|| "本地文件".to_string()),
        location: Some(path.to_string()),
    };
    build_item(item, String::new(), source, "managed".to_string())
}

/// Map a `jobs` payload from the core's task-center response.
pub fn map_job(value: &Value) -> CoreResult<BackgroundJob> {
    let id = required_str(value, "id")?;
    let item_id = required_str(value, "item_id")?;
    let status = required_str(value, "status")?;
    let job_type = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("parse_document");
    let progress = value
        .get("progress")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(100) as u8;
    let attempts = value.get("attempts").and_then(Value::as_u64).unwrap_or(0) as u32;
    let max_attempts = value
        .get("max_attempts")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as u32;

    Ok(BackgroundJob {
        id: id.to_string(),
        item_id: item_id.to_string(),
        item_title: optional_text(value, "item_title"),
        job_type: job_type.to_string(),
        status: status.to_string(),
        progress,
        attempts,
        max_attempts,
        error_code: optional_text(value, "error_code"),
        error_message: optional_text(value, "error_message"),
        created_at: required_str(value, "created_at")?.to_string(),
        updated_at: required_str(value, "updated_at")?.to_string(),
        started_at: optional_text(value, "started_at"),
        finished_at: optional_text(value, "finished_at"),
        next_attempt_at: optional_text(value, "next_attempt_at"),
    })
}

/// Map the core's exact per-status job counts.
pub fn map_job_counts(value: &Value) -> JobCounts {
    let count = |field: &str| value.get(field).and_then(Value::as_u64).unwrap_or(0);
    JobCounts {
        queued: count("queued"),
        running: count("running"),
        retry_wait: count("retry_wait"),
        succeeded: count("succeeded"),
        failed: count("failed"),
        cancelled: count("cancelled"),
    }
}

/// Map the core's snake_case parsing settings to the desktop camelCase DTO.
pub fn map_parsing_settings(value: &Value) -> CoreResult<ParsingSettings> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的解析设置不是对象。"));
    }
    Ok(ParsingSettings {
        ocr_engine: text_or(value, "ocr_engine", "auto"),
        tesseract_path: text_or(value, "tesseract_path", ""),
        ocr_languages: text_or(value, "ocr_languages", "chi_sim+eng"),
        windows_ocr_language: text_or(value, "windows_ocr_language", ""),
        asr_engine: text_or(value, "asr_engine", "auto"),
        asr_command: text_or(value, "asr_command", ""),
        asr_model: text_or(value, "asr_model", ""),
        asr_language: text_or(value, "asr_language", "zh"),
        faster_whisper_model: text_or(value, "faster_whisper_model", "base"),
    })
}

/// Convert desktop settings back to the core's snake_case request shape.
pub fn parsing_settings_to_core(settings: &ParsingSettings) -> Value {
    serde_json::json!({
        "ocr_engine": settings.ocr_engine,
        "tesseract_path": settings.tesseract_path,
        "ocr_languages": settings.ocr_languages,
        "windows_ocr_language": settings.windows_ocr_language,
        "asr_engine": settings.asr_engine,
        "asr_command": settings.asr_command,
        "asr_model": settings.asr_model,
        "asr_language": settings.asr_language,
        "faster_whisper_model": settings.faster_whisper_model,
    })
}

/// Map the tool-orchestrated agent response to the small desktop contract.
/// Tool traces and model messages intentionally stay inside the core.
pub fn map_agent_ask(value: &Value) -> CoreResult<AgentAskResult> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 响应不是对象。"));
    }
    let answer = match value.get("answer") {
        None | Some(Value::Null) => None,
        Some(Value::String(answer)) => Some(answer.clone()),
        Some(_) => return Err(CoreError::ipc("本地核心 Agent 响应的 answer 无效。")),
    };
    let citations = match value.get("citations") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(values)) => values
            .iter()
            .map(map_agent_citation)
            .collect::<CoreResult<Vec<AgentCitation>>>()?,
        Some(_) => return Err(CoreError::ipc("本地核心 Agent 响应的 citations 无效。")),
    };

    Ok(AgentAskResult {
        session_id: required_response_str(value, "session_id")?.to_string(),
        mode: required_response_str(value, "mode")?.to_string(),
        status: required_response_str(value, "status")?.to_string(),
        answer,
        steps: value
            .get("steps")
            .and_then(Value::as_u64)
            .ok_or_else(|| CoreError::ipc("本地核心 Agent 响应缺少 steps。"))?,
        citations,
    })
}

/// Map the immediate `agent_start` response.
pub fn map_agent_run_started(value: &Value) -> CoreResult<AgentRunStarted> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 运行不是对象。"));
    }
    Ok(AgentRunStarted {
        run_id: required_response_str(value, "run_id")?.to_string(),
        session_id: required_response_str(value, "session_id")?.to_string(),
    })
}

/// Map one streamed event.
///
/// Missing or null optional fields become `None`; the event type is never
/// interpreted here, so a future event type passes through unchanged.
pub fn map_agent_stream_event(value: &Value) -> CoreResult<AgentStreamEvent> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 事件不是对象。"));
    }
    Ok(AgentStreamEvent {
        kind: required_response_str(value, "type")?.to_string(),
        text: optional_event_str(value, "text")?,
        phase: optional_event_str(value, "phase")?,
        name: optional_event_str(value, "name")?,
        ok: optional_event_bool(value, "ok")?,
    })
}

fn optional_event_str(value: &Value, field: &str) -> CoreResult<Option<String>> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(CoreError::ipc(format!(
            "本地核心 Agent 事件的 {} 无效。",
            field
        ))),
    }
}

fn optional_event_bool(value: &Value, field: &str) -> CoreResult<Option<bool>> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(ok)) => Ok(Some(*ok)),
        Some(_) => Err(CoreError::ipc(format!(
            "本地核心 Agent 事件的 {} 无效。",
            field
        ))),
    }
}

/// Map a polled `agent_events` page.
///
/// `cursor` and `done` are required: without them the caller could replay or
/// drop increments.  A null/missing `result` is expected while the run is not
/// finished, and is also tolerated for a run that ended without a final result.
pub fn map_agent_run_page(value: &Value) -> CoreResult<AgentRunPage> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 事件页不是对象。"));
    }
    let events = value
        .get("events")
        .filter(|events| !events.is_null())
        .ok_or_else(|| CoreError::ipc("本地核心 Agent 事件页缺少字段：events。"))?
        .as_array()
        .ok_or_else(|| CoreError::ipc("本地核心 Agent 事件页字段不是数组：events。"))?
        .iter()
        .map(map_agent_stream_event)
        .collect::<CoreResult<Vec<AgentStreamEvent>>>()?;
    let result = match value.get("result") {
        None | Some(Value::Null) => None,
        Some(result) => Some(map_agent_ask(result)?),
    };

    Ok(AgentRunPage {
        run_id: required_response_str(value, "run_id")?.to_string(),
        cursor: value
            .get("cursor")
            .and_then(Value::as_u64)
            .ok_or_else(|| CoreError::ipc("本地核心 Agent 事件页缺少字段：cursor。"))?,
        events,
        done: required_response_bool(value, "done")?,
        result,
    })
}

/// Map the `agent_cancel` response.
pub fn map_agent_cancel_result(value: &Value) -> CoreResult<AgentCancelResult> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 取消结果不是对象。"));
    }
    Ok(AgentCancelResult {
        cancelled: required_response_bool(value, "cancelled")?,
    })
}

/// Map one page of persisted Agent sessions.
///
/// Both `sessions` (possibly empty) and `total` are part of the frozen history
/// contract, so a payload without them is an error instead of a silently empty
/// history list.  Session entries keep the core's order.
pub fn map_agent_session_list(value: &Value) -> CoreResult<AgentSessionList> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 会话列表不是对象。"));
    }
    let sessions = value
        .get("sessions")
        .filter(|sessions| !sessions.is_null())
        .ok_or_else(|| CoreError::ipc("本地核心 Agent 会话列表缺少字段：sessions。"))?
        .as_array()
        .ok_or_else(|| CoreError::ipc("本地核心 Agent 会话列表字段不是数组：sessions。"))?
        .iter()
        .map(map_agent_session_summary)
        .collect::<CoreResult<Vec<AgentSessionSummary>>>()?;

    Ok(AgentSessionList {
        sessions,
        total: required_response_u64(value, "total")?,
    })
}

fn map_agent_session_summary(value: &Value) -> CoreResult<AgentSessionSummary> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 会话摘要不是对象。"));
    }
    Ok(AgentSessionSummary {
        session_id: required_response_str(value, "session_id")?.to_string(),
        title: required_response_str(value, "title")?.to_string(),
        created_at: required_response_str(value, "created_at")?.to_string(),
        updated_at: required_response_str(value, "updated_at")?.to_string(),
        message_count: required_response_u64(value, "message_count")?,
    })
}

/// Map one persisted Agent session with its messages.
///
/// The `messages` array is required: an absent or malformed one is an IPC
/// error, never a fabricated empty conversation.  Per-message `status`, `mode`
/// and `steps` are optional and `null` for user messages; citations reuse the
/// live agent citation mapping so citations stay camelCase at the boundary.
pub fn map_agent_session_detail(value: &Value) -> CoreResult<AgentSessionDetail> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 会话详情不是对象。"));
    }
    let messages = value
        .get("messages")
        .filter(|messages| !messages.is_null())
        .ok_or_else(|| CoreError::ipc("本地核心 Agent 会话详情缺少字段：messages。"))?
        .as_array()
        .ok_or_else(|| CoreError::ipc("本地核心 Agent 会话详情字段不是数组：messages。"))?
        .iter()
        .map(map_agent_session_message)
        .collect::<CoreResult<Vec<AgentSessionMessage>>>()?;

    Ok(AgentSessionDetail {
        session_id: required_response_str(value, "session_id")?.to_string(),
        title: required_response_str(value, "title")?.to_string(),
        created_at: required_response_str(value, "created_at")?.to_string(),
        updated_at: required_response_str(value, "updated_at")?.to_string(),
        messages,
    })
}

fn map_agent_session_message(value: &Value) -> CoreResult<AgentSessionMessage> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的 Agent 会话消息不是对象。"));
    }
    Ok(AgentSessionMessage {
        id: required_response_str(value, "id")?.to_string(),
        role: required_response_str(value, "role")?.to_string(),
        // A failed Agent run is stored with empty content explicitly, so the
        // content must be a string but may be empty.
        content: required_response_str(value, "content")?.to_string(),
        status: optional_response_str(value, "status")?,
        mode: optional_response_str(value, "mode")?,
        steps: optional_response_u64(value, "steps")?,
        citations: session_message_citations(value)?,
        created_at: required_response_str(value, "created_at")?.to_string(),
    })
}

/// Citations are always a list in the core payload; an absent/null value is
/// tolerated as empty for older cores, but a malformed value is an error.
fn session_message_citations(value: &Value) -> CoreResult<Vec<AgentCitation>> {
    match value.get("citations") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(citations)) => citations
            .iter()
            .map(map_agent_citation)
            .collect::<CoreResult<Vec<AgentCitation>>>(),
        Some(_) => Err(CoreError::ipc("本地核心 Agent 会话消息的 citations 无效。")),
    }
}

fn optional_response_str(value: &Value, field: &str) -> CoreResult<Option<String>> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(CoreError::ipc(format!(
            "本地核心响应字段不是字符串：{}。",
            field
        ))),
    }
}

fn optional_response_u64(value: &Value, field: &str) -> CoreResult<Option<u64>> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => raw
            .as_u64()
            .map(Some)
            .ok_or_else(|| CoreError::ipc(format!("本地核心响应字段不是非负整数：{}。", field))),
    }
}

fn required_response_u64(value: &Value, field: &str) -> CoreResult<u64> {
    match value.get(field) {
        None | Some(Value::Null) => {
            Err(CoreError::ipc(format!("本地核心响应缺少字段：{}。", field)))
        }
        Some(raw) => raw
            .as_u64()
            .ok_or_else(|| CoreError::ipc(format!("本地核心响应字段不是非负整数：{}。", field))),
    }
}

fn map_agent_citation(value: &Value) -> CoreResult<AgentCitation> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心 Agent 引用不是对象。"));
    }
    Ok(AgentCitation {
        index: value
            .get("index")
            .and_then(Value::as_u64)
            .ok_or_else(|| CoreError::ipc("本地核心 Agent 引用缺少 index。"))?,
        item_id: required_response_str(value, "item_id")?.to_string(),
        document_id: required_response_str(value, "document_id")?.to_string(),
        chunk_id: required_response_str(value, "chunk_id")?.to_string(),
        title: required_response_str(value, "title")?.to_string(),
        source_locator: value
            .get("source_locator")
            .and_then(Value::as_str)
            .map(str::to_string),
        snippet: required_response_str(value, "snippet")?.to_string(),
    })
}

/// Map the multi-provider model settings payload.
///
/// `providers`, `active_provider` and the top-level `available` flag are part of
/// the frozen contract, so a response without them is an error instead of a
/// silently empty settings page.  A missing provider `enabled_models` is also
/// an error: the core always sends the array.
pub fn map_model_settings(value: &Value) -> CoreResult<ModelSettings> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的模型设置不是对象。"));
    }
    let providers = value
        .get("providers")
        .ok_or_else(|| CoreError::ipc("本地核心模型设置缺少字段：providers。"))?
        .as_array()
        .ok_or_else(|| CoreError::ipc("本地核心模型设置字段不是数组：providers。"))?
        .iter()
        .map(map_model_provider)
        .collect::<CoreResult<Vec<ModelProviderSettings>>>()?;

    Ok(ModelSettings {
        active_provider: required_response_str(value, "active_provider")?.to_string(),
        available: required_response_bool(value, "available")?,
        providers,
    })
}

fn map_model_provider(value: &Value) -> CoreResult<ModelProviderSettings> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心模型设置的提供商不是对象。"));
    }
    Ok(ModelProviderSettings {
        id: required_response_str(value, "id")?.to_string(),
        label: required_response_str(value, "label")?.to_string(),
        kind: required_response_str(value, "kind")?.to_string(),
        model: required_response_str(value, "model")?.to_string(),
        enabled_models: response_str_array(value, "enabled_models", false)?,
        base_url: required_response_str(value, "base_url")?.to_string(),
        api_key_env: required_response_str(value, "api_key_env")?.to_string(),
        api_key_configured: required_response_bool(value, "api_key_configured")?,
        api_key_source: required_response_str(value, "api_key_source")?.to_string(),
        available: required_response_bool(value, "available")?,
    })
}

/// Build only the private `save_model_providers.settings` JSON object.
///
/// Every provider is rewritten field by field in the core's snake_case shape, so
/// no secret-bearing or camelCase field can leak into the request.
pub fn model_providers_patch_to_core(patch: &ModelProvidersPatch) -> Value {
    let providers: Vec<Value> = patch
        .providers
        .iter()
        .map(|provider| {
            serde_json::json!({
                "id": provider.id,
                "label": provider.label,
                "kind": provider.kind,
                "model": provider.model,
                "enabled_models": provider.enabled_models,
                "base_url": provider.base_url,
                "api_key_env": provider.api_key_env,
            })
        })
        .collect();

    serde_json::json!({
        "providers": providers,
        "active_provider": patch.active_provider,
    })
}

/// Build only the private `update_model_provider_key.settings` JSON object.
///
/// The API key is forwarded only when the caller supplied it, and
/// `clear_api_key` only when the caller supplied it: an omitted field must stay
/// absent so the core preserves its current behavior.  Nothing here is logged.
pub fn model_provider_key_to_core(input: &ModelProviderKeyInput) -> Value {
    let mut settings = serde_json::json!({ "provider_id": input.provider_id });
    if let Some(value) = input.api_key.as_deref() {
        settings["api_key"] = Value::String(value.to_string());
    }
    if let Some(value) = input.clear_api_key {
        settings["clear_api_key"] = Value::Bool(value);
    }
    settings
}

/// Build only the private `list_models.settings` JSON object.
///
/// Omitted draft fields fall back to the core's saved settings, so the desktop
/// can send only what the user actually edited.
pub fn model_list_params(input: &ModelListInput) -> Value {
    let mut settings = serde_json::json!({});
    if let Some(value) = input.provider_id.as_deref() {
        settings["provider_id"] = Value::String(value.to_string());
    }
    if let Some(value) = input.provider.as_deref() {
        settings["provider"] = Value::String(value.to_string());
    }
    if let Some(value) = input.base_url.as_deref() {
        settings["base_url"] = Value::String(value.to_string());
    }
    if let Some(value) = input.api_key_env.as_deref() {
        settings["api_key_env"] = Value::String(value.to_string());
    }
    if let Some(value) = input.api_key.as_deref() {
        settings["api_key"] = Value::String(value.to_string());
    }
    serde_json::json!({ "settings": settings })
}

/// Map the safe `list_models` response.
pub fn map_model_list(value: &Value) -> CoreResult<ModelList> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的模型列表不是对象。"));
    }
    Ok(ModelList {
        provider: required_response_str(value, "provider")?.to_string(),
        models: response_str_array(value, "models", false)?,
    })
}

/// Build only the private `test_model.settings` JSON object.
pub fn model_probe_params(input: &ModelProbeInput) -> Value {
    let mut settings = serde_json::json!({});
    if let Some(value) = input.provider_id.as_deref() {
        settings["provider_id"] = Value::String(value.to_string());
    }
    if let Some(value) = input.provider.as_deref() {
        settings["provider"] = Value::String(value.to_string());
    }
    if let Some(value) = input.model.as_deref() {
        settings["model"] = Value::String(value.to_string());
    }
    if let Some(value) = input.base_url.as_deref() {
        settings["base_url"] = Value::String(value.to_string());
    }
    if let Some(value) = input.api_key_env.as_deref() {
        settings["api_key_env"] = Value::String(value.to_string());
    }
    if let Some(value) = input.api_key.as_deref() {
        settings["api_key"] = Value::String(value.to_string());
    }
    serde_json::json!({ "settings": settings })
}

/// Map the safe `test_model` response.
pub fn map_model_probe(value: &Value) -> CoreResult<ModelProbe> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的模型测试结果不是对象。"));
    }
    Ok(ModelProbe {
        provider: required_response_str(value, "provider")?.to_string(),
        model: required_response_str(value, "model")?.to_string(),
        reply: required_response_str(value, "reply")?.to_string(),
    })
}

pub fn map_storage_settings(value: &Value) -> CoreResult<StorageSettings> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的存储设置不是对象。"));
    }
    Ok(StorageSettings {
        data_dir: required_response_str(value, "data_dir")?.to_string(),
        default_data_dir: required_response_str(value, "default_data_dir")?.to_string(),
        configured_data_dir: required_response_str(value, "configured_data_dir")?.to_string(),
        source: required_response_str(value, "source")?.to_string(),
        can_update: required_response_bool(value, "can_update")?,
        restart_required: required_response_bool(value, "restart_required")?,
    })
}

pub fn map_parsing_status(value: &Value) -> CoreResult<ParsingStatus> {
    let settings = map_parsing_settings(value.get("settings").unwrap_or(&Value::Null))?;
    Ok(ParsingStatus {
        settings,
        ocr: map_engine_status(value.get("ocr"), "ocr")?,
        asr: map_engine_status(value.get("asr"), "asr")?,
    })
}

fn map_engine_status(value: Option<&Value>, label: &str) -> CoreResult<ParsingEngineStatus> {
    let Some(value) = value.filter(|value| value.is_object()) else {
        return Err(CoreError::ipc(format!(
            "本地核心返回的 {} 状态缺失。",
            label
        )));
    };
    Ok(ParsingEngineStatus {
        mode: text_or(value, "mode", "auto"),
        engine: text_or(value, "engine", "unknown"),
        available: value
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        detail: text_or(value, "detail", ""),
    })
}

fn required_response_str<'a>(value: &'a Value, field: &str) -> CoreResult<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| CoreError::ipc(format!("本地核心响应缺少字段：{}。", field)))
}

fn required_response_bool(value: &Value, field: &str) -> CoreResult<bool> {
    value
        .get(field)
        .and_then(Value::as_bool)
        .ok_or_else(|| CoreError::ipc(format!("本地核心响应缺少字段：{}。", field)))
}

/// Map a JSON string array.  `allow_missing` keeps older cores compatible for
/// additive fields while still rejecting malformed values.
fn response_str_array(value: &Value, field: &str, allow_missing: bool) -> CoreResult<Vec<String>> {
    let Some(raw) = value.get(field).filter(|raw| !raw.is_null()) else {
        if allow_missing {
            return Ok(Vec::new());
        }
        return Err(CoreError::ipc(format!("本地核心响应缺少字段：{}。", field)));
    };
    let array = raw
        .as_array()
        .ok_or_else(|| CoreError::ipc(format!("本地核心响应字段不是数组：{}。", field)))?;
    let mut strings = Vec::with_capacity(array.len());
    for item in array {
        let text = item.as_str().ok_or_else(|| {
            CoreError::ipc(format!("本地核心响应数组包含非字符串值：{}。", field))
        })?;
        strings.push(text.to_string());
    }
    Ok(strings)
}

fn text_or(value: &Value, field: &str, default: &str) -> String {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| default.to_string())
}

fn optional_text(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn build_item(
    item: &Value,
    content: String,
    source: ItemSource,
    save_mode: String,
) -> CoreResult<LibraryItem> {
    let id = required_str(item, "id")?;
    let title = required_str(item, "title")?;
    let created_at = required_str(item, "created_at")?;
    let updated_at = required_str(item, "updated_at")?;

    let primary_type = item
        .get("primary_type")
        .and_then(Value::as_str)
        .map(normalize_item_type)
        .unwrap_or("other");
    let security_level = item
        .get("security_level")
        .and_then(Value::as_str)
        .map(normalize_security_level)
        .unwrap_or("normal");
    let revision = item
        .get("current_revision")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let tags = item
        .get("tags")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .filter(|tag| !tag.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(LibraryItem {
        id: id.to_string(),
        title: title.to_string(),
        primary_type: primary_type.to_string(),
        content,
        tags,
        category: optional_text(item, "category"),
        format: optional_text(item, "format"),
        source,
        security_level: security_level.to_string(),
        save_mode,
        created_at: created_at.to_string(),
        updated_at: updated_at.to_string(),
        revision,
    })
}

fn latest_document_text(item: &Value) -> String {
    let Some(documents) = item.get("documents").and_then(Value::as_array) else {
        return String::new();
    };

    let mut latest: Option<(u64, &str)> = None;
    for document in documents {
        let revision = document
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let Some(text) = document.get("canonical_text").and_then(Value::as_str) else {
            continue;
        };
        if latest
            .as_ref()
            .map(|(current, _)| revision >= *current)
            .unwrap_or(true)
        {
            latest = Some((revision, text));
        }
    }
    latest.map(|(_, text)| text.to_string()).unwrap_or_default()
}

fn save_mode_from(item: &Value) -> String {
    item.get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| assets.first())
        .and_then(|asset| asset.get("storage_mode"))
        .and_then(Value::as_str)
        .map(normalize_save_mode)
        .unwrap_or("inline")
        .to_string()
}

fn source_from(item: &Value) -> ItemSource {
    let Some(source) = item
        .get("sources")
        .and_then(Value::as_array)
        .and_then(|sources| sources.first())
    else {
        return ItemSource {
            kind: "text".to_string(),
            label: "未知来源".to_string(),
            location: None,
        };
    };

    let kind = match source.get("kind").and_then(Value::as_str) {
        Some("file") => "file",
        Some("url") => "url",
        _ => "text",
    };
    let uri = source
        .get("uri")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());

    let label = match kind {
        "file" => item
            .get("assets")
            .and_then(Value::as_array)
            .and_then(|assets| assets.first())
            .and_then(|asset| asset.get("original_name"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| uri.and_then(file_name))
            .unwrap_or_else(|| "本地文件".to_string()),
        "url" => uri.map(url_label).unwrap_or_else(|| "网页链接".to_string()),
        _ => "手动输入".to_string(),
    };

    ItemSource {
        kind: kind.to_string(),
        label,
        location: uri.map(str::to_string),
    }
}

fn required_str<'a>(value: &'a Value, field: &str) -> CoreResult<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| CoreError::ipc(format!("本地核心返回的条目缺少字段：{}。", field)))
}

fn normalize_item_type(value: &str) -> &'static str {
    match value {
        "note" => "note",
        "document" => "document",
        "webpage" => "webpage",
        "image" => "image",
        "audio" => "audio",
        "video" => "video",
        "file" => "file",
        _ => "other",
    }
}

fn normalize_security_level(value: &str) -> &'static str {
    match value {
        "normal" => "normal",
        "private" => "private",
        // Unknown future levels must fail closed rather than being displayed
        // as ordinary content. The core still decides whether to return text.
        _ => "secret",
    }
}

fn normalize_save_mode(value: &str) -> &'static str {
    match value {
        "managed" => "managed",
        "reference" => "reference",
        _ => "inline",
    }
}

fn file_name(uri: &str) -> Option<String> {
    uri.rsplit(|character| character == '\\' || character == '/')
        .find(|segment| !segment.is_empty())
        .map(str::to_string)
}

fn url_label(uri: &str) -> String {
    let without_scheme = uri.split_once("://").map(|(_, rest)| rest).unwrap_or(uri);
    let host = without_scheme
        .split(|character| character == '/' || character == '?' || character == '#')
        .next()
        .unwrap_or(without_scheme);
    if host.is_empty() {
        "网页链接".to_string()
    } else {
        host.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn detail() -> Value {
        json!({
            "id": "11111111-1111-1111-1111-111111111111",
            "title": "Alpha",
            "primary_type": "note",
            "security_level": "normal",
            "current_revision": 2,
            "created_at": "2026-11-26T12:00:00.000000+00:00",
            "updated_at": "2026-11-26T12:01:00.000000+00:00",
            "sources": [{"kind": "text", "uri": "inline:1111"}],
            "assets": [],
            "documents": [
                {"revision": 1, "canonical_text": "old"},
                {"revision": 2, "canonical_text": "new"}
            ],
            "revisions": []
        })
    }

    #[test]
    fn maps_latest_document_and_text_source() {
        let item = map_detail(&detail()).expect("detail must map");

        assert_eq!(item.content, "new");
        assert_eq!(item.revision, 2);
        assert_eq!(item.primary_type, "note");
        assert_eq!(item.source.kind, "text");
        assert_eq!(item.source.location.as_deref(), Some("inline:1111"));
        assert_eq!(item.save_mode, "inline");
        assert!(item.tags.is_empty());
        assert_eq!(item.category, None);
    }

    #[test]
    fn maps_classification_fields_when_present() {
        let mut payload = detail();
        payload["category"] = json!("文档");
        payload["tags"] = json!(["PDF", "报告"]);

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.category.as_deref(), Some("文档"));
        assert_eq!(item.tags, vec!["PDF", "报告"]);
    }

    #[test]
    fn maps_item_format_and_defaults_to_none() {
        let without_format = map_detail(&detail()).expect("detail without format must map");
        assert_eq!(without_format.format, None);

        let mut null_format = detail();
        null_format["format"] = Value::Null;
        assert_eq!(
            map_detail(&null_format)
                .expect("detail with null format must map")
                .format,
            None
        );

        let mut payload = detail();
        payload["format"] = json!("pdf");
        let item = map_detail(&payload).expect("detail with format must map");
        assert_eq!(item.format.as_deref(), Some("pdf"));

        // The DTO only implements Serialize; the camelCase rename keeps the
        // field name `format` at the IPC boundary.
        let serialized = serde_json::to_value(item).expect("item DTO must serialize");
        assert_eq!(serialized["format"], json!("pdf"));
    }

    #[test]
    fn maps_managed_file_source() {
        let mut payload = detail();
        payload["primary_type"] = json!("document");
        payload["sources"] = json!([{"kind": "file", "uri": "C:\\tmp\\report.pdf"}]);
        payload["assets"] = json!([
            {"storage_mode": "managed", "original_name": "report.pdf"}
        ]);

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.source.kind, "file");
        assert_eq!(item.source.label, "report.pdf");
        assert_eq!(item.save_mode, "managed");
        assert_eq!(item.primary_type, "document");
    }

    #[test]
    fn unknown_security_level_fails_closed() {
        let mut payload = detail();
        payload["security_level"] = json!("confidential");

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.security_level, "secret");
    }

    #[test]
    fn item_without_documents_has_empty_content() {
        let mut payload = detail();
        payload["documents"] = json!([]);

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.content, "");
    }

    #[test]
    fn maps_captured_file_item_before_parsing_finishes() {
        let payload = json!({
            "id": "11111111-1111-1111-1111-111111111111",
            "title": "report.docx",
            "created_at": "2026-11-26T12:00:00.000000+00:00",
            "updated_at": "2026-11-26T12:00:00.000000+00:00"
        });

        let item = map_captured_file_item(&payload, "C:\\docs\\report.docx")
            .expect("fallback mapping must succeed");

        assert_eq!(item.content, "");
        assert_eq!(item.source.kind, "file");
        assert_eq!(item.source.label, "report.docx");
        assert_eq!(
            item.source.location.as_deref(),
            Some("C:\\docs\\report.docx")
        );
        assert_eq!(item.save_mode, "managed");
    }

    #[test]
    fn maps_parsing_settings_and_status() {
        let settings = map_parsing_settings(&json!({
            "ocr_engine": "auto",
            "tesseract_path": "",
            "ocr_languages": "chi_sim+eng",
            "windows_ocr_language": "",
            "asr_engine": "auto",
            "asr_command": "",
            "asr_model": "",
            "asr_language": "zh",
            "faster_whisper_model": "base"
        }))
        .expect("settings must map");
        assert_eq!(settings.ocr_engine, "auto");
        assert_eq!(settings.asr_language, "zh");

        let core = parsing_settings_to_core(&settings);
        assert_eq!(core["ocr_engine"], "auto");
        assert_eq!(core["ocr_languages"], "chi_sim+eng");

        let status = map_parsing_status(&json!({
            "settings": {
                "ocr_engine": "auto",
                "asr_engine": "auto",
                "ocr_languages": "chi_sim+eng",
                "asr_language": "zh"
            },
            "ocr": {
                "mode": "auto",
                "engine": "windows-ocr",
                "available": true,
                "detail": "中文(简体，中国)"
            },
            "asr": {
                "mode": "auto",
                "engine": "null",
                "available": false,
                "detail": "未检测到可用的语音转写引擎"
            }
        }))
        .expect("status must map");
        assert_eq!(status.ocr.engine, "windows-ocr");
        assert!(status.ocr.available);
        assert!(!status.asr.available);
    }

    #[test]
    fn maps_task_center_job_and_counts() {
        let payload = json!({
            "id": "33333333-3333-3333-3333-333333333333",
            "item_id": "11111111-1111-1111-1111-111111111111",
            "item_title": "季度报告.docx",
            "type": "parse_document",
            "status": "failed",
            "progress": 70,
            "attempts": 3,
            "max_attempts": 3,
            "error_code": "unsupported_format",
            "error_message": "no parser supports this input format",
            "created_at": "2026-11-26T12:00:00.000000+00:00",
            "updated_at": "2026-11-26T12:00:01.000000+00:00",
            "started_at": "2026-11-26T12:00:00.500000+00:00",
            "finished_at": "2026-11-26T12:00:01.000000+00:00",
            "next_attempt_at": null
        });

        let job = map_job(&payload).expect("job must map");
        assert_eq!(job.job_type, "parse_document");
        assert_eq!(job.item_title.as_deref(), Some("季度报告.docx"));
        assert_eq!(job.status, "failed");
        assert_eq!(job.progress, 70);
        assert_eq!(job.error_code.as_deref(), Some("unsupported_format"));

        let counts = map_job_counts(&json!({"queued": 2, "running": 1, "failed": 4}));
        assert_eq!(counts.queued, 2);
        assert_eq!(counts.running, 1);
        assert_eq!(counts.failed, 4);
        assert_eq!(counts.succeeded, 0);
    }

    #[test]
    fn maps_agent_answer_and_citations_to_camel_case() {
        let result = map_agent_ask(&json!({
            "session_id": "session-1",
            "mode": "deterministic",
            "status": "answered",
            "answer": "The answer [1]",
            "steps": 2,
            "citations": [{
                "index": 1,
                "item_id": "item-1",
                "document_id": "document-1",
                "chunk_id": "chunk-1",
                "title": "Quarterly report",
                "source_locator": null,
                "snippet": "evidence"
            }],
            "tool_trace": [{"name": "internal-only"}]
        }))
        .expect("agent response must map");

        assert_eq!(result.answer.as_deref(), Some("The answer [1]"));
        assert_eq!(result.citations.len(), 1);
        assert_eq!(result.citations[0].item_id, "item-1");
        assert_eq!(result.citations[0].source_locator, None);

        let serialized = serde_json::to_value(result).expect("agent DTO must serialize");
        assert_eq!(serialized["sessionId"], "session-1");
        assert_eq!(serialized["citations"][0]["itemId"], "item-1");
        assert_eq!(serialized["citations"][0]["documentId"], "document-1");
        assert_eq!(serialized["citations"][0]["chunkId"], "chunk-1");
        assert!(serialized["citations"][0]["sourceLocator"].is_null());
        assert!(serialized.get("tool_trace").is_none());
        assert!(serialized.get("toolTrace").is_none());
    }

    #[test]
    fn agent_unavailable_preserves_null_answer() {
        let result = map_agent_ask(&json!({
            "session_id": "session-2",
            "mode": "llm",
            "status": "llm_unavailable",
            "answer": null,
            "steps": 0
        }))
        .expect("null agent answer must map");

        assert_eq!(result.answer, None);
        assert!(result.citations.is_empty());
        let serialized = serde_json::to_value(result).expect("agent DTO must serialize");
        assert!(serialized["answer"].is_null());
        assert_eq!(serialized["citations"], json!([]));
    }

    fn provider_payload(id: &str) -> Value {
        json!({
            "id": id,
            "label": "OpenCode Go",
            "kind": "opencode_go",
            "model": "deepseek-v4.1-flash",
            "enabled_models": ["deepseek-v4.1-flash", "glm-5.1"],
            "base_url": "https://opencode.ai/inference/go/openai/v1",
            "api_key_env": "OPENCODE_API_KEY",
            "api_key_configured": true,
            "api_key_source": "store",
            "available": true,
            "api_key": "unexpected-core-secret"
        })
    }

    #[test]
    fn model_response_maps_nested_providers_to_camel_case_without_secrets() {
        let settings = map_model_settings(&json!({
            "active_provider": "opencode_go",
            "available": true,
            "providers": [provider_payload("opencode_go")]
        }))
        .expect("model settings must map");

        assert_eq!(settings.active_provider, "opencode_go");
        assert!(settings.available);
        assert_eq!(settings.providers.len(), 1);
        let provider = &settings.providers[0];
        assert_eq!(provider.id, "opencode_go");
        assert_eq!(provider.label, "OpenCode Go");
        assert_eq!(provider.kind, "opencode_go");
        assert_eq!(provider.model, "deepseek-v4.1-flash");
        assert_eq!(
            provider.enabled_models,
            vec!["deepseek-v4.1-flash", "glm-5.1"]
        );
        assert_eq!(
            provider.base_url,
            "https://opencode.ai/inference/go/openai/v1"
        );
        assert_eq!(provider.api_key_env, "OPENCODE_API_KEY");
        assert!(provider.api_key_configured);
        assert_eq!(provider.api_key_source, "store");
        assert!(provider.available);

        let serialized = serde_json::to_value(&settings).expect("model DTO must serialize");
        assert_eq!(serialized["activeProvider"], "opencode_go");
        assert_eq!(
            serialized["providers"][0]["enabledModels"],
            json!(["deepseek-v4.1-flash", "glm-5.1"])
        );
        assert_eq!(serialized["providers"][0]["apiKeyEnv"], "OPENCODE_API_KEY");
        assert_eq!(serialized["providers"][0]["apiKeyConfigured"], true);
        assert_eq!(serialized["providers"][0]["apiKeySource"], "store");
        assert!(serialized["providers"][0].get("apiKey").is_none());
        assert!(serialized["providers"][0].get("api_key").is_none());
        assert!(serialized.get("provider").is_none());

        let output = serde_json::to_string(&serialized).expect("JSON value must serialize");
        assert!(!output.contains("unexpected-core-secret"));
        assert!(!format!("{:?}", settings).contains("unexpected-core-secret"));
    }

    #[test]
    fn model_response_maps_empty_provider_list_as_offline_mode() {
        let settings = map_model_settings(&json!({
            "active_provider": "",
            "available": false,
            "providers": []
        }))
        .expect("offline model settings must map");

        assert_eq!(settings.active_provider, "");
        assert!(!settings.available);
        assert!(settings.providers.is_empty());

        let serialized = serde_json::to_value(settings).expect("model DTO must serialize");
        assert_eq!(serialized["activeProvider"], "");
        assert_eq!(serialized["available"], false);
        assert_eq!(serialized["providers"], json!([]));
    }

    #[test]
    fn model_response_requires_provider_list_and_provider_fields() {
        assert!(map_model_settings(&json!("unexpected")).is_err());
        assert!(map_model_settings(&json!({
            "active_provider": "",
            "available": false
        }))
        .is_err());
        assert!(map_model_settings(&json!({
            "active_provider": "",
            "available": false,
            "providers": {}
        }))
        .is_err());

        let mut missing_models = provider_payload("ollama");
        missing_models
            .as_object_mut()
            .expect("provider is an object")
            .remove("enabled_models");
        assert!(map_model_settings(&json!({
            "active_provider": "ollama",
            "available": false,
            "providers": [missing_models]
        }))
        .is_err());

        let mut missing_availability = provider_payload("ollama");
        missing_availability
            .as_object_mut()
            .expect("provider is an object")
            .remove("available");
        assert!(map_model_settings(&json!({
            "active_provider": "ollama",
            "available": false,
            "providers": [missing_availability]
        }))
        .is_err());
    }

    #[test]
    fn model_providers_patch_forwards_non_secret_list_in_snake_case() {
        let patch: ModelProvidersPatch = serde_json::from_value(json!({
            "activeProvider": "ollama",
            "providers": [
                {
                    "id": "opencode_go",
                    "label": "OpenCode Go",
                    "kind": "opencode_go",
                    "model": "deepseek-v4.1-flash",
                    "enabledModels": ["deepseek-v4.1-flash"],
                    "baseUrl": "https://opencode.ai/inference/go/openai/v1",
                    "apiKeyEnv": "OPENCODE_API_KEY"
                },
                {
                    "id": "ollama",
                    "label": "Ollama",
                    "kind": "ollama",
                    "model": "qwen2.5:7b",
                    "enabledModels": [],
                    "baseUrl": "http://127.0.0.1:11434",
                    "apiKeyEnv": ""
                }
            ]
        }))
        .expect("providers patch must deserialize");
        let core = model_providers_patch_to_core(&patch);

        assert_eq!(core["active_provider"], "ollama");
        assert_eq!(
            core["providers"]
                .as_array()
                .expect("providers is an array")
                .len(),
            2
        );
        assert_eq!(core["providers"][0]["id"], "opencode_go");
        assert_eq!(
            core["providers"][0]["enabled_models"],
            json!(["deepseek-v4.1-flash"])
        );
        assert_eq!(
            core["providers"][0]["base_url"],
            "https://opencode.ai/inference/go/openai/v1"
        );
        assert_eq!(core["providers"][0]["api_key_env"], "OPENCODE_API_KEY");
        assert!(core["providers"][0].get("enabledModels").is_none());
        assert!(core["providers"][0].get("api_key").is_none());
        assert!(core.get("activeProvider").is_none());
    }

    #[test]
    fn model_providers_patch_forwards_empty_provider_list() {
        let patch: ModelProvidersPatch = serde_json::from_value(json!({
            "providers": [],
            "activeProvider": ""
        }))
        .expect("empty providers patch must deserialize");

        assert_eq!(
            model_providers_patch_to_core(&patch),
            json!({ "providers": [], "active_provider": "" })
        );
    }

    #[test]
    fn model_provider_key_forwards_only_supplied_fields() {
        let input: ModelProviderKeyInput = serde_json::from_value(json!({
            "providerId": "opencode_go",
            "apiKey": "unit-test-secret"
        }))
        .expect("provider key input must deserialize");
        let core = model_provider_key_to_core(&input);

        assert_eq!(core["provider_id"], "opencode_go");
        assert_eq!(core["api_key"], "unit-test-secret");
        assert!(core.get("clear_api_key").is_none());
        assert!(core.get("providerId").is_none());

        // The key is write-only: neither the safe response nor its Debug form
        // may echo it back to the UI or a log line.
        let settings = map_model_settings(&json!({
            "active_provider": "opencode_go",
            "available": true,
            "providers": [provider_payload("opencode_go")]
        }))
        .expect("model settings must map");
        let serialized = serde_json::to_string(&settings).expect("model DTO must serialize");
        assert!(!serialized.contains("unit-test-secret"));
        assert!(!format!("{:?}", settings).contains("unit-test-secret"));

        let clear: ModelProviderKeyInput = serde_json::from_value(json!({
            "providerId": "ollama",
            "clearApiKey": true
        }))
        .expect("clear patch must deserialize");
        let core = model_provider_key_to_core(&clear);
        assert_eq!(core["provider_id"], "ollama");
        assert_eq!(core["clear_api_key"], true);
        assert!(core.get("api_key").is_none());

        let empty_key: ModelProviderKeyInput = serde_json::from_value(json!({
            "providerId": "ollama",
            "apiKey": ""
        }))
        .expect("empty key must deserialize");
        let core = model_provider_key_to_core(&empty_key);
        assert!(matches!(core.get("api_key"), Some(Value::String(value)) if value.is_empty()));
        assert!(core.get("clear_api_key").is_none());

        let explicit_false: ModelProviderKeyInput = serde_json::from_value(json!({
            "providerId": "ollama",
            "clearApiKey": false
        }))
        .expect("explicit false must deserialize");
        let core = model_provider_key_to_core(&explicit_false);
        assert_eq!(core["clear_api_key"], false);
        assert!(core.get("api_key").is_none());
    }

    #[test]
    fn model_list_params_wrap_only_supplied_draft_fields() {
        let input: ModelListInput = serde_json::from_value(json!({
            "providerId": "opencode_go",
            "provider": "openai_compatible",
            "baseUrl": "https://api.example.test/v1/",
            "apiKeyEnv": "EXAMPLE_KEY",
            "apiKey": "draft-secret"
        }))
        .expect("model list input must deserialize");
        let params = model_list_params(&input);

        assert_eq!(params["settings"]["provider_id"], "opencode_go");
        assert_eq!(params["settings"]["provider"], "openai_compatible");
        assert_eq!(
            params["settings"]["base_url"],
            "https://api.example.test/v1/"
        );
        assert_eq!(params["settings"]["api_key_env"], "EXAMPLE_KEY");
        assert_eq!(params["settings"]["api_key"], "draft-secret");
        assert_eq!(
            params["settings"]
                .as_object()
                .expect("settings is an object")
                .len(),
            5
        );
        assert!(params.get("input").is_none());

        let empty: ModelListInput =
            serde_json::from_value(json!({})).expect("empty draft must deserialize");
        assert_eq!(model_list_params(&empty), json!({ "settings": {} }));
    }

    #[test]
    fn model_list_response_maps_models_and_uses_camel_case() {
        let list = map_model_list(&json!({
            "provider": "ollama",
            "models": ["qwen2.5", "llama3.2"]
        }))
        .expect("model list must map");

        let serialized = serde_json::to_value(list).expect("model list must serialize");
        assert_eq!(serialized["provider"], "ollama");
        assert_eq!(serialized["models"], json!(["qwen2.5", "llama3.2"]));
    }

    #[test]
    fn model_list_response_rejects_missing_or_non_string_models() {
        assert!(map_model_list(&json!({"provider": "ollama"})).is_err());
        assert!(map_model_list(&json!({"provider": "ollama", "models": [1]})).is_err());
        assert!(map_model_list(&json!("unexpected")).is_err());
    }

    #[test]
    fn model_probe_params_wrap_only_supplied_draft_fields() {
        let input: ModelProbeInput = serde_json::from_value(json!({
            "providerId": "opencode_go",
            "provider": "opencode_go",
            "model": "deepseek-v4.1-flash",
            "baseUrl": "https://opencode.ai/inference/go/openai/v1",
            "apiKeyEnv": "OPENCODE_API_KEY",
            "apiKey": "probe-secret"
        }))
        .expect("model probe input must deserialize");
        let params = model_probe_params(&input);

        assert_eq!(params["settings"]["provider_id"], "opencode_go");
        assert_eq!(params["settings"]["provider"], "opencode_go");
        assert_eq!(params["settings"]["model"], "deepseek-v4.1-flash");
        assert_eq!(
            params["settings"]["base_url"],
            "https://opencode.ai/inference/go/openai/v1"
        );
        assert_eq!(params["settings"]["api_key_env"], "OPENCODE_API_KEY");
        assert_eq!(params["settings"]["api_key"], "probe-secret");
        assert_eq!(
            params["settings"]
                .as_object()
                .expect("settings is an object")
                .len(),
            6
        );

        let without_provider_id: ModelProbeInput =
            serde_json::from_value(json!({ "model": "qwen2.5:7b" }))
                .expect("minimal probe input must deserialize");
        assert_eq!(
            model_probe_params(&without_provider_id),
            json!({ "settings": { "model": "qwen2.5:7b" } })
        );
    }

    #[test]
    fn model_probe_response_uses_camel_case_and_accepts_empty_reply() {
        let probe = map_model_probe(&json!({
            "provider": "opencode_go",
            "model": "deepseek-v4.1-flash",
            "reply": ""
        }))
        .expect("model probe must map");

        let serialized = serde_json::to_value(probe).expect("model probe must serialize");
        assert_eq!(serialized["provider"], "opencode_go");
        assert_eq!(serialized["model"], "deepseek-v4.1-flash");
        assert_eq!(serialized["reply"], "");
        assert!(map_model_probe(&json!({"provider": "opencode_go"})).is_err());
    }

    #[test]
    fn maps_storage_settings_and_restart_state() {
        let settings = map_storage_settings(&json!({
            "data_dir": "C:\\current",
            "default_data_dir": "C:\\Users\\me\\.infoworld",
            "configured_data_dir": "D:\\next",
            "source": "settings",
            "can_update": true,
            "restart_required": true
        }))
        .expect("storage settings must map");

        assert_eq!(settings.data_dir, "C:\\current");
        assert!(settings.can_update);
        assert!(settings.restart_required);
        let serialized = serde_json::to_value(settings).expect("storage DTO must serialize");
        assert_eq!(serialized["dataDir"], "C:\\current");
        assert_eq!(serialized["defaultDataDir"], "C:\\Users\\me\\.infoworld");
        assert_eq!(serialized["configuredDataDir"], "D:\\next");
        assert_eq!(serialized["restartRequired"], true);
    }

    #[test]
    fn maps_agent_run_started_to_camel_case() {
        let started = map_agent_run_started(&json!({
            "run_id": "run-1",
            "session_id": "session-1"
        }))
        .expect("run receipt must map");
        assert_eq!(started.run_id, "run-1");
        assert_eq!(started.session_id, "session-1");
        assert_eq!(
            serde_json::to_value(&started).expect("run receipt must serialize"),
            json!({"runId": "run-1", "sessionId": "session-1"})
        );

        assert!(map_agent_run_started(&json!("unexpected")).is_err());
        assert!(map_agent_run_started(&json!({"session_id": "session-1"})).is_err());
        assert!(map_agent_run_started(&json!({"run_id": "run-1"})).is_err());
        assert!(map_agent_run_started(&json!({"run_id": 1, "session_id": "session-1"})).is_err());
    }

    #[test]
    fn maps_text_and_tool_events_with_optional_fields() {
        let text = map_agent_stream_event(&json!({"type": "text", "text": "根据检索结果……"}))
            .expect("text event must map");
        assert_eq!(text.kind, "text");
        assert_eq!(text.text.as_deref(), Some("根据检索结果……"));
        assert_eq!(text.phase, None);
        assert_eq!(text.name, None);
        assert_eq!(text.ok, None);

        let tool_start = map_agent_stream_event(&json!({
            "type": "tool",
            "phase": "start",
            "name": "info_search"
        }))
        .expect("tool start event must map");
        assert_eq!(tool_start.text, None);
        assert_eq!(tool_start.phase.as_deref(), Some("start"));
        assert_eq!(tool_start.name.as_deref(), Some("info_search"));
        assert_eq!(tool_start.ok, None);

        let tool_end = map_agent_stream_event(&json!({
            "type": "tool",
            "phase": "end",
            "name": "info_search",
            "ok": false
        }))
        .expect("tool end event must map");
        assert_eq!(tool_end.ok, Some(false));

        // Null optionals are equivalent to missing ones.
        let nulls = map_agent_stream_event(&json!({
            "type": "text",
            "text": "x",
            "phase": null,
            "name": null,
            "ok": null
        }))
        .expect("null optionals must map");
        assert_eq!(nulls.phase, None);
        assert_eq!(nulls.name, None);
        assert_eq!(nulls.ok, None);

        // Unknown types pass through unchanged for the frontend to ignore.
        let unknown = map_agent_stream_event(&json!({"type": "future_event"}))
            .expect("unknown event type must pass through");
        assert_eq!(unknown.kind, "future_event");
        assert!(unknown.text.is_none());

        let serialized = serde_json::to_value(text).expect("event must serialize");
        assert_eq!(serialized["type"], "text");
        assert_eq!(serialized["text"], "根据检索结果……");
        assert!(serialized["phase"].is_null());
        assert!(serialized["name"].is_null());
        assert!(serialized["ok"].is_null());
        assert!(serialized.get("kind").is_none());
    }

    #[test]
    fn agent_event_rejects_missing_or_malformed_required_fields() {
        assert!(map_agent_stream_event(&json!("unexpected")).is_err());
        assert!(map_agent_stream_event(&json!({"text": "no type"})).is_err());
        assert!(map_agent_stream_event(&json!({"type": 3})).is_err());
        assert!(map_agent_stream_event(&json!({"type": "text", "text": 3})).is_err());
        assert!(map_agent_stream_event(&json!({"type": "tool", "ok": "yes"})).is_err());
    }

    #[test]
    fn maps_agent_run_page_increments() {
        let page = map_agent_run_page(&json!({
            "run_id": "run-1",
            "cursor": 3,
            "events": [
                {"type": "tool", "phase": "start", "name": "info_search"},
                {"type": "tool", "phase": "end", "name": "info_search", "ok": true},
                {"type": "text", "text": "根据检索结果……"}
            ],
            "done": false,
            "result": null
        }))
        .expect("event page must map");

        assert_eq!(page.run_id, "run-1");
        assert_eq!(page.cursor, 3);
        assert_eq!(page.events.len(), 3);
        assert_eq!(page.events[0].name.as_deref(), Some("info_search"));
        assert_eq!(page.events[1].ok, Some(true));
        assert_eq!(page.events[2].text.as_deref(), Some("根据检索结果……"));
        assert!(!page.done);
        assert!(page.result.is_none());

        let serialized = serde_json::to_value(&page).expect("event page must serialize");
        assert_eq!(serialized["runId"], "run-1");
        assert_eq!(serialized["cursor"], 3);
        assert_eq!(serialized["events"][0]["type"], "tool");
        assert_eq!(serialized["events"][1]["ok"], true);
        assert_eq!(serialized["events"][2]["text"], "根据检索结果……");
        assert_eq!(serialized["done"], false);
        assert!(serialized["result"].is_null());
        assert!(serialized.get("run_id").is_none());
    }

    #[test]
    fn maps_agent_run_page_final_cancelled_result() {
        let page = map_agent_run_page(&json!({
            "run_id": "run-2",
            "cursor": 1,
            "events": [{"type": "text", "text": "已生成的部分回答"}],
            "done": true,
            "result": {
                "session_id": "session-2",
                "mode": "llm",
                "status": "cancelled",
                "answer": "已生成的部分回答",
                "steps": 1,
                "citations": []
            }
        }))
        .expect("finished page must map");

        assert!(page.done);
        let result = page.result.expect("finished page must carry a result");
        assert_eq!(result.status, "cancelled");
        assert_eq!(result.answer.as_deref(), Some("已生成的部分回答"));
        assert_eq!(result.steps, 1);
        assert!(result.citations.is_empty());

        // A cancelled run without partial text keeps the null answer.
        let quiet = map_agent_ask(&json!({
            "session_id": "session-3",
            "mode": "llm",
            "status": "cancelled",
            "answer": null,
            "steps": 1,
            "citations": []
        }))
        .expect("cancelled result without text must map");
        assert_eq!(quiet.status, "cancelled");
        assert_eq!(quiet.answer, None);
    }

    #[test]
    fn agent_run_page_rejects_missing_or_malformed_fields() {
        assert!(map_agent_run_page(&json!("unexpected")).is_err());
        // run_id is required and must be a string.
        assert!(map_agent_run_page(&json!({"cursor": 0, "events": [], "done": false})).is_err());
        assert!(map_agent_run_page(
            &json!({"run_id": 1, "cursor": 0, "events": [], "done": false})
        )
        .is_err());
        // cursor is required and must be an unsigned integer.
        assert!(
            map_agent_run_page(&json!({"run_id": "run-1", "events": [], "done": false})).is_err()
        );
        assert!(map_agent_run_page(&json!({
            "run_id": "run-1", "cursor": -1, "events": [], "done": false
        }))
        .is_err());
        // events is required and must be an array.
        assert!(
            map_agent_run_page(&json!({"run_id": "run-1", "cursor": 0, "done": false})).is_err()
        );
        assert!(map_agent_run_page(&json!({
            "run_id": "run-1", "cursor": 0, "events": {}, "done": false
        }))
        .is_err());
        assert!(map_agent_run_page(&json!({
            "run_id": "run-1", "cursor": 0, "events": [{"type": 1}], "done": false
        }))
        .is_err());
        // done is required and must be a boolean.
        assert!(
            map_agent_run_page(&json!({"run_id": "run-1", "cursor": 0, "events": []})).is_err()
        );
        assert!(map_agent_run_page(&json!({
            "run_id": "run-1", "cursor": 0, "events": [], "done": "no"
        }))
        .is_err());
        // A present result must be a valid AgentAskResult object.
        assert!(map_agent_run_page(&json!({
            "run_id": "run-1", "cursor": 0, "events": [], "done": true, "result": "unexpected"
        }))
        .is_err());
        assert!(map_agent_run_page(&json!({
            "run_id": "run-1", "cursor": 0, "events": [], "done": true,
            "result": {
                "mode": "llm", "status": "answered", "answer": null, "steps": 0,
                "citations": []
            }
        }))
        .is_err());
    }

    #[test]
    fn maps_agent_cancel_result() {
        let cancelled =
            map_agent_cancel_result(&json!({"cancelled": true})).expect("cancel response must map");
        assert!(cancelled.cancelled);
        assert_eq!(
            serde_json::to_value(&cancelled).expect("cancel response must serialize"),
            json!({"cancelled": true})
        );

        let finished = map_agent_cancel_result(&json!({"cancelled": false}))
            .expect("already-finished response must map");
        assert!(!finished.cancelled);

        assert!(map_agent_cancel_result(&json!("unexpected")).is_err());
        assert!(map_agent_cancel_result(&json!({})).is_err());
        assert!(map_agent_cancel_result(&json!({"cancelled": "yes"})).is_err());
    }

    fn session_summary(session_id: &str, title: &str, message_count: u64) -> Value {
        json!({
            "session_id": session_id,
            "title": title,
            "created_at": "2026-11-27T12:00:00.000000+00:00",
            "updated_at": "2026-11-27T12:01:10.000000+00:00",
            "message_count": message_count
        })
    }

    fn session_message(role: &str) -> Value {
        json!({
            "id": format!("message-{}", role),
            "role": role,
            "content": "总结周报",
            "status": null,
            "mode": null,
            "steps": null,
            "citations": [],
            "created_at": "2026-11-27T12:00:00.000000+00:00"
        })
    }

    fn session_detail(messages: Vec<Value>) -> Value {
        json!({
            "session_id": "agent-11111111",
            "title": "总结周报",
            "created_at": "2026-11-27T12:00:00.000000+00:00",
            "updated_at": "2026-11-27T12:01:10.000000+00:00",
            "messages": messages
        })
    }

    #[test]
    fn maps_agent_session_list_in_core_order() {
        let list = map_agent_session_list(&json!({
            "sessions": [
                session_summary("agent-2", "第二个会话", 4),
                session_summary("agent-1", "总结周报", 2)
            ],
            "total": 12
        }))
        .expect("session list must map");

        assert_eq!(list.total, 12);
        assert_eq!(list.sessions.len(), 2);
        assert_eq!(list.sessions[0].session_id, "agent-2");
        assert_eq!(list.sessions[0].title, "第二个会话");
        assert_eq!(list.sessions[0].message_count, 4);
        assert_eq!(list.sessions[1].session_id, "agent-1");
        assert_eq!(
            list.sessions[1].created_at,
            "2026-11-27T12:00:00.000000+00:00"
        );
        assert_eq!(
            list.sessions[1].updated_at,
            "2026-11-27T12:01:10.000000+00:00"
        );

        let serialized = serde_json::to_value(&list).expect("session list must serialize");
        assert_eq!(serialized["sessions"][0]["sessionId"], "agent-2");
        assert_eq!(serialized["sessions"][0]["messageCount"], 4);
        assert_eq!(
            serialized["sessions"][0]["createdAt"],
            "2026-11-27T12:00:00.000000+00:00"
        );
        assert_eq!(
            serialized["sessions"][0]["updatedAt"],
            "2026-11-27T12:01:10.000000+00:00"
        );
        assert_eq!(serialized["total"], 12);
        assert!(serialized["sessions"][0].get("session_id").is_none());
        assert!(serialized["sessions"][0].get("message_count").is_none());
    }

    #[test]
    fn maps_empty_agent_session_list() {
        let list = map_agent_session_list(&json!({"sessions": [], "total": 0}))
            .expect("empty session list must map");

        assert!(list.sessions.is_empty());
        assert_eq!(list.total, 0);
        assert_eq!(
            serde_json::to_value(&list).expect("empty session list must serialize"),
            json!({"sessions": [], "total": 0})
        );
    }

    #[test]
    fn maps_agent_session_detail_with_user_and_agent_messages() {
        let mut agent = session_message("agent");
        agent["content"] = json!("根据检索结果……");
        agent["status"] = json!("answered");
        agent["mode"] = json!("llm");
        agent["steps"] = json!(2);
        agent["citations"] = json!([{
            "index": 1,
            "item_id": "item-1",
            "document_id": "document-1",
            "chunk_id": "chunk-1",
            "title": "季度报告",
            "source_locator": null,
            "snippet": "evidence"
        }]);

        let detail =
            map_agent_session_detail(&session_detail(vec![session_message("user"), agent]))
                .expect("session detail must map");

        assert_eq!(detail.session_id, "agent-11111111");
        assert_eq!(detail.title, "总结周报");
        assert_eq!(detail.messages.len(), 2);

        let user = &detail.messages[0];
        assert_eq!(user.role, "user");
        assert_eq!(user.content, "总结周报");
        assert_eq!(user.status, None);
        assert_eq!(user.mode, None);
        assert_eq!(user.steps, None);
        assert!(user.citations.is_empty());

        let agent = &detail.messages[1];
        assert_eq!(agent.role, "agent");
        assert_eq!(agent.content, "根据检索结果……");
        assert_eq!(agent.status.as_deref(), Some("answered"));
        assert_eq!(agent.mode.as_deref(), Some("llm"));
        assert_eq!(agent.steps, Some(2));
        assert_eq!(agent.citations.len(), 1);
        assert_eq!(agent.citations[0].item_id, "item-1");
        assert_eq!(agent.citations[0].source_locator, None);

        let serialized = serde_json::to_value(&detail).expect("session detail must serialize");
        assert_eq!(serialized["sessionId"], "agent-11111111");
        assert_eq!(serialized["createdAt"], "2026-11-27T12:00:00.000000+00:00");
        assert_eq!(serialized["messages"][0]["role"], "user");
        assert!(serialized["messages"][0]["status"].is_null());
        assert!(serialized["messages"][0]["mode"].is_null());
        assert!(serialized["messages"][0]["steps"].is_null());
        assert_eq!(serialized["messages"][0]["citations"], json!([]));
        assert_eq!(serialized["messages"][1]["status"], "answered");
        assert_eq!(serialized["messages"][1]["mode"], "llm");
        assert_eq!(serialized["messages"][1]["steps"], 2);
        assert_eq!(
            serialized["messages"][1]["citations"][0]["itemId"],
            "item-1"
        );
        assert_eq!(
            serialized["messages"][1]["citations"][0]["documentId"],
            "document-1"
        );
        assert_eq!(
            serialized["messages"][1]["citations"][0]["chunkId"],
            "chunk-1"
        );
        assert!(serialized["messages"][1]["citations"][0]["sourceLocator"].is_null());
        assert!(serialized.get("session_id").is_none());
    }

    #[test]
    fn agent_session_message_tolerates_missing_citations_and_empty_content() {
        // A failed Agent run is persisted with empty content and no citations.
        let mut failed = session_message("agent");
        failed["content"] = json!("");
        failed["status"] = json!("llm_unavailable");
        failed["mode"] = json!("llm");
        failed["steps"] = json!(0);
        failed
            .as_object_mut()
            .expect("message is an object")
            .remove("citations");
        // Explicit nulls are equivalent to omitted optional fields.
        failed["status"] = json!(null);

        let detail = map_agent_session_detail(&session_detail(vec![failed]))
            .expect("message without citations must map");
        let message = &detail.messages[0];
        assert_eq!(message.content, "");
        assert_eq!(message.status, None);
        assert_eq!(message.mode.as_deref(), Some("llm"));
        assert_eq!(message.steps, Some(0));
        assert!(message.citations.is_empty());

        let serialized = serde_json::to_value(message).expect("message must serialize");
        assert_eq!(serialized["content"], "");
        assert!(serialized["status"].is_null());
        assert_eq!(serialized["citations"], json!([]));
    }

    #[test]
    fn agent_session_list_rejects_missing_or_malformed_fields() {
        assert!(map_agent_session_list(&json!("unexpected")).is_err());
        // sessions is required and must be an array.
        let missing_sessions =
            map_agent_session_list(&json!({"total": 0})).expect_err("missing sessions must fail");
        assert_eq!(missing_sessions.code, "ipc_error");
        assert!(map_agent_session_list(&json!({"sessions": null, "total": 0})).is_err());
        assert!(map_agent_session_list(&json!({"sessions": {}, "total": 0})).is_err());
        // total is required and must be non-negative.
        assert!(map_agent_session_list(&json!({"sessions": []})).is_err());
        assert!(map_agent_session_list(&json!({"sessions": [], "total": -1})).is_err());
        // Every session field is required; message_count must be non-negative.
        assert!(map_agent_session_list(&json!({"sessions": ["unexpected"], "total": 1})).is_err());
        for field in [
            "session_id",
            "title",
            "created_at",
            "updated_at",
            "message_count",
        ] {
            let mut session = session_summary("agent-1", "title", 1);
            session
                .as_object_mut()
                .expect("session is an object")
                .remove(field);
            let payload = json!({"sessions": [session], "total": 1});
            let error =
                map_agent_session_list(&payload).expect_err("missing session field must fail");
            assert_eq!(error.code, "ipc_error");
        }
        let negative = json!({
            "sessions": [{
                "session_id": "agent-1",
                "title": "title",
                "created_at": "now",
                "updated_at": "now",
                "message_count": -1
            }],
            "total": 1
        });
        assert!(map_agent_session_list(&negative).is_err());
        let fractional = json!({
            "sessions": [{
                "session_id": "agent-1",
                "title": "title",
                "created_at": "now",
                "updated_at": "now",
                "message_count": 1.5
            }],
            "total": 1
        });
        assert!(map_agent_session_list(&fractional).is_err());
    }

    #[test]
    fn agent_session_detail_rejects_missing_or_malformed_fields() {
        assert!(map_agent_session_detail(&json!("unexpected")).is_err());
        // messages is required and must be an array; an empty array is valid.
        let missing_messages = map_agent_session_detail(&json!({
            "session_id": "agent-1",
            "title": "title",
            "created_at": "now",
            "updated_at": "now"
        }))
        .expect_err("missing messages must fail");
        assert_eq!(missing_messages.code, "ipc_error");
        assert!(map_agent_session_detail(&json!({
            "session_id": "agent-1",
            "title": "title",
            "created_at": "now",
            "updated_at": "now",
            "messages": null
        }))
        .is_err());
        assert!(map_agent_session_detail(&json!({
            "session_id": "agent-1",
            "title": "title",
            "created_at": "now",
            "updated_at": "now",
            "messages": {}
        }))
        .is_err());

        let empty = map_agent_session_detail(&session_detail(Vec::new()))
            .expect("empty conversation must map");
        assert!(empty.messages.is_empty());

        // Session fields are required.
        for field in ["session_id", "title", "created_at", "updated_at"] {
            let mut detail = session_detail(Vec::new());
            detail
                .as_object_mut()
                .expect("detail is an object")
                .remove(field);
            let error =
                map_agent_session_detail(&detail).expect_err("missing detail field must fail");
            assert_eq!(error.code, "ipc_error");
        }

        // Message fields are required.
        for field in ["id", "role", "content", "created_at"] {
            let mut message = session_message("user");
            message
                .as_object_mut()
                .expect("message is an object")
                .remove(field);
            let error = map_agent_session_detail(&session_detail(vec![message]))
                .expect_err("missing message field must fail");
            assert_eq!(error.code, "ipc_error");
        }

        // Malformed optional values and citations are rejected, never guessed.
        for (field, value) in [
            ("status", json!(1)),
            ("mode", json!(false)),
            ("steps", json!(-1)),
            ("steps", json!(1.5)),
            ("citations", json!("unexpected")),
        ] {
            let mut message = session_message("agent");
            message[field] = value;
            assert!(
                map_agent_session_detail(&session_detail(vec![message])).is_err(),
                "malformed {} must fail",
                field
            );
        }
        let mut bad_citation = session_message("agent");
        bad_citation["citations"] = json!([{"index": 1}]);
        assert!(map_agent_session_detail(&session_detail(vec![bad_citation])).is_err());
    }
}
