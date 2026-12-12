use std::fmt;
use std::sync::Arc;

use inflow_domain::error::{ErrorCode, IwError, Result};
use inflow_domain::models::JsonMap;
use inflow_domain::redact_sensitive;
use serde_json::{json, Value};

use crate::contracts::{ChatProvider, ChatReply};
use crate::http::{HttpRequest, HttpTransport, ReqwestTransport};
use crate::settings::OLLAMA_BASE_URL;

use super::discover::{parse_ollama_model_list, runtime_or_environment_key};
use super::stream::{consume_ollama_ndjson_line, StreamState};
use super::{
    add_reasoning_field, add_tool_definitions, cancelled_error, encode_messages_ollama,
    is_loopback_http_url, parse_reply_text, parse_tool_calls, provider_error,
    provider_transport_error, unavailable_error, ChatConfig,
};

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
    /// [`MAX_DISCOVERED_MODELS`](crate::MAX_DISCOVERED_MODELS). An empty list is a valid result.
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
            Value::Array(encode_messages_ollama(messages)?),
        );
        body.insert("stream".to_owned(), Value::Bool(stream));
        let mut options = JsonMap::new();
        options.insert("temperature".to_owned(), json!(self.config.temperature));
        options.insert("num_predict".to_owned(), json!(self.config.max_tokens));
        body.insert("options".to_owned(), Value::Object(options));
        add_reasoning_field(&mut body, "think", self.config.reasoning_effort);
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

    fn supports_vision(&self) -> bool {
        self.config.vision_enabled()
    }

    fn is_remote(&self) -> bool {
        !is_loopback_http_url(self.config.base_url())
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
