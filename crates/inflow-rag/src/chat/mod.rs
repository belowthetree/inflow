//! Real chat-provider adapters, SSE/NDJSON streaming, model discovery and
//! connection probes.
//!
//! The two providers mirror `infoworld.rag.chat` without inventing a second
//! networking layer: every request goes through the replaceable
//! [`HttpTransport`] from [`crate::http`], so tests run against an in-memory
//! fake or a scripted loopback server and the offline core never opens a socket
//! unless a caller explicitly invokes a remote provider.
//!
//! * [`OpenAICompatibleChat`] speaks `POST {base_url}/chat/completions`, parses
//!   buffered replies and Server-Sent Events (`data:` lines and `[DONE]`).
//! * [`OllamaChat`] speaks `POST {base_url}/api/chat` and parses buffered
//!   replies and NDJSON, forwarding every `message.content` fragment.
//! * Both normalise replies into the frozen [`ChatReply`](crate::contracts::ChatReply)/[`ToolCall`](crate::contracts::ToolCall)
//!   contract, share one tool-call parser and enforce a 16-call ceiling. Tool
//!   arguments must be JSON objects; malformed JSON, non-object arguments,
//!   missing names and missing OpenAI ids are reported as stable
//!   `llm_provider_error` values instead of reaching a tool registry.
//! * Streaming checks the caller's cancellation flag before opening the request
//!   and before every parsed event; cancellation returns `llm_cancelled` while
//!   the text already delivered through `on_text` stays in the caller's
//!   collector. The trait's default non-streaming fallback checks cancellation
//!   before calling `chat`.
//! * OpenCode Go and `*.opencode.ai` endpoints carry one stable, legal
//!   `x-opencode-session: ses_<32 hex>` header per provider instance. The fixed
//!   [`USER_AGENT`](crate::http::USER_AGENT) is installed by the transport.
//! * Credentials are read only from an explicit in-memory runtime key or the
//!   named environment variable, are placed only into the request header, and
//!   never enter a persisted document, `Debug` rendering or an error message.
//! * Reasoning effort reaches the dialect's own top-level field: a non-`auto`
//!   level adds `reasoning_effort` for the OpenAI-compatible/OpenCode Go
//!   channel and `think` for Ollama. `auto` adds neither key, so the endpoint
//!   keeps using the model's own default. Nothing locally claims that a model
//!   supports a level; only the provider can decide that.
//!
//! [`discover_models`] and [`probe_chat`] are the pure, read-only operations
//! used by the settings page: they take a draft endpoint plus an optional
//! write-only key, persist nothing, and use the HTTP module's 20 s discovery /
//! 45 s probe defaults.

use std::fmt;
use std::sync::Arc;

use inflow_domain::error::{ErrorCode, IwError, Result};
use inflow_domain::limits::MAX_SETTING_MODEL_CHARS;
use inflow_domain::models::JsonMap;
use inflow_domain::redact_sensitive;
use serde_json::Value;

use crate::contracts::{ChatProvider, ToolCall};
use crate::http::{HttpTransport, ReqwestTransport, SAFE_ERROR_BODY_CHARS};
use crate::settings::{
    LlmSettings, ProviderKind, ReasoningEffort, MAX_ENVIRONMENT_NAME_CHARS, MAX_PROVIDER_URL_CHARS,
};

mod discover;
mod ollama;
mod openai;
mod stream;

pub use discover::{
    discover_models, discover_models_with_transport, probe_chat, probe_chat_with_transport,
};
pub use ollama::OllamaChat;
pub use openai::OpenAICompatibleChat;

/// Maximum number of inline images permitted in one outgoing user message.
pub const MAX_CHAT_IMAGES_PER_MESSAGE: usize = 4;

/// Maximum characters of a single base64 image data URI in an outgoing message.
pub const MAX_CHAT_IMAGE_DATA_CHARS: usize = 600_000;

/// Wire name of the OpenAI-compatible chat adapter.
pub const OPENAI_COMPATIBLE_CHAT_PROVIDER_ID: &str = "openai_compatible";

/// Wire name of the OpenCode Go chat adapter (an OpenAI-compatible channel).
pub const OPENCODE_GO_CHAT_PROVIDER_ID: &str = "opencode_go";

/// Wire name of the Ollama chat adapter.
pub const OLLAMA_CHAT_PROVIDER_ID: &str = "ollama";

/// Default sampling temperature of a chat request (Python default).
pub const DEFAULT_CHAT_TEMPERATURE: f64 = 0.0;

/// Default token budget of one chat reply (Python default).
pub const DEFAULT_CHAT_MAX_TOKENS: u32 = 1024;

/// Default timeout of one chat request in seconds (Python default).
pub const DEFAULT_CHAT_TIMEOUT_SECONDS: f64 = 60.0;

/// Maximum Unicode scalars retained from one outgoing message content.
pub const MAX_CHAT_MESSAGE_CHARS: usize = 200_000;

/// Maximum Unicode scalars retained from one chat reply.
pub const MAX_CHAT_REPLY_CHARS: usize = 100_000;

/// Maximum number of tool calls accepted in one model turn.
pub const MAX_CHAT_TOOL_CALLS: usize = 16;

/// Header carrying the stable OpenCode session id.
pub const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

/// Prefix of every OpenCode session id.
pub const OPENCODE_SESSION_PREFIX: &str = "ses_";

/// Message sent by a settings-page connection probe.
pub const PROBE_MESSAGE: &str = "ping";

/// Token budget of a connection probe.
pub const PROBE_MAX_TOKENS: u32 = 16;

/// Maximum Unicode scalars returned by a connection probe.
pub const MAX_PROBE_REPLY_CHARS: usize = 200;

/// Maximum length of the provider identity carried by a [`ChatConfig`].
const MAX_CHAT_PROVIDER_ID_CHARS: usize = 64;

/// Secret-free transport configuration of one chat provider.
///
/// The configuration stores the *name* of the environment variable that may
/// hold the credential, never the credential itself. A runtime credential can
/// be supplied separately with [`OpenAICompatibleChat::with_api_key`] or
/// [`OllamaChat::with_api_key`]; the two provider types never write it to disk
/// or render it in `Debug`.
#[derive(Clone, PartialEq)]
pub struct ChatConfig {
    provider_id: String,
    base_url: String,
    model: String,
    api_key_env: String,
    temperature: f64,
    max_tokens: u32,
    timeout_seconds: f64,
    reasoning_effort: ReasoningEffort,
    vision_enabled: bool,
}

impl ChatConfig {
    /// Build a configuration with the Python defaults (0.0 temperature,
    /// 1024 tokens, 60 s timeout, no environment key, `auto` reasoning, vision enabled).
    #[must_use]
    pub fn new(
        provider_id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            base_url: base_url.into(),
            model: model.into(),
            api_key_env: String::new(),
            temperature: DEFAULT_CHAT_TEMPERATURE,
            max_tokens: DEFAULT_CHAT_MAX_TOKENS,
            timeout_seconds: DEFAULT_CHAT_TIMEOUT_SECONDS,
            reasoning_effort: ReasoningEffort::Auto,
            vision_enabled: true,
        }
    }

    /// Name the environment variable that may hold the credential.
    #[must_use]
    pub fn with_api_key_env(mut self, name: impl Into<String>) -> Self {
        self.api_key_env = name.into();
        self
    }

    /// Override the sampling temperature.
    #[must_use]
    pub fn with_temperature(mut self, temperature: f64) -> Self {
        self.temperature = temperature;
        self
    }

    /// Override the reply token budget.
    #[must_use]
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// Override the request timeout in seconds.
    #[must_use]
    pub fn with_timeout_seconds(mut self, seconds: f64) -> Self {
        self.timeout_seconds = seconds;
        self
    }

    /// Override the reasoning effort (`auto` keeps the request silent).
    #[must_use]
    pub fn with_reasoning_effort(mut self, reasoning_effort: ReasoningEffort) -> Self {
        self.reasoning_effort = reasoning_effort;
        self
    }

    /// Enable or disable sending image previews to this provider.
    #[must_use]
    pub fn with_vision_enabled(mut self, vision_enabled: bool) -> Self {
        self.vision_enabled = vision_enabled;
        self
    }

    /// Canonicalise and validate the configuration.
    ///
    /// Text fields are trimmed, trailing slashes are removed from the endpoint
    /// and an empty endpoint/model is allowed (an unconfigured provider is
    /// simply unavailable). Invalid values are reported as
    /// `invalid_rag_settings` without echoing the rejected value.
    ///
    /// # Errors
    ///
    /// `invalid_rag_settings` for an empty provider identity, an oversized
    /// provider/model/endpoint field, a non-http(s) endpoint, an invalid
    /// environment-variable name, a temperature outside 0–2, zero tokens or a
    /// non-positive/non-finite timeout.
    pub fn normalized(self) -> Result<Self> {
        let provider_id = self.provider_id.trim().to_owned();
        if provider_id.is_empty() {
            return Err(invalid_rag_settings("chat provider id is required"));
        }
        if provider_id.chars().count() > MAX_CHAT_PROVIDER_ID_CHARS {
            return Err(invalid_rag_settings("chat provider id is too long"));
        }
        let base_url = self.base_url.trim().trim_end_matches('/').to_owned();
        if base_url.chars().count() > MAX_PROVIDER_URL_CHARS {
            return Err(invalid_rag_settings("base_url is too long"));
        }
        if !base_url.is_empty() {
            let lowered = base_url.to_ascii_lowercase();
            if !lowered.starts_with("http://") && !lowered.starts_with("https://") {
                return Err(invalid_rag_settings(
                    "base_url must start with http:// or https://",
                ));
            }
        }
        let model = self.model.trim().to_owned();
        if model.chars().count() > MAX_SETTING_MODEL_CHARS {
            return Err(invalid_rag_settings("model is too long"));
        }
        let api_key_env = self.api_key_env.trim().to_owned();
        validate_environment_name(&api_key_env)?;
        if !self.temperature.is_finite() || !(0.0..=2.0).contains(&self.temperature) {
            return Err(invalid_rag_settings("temperature must be between 0 and 2"));
        }
        if self.max_tokens == 0 {
            return Err(invalid_rag_settings("max_tokens must be positive"));
        }
        if !self.timeout_seconds.is_finite() || self.timeout_seconds <= 0.0 {
            return Err(invalid_rag_settings("timeout_seconds must be positive"));
        }
        Ok(Self {
            provider_id,
            base_url,
            model,
            api_key_env,
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            timeout_seconds: self.timeout_seconds,
            reasoning_effort: self.reasoning_effort,
            vision_enabled: self.vision_enabled,
        })
    }

    /// Stable provider identity.
    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    /// Canonical endpoint (trailing slashes removed).
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Model identity sent to the endpoint.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Name of the environment variable that may hold the credential.
    #[must_use]
    pub fn api_key_env(&self) -> &str {
        &self.api_key_env
    }

    /// Sampling temperature.
    #[must_use]
    pub fn temperature(&self) -> f64 {
        self.temperature
    }

    /// Reply token budget.
    #[must_use]
    pub fn max_tokens(&self) -> u32 {
        self.max_tokens
    }

    /// Request timeout in seconds.
    #[must_use]
    pub fn timeout_seconds(&self) -> f64 {
        self.timeout_seconds
    }

    /// How much reasoning the request should ask for.
    #[must_use]
    pub fn reasoning_effort(&self) -> ReasoningEffort {
        self.reasoning_effort
    }

    /// Whether image inputs are permitted for this configuration.
    #[must_use]
    pub fn vision_enabled(&self) -> bool {
        self.vision_enabled
    }
}

impl fmt::Debug for ChatConfig {
    /// Structural summary only. The endpoint, environment-variable name and
    /// model are omitted (a path-shaped model name must not leak a local path)
    /// and no credential can ever be part of this type.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ChatConfig")
            .field("provider_id", &redact_sensitive(&self.provider_id, 64))
            .field("model", &redact_sensitive(&self.model, 200))
            .field("has_base_url", &!self.base_url.is_empty())
            .field("has_api_key_env", &!self.api_key_env.is_empty())
            .field("temperature", &self.temperature)
            .field("max_tokens", &self.max_tokens)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("reasoning_effort", &self.reasoning_effort.as_str())
            .field("vision_enabled", &self.vision_enabled)
            .finish()
    }
}

/// Result of one settings-page connection probe.
///
/// `reply` may be empty: a provider that answered successfully with no text is
/// still a successful probe, and the empty string is preserved instead of
/// being turned into an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatProbe {
    /// Provider wire name (`opencode_go`, `openai_compatible` or `ollama`).
    pub provider: String,
    /// Model that was probed.
    pub model: String,
    /// Reply text, possibly empty.
    pub reply: String,
}

// ----------------------------------------------------------------------
// Build a live provider from non-secret settings
// ----------------------------------------------------------------------

/// Build the active chat provider from validated settings plus an optional
/// in-process credential.
///
/// `Ok(None)` is the offline mode (`provider == None`). The credential is the
/// caller's already-resolved runtime key (the storage secret or an explicit
/// override); it is never persisted here.
///
/// # Errors
///
/// `invalid_rag_settings` for invalid settings, or `model_http_error` when the
/// production HTTP client cannot be created.
pub fn build_chat_provider(
    settings: &LlmSettings,
    api_key: Option<String>,
) -> Result<Option<Arc<dyn ChatProvider>>> {
    let settings = settings.normalize()?;
    if settings.provider.is_none() {
        // Offline mode never constructs an HTTP client.
        return Ok(None);
    }
    build_chat_provider_with_transport(&settings, api_key, Arc::new(ReqwestTransport::new()?))
}

/// Build the active chat provider against an injected transport.
///
/// # Errors
///
/// `invalid_rag_settings` for invalid settings.
pub fn build_chat_provider_with_transport(
    settings: &LlmSettings,
    api_key: Option<String>,
    transport: Arc<dyn HttpTransport>,
) -> Result<Option<Arc<dyn ChatProvider>>> {
    let settings = settings.normalize()?;
    let Some(kind) = settings.provider else {
        return Ok(None);
    };
    match kind {
        ProviderKind::OpencodeGo | ProviderKind::OpenAiCompatible => {
            let config = ChatConfig::new(
                kind.as_str(),
                settings.base_url.clone(),
                settings.model.clone(),
            )
            .with_api_key_env(settings.api_key_env.clone())
            .with_temperature(settings.temperature)
            .with_max_tokens(settings.max_tokens)
            .with_timeout_seconds(settings.timeout_seconds)
            .with_reasoning_effort(settings.reasoning_effort)
            .with_vision_enabled(settings.vision_enabled);
            let mut provider = OpenAICompatibleChat::with_transport(config, transport)?;
            if let Some(api_key) = api_key {
                provider = provider.with_api_key(api_key);
            }
            Ok(Some(Arc::new(provider)))
        }
        ProviderKind::Ollama => {
            let config = ChatConfig::new(
                OLLAMA_CHAT_PROVIDER_ID,
                settings.base_url.clone(),
                settings.model.clone(),
            )
            .with_api_key_env(settings.api_key_env.clone())
            .with_temperature(settings.temperature)
            .with_max_tokens(settings.max_tokens)
            .with_timeout_seconds(settings.timeout_seconds)
            .with_reasoning_effort(settings.reasoning_effort)
            .with_vision_enabled(settings.vision_enabled);
            let mut provider = OllamaChat::with_transport(config, transport)?;
            if let Some(api_key) = api_key {
                provider = provider.with_api_key(api_key);
            }
            Ok(Some(Arc::new(provider)))
        }
    }
}

// ----------------------------------------------------------------------
// Request encoding
// ----------------------------------------------------------------------

/// Encode the caller's messages as the provider's `messages` array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatDialect {
    OpenAi,
    Ollama,
}

fn encode_messages_openai(messages: &[JsonMap]) -> Result<Vec<Value>> {
    messages
        .iter()
        .map(|message| encode_message(message, ChatDialect::OpenAi))
        .collect()
}

fn encode_messages_ollama(messages: &[JsonMap]) -> Result<Vec<Value>> {
    messages
        .iter()
        .map(|message| encode_message(message, ChatDialect::Ollama))
        .collect()
}

/// Return true only when `base_url` is an `http(s)` loopback address with no userinfo.
fn is_loopback_http_url(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let offset = if lower.starts_with("http://") {
        "http://".len()
    } else if lower.starts_with("https://") {
        "https://".len()
    } else {
        return false;
    };
    let authority = trimmed[offset..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(rest) = authority.strip_prefix('[') {
        let Some((ipv6, trailing)) = rest.split_once(']') else {
            return false;
        };
        if !trailing.is_empty()
            && !trailing
                .strip_prefix(':')
                .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        return ipv6
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    } else {
        match authority.split_once(':') {
            Some((h, port)) => {
                if !port.bytes().all(|b| b.is_ascii_digit()) {
                    return false;
                }
                h
            }
            None => authority,
        }
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn encode_message(message: &JsonMap, dialect: ChatDialect) -> Result<Value> {
    let role = match message.get("role") {
        Some(Value::String(role))
            if matches!(role.as_str(), "system" | "user" | "assistant" | "tool") =>
        {
            role.clone()
        }
        _ => return Err(chat_error("chat message has an invalid role")),
    };
    let mut payload = JsonMap::new();
    payload.insert("role".to_owned(), Value::String(role.clone()));
    if let Some(content) = message.get("content") {
        match content {
            Value::Null => {}
            Value::String(text) => {
                if char_count_exceeds(text, MAX_CHAT_MESSAGE_CHARS) {
                    return Err(chat_error("chat message is too long"));
                }
                payload.insert("content".to_owned(), Value::String(text.clone()));
            }
            Value::Array(parts) => {
                encode_multimodal_content(&mut payload, &role, parts, dialect)?;
            }
            other => {
                let encoded = other.to_string();
                if char_count_exceeds(&encoded, MAX_CHAT_MESSAGE_CHARS) {
                    return Err(chat_error("chat message is too long"));
                }
                payload.insert("content".to_owned(), Value::String(encoded));
            }
        }
    }
    for key in ["name", "tool_call_id"] {
        if let Some(value) = message.get(key).filter(|value| !value.is_null()) {
            payload.insert(key.to_owned(), value.clone());
        }
    }
    if let Some(tool_calls) = message.get("tool_calls").filter(|value| !value.is_null()) {
        if !tool_calls.is_array() {
            return Err(chat_error("chat message has invalid tool_calls"));
        }
        payload.insert("tool_calls".to_owned(), tool_calls.clone());
    }
    Ok(Value::Object(payload))
}

fn encode_multimodal_content(
    payload: &mut JsonMap,
    role: &str,
    parts: &[Value],
    dialect: ChatDialect,
) -> Result<()> {
    let mut text_chars = 0usize;
    let mut texts: Vec<String> = Vec::new();
    let mut ollama_images: Vec<Value> = Vec::new();
    let mut openai_parts: Vec<Value> = Vec::with_capacity(parts.len());

    for part in parts {
        let obj = part
            .as_object()
            .ok_or_else(|| chat_error("chat message content part must be an object"))?;
        match obj.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| chat_error("text content part is missing text"))?;
                text_chars = text_chars.saturating_add(text.chars().count());
                if text_chars > MAX_CHAT_MESSAGE_CHARS {
                    return Err(chat_error("chat message is too long"));
                }
                texts.push(text.to_owned());
                openai_parts.push(serde_json::json!({
                    "type": "text",
                    "text": text,
                }));
            }
            Some("image_url") => {
                if role != "user" {
                    return Err(chat_error("only user chat messages may include images"));
                }
                if ollama_images.len() >= MAX_CHAT_IMAGES_PER_MESSAGE {
                    return Err(chat_error("chat message exceeds maximum inline images"));
                }
                let image_obj = obj
                    .get("image_url")
                    .and_then(Value::as_object)
                    .ok_or_else(|| chat_error("image_url content part is malformed"))?;
                let url = image_obj
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| chat_error("image_url content part is missing url"))?;
                let raw_base64 = parse_image_data_uri(url)?;
                let mut normalized_img = JsonMap::new();
                normalized_img.insert("url".to_owned(), Value::String(url.to_owned()));
                if let Some(detail) = image_obj.get("detail").and_then(Value::as_str) {
                    normalized_img.insert("detail".to_owned(), Value::String(detail.to_owned()));
                }
                ollama_images.push(Value::String(raw_base64.to_owned()));
                openai_parts.push(Value::Object(JsonMap::from_iter([
                    ("type".to_owned(), Value::String("image_url".to_owned())),
                    ("image_url".to_owned(), Value::Object(normalized_img)),
                ])));
            }
            _ => {
                return Err(chat_error(
                    "chat message contains an unknown content part type",
                ))
            }
        }
    }

    match dialect {
        ChatDialect::OpenAi => {
            payload.insert("content".to_owned(), Value::Array(openai_parts));
        }
        ChatDialect::Ollama => {
            payload.insert("content".to_owned(), Value::String(texts.join("\n")));
            if !ollama_images.is_empty() {
                payload.insert("images".to_owned(), Value::Array(ollama_images));
            }
        }
    }
    Ok(())
}

fn parse_image_data_uri(url: &str) -> Result<&str> {
    if !url.starts_with("data:image/") {
        return Err(chat_error("image_url must use a base64 image data URI"));
    }
    let Some((_header, payload)) = url.split_once(";base64,") else {
        return Err(chat_error("image_url must use base64 encoding"));
    };
    if payload.is_empty() || char_count_exceeds(url, MAX_CHAT_IMAGE_DATA_CHARS) {
        return Err(chat_error("image_url payload is empty or too large"));
    }
    Ok(payload)
}

/// Attach tool schemas only when the provider supports tools and the caller
/// supplied at least one. `tool_choice: auto` is OpenAI-only; Ollama rejects it.
fn add_tool_definitions(body: &mut JsonMap, tools: Option<&[JsonMap]>, include_tool_choice: bool) {
    let Some(tools) = tools.filter(|tools| !tools.is_empty()) else {
        return;
    };
    body.insert(
        "tools".to_owned(),
        Value::Array(
            tools
                .iter()
                .map(|tool| Value::Object(tool.clone()))
                .collect(),
        ),
    );
    if include_tool_choice {
        body.insert("tool_choice".to_owned(), Value::String("auto".to_owned()));
    }
}

/// Attach the provider's reasoning dial under its own top-level key.
///
/// The keys differ per dialect (OpenAI-compatible `reasoning_effort`, Ollama
/// `think`), so the caller names the key. `auto` is deliberately silent: the
/// request body must not carry the key at all, which is what lets an endpoint
/// apply its own model default.
fn add_reasoning_field(body: &mut JsonMap, key: &str, effort: ReasoningEffort) {
    if let Some(value) = effort.request_value() {
        body.insert(key.to_owned(), Value::String(value.to_owned()));
    }
}

// ----------------------------------------------------------------------
// Buffered reply parsing
// ----------------------------------------------------------------------

/// Missing/null content is `None`; any present content that is not text is an
/// explicit error (never silently stringified). A text reply is bounded and
/// trimmed, but an empty result stays `Some("")`.
fn parse_reply_text(raw: Option<&Value>, provider: &str) -> Result<Option<String>> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(
            truncate_chars(text, MAX_CHAT_REPLY_CHARS).trim().to_owned(),
        )),
        Some(_) => Err(provider_error_with_reason(
            provider,
            format!("{} returned non-text content", chat_label(provider)),
            "invalid_response",
        )),
    }
}

/// Parse the non-streaming `tool_calls` array.
///
/// `require_id` is true for the OpenAI channel (which always supplies an id):
/// a missing id is a provider error. Ollama's wire format has no call id, so a
/// stable `call_<index>` fallback keeps its existing tool-call semantics.
fn parse_tool_calls(
    raw: Option<&Value>,
    provider: &str,
    require_id: bool,
) -> Result<Vec<ToolCall>> {
    let Some(raw) = raw.filter(|value| !value.is_null()) else {
        return Ok(Vec::new());
    };
    let items = raw.as_array().ok_or_else(|| {
        provider_error_with_reason(
            provider,
            "chat endpoint returned malformed tool calls",
            "malformed_tool_call",
        )
    })?;
    ensure_tool_call_budget(items.len(), provider)?;
    let mut calls = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let entry = item.as_object().ok_or_else(|| {
            provider_error_with_reason(
                provider,
                "chat endpoint returned a malformed tool call",
                "malformed_tool_call",
            )
        })?;
        let function = entry
            .get("function")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                provider_error_with_reason(
                    provider,
                    "chat endpoint returned a malformed tool call",
                    "malformed_tool_call",
                )
            })?;
        let name = tool_call_name(function, provider)?;
        let id = tool_call_id(entry.get("id"), index, provider, require_id)?;
        let arguments = parse_tool_arguments(function.get("arguments"), provider)?;
        calls.push(ToolCall {
            id,
            name,
            arguments,
        });
    }
    Ok(calls)
}

fn tool_call_name(function: &JsonMap, provider: &str) -> Result<String> {
    match function.get("name") {
        Some(Value::String(name)) if !name.trim().is_empty() => Ok(name.trim().to_owned()),
        _ => Err(provider_error_with_reason(
            provider,
            "tool call has no name",
            "malformed_tool_call",
        )),
    }
}

fn tool_call_id(
    raw: Option<&Value>,
    index: usize,
    provider: &str,
    require_id: bool,
) -> Result<String> {
    match raw {
        Some(Value::String(id)) if !id.trim().is_empty() => Ok(id.trim().to_owned()),
        _ if require_id => Err(provider_error_with_reason(
            provider,
            "tool call has no id",
            "malformed_tool_call",
        )),
        _ => Ok(format!("call_{index}")),
    }
}

/// Parse one tool-call argument payload.
///
/// The accepted forms are a JSON object or a JSON string containing an object;
/// an absent/null argument is an empty object. Bad JSON and non-object values
/// are explicit `llm_provider_error` failures.
fn parse_tool_arguments(raw: Option<&Value>, provider: &str) -> Result<JsonMap> {
    match raw {
        None | Some(Value::Null) => Ok(JsonMap::new()),
        Some(Value::String(text)) => parse_tool_arguments_text(text, provider),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(_) => Err(provider_error_with_reason(
            provider,
            "tool arguments must be an object",
            "invalid_tool_arguments",
        )),
    }
}

fn parse_tool_arguments_text(text: &str, provider: &str) -> Result<JsonMap> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(JsonMap::new());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(provider_error_with_reason(
            provider,
            "tool arguments must be an object",
            "invalid_tool_arguments",
        )),
        Err(_) => Err(provider_error_with_reason(
            provider,
            "chat endpoint returned invalid tool arguments",
            "invalid_tool_arguments",
        )),
    }
}

fn ensure_tool_call_budget(count: usize, provider: &str) -> Result<()> {
    if count > MAX_CHAT_TOOL_CALLS {
        return Err(provider_error_with_reason(
            provider,
            "chat endpoint requested too many tool calls",
            "tool_call_limit",
        ));
    }
    Ok(())
}

fn chat_label(provider: &str) -> &'static str {
    if provider == OLLAMA_CHAT_PROVIDER_ID {
        "Ollama chat"
    } else {
        "chat endpoint"
    }
}

// ----------------------------------------------------------------------
// Shared helpers
// ----------------------------------------------------------------------
fn validate_environment_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Ok(());
    }
    if name.chars().count() > MAX_ENVIRONMENT_NAME_CHARS {
        return Err(invalid_rag_settings(
            "api_key_env must be an environment variable name",
        ));
    }
    let mut characters = name.chars();
    let first_ok = characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic() || character == '_');
    let rest_ok = characters.all(|character| character.is_ascii_alphanumeric() || character == '_');
    if !first_ok || !rest_ok {
        return Err(invalid_rag_settings(
            "api_key_env must be an environment variable name",
        ));
    }
    Ok(())
}

/// Borrow at most `max_chars` Unicode scalars without splitting a character.
fn truncate_chars(value: &str, max_chars: usize) -> &str {
    match value.char_indices().nth(max_chars) {
        Some((index, _character)) => &value[..index],
        None => value,
    }
}

fn char_count_exceeds(value: &str, limit: usize) -> bool {
    value.char_indices().nth(limit).is_some()
}

fn provider_error(provider: &str, message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::LlmProviderError, message)
        .with_detail("provider", provider_detail(provider))
}

/// Attach a stable diagnostic category without retaining response text.
fn provider_error_with_reason(
    provider: &str,
    message: impl Into<String>,
    reason: &'static str,
) -> IwError {
    provider_error(provider, message).with_detail("reason", reason)
}

fn unavailable_error(provider: &str) -> IwError {
    IwError::new(ErrorCode::LlmUnavailable, "chat provider is not configured")
        .with_detail("provider", provider_detail(provider))
}

/// A provider identity is configuration, but a path-shaped value must never be
/// echoed by an error detail (provider ids are caller-supplied in tests/future
/// callers).
fn provider_detail(provider: &str) -> String {
    redact_sensitive(provider, MAX_CHAT_PROVIDER_ID_CHARS)
}

fn cancelled_error() -> IwError {
    IwError::new(ErrorCode::LlmCancelled, "chat request cancelled")
}

fn chat_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::LlmError, message)
}

fn invalid_rag_settings(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::InvalidRagSettings, message)
}

/// Map a transport failure to the adapter's stable scrubbed error.
fn provider_transport_error(provider: &str, credential: Option<&str>, error: &IwError) -> IwError {
    let message = scrub_external_text(error.message(), credential);
    let message = if message.is_empty() {
        "chat provider request failed".to_owned()
    } else {
        message
    };
    let mut wrapped = provider_error(provider, message);
    if let Some(status) = error.details().get("status").and_then(Value::as_u64) {
        wrapped = wrapped
            .with_detail("status", status)
            .with_detail("reason", "http_status");
    } else {
        wrapped = wrapped.with_detail("reason", "transport");
    }
    wrapped
}

/// Redact untrusted error text: drop a known credential, absolute paths,
/// credential-shaped values and any URL authority that carries user-info, then
/// bound the result by [`SAFE_ERROR_BODY_CHARS`].
fn scrub_external_text(raw: &str, credential: Option<&str>) -> String {
    let mut message = raw.to_owned();
    if let Some(credential) = credential.filter(|value| !value.is_empty()) {
        message = message.replace(credential, "[redacted]");
    }
    let scrubbed = redact_sensitive(&message, SAFE_ERROR_BODY_CHARS);
    let carries_url_credentials = scrubbed.split_whitespace().any(|token| {
        token.contains("://")
            && token
                .split_once("://")
                .is_some_and(|(_scheme, rest)| rest.contains('@'))
    });
    if carries_url_credentials {
        "<url>".to_owned()
    } else {
        scrubbed
    }
}

#[cfg(test)]
mod tests {
    use super::{truncate_chars, ChatConfig};
    use inflow_domain::error::ErrorCode;
    use inflow_domain::limits::MAX_SETTING_MODEL_CHARS;

    #[test]
    fn config_normalization_rejects_unsafe_values_without_echoing_them() {
        let cases = [
            ChatConfig::new("", "https://models.example/v1", "m"),
            ChatConfig::new("test", "ftp://models.example/v1", "m"),
            ChatConfig::new("test", "https://models.example/v1", "m").with_api_key_env("bad name"),
            ChatConfig::new("test", "https://models.example/v1", "m").with_temperature(f64::NAN),
            ChatConfig::new("test", "https://models.example/v1", "m").with_temperature(3.0),
            ChatConfig::new("test", "https://models.example/v1", "m").with_max_tokens(0),
            ChatConfig::new("test", "https://models.example/v1", "m").with_timeout_seconds(0.0),
            ChatConfig::new(
                "test",
                "https://models.example/v1",
                "x".repeat(MAX_SETTING_MODEL_CHARS + 1),
            ),
        ];
        for config in cases {
            let error = config.normalized().expect_err("invalid config");
            assert_eq!(error.code(), ErrorCode::InvalidRagSettings);
            assert!(!error.message().contains("models.example"), "{error}");
        }
    }

    #[test]
    fn config_normalization_trims_and_accepts_an_unconfigured_provider() {
        let config = ChatConfig::new(" test ", " http://127.0.0.1:9/v1/ ", " model ")
            .normalized()
            .expect("valid config");
        assert_eq!(config.provider_id(), "test");
        assert_eq!(config.base_url(), "http://127.0.0.1:9/v1");
        assert_eq!(config.model(), "model");
        let empty = ChatConfig::new("test", "", "")
            .with_timeout_seconds(5.0)
            .normalized()
            .expect("an unconfigured provider is valid");
        assert!(empty.base_url().is_empty());
        assert!(empty.model().is_empty());
    }

    #[test]
    fn debug_rendering_hides_endpoint_key_name_and_model_paths() {
        let config = ChatConfig::new(
            "test",
            "https://user:pass@models.example/v1",
            "C:\\Users\\Alice\\models\\private.bin",
        )
        .with_api_key_env("SECRET_ENV");
        let rendered = format!("{config:?}");
        for secret in ["models.example", "Alice", "private.bin", "SECRET_ENV"] {
            assert!(!rendered.contains(secret), "{rendered}");
        }
    }

    #[test]
    fn truncate_chars_never_splits_a_character() {
        assert_eq!(truncate_chars("abcdef", 3), "abc");
        assert_eq!(truncate_chars("abc", 3), "abc");
        assert_eq!(truncate_chars("一 二三", 2), "一 ");
        assert_eq!(truncate_chars("abc", 0), "");
    }
}
