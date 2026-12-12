use std::sync::Arc;

use inflow_domain::error::{ErrorCode, IwError, Result};
use inflow_domain::limits::MAX_DISCOVERED_MODELS;
use inflow_domain::models::JsonMap;
use inflow_domain::redact_sensitive;
use serde_json::Value;

use crate::contracts::ChatProvider;
use crate::http::{
    HttpTransport, ReqwestTransport, CONNECTION_PROBE_TIMEOUT_SECONDS,
    MODEL_DISCOVERY_TIMEOUT_SECONDS,
};
use crate::settings::{ProviderKind, ReasoningEffort, OLLAMA_BASE_URL};

use super::{
    invalid_rag_settings, provider_error, truncate_chars, ChatConfig, ChatProbe, OllamaChat,
    OpenAICompatibleChat, DEFAULT_CHAT_TEMPERATURE, MAX_PROBE_REPLY_CHARS, OLLAMA_CHAT_PROVIDER_ID,
    PROBE_MAX_TOKENS, PROBE_MESSAGE,
};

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
/// timeout. `reasoning_effort` is the draft level and reaches the request
/// exactly like a live chat; `auto` keeps the probe body unchanged. The reply
/// may be empty, which is still a successful probe.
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
    reasoning_effort: ReasoningEffort,
) -> Result<ChatProbe> {
    probe_chat_with_transport(
        provider,
        model,
        base_url,
        api_key_env,
        api_key,
        reasoning_effort,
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
    reasoning_effort: ReasoningEffort,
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
                .with_timeout_seconds(timeout_seconds)
                .with_reasoning_effort(reasoning_effort);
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
                .with_timeout_seconds(timeout_seconds)
                .with_reasoning_effort(reasoning_effort);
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

/// Resolve a credential with the Python precedence: explicit runtime key first,
/// then the named environment variable. The value is never stored.
pub(super) fn runtime_or_environment_key(
    runtime: Option<&str>,
    api_key_env: &str,
) -> Option<String> {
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

fn probe_message() -> JsonMap {
    let mut message = JsonMap::new();
    message.insert("role".to_owned(), Value::String("user".to_owned()));
    message.insert(
        "content".to_owned(),
        Value::String(PROBE_MESSAGE.to_owned()),
    );
    message
}

// ----------------------------------------------------------------------
// Model-list parsing
// ----------------------------------------------------------------------

pub(super) fn parse_openai_model_list(response: &JsonMap, provider: &str) -> Result<Vec<String>> {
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

pub(super) fn parse_ollama_model_list(response: &JsonMap, provider: &str) -> Result<Vec<String>> {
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
