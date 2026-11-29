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
//! * Both normalise replies into the frozen [`ChatReply`]/[`ToolCall`]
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
//!
//! [`discover_models`] and [`probe_chat`] are the pure, read-only operations
//! used by the settings page: they take a draft endpoint plus an optional
//! write-only key, persist nothing, and use the HTTP module's 20 s discovery /
//! 45 s probe defaults.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use blake2::digest::consts::U16;
use blake2::{Blake2b, Digest};

use iw_domain::error::{ErrorCode, IwError, Result};
use iw_domain::limits::{MAX_DISCOVERED_MODELS, MAX_SETTING_MODEL_CHARS};
use iw_domain::models::JsonMap;
use iw_domain::redact_sensitive;
use serde_json::{json, Value};

use crate::contracts::{ChatProvider, ChatReply, ToolCall};
use crate::http::{
    HttpRequest, HttpTransport, ReqwestTransport, CONNECTION_PROBE_TIMEOUT_SECONDS,
    MODEL_DISCOVERY_TIMEOUT_SECONDS, SAFE_ERROR_BODY_CHARS,
};
use crate::settings::{
    LlmSettings, ProviderKind, MAX_ENVIRONMENT_NAME_CHARS, MAX_PROVIDER_URL_CHARS, OLLAMA_BASE_URL,
};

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

/// Hex alphabet used by session ids.
const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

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
}

impl ChatConfig {
    /// Build a configuration with the Python defaults (0.0 temperature,
    /// 1024 tokens, 60 s timeout, no environment key).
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
// OpenAI-compatible provider
// ----------------------------------------------------------------------

/// OpenAI-compatible `POST {base_url}/chat/completions` adapter.
///
/// Construct it with [`OpenAICompatibleChat::new`] for the production
/// transport, or with [`OpenAICompatibleChat::with_transport`] to inject a fake
/// in tests. The runtime credential is attached with
/// [`OpenAICompatibleChat::with_api_key`] and never becomes part of the
/// configuration.
pub struct OpenAICompatibleChat {
    config: ChatConfig,
    runtime_api_key: Option<String>,
    session_id: String,
    uses_session: bool,
    transport: Arc<dyn HttpTransport>,
}

impl OpenAICompatibleChat {
    /// Build the provider with the production reqwest transport.
    ///
    /// # Errors
    ///
    /// `invalid_rag_settings` for an invalid configuration, or
    /// `model_http_error` when the HTTP client cannot be created.
    pub fn new(config: ChatConfig) -> Result<Self> {
        Self::with_transport(config, Arc::new(ReqwestTransport::new()?))
    }

    /// Build the provider against an injected transport.
    ///
    /// # Errors
    ///
    /// `invalid_rag_settings` for an invalid configuration.
    pub fn with_transport(config: ChatConfig, transport: Arc<dyn HttpTransport>) -> Result<Self> {
        let config = config.normalized()?;
        let uses_session = config.provider_id == OPENCODE_GO_CHAT_PROVIDER_ID
            || is_opencode_endpoint(&config.base_url);
        Ok(Self {
            config,
            runtime_api_key: None,
            session_id: new_session_id(),
            uses_session,
            transport,
        })
    }

    /// Attach an explicit in-memory credential.
    ///
    /// It takes precedence over the configured `api_key_env` variable, never
    /// touches disk and is never rendered by `Debug` or an error.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        let raw = api_key.into();
        let trimmed = raw.trim();
        self.runtime_api_key = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        };
        self
    }

    /// The canonical secret-free configuration.
    #[must_use]
    pub fn config(&self) -> &ChatConfig {
        &self.config
    }

    /// The stable OpenCode session id for this provider instance.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Discover the models advertised by `GET {base_url}/models`.
    ///
    /// The list is trimmed, sorted, de-duplicated and capped at
    /// [`MAX_DISCOVERED_MODELS`]. An endpoint that returns no models produces
    /// an empty vector, which is a valid result.
    ///
    /// # Errors
    ///
    /// `llm_unavailable` when no base URL is configured, `llm_provider_error`
    /// for transport or response-shape failures.
    pub fn list_models(&self) -> Result<Vec<String>> {
        if self.config.base_url.is_empty() {
            return Err(IwError::new(
                ErrorCode::LlmUnavailable,
                "base_url is not configured for model discovery",
            )
            .with_detail("provider", provider_detail(self.provider_id())));
        }
        let request = self.apply_standard_headers(HttpRequest::get(
            format!("{}/models", self.config.base_url),
            self.config.timeout_seconds,
        ));
        let credential = self.credential();
        let response = self.transport.get_json(&request).map_err(|error| {
            provider_transport_error(self.provider_id(), credential.as_deref(), &error)
        })?;
        parse_openai_model_list(&response, self.provider_id())
    }

    fn credential(&self) -> Option<String> {
        runtime_or_environment_key(self.runtime_api_key.as_deref(), &self.config.api_key_env)
    }

    fn apply_standard_headers(&self, request: HttpRequest) -> HttpRequest {
        let mut request = request;
        if self.uses_session {
            request = request.with_header(OPENCODE_SESSION_HEADER, self.session_id.clone());
        }
        if let Some(credential) = self.credential() {
            request = request.with_header("Authorization", format!("Bearer {credential}"));
        }
        request
    }

    fn request_for(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        stream: bool,
    ) -> Result<HttpRequest> {
        if self.config.base_url.is_empty() {
            return Err(unavailable_error(self.provider_id()));
        }
        let mut body = JsonMap::new();
        body.insert("model".to_owned(), Value::String(self.config.model.clone()));
        body.insert(
            "messages".to_owned(),
            Value::Array(encode_messages(messages)?),
        );
        body.insert("temperature".to_owned(), json!(self.config.temperature));
        body.insert("max_tokens".to_owned(), json!(self.config.max_tokens));
        if stream {
            body.insert("stream".to_owned(), Value::Bool(true));
        }
        add_tool_definitions(&mut body, tools, true);
        let request = HttpRequest::post(
            format!("{}/chat/completions", self.config.base_url),
            Value::Object(body),
            self.config.timeout_seconds,
        );
        let request = if stream {
            request.with_header("Accept", "text/event-stream")
        } else {
            request
        };
        Ok(self.apply_standard_headers(request))
    }

    fn chat_impl(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> Result<ChatReply> {
        if !self.available() {
            return Err(unavailable_error(self.provider_id()));
        }
        let request = self.request_for(messages, tools, false)?;
        let credential = self.credential();
        let response = self.transport.post_json(&request).map_err(|error| {
            provider_transport_error(self.provider_id(), credential.as_deref(), &error)
        })?;
        parse_openai_reply(&response, self.provider_id())
    }

    fn stream_impl(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        on_text: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> Result<ChatReply> {
        if !self.available() {
            return Err(unavailable_error(self.provider_id()));
        }
        if cancel() {
            return Err(cancelled_error());
        }
        let request = self.request_for(messages, tools, true)?;
        let credential = self.credential();
        let provider_id = self.provider_id().to_owned();
        let mut state = StreamState::default();
        let mut finished = false;
        let mut cancelled = false;
        let mut event_error: Option<IwError> = None;
        let outcome = {
            let mut on_line = |line: &str| {
                if finished || cancelled || event_error.is_some() {
                    return;
                }
                if cancel() {
                    cancelled = true;
                    return;
                }
                match consume_openai_sse_line(line, &provider_id, &mut state, on_text) {
                    Ok(true) => finished = true,
                    Ok(false) => {}
                    Err(error) => event_error = Some(error),
                }
            };
            self.transport.post_stream(&request, &mut on_line, cancel)
        };
        if let Some(error) = event_error {
            return Err(error);
        }
        if cancelled {
            return Err(cancelled_error());
        }
        outcome.map_err(|error| {
            if error.code() == ErrorCode::LlmCancelled {
                cancelled_error()
            } else {
                provider_transport_error(&provider_id, credential.as_deref(), &error)
            }
        })?;
        state.finish(&provider_id, true)
    }
}

impl fmt::Debug for OpenAICompatibleChat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenAICompatibleChat")
            .field(
                "provider_id",
                &redact_sensitive(&self.config.provider_id, 64),
            )
            .field("model", &redact_sensitive(&self.config.model, 200))
            .field("has_base_url", &!self.config.base_url.is_empty())
            .field("timeout_seconds", &self.config.timeout_seconds)
            .field("max_tokens", &self.config.max_tokens)
            .field("uses_session", &self.uses_session)
            .finish()
    }
}

impl ChatProvider for OpenAICompatibleChat {
    fn provider_id(&self) -> &str {
        &self.config.provider_id
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        !self.config.base_url.is_empty()
            && !self.config.model.is_empty()
            && (self.config.api_key_env.is_empty() || self.credential().is_some())
    }

    fn chat(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> Result<ChatReply> {
        self.chat_impl(messages, tools)
    }

    fn chat_stream(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        on_text: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> Result<ChatReply> {
        self.stream_impl(messages, tools, on_text, cancel)
    }
}

// ----------------------------------------------------------------------
// Ollama provider
// ----------------------------------------------------------------------

/// Ollama `POST {base_url}/api/chat` adapter.
///
/// A local Ollama server needs no credential, so the provider is available as
/// soon as an endpoint and model are configured. If a runtime key or the
/// configured environment variable is present it is sent as a bearer header;
/// otherwise the request is anonymous.
pub struct OllamaChat {
    config: ChatConfig,
    runtime_api_key: Option<String>,
    transport: Arc<dyn HttpTransport>,
}

impl OllamaChat {
    /// Build the provider with the production reqwest transport.
    ///
    /// # Errors
    ///
    /// `invalid_rag_settings` for an invalid configuration, or
    /// `model_http_error` when the HTTP client cannot be created.
    pub fn new(config: ChatConfig) -> Result<Self> {
        Self::with_transport(config, Arc::new(ReqwestTransport::new()?))
    }

    /// Build the provider against an injected transport.
    ///
    /// An empty endpoint falls back to [`OLLAMA_BASE_URL`], matching the Python
    /// local-server default.
    ///
    /// # Errors
    ///
    /// `invalid_rag_settings` for an invalid configuration.
    pub fn with_transport(config: ChatConfig, transport: Arc<dyn HttpTransport>) -> Result<Self> {
        let mut config = config.normalized()?;
        if config.base_url.is_empty() {
            config.base_url = OLLAMA_BASE_URL.to_owned();
        }
        Ok(Self {
            config,
            runtime_api_key: None,
            transport,
        })
    }

    /// Attach an explicit in-memory credential.
    ///
    /// It takes precedence over the configured `api_key_env` variable, never
    /// touches disk and is never rendered by `Debug` or an error.
    #[must_use]
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        let raw = api_key.into();
        let trimmed = raw.trim();
        self.runtime_api_key = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        };
        self
    }

    /// The canonical secret-free configuration.
    #[must_use]
    pub fn config(&self) -> &ChatConfig {
        &self.config
    }

    /// Discover the locally installed models from `GET {base_url}/api/tags`.
    ///
    /// The list is trimmed, sorted, de-duplicated and capped at
    /// [`MAX_DISCOVERED_MODELS`]. An empty list is a valid result.
    ///
    /// # Errors
    ///
    /// `llm_provider_error` for transport or response-shape failures.
    pub fn list_models(&self) -> Result<Vec<String>> {
        let request = self.apply_standard_headers(HttpRequest::get(
            format!("{}/api/tags", self.config.base_url),
            self.config.timeout_seconds,
        ));
        let credential = self.credential();
        let response = self.transport.get_json(&request).map_err(|error| {
            provider_transport_error(self.provider_id(), credential.as_deref(), &error)
        })?;
        parse_ollama_model_list(&response, self.provider_id())
    }

    fn credential(&self) -> Option<String> {
        runtime_or_environment_key(self.runtime_api_key.as_deref(), &self.config.api_key_env)
    }

    fn apply_standard_headers(&self, request: HttpRequest) -> HttpRequest {
        match self.credential() {
            Some(credential) => {
                request.with_header("Authorization", format!("Bearer {credential}"))
            }
            None => request,
        }
    }

    fn request_for(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        stream: bool,
    ) -> Result<HttpRequest> {
        let mut body = JsonMap::new();
        body.insert("model".to_owned(), Value::String(self.config.model.clone()));
        body.insert(
            "messages".to_owned(),
            Value::Array(encode_messages(messages)?),
        );
        body.insert("stream".to_owned(), Value::Bool(stream));
        let mut options = JsonMap::new();
        options.insert("temperature".to_owned(), json!(self.config.temperature));
        options.insert("num_predict".to_owned(), json!(self.config.max_tokens));
        body.insert("options".to_owned(), Value::Object(options));
        add_tool_definitions(&mut body, tools, false);
        Ok(self.apply_standard_headers(HttpRequest::post(
            format!("{}/api/chat", self.config.base_url),
            Value::Object(body),
            self.config.timeout_seconds,
        )))
    }

    fn chat_impl(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> Result<ChatReply> {
        if !self.available() {
            return Err(unavailable_error(self.provider_id()));
        }
        let request = self.request_for(messages, tools, false)?;
        let credential = self.credential();
        let response = self.transport.post_json(&request).map_err(|error| {
            provider_transport_error(self.provider_id(), credential.as_deref(), &error)
        })?;
        parse_ollama_reply(&response, self.provider_id())
    }

    fn stream_impl(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        on_text: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> Result<ChatReply> {
        if !self.available() {
            return Err(unavailable_error(self.provider_id()));
        }
        if cancel() {
            return Err(cancelled_error());
        }
        let request = self.request_for(messages, tools, true)?;
        let credential = self.credential();
        let provider_id = self.provider_id().to_owned();
        let mut state = StreamState::default();
        let mut finished = false;
        let mut cancelled = false;
        let mut event_error: Option<IwError> = None;
        let outcome = {
            let mut on_line = |line: &str| {
                if finished || cancelled || event_error.is_some() {
                    return;
                }
                if cancel() {
                    cancelled = true;
                    return;
                }
                match consume_ollama_ndjson_line(
                    line,
                    &provider_id,
                    credential.as_deref(),
                    &mut state,
                    on_text,
                ) {
                    Ok(true) => finished = true,
                    Ok(false) => {}
                    Err(error) => event_error = Some(error),
                }
            };
            self.transport.post_stream(&request, &mut on_line, cancel)
        };
        if let Some(error) = event_error {
            return Err(error);
        }
        if cancelled {
            return Err(cancelled_error());
        }
        outcome.map_err(|error| {
            if error.code() == ErrorCode::LlmCancelled {
                cancelled_error()
            } else {
                provider_transport_error(&provider_id, credential.as_deref(), &error)
            }
        })?;
        state.finish(&provider_id, false)
    }
}

impl fmt::Debug for OllamaChat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OllamaChat")
            .field(
                "provider_id",
                &redact_sensitive(&self.config.provider_id, 64),
            )
            .field("model", &redact_sensitive(&self.config.model, 200))
            .field("has_base_url", &!self.config.base_url.is_empty())
            .field("timeout_seconds", &self.config.timeout_seconds)
            .field("max_tokens", &self.config.max_tokens)
            .finish()
    }
}

impl ChatProvider for OllamaChat {
    fn provider_id(&self) -> &str {
        &self.config.provider_id
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn available(&self) -> bool {
        !self.config.base_url.is_empty() && !self.config.model.is_empty()
    }

    fn chat(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> Result<ChatReply> {
        self.chat_impl(messages, tools)
    }

    fn chat_stream(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        on_text: &mut dyn FnMut(&str),
        cancel: &dyn Fn() -> bool,
    ) -> Result<ChatReply> {
        self.stream_impl(messages, tools, on_text, cancel)
    }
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
            .with_timeout_seconds(settings.timeout_seconds);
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
            .with_timeout_seconds(settings.timeout_seconds);
            let mut provider = OllamaChat::with_transport(config, transport)?;
            if let Some(api_key) = api_key {
                provider = provider.with_api_key(api_key);
            }
            Ok(Some(Arc::new(provider)))
        }
    }
}

// ----------------------------------------------------------------------
// Model discovery and connection probes (read-only, never persisted)
// ----------------------------------------------------------------------

/// Discover the models a provider serves, using the HTTP module's 20 s
/// discovery timeout and the production transport.
///
/// `provider` is the wire name `opencode_go`, `openai_compatible` or `ollama`.
/// The endpoint may be an unsaved draft; the credential is optional and only
/// enters the request header. Nothing is written to settings or disk.
///
/// # Errors
///
/// `llm_unavailable` for offline mode or a missing OpenAI-compatible endpoint,
/// `invalid_rag_settings` for an unknown provider or invalid draft field, and
/// `llm_provider_error` for transport/response failures.
pub fn discover_models(
    provider: &str,
    base_url: &str,
    api_key_env: &str,
    api_key: Option<&str>,
) -> Result<Vec<String>> {
    discover_models_with_transport(
        provider,
        base_url,
        api_key_env,
        api_key,
        MODEL_DISCOVERY_TIMEOUT_SECONDS,
        Arc::new(ReqwestTransport::new()?),
    )
}

/// [`discover_models`] with an explicit timeout and injected transport.
///
/// # Errors
///
/// The same stable errors as [`discover_models`].
pub fn discover_models_with_transport(
    provider: &str,
    base_url: &str,
    api_key_env: &str,
    api_key: Option<&str>,
    timeout_seconds: f64,
    transport: Arc<dyn HttpTransport>,
) -> Result<Vec<String>> {
    let kind = operation_provider(provider)?;
    validate_operation_timeout(timeout_seconds)?;
    match kind {
        ProviderKind::OpencodeGo | ProviderKind::OpenAiCompatible => {
            let config = ChatConfig::new(kind.as_str(), base_url, "")
                .with_api_key_env(api_key_env)
                .with_timeout_seconds(timeout_seconds);
            let mut chat = OpenAICompatibleChat::with_transport(config, transport)?;
            if let Some(api_key) = api_key {
                chat = chat.with_api_key(api_key);
            }
            chat.list_models()
        }
        ProviderKind::Ollama => {
            let endpoint = if base_url.trim().is_empty() {
                OLLAMA_BASE_URL.to_owned()
            } else {
                base_url.to_owned()
            };
            let config = ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, endpoint, "")
                .with_api_key_env(api_key_env)
                .with_timeout_seconds(timeout_seconds);
            let mut chat = OllamaChat::with_transport(config, transport)?;
            if let Some(api_key) = api_key {
                chat = chat.with_api_key(api_key);
            }
            chat.list_models()
        }
    }
}

/// Send one minimal chat request to a draft provider and return its reply.
///
/// This is the settings-page connection test: it exercises the same non-secret
/// path the Agent uses (authentication, entitlement, routing) without changing
/// persisted settings or credentials. Uses the HTTP module's 45 s probe
/// timeout. The reply may be empty, which is still a successful probe.
///
/// # Errors
///
/// `llm_unavailable` for offline mode or an unconfigured provider,
/// `invalid_rag_settings` for an unknown provider or a missing/invalid draft
/// field, and `llm_provider_error` for scrubbed transport/response failures.
pub fn probe_chat(
    provider: &str,
    model: &str,
    base_url: &str,
    api_key_env: &str,
    api_key: Option<&str>,
) -> Result<ChatProbe> {
    probe_chat_with_transport(
        provider,
        model,
        base_url,
        api_key_env,
        api_key,
        CONNECTION_PROBE_TIMEOUT_SECONDS,
        Arc::new(ReqwestTransport::new()?),
    )
}

/// [`probe_chat`] with an explicit timeout and injected transport.
///
/// # Errors
///
/// The same stable errors as [`probe_chat`].
pub fn probe_chat_with_transport(
    provider: &str,
    model: &str,
    base_url: &str,
    api_key_env: &str,
    api_key: Option<&str>,
    timeout_seconds: f64,
    transport: Arc<dyn HttpTransport>,
) -> Result<ChatProbe> {
    let kind = operation_provider(provider)?;
    validate_operation_timeout(timeout_seconds)?;
    let model = model.trim();
    if model.is_empty() {
        return Err(invalid_rag_settings(
            "model is required for a connection test",
        ));
    }
    let messages = vec![probe_message()];
    let reply = match kind {
        ProviderKind::OpencodeGo | ProviderKind::OpenAiCompatible => {
            let config = ChatConfig::new(kind.as_str(), base_url, model)
                .with_api_key_env(api_key_env)
                .with_temperature(DEFAULT_CHAT_TEMPERATURE)
                .with_max_tokens(PROBE_MAX_TOKENS)
                .with_timeout_seconds(timeout_seconds);
            let mut chat = OpenAICompatibleChat::with_transport(config, transport)?;
            if let Some(api_key) = api_key {
                chat = chat.with_api_key(api_key);
            }
            chat.chat(&messages, None)?
        }
        ProviderKind::Ollama => {
            let endpoint = if base_url.trim().is_empty() {
                OLLAMA_BASE_URL.to_owned()
            } else {
                base_url.to_owned()
            };
            let config = ChatConfig::new(OLLAMA_CHAT_PROVIDER_ID, endpoint, model)
                .with_api_key_env(api_key_env)
                .with_temperature(DEFAULT_CHAT_TEMPERATURE)
                .with_max_tokens(PROBE_MAX_TOKENS)
                .with_timeout_seconds(timeout_seconds);
            let mut chat = OllamaChat::with_transport(config, transport)?;
            if let Some(api_key) = api_key {
                chat = chat.with_api_key(api_key);
            }
            chat.chat(&messages, None)?
        }
    };
    let reply = reply.text.as_deref().unwrap_or_default();
    Ok(ChatProbe {
        provider: kind.as_str().to_owned(),
        model: model.to_owned(),
        reply: truncate_chars(reply, MAX_PROBE_REPLY_CHARS).to_owned(),
    })
}

// ----------------------------------------------------------------------
// Request encoding
// ----------------------------------------------------------------------

/// Encode the caller's messages as the provider's `messages` array.
fn encode_messages(messages: &[JsonMap]) -> Result<Vec<Value>> {
    messages.iter().map(encode_message).collect()
}

fn encode_message(message: &JsonMap) -> Result<Value> {
    let role = match message.get("role") {
        Some(Value::String(role))
            if matches!(role.as_str(), "system" | "user" | "assistant" | "tool") =>
        {
            role.clone()
        }
        _ => return Err(chat_error("chat message has an invalid role")),
    };
    let mut payload = JsonMap::new();
    payload.insert("role".to_owned(), Value::String(role));
    if let Some(content) = message.get("content") {
        match content {
            Value::Null => {}
            Value::String(text) => {
                if char_count_exceeds(text, MAX_CHAT_MESSAGE_CHARS) {
                    return Err(chat_error("chat message is too long"));
                }
                payload.insert("content".to_owned(), Value::String(text.clone()));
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

// ----------------------------------------------------------------------
// Buffered reply parsing
// ----------------------------------------------------------------------

fn parse_openai_reply(response: &JsonMap, provider: &str) -> Result<ChatReply> {
    let choices = response
        .get("choices")
        .and_then(Value::as_array)
        .filter(|choices| !choices.is_empty())
        .ok_or_else(|| provider_error(provider, "chat endpoint returned no choices"))?;
    let message = choices
        .first()
        .and_then(|choice| choice.get("message"))
        .and_then(Value::as_object)
        .ok_or_else(|| provider_error(provider, "chat endpoint returned an invalid message"))?;
    Ok(ChatReply {
        text: parse_reply_text(message.get("content"), provider)?,
        tool_calls: parse_tool_calls(message.get("tool_calls"), provider, true)?,
    })
}

fn parse_ollama_reply(response: &JsonMap, provider: &str) -> Result<ChatReply> {
    let message = response
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(|| provider_error(provider, "Ollama chat returned an invalid message"))?;
    Ok(ChatReply {
        text: parse_reply_text(message.get("content"), provider)?,
        tool_calls: parse_tool_calls(message.get("tool_calls"), provider, false)?,
    })
}

/// Missing/null content is `None`; any present content that is not text is an
/// explicit error (never silently stringified). A text reply is bounded and
/// trimmed, but an empty result stays `Some("")`.
fn parse_reply_text(raw: Option<&Value>, provider: &str) -> Result<Option<String>> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(
            truncate_chars(text, MAX_CHAT_REPLY_CHARS).trim().to_owned(),
        )),
        Some(_) => Err(provider_error(
            provider,
            format!("{} returned non-text content", chat_label(provider)),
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
    let items = raw
        .as_array()
        .ok_or_else(|| provider_error(provider, "chat endpoint returned malformed tool calls"))?;
    ensure_tool_call_budget(items.len(), provider)?;
    let mut calls = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let entry = item.as_object().ok_or_else(|| {
            provider_error(provider, "chat endpoint returned a malformed tool call")
        })?;
        let function = entry
            .get("function")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                provider_error(provider, "chat endpoint returned a malformed tool call")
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
        _ => Err(provider_error(provider, "tool call has no name")),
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
        _ if require_id => Err(provider_error(provider, "tool call has no id")),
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
        Some(_) => Err(provider_error(provider, "tool arguments must be an object")),
    }
}

fn parse_tool_arguments_text(text: &str, provider: &str) -> Result<JsonMap> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(JsonMap::new());
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(provider_error(provider, "tool arguments must be an object")),
        Err(_) => Err(provider_error(
            provider,
            "chat endpoint returned invalid tool arguments",
        )),
    }
}

fn ensure_tool_call_budget(count: usize, provider: &str) -> Result<()> {
    if count > MAX_CHAT_TOOL_CALLS {
        return Err(provider_error(
            provider,
            "chat endpoint requested too many tool calls",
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
// Streaming
// ----------------------------------------------------------------------

/// Incremental reply text with the same hard character cap as the buffered
/// reply, plus the accumulated tool-call fragments keyed by wire `index`.
#[derive(Default)]
struct StreamState {
    text: String,
    text_chars: usize,
    calls: BTreeMap<usize, CallParts>,
}

#[derive(Default)]
struct CallParts {
    id: String,
    name: String,
    arguments: String,
}

impl StreamState {
    /// Append one content fragment and forward the accepted piece exactly once.
    fn add_text(
        &mut self,
        raw: Option<&Value>,
        provider: &str,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<()> {
        let Some(raw) = raw.filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let Value::String(text) = raw else {
            return Err(provider_error(
                provider,
                format!("{} returned non-text content", chat_label(provider)),
            ));
        };
        if text.is_empty() {
            return Ok(());
        }
        let remaining = MAX_CHAT_REPLY_CHARS.saturating_sub(self.text_chars);
        if remaining == 0 {
            return Ok(());
        }
        let piece = truncate_chars(text, remaining);
        self.text.push_str(piece);
        self.text_chars += piece.chars().count();
        on_text(piece);
        Ok(())
    }

    /// Accumulate one `tool_calls` fragment array by `index`.
    fn add_tool_fragments(&mut self, raw: Option<&Value>, provider: &str) -> Result<()> {
        let Some(raw) = raw.filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let items = raw.as_array().ok_or_else(|| {
            provider_error(provider, "chat endpoint returned malformed tool calls")
        })?;
        for (position, item) in items.iter().enumerate() {
            let entry = item.as_object().ok_or_else(|| {
                provider_error(provider, "chat endpoint returned a malformed tool call")
            })?;
            let index = stream_call_index(entry.get("index"), position, provider)?;
            let parts = self.calls.entry(index).or_default();
            if let Some(Value::String(id)) = entry.get("id") {
                parts.id.push_str(id);
            }
            let Some(function) = entry.get("function") else {
                continue;
            };
            if function.is_null() {
                continue;
            }
            let function = function.as_object().ok_or_else(|| {
                provider_error(provider, "chat endpoint returned a malformed tool call")
            })?;
            if let Some(Value::String(name)) = function.get("name") {
                parts.name.push_str(name);
            }
            match function.get("arguments") {
                None | Some(Value::Null) => {}
                Some(Value::String(fragment)) => parts.arguments.push_str(fragment),
                Some(Value::Object(map)) => {
                    parts.arguments = Value::Object(map.clone()).to_string();
                }
                Some(_) => {
                    return Err(provider_error(provider, "tool arguments must be an object"))
                }
            }
        }
        Ok(())
    }

    /// Finish the stream into the frozen reply shape.
    fn finish(self, provider: &str, require_id: bool) -> Result<ChatReply> {
        let Self {
            text,
            calls,
            text_chars: _,
        } = self;
        let reply_text = if text.is_empty() {
            None
        } else {
            Some(text.trim().to_owned())
        };
        let tool_calls = finish_stream_calls(calls, provider, require_id)?;
        Ok(ChatReply {
            text: reply_text,
            tool_calls,
        })
    }
}

fn stream_call_index(raw: Option<&Value>, position: usize, provider: &str) -> Result<usize> {
    let index = match raw {
        None => Some(position),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| usize::try_from(value).ok()),
        Some(_) => None,
    }
    .ok_or_else(|| provider_error(provider, "chat endpoint returned a malformed tool call"))?;
    if index >= MAX_CHAT_TOOL_CALLS {
        return Err(provider_error(
            provider,
            "chat endpoint requested too many tool calls",
        ));
    }
    Ok(index)
}

fn finish_stream_calls(
    calls: BTreeMap<usize, CallParts>,
    provider: &str,
    require_id: bool,
) -> Result<Vec<ToolCall>> {
    ensure_tool_call_budget(calls.len(), provider)?;
    let mut result = Vec::with_capacity(calls.len());
    for (index, parts) in calls {
        let name = parts.name.trim();
        if name.is_empty() {
            return Err(provider_error(provider, "tool call has no name"));
        }
        let id = if parts.id.trim().is_empty() {
            if require_id {
                return Err(provider_error(provider, "tool call has no id"));
            }
            format!("call_{index}")
        } else {
            parts.id.trim().to_owned()
        };
        let arguments = parse_tool_arguments_text(&parts.arguments, provider)?;
        result.push(ToolCall {
            id,
            name: name.to_owned(),
            arguments,
        });
    }
    Ok(result)
}

/// Consume one SSE line; `true` means the `[DONE]` marker ended the stream.
fn consume_openai_sse_line(
    line: &str,
    provider: &str,
    state: &mut StreamState,
    on_text: &mut dyn FnMut(&str),
) -> Result<bool> {
    let stripped = line.trim();
    if stripped.is_empty() || stripped.starts_with(':') {
        return Ok(false);
    }
    let Some(data) = stripped.strip_prefix("data:") else {
        return Ok(false);
    };
    let data = data.trim();
    if data.is_empty() {
        return Ok(false);
    }
    if data == "[DONE]" {
        return Ok(true);
    }
    let chunk: Value = serde_json::from_str(data)
        .map_err(|_| provider_error(provider, "chat endpoint returned invalid JSON stream"))?;
    let Value::Object(chunk) = chunk else {
        return Err(provider_error(
            provider,
            "chat endpoint returned unexpected stream data",
        ));
    };
    let Some(Value::Array(choices)) = chunk.get("choices") else {
        return Ok(false);
    };
    let Some(Value::Object(first)) = choices.first() else {
        return Ok(false);
    };
    let Some(Value::Object(delta)) = first.get("delta") else {
        return Ok(false);
    };
    state.add_text(delta.get("content"), provider, on_text)?;
    state.add_tool_fragments(delta.get("tool_calls"), provider)?;
    Ok(false)
}

/// Consume one Ollama NDJSON line; `true` means `done` ended the stream.
fn consume_ollama_ndjson_line(
    line: &str,
    provider: &str,
    credential: Option<&str>,
    state: &mut StreamState,
    on_text: &mut dyn FnMut(&str),
) -> Result<bool> {
    let stripped = line.trim();
    if stripped.is_empty() {
        return Ok(false);
    }
    let chunk: Value = serde_json::from_str(stripped)
        .map_err(|_| provider_error(provider, "Ollama chat returned invalid JSON stream"))?;
    let Value::Object(chunk) = chunk else {
        return Err(provider_error(
            provider,
            "Ollama chat returned unexpected stream data",
        ));
    };
    if let Some(Value::String(error)) = chunk.get("error") {
        let error = error.trim();
        if !error.is_empty() {
            let message = scrub_stream_error(error, credential);
            return Err(provider_error(
                provider,
                format!("Ollama chat stream reported an error: {message}"),
            ));
        }
    }
    if let Some(Value::Object(message)) = chunk.get("message") {
        state.add_text(message.get("content"), provider, on_text)?;
        state.add_tool_fragments(message.get("tool_calls"), provider)?;
    }
    Ok(matches!(chunk.get("done"), Some(Value::Bool(true))))
}

fn scrub_stream_error(raw: &str, credential: Option<&str>) -> String {
    let message = scrub_external_text(raw, credential);
    if message.is_empty() {
        "upstream error".to_owned()
    } else {
        message
    }
}

// ----------------------------------------------------------------------
// Model-list parsing
// ----------------------------------------------------------------------

fn parse_openai_model_list(response: &JsonMap, provider: &str) -> Result<Vec<String>> {
    let data = response
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| provider_error(provider, "model endpoint returned an invalid model list"))?;
    Ok(clean_discovered_models(data.iter().filter_map(|item| {
        item.as_object()
            .and_then(|entry| entry.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    })))
}

fn parse_ollama_model_list(response: &JsonMap, provider: &str) -> Result<Vec<String>> {
    let data = response
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| provider_error(provider, "Ollama returned an invalid model list"))?;
    Ok(clean_discovered_models(data.iter().filter_map(|item| {
        let entry = item.as_object()?;
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .or_else(|| entry.get("model").and_then(Value::as_str));
        name.map(str::to_owned)
    })))
}

/// Trim, sort, de-duplicate and cap the discovered model ids.
fn clean_discovered_models(values: impl Iterator<Item = String>) -> Vec<String> {
    let mut models: Vec<String> = values
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .collect();
    models.sort();
    models.dedup();
    models.truncate(MAX_DISCOVERED_MODELS);
    models
}

// ----------------------------------------------------------------------
// Shared helpers
// ----------------------------------------------------------------------

/// Resolve a credential with the Python precedence: explicit runtime key first,
/// then the named environment variable. The value is never stored.
fn runtime_or_environment_key(runtime: Option<&str>, api_key_env: &str) -> Option<String> {
    if let Some(runtime) = runtime.filter(|value| !value.trim().is_empty()) {
        return Some(runtime.trim().to_owned());
    }
    let name = api_key_env.trim();
    if name.is_empty() {
        return None;
    }
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn operation_provider(provider: &str) -> Result<ProviderKind> {
    let cleaned = provider.trim().to_ascii_lowercase();
    if cleaned == "none" {
        return Err(IwError::new(
            ErrorCode::LlmUnavailable,
            "offline mode has no model provider",
        ));
    }
    ProviderKind::from_wire(&cleaned).ok_or_else(|| {
        IwError::new(ErrorCode::InvalidRagSettings, "unknown chat provider")
            .with_detail("provider", redact_sensitive(&cleaned, 64))
    })
}

fn validate_operation_timeout(timeout_seconds: f64) -> Result<()> {
    if !timeout_seconds.is_finite() || timeout_seconds <= 0.0 {
        return Err(invalid_rag_settings("timeout_seconds must be positive"));
    }
    Ok(())
}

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

fn probe_message() -> JsonMap {
    let mut message = JsonMap::new();
    message.insert("role".to_owned(), Value::String("user".to_owned()));
    message.insert(
        "content".to_owned(),
        Value::String(PROBE_MESSAGE.to_owned()),
    );
    message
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
        wrapped = wrapped.with_detail("status", status);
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

/// Stable `ses_<32 lowercase hex>` session id for one provider instance.
fn new_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let seed = format!("{}:{nanos}:{counter}", std::process::id());
    // BLAKE2b is already a workspace dependency; the digest is stable for a
    // given seed but the seed mixes process id, time and a counter so two
    // providers in one process do not share a routing session.
    let digest = Blake2b128::digest(seed.as_bytes());
    let mut session = String::with_capacity(OPENCODE_SESSION_PREFIX.len() + 32);
    session.push_str(OPENCODE_SESSION_PREFIX);
    for byte in digest {
        session.push(HEX_DIGITS[usize::from(byte >> 4)] as char);
        session.push(HEX_DIGITS[usize::from(byte & 0x0f)] as char);
    }
    session
}

/// BLAKE2b with a fixed 16-byte output, used only for session ids.
type Blake2b128 = Blake2b<U16>;

/// Whether an endpoint belongs to OpenCode's Console gateway.
fn is_opencode_endpoint(base_url: &str) -> bool {
    endpoint_host(base_url)
        .is_some_and(|host| host == "opencode.ai" || host.ends_with(".opencode.ai"))
}

/// Extract the lower-case host of an http(s) URL without extra dependencies.
fn endpoint_host(base_url: &str) -> Option<String> {
    let trimmed = base_url.trim();
    let (_scheme, rest) = trimmed.split_once("://")?;
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .filter(|authority| !authority.is_empty())?;
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_userinfo, host)| host);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split_once(']').map_or(rest, |(host, _port)| host)
    } else {
        match host_port.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
                host
            }
            _ => host_port,
        }
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_legal_stable_and_unique() {
        let first = new_session_id();
        let second = new_session_id();
        assert!(first.starts_with(OPENCODE_SESSION_PREFIX));
        assert_eq!(first.len(), OPENCODE_SESSION_PREFIX.len() + 32);
        assert!(first[OPENCODE_SESSION_PREFIX.len()..]
            .chars()
            .all(|character| character.is_ascii_hexdigit() && !character.is_ascii_uppercase()));
        assert_ne!(first, second);
    }

    #[test]
    fn opencode_endpoints_match_the_exact_host_and_subdomains_only() {
        for url in [
            "https://opencode.ai/inference/go/openai/v1",
            "https://opencode.ai:443/inference",
            "https://api.opencode.ai/v1",
            "https://user:pass@sub.opencode.ai/v1",
            "HTTPS://OPENCODE.AI/inference",
        ] {
            assert!(is_opencode_endpoint(url), "{url}");
        }
        for url in [
            "https://notopencode.ai/v1",
            "https://opencode.ai.evil.test/v1",
            "http://127.0.0.1:11434",
            "not-a-url",
            "",
        ] {
            assert!(!is_opencode_endpoint(url), "{url}");
        }
    }

    #[test]
    fn endpoint_host_strips_userinfo_port_and_brackets() {
        assert_eq!(
            endpoint_host("https://user:pass@models.example:8443/v1?x=1").as_deref(),
            Some("models.example")
        );
        assert_eq!(
            endpoint_host("http://[::1]:11434/api").as_deref(),
            Some("::1")
        );
        assert_eq!(
            endpoint_host("http://127.0.0.1").as_deref(),
            Some("127.0.0.1")
        );
    }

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
    fn openai_reply_parser_distinguishes_null_and_empty_text() {
        for (content, expected) in [
            (Value::String(String::new()), Some(String::new())),
            (Value::String(" pong ".to_owned()), Some("pong".to_owned())),
            (Value::Null, None),
        ] {
            let response = match json!({"choices": [{"message": {"content": content}}]}) {
                Value::Object(map) => map,
                _ => panic!("a JSON object"),
            };
            let reply = parse_openai_reply(&response, OPENAI_COMPATIBLE_CHAT_PROVIDER_ID)
                .expect("a valid OpenAI reply");
            assert_eq!(reply.text, expected);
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
