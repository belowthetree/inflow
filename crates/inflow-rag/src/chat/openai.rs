use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use blake2::digest::consts::U16;
use blake2::{Blake2b, Digest};

use inflow_domain::error::{ErrorCode, IwError, Result};
use inflow_domain::models::JsonMap;
use inflow_domain::redact_sensitive;
use serde_json::{json, Value};

use crate::contracts::{ChatProvider, ChatReply};
use crate::http::{HttpRequest, HttpTransport, ReqwestTransport};

use super::discover::{parse_openai_model_list, runtime_or_environment_key};
use super::stream::{consume_openai_sse_line, StreamState};
use super::{
    add_reasoning_field, add_tool_definitions, cancelled_error, encode_messages_openai,
    parse_reply_text, parse_tool_calls, provider_detail, provider_error,
    provider_error_with_reason, provider_transport_error, unavailable_error, ChatConfig,
    OPENCODE_GO_CHAT_PROVIDER_ID, OPENCODE_SESSION_HEADER, OPENCODE_SESSION_PREFIX,
};

/// Hex alphabet used by session ids.
const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

/// Minimum completion budget for a mandatory structured tool submission.
/// Smaller budgets can truncate the JSON arguments, especially with reasoning.
const MIN_REQUIRED_TOOL_MAX_TOKENS: u32 = 4096;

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
    /// [`MAX_DISCOVERED_MODELS`](crate::MAX_DISCOVERED_MODELS). An endpoint that returns no models produces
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
        required_tool: Option<&str>,
    ) -> Result<HttpRequest> {
        if self.config.base_url.is_empty() {
            return Err(unavailable_error(self.provider_id()));
        }
        let mut body = JsonMap::new();
        body.insert("model".to_owned(), Value::String(self.config.model.clone()));
        body.insert(
            "messages".to_owned(),
            Value::Array(encode_messages_openai(messages)?),
        );
        body.insert("temperature".to_owned(), json!(self.config.temperature));
        let max_tokens = if required_tool.is_some() {
            self.config.max_tokens.max(MIN_REQUIRED_TOOL_MAX_TOKENS)
        } else {
            self.config.max_tokens
        };
        body.insert("max_tokens".to_owned(), json!(max_tokens));
        add_reasoning_field(&mut body, "reasoning_effort", self.config.reasoning_effort);
        if stream {
            body.insert("stream".to_owned(), Value::Bool(true));
        }
        add_tool_definitions(&mut body, tools, true);
        if let Some(name) = required_tool {
            body.insert(
                "tool_choice".to_owned(),
                json!({"type": "function", "function": {"name": name}}),
            );
        }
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

    fn chat_request(
        &self,
        messages: &[JsonMap],
        tools: Option<&[JsonMap]>,
        required_tool: Option<&str>,
    ) -> Result<ChatReply> {
        if !self.available() {
            return Err(unavailable_error(self.provider_id()));
        }
        let request = self.request_for(messages, tools, false, required_tool)?;
        let credential = self.credential();
        let response = self.transport.post_json(&request).map_err(|error| {
            provider_transport_error(self.provider_id(), credential.as_deref(), &error)
        })?;
        parse_openai_reply(&response, self.provider_id())
    }

    fn chat_impl(&self, messages: &[JsonMap], tools: Option<&[JsonMap]>) -> Result<ChatReply> {
        self.chat_request(messages, tools, None)
    }

    fn chat_required_tool_impl(&self, messages: &[JsonMap], tool: &JsonMap) -> Result<ChatReply> {
        let name = required_tool_name(tool, self.provider_id())?;
        self.chat_request(messages, Some(std::slice::from_ref(tool)), Some(name))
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
        let request = self.request_for(messages, tools, true, None)?;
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

    fn supports_vision(&self) -> bool {
        self.config.vision_enabled()
    }

    fn is_remote(&self) -> bool {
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

    fn chat_with_required_tool(&self, messages: &[JsonMap], tool: &JsonMap) -> Result<ChatReply> {
        self.chat_required_tool_impl(messages, tool)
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

fn parse_openai_reply(response: &JsonMap, provider: &str) -> Result<ChatReply> {
    let choices = response
        .get("choices")
        .and_then(Value::as_array)
        .filter(|choices| !choices.is_empty())
        .ok_or_else(|| {
            provider_error_with_reason(
                provider,
                "chat endpoint returned no choices",
                "invalid_response",
            )
        })?;
    let message = choices
        .first()
        .and_then(|choice| choice.get("message"))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            provider_error_with_reason(
                provider,
                "chat endpoint returned an invalid message",
                "invalid_response",
            )
        })?;
    Ok(ChatReply {
        text: parse_reply_text(message.get("content"), provider)?,
        tool_calls: parse_tool_calls(message.get("tool_calls"), provider, true)?,
    })
}

/// Read the sole function name for an explicit OpenAI tool-choice request.
fn required_tool_name<'a>(tool: &'a JsonMap, provider: &str) -> Result<&'a str> {
    tool.get("function")
        .and_then(Value::as_object)
        .and_then(|function| function.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| provider_error(provider, "required tool has no function name"))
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
    use super::{endpoint_host, is_opencode_endpoint, new_session_id, parse_openai_reply};
    use crate::chat::{OPENAI_COMPATIBLE_CHAT_PROVIDER_ID, OPENCODE_SESSION_PREFIX};
    use serde_json::{json, Value};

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
}
