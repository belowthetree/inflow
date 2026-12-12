//! Preset endpoints, labels, limits and defaults of the model-provider catalog.

use inflow_domain::limits;

use crate::embeddings::LOCAL_HASHING_MODEL;

use super::types::{LlmProvider, ProviderKind, ReasoningEffort};

/// Maximum number of saved model providers.
pub const MAX_PROVIDERS: usize = 32;

/// Maximum number of enabled models per provider (after de-duplication).
pub const MAX_ENABLED_MODELS: usize = 64;

/// Maximum provider display-name length in characters.
pub const MAX_PROVIDER_LABEL_CHARS: usize = 64;

/// Maximum stored base URL length in characters.
pub const MAX_PROVIDER_URL_CHARS: usize = 2048;

/// Maximum `api_key_env` name length in characters.
pub const MAX_ENVIRONMENT_NAME_CHARS: usize = 128;

/// OpenCode Go gateway base URL (Go subscription; the pay-as-you-go gateway is
/// a different endpoint and returns HTTP 402 for Go-only keys).
pub const OPENCODE_GO_BASE_URL: &str = "https://opencode.ai/inference/go/openai/v1";

/// Environment variable that usually holds an OpenCode Go key.
pub const OPENCODE_GO_API_KEY_ENV: &str = "OPENCODE_API_KEY";

/// Default OpenCode Go model.
pub const OPENCODE_GO_MODEL: &str = "deepseek-v4.1-flash";

/// Default local Ollama base URL.
pub const OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434";

/// Default display name of the OpenCode Go preset.
pub const OPENCODE_GO_LABEL: &str = "OpenCode Go";

/// Default display name of the OpenAI-compatible preset.
pub const OPENAI_COMPATIBLE_LABEL: &str = "OpenAI 兼容";

/// Default display name of the Ollama preset.
pub const OLLAMA_LABEL: &str = "Ollama";

/// Default embedding request timeout, matching the Python settings dataclass.
pub(super) const DEFAULT_EMBEDDING_TIMEOUT_SECONDS: f64 = 30.0;

/// Default chat sampling temperature, matching the Python settings dataclass.
pub(super) const DEFAULT_PROVIDER_TEMPERATURE: f64 = 0.0;

/// Default chat token budget, matching the Python settings dataclass.
pub(super) const DEFAULT_PROVIDER_MAX_TOKENS: u32 = 1024;

/// Default chat request timeout, matching the Python settings dataclass.
pub(super) const DEFAULT_PROVIDER_TIMEOUT_SECONDS: f64 = 60.0;

/// Model used when an Ollama embedding provider is selected by a merge patch.
const DEFAULT_OLLAMA_EMBEDDING_MODEL: &str = "bge-m3";

/// Default embedding model when a merge patch switches provider.
pub(super) fn default_embedding_model(provider: &str) -> &'static str {
    match provider {
        "local_hashing" => LOCAL_HASHING_MODEL,
        "builtin_onnx" => crate::builtin::catalog::DEFAULT_MODEL_ID,
        "ollama" => DEFAULT_OLLAMA_EMBEDDING_MODEL,
        _ => "",
    }
}

/// Default embedding dimensions when a merge patch switches provider.
pub(super) fn default_embedding_dimensions(provider: &str) -> u32 {
    match provider {
        "local_hashing" => limits::LOCAL_HASHING_DIMENSIONS,
        "builtin_onnx" => crate::builtin::catalog::default_model().dimensions,
        "openai_compatible" => 1536,
        "ollama" => 1024,
        _ => limits::LOCAL_HASHING_DIMENSIONS,
    }
}

// ---------------------------------------------------------------------------
// Building blocks
// ---------------------------------------------------------------------------

/// Raw provider defaults before validation (preset endpoints/models/env names).
pub(super) fn provider_defaults(id: String, kind: ProviderKind) -> LlmProvider {
    let (model, base_url, api_key_env) = match kind {
        ProviderKind::OpencodeGo => (
            OPENCODE_GO_MODEL,
            OPENCODE_GO_BASE_URL,
            OPENCODE_GO_API_KEY_ENV,
        ),
        ProviderKind::Ollama => ("", OLLAMA_BASE_URL, ""),
        ProviderKind::OpenAiCompatible => ("", "", ""),
    };
    LlmProvider {
        id,
        label: String::new(),
        kind,
        model: model.to_owned(),
        enabled_models: Vec::new(),
        base_url: base_url.to_owned(),
        api_key_env: api_key_env.to_owned(),
        temperature: DEFAULT_PROVIDER_TEMPERATURE,
        max_tokens: DEFAULT_PROVIDER_MAX_TOKENS,
        timeout_seconds: DEFAULT_PROVIDER_TIMEOUT_SECONDS,
        reasoning_effort: ReasoningEffort::Auto,
        vision_enabled: true,
    }
}

/// The default display name for a provider kind.
#[must_use]
pub(super) fn default_provider_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpencodeGo => OPENCODE_GO_LABEL,
        ProviderKind::OpenAiCompatible => OPENAI_COMPATIBLE_LABEL,
        ProviderKind::Ollama => OLLAMA_LABEL,
    }
}
