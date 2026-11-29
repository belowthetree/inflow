//! `rag_settings` version 2: validation, persistence, migration, merge and
//! provider state.
//!
//! Settings live in `app_metadata.rag_settings` (no schema change) and are
//! data-only: loading never performs network access and never executes
//! anything. The persisted document is version 2:
//!
//! ```json
//! {
//!   "version": 2,
//!   "embedding": {"provider": "local_hashing", "model": "hashing-v2", ...},
//!   "providers": [{"id": "go", "kind": "opencode_go", ...}],
//!   "active_provider": "go",
//!   "llm": {"provider": "opencode_go", "model": "...", ...},
//!   "fts_candidate_limit": 60, "vector_candidate_limit": 60,
//!   "context_max_chars": 6000, "rrf_k": 60,
//!   "max_context_chunks_per_item": 2
//! }
//! ```
//!
//! The frozen contract is the Python `src/infoworld/rag/settings.py` module: the
//! same fields, defaults, validation rules and JSON shape. Three properties are
//! security-relevant:
//!
//! * **Secrets never enter settings.** [`LlmProvider::api_key_env`] stores the
//!   *name* of an environment variable, never a credential. There is no
//!   `api_key` field anywhere; a payload or patch that tries to smuggle one is
//!   rejected instead of silently ignored, so a caller can never believe a
//!   secret was saved. Real keys live in the separate, ACL-restricted
//!   `secrets.json` store (`iw_storage::secrets::SecretFile`) under
//!   `llm_api_key:<provider_id>`; this module never touches that file.
//! * **The `llm` mirror is derived.** [`RagSettings::to_dict`] writes a copy of
//!   the active provider as the legacy `llm` object for old readers. On read,
//!   `providers` always wins and `llm` only serves as the version-1 migration
//!   source, so a forged mirror cannot override the provider list.
//! * **Errors stay log-safe.** Messages and details never echo a credential or
//!   an absolute path; rejected values are named by field, not by content.
//!
//! A missing key, a corrupt document, an unsupported version or any validation
//! failure falls back to [`RagSettings::default`] (offline, local hashing). A
//! genuine database failure is returned as-is instead of being hidden by that
//! fallback.

use std::collections::BTreeSet;
use std::fmt;

use iw_domain::limits;
use iw_domain::models::JsonMap;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::Db;
use serde_json::{json, Value};

use crate::embeddings::LOCAL_HASHING_MODEL;
use crate::hybrid::{
    DEFAULT_CONTEXT_MAX_CHARS, DEFAULT_FTS_CANDIDATE_LIMIT, DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM,
    DEFAULT_RRF_K, DEFAULT_VECTOR_CANDIDATE_LIMIT,
};

/// `app_metadata` key holding the serialized [`RagSettings`].
pub const RAG_SETTINGS_KEY: &str = "rag_settings";

/// Version written by [`save_rag_settings`] and accepted by [`load_rag_settings`].
pub const RAG_SETTINGS_VERSION: u32 = 2;

/// Only version-1 documents are migrated; any other version is unsupported.
const MIGRATED_SETTINGS_VERSION: u32 = 1;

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

/// Lowest accepted sampling temperature.
pub const MIN_TEMPERATURE: f64 = 0.0;

/// Highest accepted sampling temperature.
pub const MAX_TEMPERATURE: f64 = 2.0;

/// Lowest accepted `max_tokens`.
pub const MIN_MAX_TOKENS: u32 = 16;

/// Highest accepted `max_tokens`.
pub const MAX_MAX_TOKENS: u32 = 8192;

/// Lowest accepted request timeout in seconds (shared by embedding and chat).
pub const MIN_TIMEOUT_SECONDS: f64 = 1.0;

/// Highest accepted request timeout in seconds (shared by embedding and chat).
pub const MAX_TIMEOUT_SECONDS: f64 = 300.0;

/// Lowest accepted `fts_candidate_limit` / `vector_candidate_limit`.
pub const MIN_CANDIDATE_LIMIT: u32 = 1;

/// Highest accepted `fts_candidate_limit` / `vector_candidate_limit`.
pub const MAX_CANDIDATE_LIMIT: u32 = 200;

/// Lowest accepted `context_max_chars`.
pub const MIN_CONTEXT_MAX_CHARS: usize = 256;

/// Highest accepted `context_max_chars`.
pub const MAX_CONTEXT_MAX_CHARS: usize = 32_000;

/// Lowest accepted `rrf_k`.
pub const MIN_RRF_K: u32 = 1;

/// Highest accepted `rrf_k`.
pub const MAX_RRF_K: u32 = 200;

/// Lowest accepted `max_context_chunks_per_item`.
pub const MIN_CONTEXT_CHUNKS_PER_ITEM: usize = 1;

/// Highest accepted `max_context_chunks_per_item`.
pub const MAX_CONTEXT_CHUNKS_PER_ITEM: usize = 20;

/// Default embedding request timeout, matching the Python settings dataclass.
const DEFAULT_EMBEDDING_TIMEOUT_SECONDS: f64 = 30.0;

/// Default chat sampling temperature, matching the Python settings dataclass.
const DEFAULT_PROVIDER_TEMPERATURE: f64 = 0.0;

/// Default chat token budget, matching the Python settings dataclass.
const DEFAULT_PROVIDER_MAX_TOKENS: u32 = 1024;

/// Default chat request timeout, matching the Python settings dataclass.
const DEFAULT_PROVIDER_TIMEOUT_SECONDS: f64 = 60.0;

/// Model used when an Ollama embedding provider is selected by a merge patch.
const DEFAULT_OLLAMA_EMBEDDING_MODEL: &str = "bge-m3";

/// Wire names of the three saved provider kinds.
const PROVIDER_KIND_NAMES: [&str; 3] = ["opencode_go", "openai_compatible", "ollama"];

/// Wire names accepted by the derived `llm` object (`none` means offline).
const LLM_PROVIDER_NAMES: [&str; 4] = ["none", "opencode_go", "openai_compatible", "ollama"];

/// Wire names of the three embedding provider kinds.
const EMBEDDING_PROVIDER_NAMES: [&str; 3] = ["local_hashing", "openai_compatible", "ollama"];

/// Fields of the `embedding` object (also the merge whitelist).
const EMBEDDING_FIELDS: [&str; 6] = [
    "provider",
    "model",
    "dimensions",
    "base_url",
    "api_key_env",
    "timeout_seconds",
];

/// Fields of the derived `llm` object (also the merge whitelist).
const LLM_FIELDS: [&str; 8] = [
    "provider",
    "model",
    "enabled_models",
    "base_url",
    "api_key_env",
    "temperature",
    "max_tokens",
    "timeout_seconds",
];

/// Fields of one saved provider (the frozen cross-layer DTO).
const PROVIDER_FIELDS: [&str; 10] = [
    "id",
    "label",
    "kind",
    "model",
    "enabled_models",
    "base_url",
    "api_key_env",
    "temperature",
    "max_tokens",
    "timeout_seconds",
];

/// Fields accepted by [`RagSettings::from_dict`] (`version` and `llm` are
/// tolerated for stored/legacy payloads only).
const RAG_SETTINGS_FIELDS: [&str; 10] = [
    "embedding",
    "providers",
    "active_provider",
    "fts_candidate_limit",
    "vector_candidate_limit",
    "context_max_chars",
    "rrf_k",
    "max_context_chunks_per_item",
    "version",
    "llm",
];

/// Fields accepted by [`merge_rag_settings`]; notably **no** `providers`,
/// `active_provider` or `api_key`.
const MERGE_FIELDS: [&str; 7] = [
    "embedding",
    "llm",
    "fts_candidate_limit",
    "vector_candidate_limit",
    "context_max_chars",
    "rrf_k",
    "max_context_chunks_per_item",
];

/// One chat-model transport kind. `none` (offline) is not a kind: it is the
/// absence of an active provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    /// OpenCode Go subscription gateway.
    OpencodeGo,
    /// Any OpenAI-compatible `/chat/completions` endpoint.
    OpenAiCompatible,
    /// Local Ollama server.
    Ollama,
}

impl ProviderKind {
    /// Every saved provider kind, in canonical order.
    pub const ALL: [Self; 3] = [Self::OpencodeGo, Self::OpenAiCompatible, Self::Ollama];

    /// The stable snake_case wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpencodeGo => "opencode_go",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }

    /// Parse a wire value case-insensitively; `None` for anything unknown.
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "opencode_go" => Some(Self::OpencodeGo),
            "openai_compatible" => Some(Self::OpenAiCompatible),
            "ollama" => Some(Self::Ollama),
            _ => None,
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One embedding-provider kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmbeddingProviderKind {
    /// The in-process hashing embedder (offline default).
    LocalHashing,
    /// Any OpenAI-compatible `/embeddings` endpoint.
    OpenAiCompatible,
    /// Local Ollama `/api/embed` endpoint.
    Ollama,
}

impl EmbeddingProviderKind {
    /// Every embedding provider kind, in canonical order.
    pub const ALL: [Self; 3] = [Self::LocalHashing, Self::OpenAiCompatible, Self::Ollama];

    /// The stable snake_case wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalHashing => "local_hashing",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }

    /// Parse a wire value case-insensitively; `None` for anything unknown.
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "local_hashing" => Some(Self::LocalHashing),
            "openai_compatible" => Some(Self::OpenAiCompatible),
            "ollama" => Some(Self::Ollama),
            _ => None,
        }
    }
}

impl fmt::Display for EmbeddingProviderKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Where a provider's credential would come from, if anywhere.
///
/// This is configuration state only: the credential value never enters this
/// type, a DTO or an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApiKeySource {
    /// An entry exists in `secrets.json` (`llm_api_key:<provider_id>`).
    Store,
    /// The configured `api_key_env` variable is set to a non-empty value.
    Environment,
    /// No credential is available.
    None,
}

impl ApiKeySource {
    /// The stable snake_case wire value (`store`, `environment`, `none`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Environment => "environment",
            Self::None => "none",
        }
    }
}

impl fmt::Display for ApiKeySource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Secret-free credential state of one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderAuthStatus {
    /// Whether a credential exists anywhere.
    pub api_key_configured: bool,
    /// Where the credential would come from.
    pub api_key_source: ApiKeySource,
}

impl ProviderAuthStatus {
    /// The two status fields of the `get_model_settings` provider entry.
    #[must_use]
    pub fn to_dict(&self) -> JsonMap {
        let mut map = JsonMap::new();
        map.insert(
            "api_key_configured".to_owned(),
            Value::Bool(self.api_key_configured),
        );
        map.insert(
            "api_key_source".to_owned(),
            Value::String(self.api_key_source.as_str().to_owned()),
        );
        map
    }
}

/// Which embedding provider to use and how to reach it.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddingSettings {
    /// Selected embedding provider.
    pub provider: EmbeddingProviderKind,
    /// Model identity stored in the settings payload.
    pub model: String,
    /// Vector dimensions written to the index.
    pub dimensions: u32,
    /// Remote endpoint (unused by local hashing).
    pub base_url: String,
    /// Name of an environment variable that may hold the embed key.
    pub api_key_env: String,
    /// Request timeout in seconds.
    pub timeout_seconds: f64,
}

impl Default for EmbeddingSettings {
    fn default() -> Self {
        Self {
            provider: EmbeddingProviderKind::LocalHashing,
            model: LOCAL_HASHING_MODEL.to_owned(),
            dimensions: limits::LOCAL_HASHING_DIMENSIONS,
            base_url: String::new(),
            api_key_env: String::new(),
            timeout_seconds: DEFAULT_EMBEDDING_TIMEOUT_SECONDS,
        }
    }
}

impl EmbeddingSettings {
    /// Build and validate an embedding configuration.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn from_parts(
        provider: EmbeddingProviderKind,
        model: impl Into<String>,
        dimensions: u32,
        base_url: impl Into<String>,
        api_key_env: impl Into<String>,
        timeout_seconds: f64,
    ) -> Result<Self> {
        Self {
            provider,
            model: model.into(),
            dimensions,
            base_url: base_url.into(),
            api_key_env: api_key_env.into(),
            timeout_seconds,
        }
        .normalize()
    }

    /// Validate the configuration and return its canonical form.
    ///
    /// Canonicalisation applies the Python rules: local hashing always uses
    /// [`LOCAL_HASHING_MODEL`] and rejects a base URL; URLs lose trailing
    /// slashes; text fields are trimmed.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn normalize(&self) -> Result<Self> {
        let model = cleaned_text(
            &self.model,
            "embedding.model",
            limits::MAX_SETTING_MODEL_CHARS,
        )?;
        let dimensions = u32_in_range(
            self.dimensions,
            "embedding.dimensions",
            limits::MIN_EMBEDDING_DIMENSIONS,
            limits::MAX_EMBEDDING_DIMENSIONS,
        )?;
        let base_url = cleaned_url(&self.base_url, "embedding.base_url", MAX_PROVIDER_URL_CHARS)?;
        let api_key_env = cleaned_environment_name(&self.api_key_env, "embedding.api_key_env")?;
        let timeout_seconds = number_in_range(
            self.timeout_seconds,
            "embedding.timeout_seconds",
            MIN_TIMEOUT_SECONDS,
            MAX_TIMEOUT_SECONDS,
        )?;
        let model = match self.provider {
            EmbeddingProviderKind::LocalHashing => {
                if !base_url.is_empty() {
                    return Err(IwError::validation(
                        "embedding.base_url",
                        "embedding.base_url is not used by the local hashing provider",
                    ));
                }
                LOCAL_HASHING_MODEL.to_owned()
            }
            EmbeddingProviderKind::OpenAiCompatible => {
                if base_url.is_empty() {
                    return Err(IwError::validation(
                        "embedding.base_url",
                        "embedding.base_url is required for the openai_compatible provider",
                    ));
                }
                if model.is_empty() {
                    return Err(IwError::validation(
                        "embedding.model",
                        "embedding.model is required for the openai_compatible provider",
                    ));
                }
                model
            }
            EmbeddingProviderKind::Ollama => {
                if model.is_empty() {
                    return Err(IwError::validation(
                        "embedding.model",
                        "embedding.model is required for the ollama provider",
                    ));
                }
                model
            }
        };
        Ok(Self {
            provider: self.provider,
            model,
            dimensions,
            base_url,
            api_key_env,
            timeout_seconds,
        })
    }

    /// Validate without producing the canonical copy.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn validate(&self) -> Result<()> {
        self.normalize()?;
        Ok(())
    }

    /// Strictly decode an `embedding` object.
    ///
    /// Missing keys keep the Python defaults. Unknown keys (including
    /// `api_key`) are rejected with `details["field"] = "embedding"`.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown key or an invalid field value.
    pub fn from_dict(value: &JsonMap) -> Result<Self> {
        reject_unknown_fields(
            value,
            &EMBEDDING_FIELDS,
            "embedding",
            "unknown embedding setting",
        )?;
        let provider = decode_embedding_provider(value)?;
        let model = optional_text(
            value,
            "model",
            "embedding.model",
            limits::MAX_SETTING_MODEL_CHARS,
        )?
        .unwrap_or_else(|| LOCAL_HASHING_MODEL.to_owned());
        let dimensions = decode_u32(
            value,
            "dimensions",
            "embedding.dimensions",
            limits::MIN_EMBEDDING_DIMENSIONS,
            limits::MAX_EMBEDDING_DIMENSIONS,
        )?
        .unwrap_or(limits::LOCAL_HASHING_DIMENSIONS);
        let base_url = optional_text(
            value,
            "base_url",
            "embedding.base_url",
            MAX_PROVIDER_URL_CHARS,
        )?
        .unwrap_or_default();
        let api_key_env = optional_text(
            value,
            "api_key_env",
            "embedding.api_key_env",
            MAX_ENVIRONMENT_NAME_CHARS,
        )?
        .unwrap_or_default();
        let timeout_seconds = decode_number(
            value,
            "timeout_seconds",
            "embedding.timeout_seconds",
            MIN_TIMEOUT_SECONDS,
            MAX_TIMEOUT_SECONDS,
        )?
        .unwrap_or(DEFAULT_EMBEDDING_TIMEOUT_SECONDS);
        Self {
            provider,
            model,
            dimensions,
            base_url,
            api_key_env,
            timeout_seconds,
        }
        .normalize()
    }

    /// The `embedding` object of the persisted payload.
    #[must_use]
    pub fn to_dict(&self) -> JsonMap {
        let mut map = JsonMap::new();
        map.insert(
            "provider".to_owned(),
            Value::String(self.provider.as_str().to_owned()),
        );
        map.insert("model".to_owned(), Value::String(self.model.clone()));
        map.insert("dimensions".to_owned(), json!(self.dimensions));
        map.insert("base_url".to_owned(), Value::String(self.base_url.clone()));
        map.insert(
            "api_key_env".to_owned(),
            Value::String(self.api_key_env.clone()),
        );
        map.insert("timeout_seconds".to_owned(), json!(self.timeout_seconds));
        map
    }
}

/// The effective configuration of the active chat provider.
///
/// This is a derived value object, not a persisted one: version 2 stores the
/// provider list and derives this view for Agent/answer/CLI consumers. A
/// `None` provider is the offline mode (`"none"` on the wire).
#[derive(Debug, Clone, PartialEq)]
pub struct LlmSettings {
    /// Active transport kind; `None` means offline.
    pub provider: Option<ProviderKind>,
    /// Current model id.
    pub model: String,
    /// Enabled model pool for the provider, ordered and unique.
    pub enabled_models: Vec<String>,
    /// Request endpoint.
    pub base_url: String,
    /// Name of an environment variable that may hold the chat key.
    pub api_key_env: String,
    /// Sampling temperature.
    pub temperature: f64,
    /// Token budget for one reply.
    pub max_tokens: u32,
    /// Request timeout in seconds.
    pub timeout_seconds: f64,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            provider: None,
            model: String::new(),
            enabled_models: Vec::new(),
            base_url: String::new(),
            api_key_env: String::new(),
            temperature: DEFAULT_PROVIDER_TEMPERATURE,
            max_tokens: DEFAULT_PROVIDER_MAX_TOKENS,
            timeout_seconds: DEFAULT_PROVIDER_TIMEOUT_SECONDS,
        }
    }
}

impl LlmSettings {
    /// The wire value of [`LlmSettings::provider`] (`"none"` when offline).
    #[must_use]
    pub fn provider_name(&self) -> &'static str {
        self.provider.map_or("none", ProviderKind::as_str)
    }

    /// Validate the configuration and return its canonical form.
    ///
    /// Preset defaults are filled exactly like the Python dataclass: OpenCode Go
    /// gets its endpoint/model/env name, Ollama its local base URL, and
    /// OpenAI-compatible requires both endpoint and model.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn normalize(&self) -> Result<Self> {
        let model = cleaned_text(&self.model, "llm.model", limits::MAX_SETTING_MODEL_CHARS)?;
        let enabled_models = normalized_model_names(&self.enabled_models, "llm.enabled_models")?;
        let mut base_url = cleaned_url(&self.base_url, "llm.base_url", MAX_PROVIDER_URL_CHARS)?;
        let mut api_key_env = cleaned_environment_name(&self.api_key_env, "llm.api_key_env")?;
        let temperature = number_in_range(
            self.temperature,
            "llm.temperature",
            MIN_TEMPERATURE,
            MAX_TEMPERATURE,
        )?;
        let max_tokens = u32_in_range(
            self.max_tokens,
            "llm.max_tokens",
            MIN_MAX_TOKENS,
            MAX_MAX_TOKENS,
        )?;
        let timeout_seconds = number_in_range(
            self.timeout_seconds,
            "llm.timeout_seconds",
            MIN_TIMEOUT_SECONDS,
            MAX_TIMEOUT_SECONDS,
        )?;
        let mut model = model;
        match self.provider {
            None => {
                if !model.is_empty() || !base_url.is_empty() || !api_key_env.is_empty() {
                    return Err(IwError::validation(
                        "llm.provider",
                        "llm provider is none but model/base_url are set",
                    ));
                }
            }
            Some(ProviderKind::OpencodeGo) => {
                if model.is_empty() {
                    model = OPENCODE_GO_MODEL.to_owned();
                }
                if base_url.is_empty() {
                    base_url = OPENCODE_GO_BASE_URL.to_owned();
                }
                if api_key_env.is_empty() {
                    api_key_env = OPENCODE_GO_API_KEY_ENV.to_owned();
                }
            }
            Some(ProviderKind::OpenAiCompatible) => {
                if base_url.is_empty() {
                    return Err(IwError::validation(
                        "llm.base_url",
                        "llm.base_url is required for the openai_compatible provider",
                    ));
                }
                if model.is_empty() {
                    return Err(IwError::validation(
                        "llm.model",
                        "llm.model is required for the openai_compatible provider",
                    ));
                }
            }
            Some(ProviderKind::Ollama) => {
                if base_url.is_empty() {
                    base_url = OLLAMA_BASE_URL.to_owned();
                }
                if model.is_empty() {
                    return Err(IwError::validation(
                        "llm.model",
                        "llm.model is required for the ollama provider",
                    ));
                }
            }
        }
        if !enabled_models.is_empty() {
            if self.provider.is_none() {
                return Err(IwError::validation(
                    "llm.enabled_models",
                    "llm provider is none but enabled_models are set",
                ));
            }
            if !enabled_models.contains(&model) {
                return Err(IwError::validation(
                    "llm.model",
                    "llm.model must be one of llm.enabled_models",
                ));
            }
        }
        Ok(Self {
            provider: self.provider,
            model,
            enabled_models,
            base_url,
            api_key_env,
            temperature,
            max_tokens,
            timeout_seconds,
        })
    }

    /// Validate without producing the canonical copy.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn validate(&self) -> Result<()> {
        self.normalize()?;
        Ok(())
    }

    /// Strictly decode a derived `llm` object (version-1 migration source and
    /// `llm` merge patches).
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown key or an invalid field value.
    pub fn from_dict(value: &JsonMap) -> Result<Self> {
        reject_unknown_fields(value, &LLM_FIELDS, "llm", "unknown llm setting")?;
        let provider = decode_llm_provider(value)?;
        let model = optional_text(value, "model", "llm.model", limits::MAX_SETTING_MODEL_CHARS)?
            .unwrap_or_default();
        let enabled_models =
            model_names_from_json(value.get("enabled_models"), "llm.enabled_models")?;
        let base_url = optional_text(value, "base_url", "llm.base_url", MAX_PROVIDER_URL_CHARS)?
            .unwrap_or_default();
        let api_key_env = optional_text(
            value,
            "api_key_env",
            "llm.api_key_env",
            MAX_ENVIRONMENT_NAME_CHARS,
        )?
        .unwrap_or_default();
        let temperature = decode_number(
            value,
            "temperature",
            "llm.temperature",
            MIN_TEMPERATURE,
            MAX_TEMPERATURE,
        )?
        .unwrap_or(DEFAULT_PROVIDER_TEMPERATURE);
        let max_tokens = decode_u32(
            value,
            "max_tokens",
            "llm.max_tokens",
            MIN_MAX_TOKENS,
            MAX_MAX_TOKENS,
        )?
        .unwrap_or(DEFAULT_PROVIDER_MAX_TOKENS);
        let timeout_seconds = decode_number(
            value,
            "timeout_seconds",
            "llm.timeout_seconds",
            MIN_TIMEOUT_SECONDS,
            MAX_TIMEOUT_SECONDS,
        )?
        .unwrap_or(DEFAULT_PROVIDER_TIMEOUT_SECONDS);
        Self {
            provider,
            model,
            enabled_models,
            base_url,
            api_key_env,
            temperature,
            max_tokens,
            timeout_seconds,
        }
        .normalize()
    }

    /// The persisted `llm` mirror object (never a secret).
    #[must_use]
    pub fn to_dict(&self) -> JsonMap {
        let mut map = JsonMap::new();
        map.insert(
            "provider".to_owned(),
            Value::String(self.provider_name().to_owned()),
        );
        map.insert("model".to_owned(), Value::String(self.model.clone()));
        map.insert(
            "enabled_models".to_owned(),
            Value::Array(
                self.enabled_models
                    .iter()
                    .map(|model| Value::String(model.clone()))
                    .collect(),
            ),
        );
        map.insert("base_url".to_owned(), Value::String(self.base_url.clone()));
        map.insert(
            "api_key_env".to_owned(),
            Value::String(self.api_key_env.clone()),
        );
        map.insert("temperature".to_owned(), json!(self.temperature));
        map.insert("max_tokens".to_owned(), json!(self.max_tokens));
        map.insert("timeout_seconds".to_owned(), json!(self.timeout_seconds));
        map
    }
}

/// One saved chat-model provider. Every field is non-secret.
///
/// `id` is a stable identifier generated by the UI (or, for a version-1
/// migration, equal to the provider kind). It names the independent credential
/// slot `llm_api_key:<id>` and must stay compatible with
/// [`iw_storage::secrets::provider_secret_name`].
#[derive(Debug, Clone, PartialEq)]
pub struct LlmProvider {
    /// Stable provider id, `^[a-z][a-z0-9_-]{0,63}$`.
    pub id: String,
    /// User-visible display name.
    pub label: String,
    /// Transport kind.
    pub kind: ProviderKind,
    /// Current model id.
    pub model: String,
    /// Enabled model pool, ordered and unique.
    pub enabled_models: Vec<String>,
    /// Request endpoint.
    pub base_url: String,
    /// Name of an environment variable that may hold the chat key.
    pub api_key_env: String,
    /// Sampling temperature.
    pub temperature: f64,
    /// Token budget for one reply.
    pub max_tokens: u32,
    /// Request timeout in seconds.
    pub timeout_seconds: f64,
}

impl LlmProvider {
    /// Build a provider from an id and kind, applying the preset defaults.
    ///
    /// OpenCode Go fills its endpoint/model/env name; Ollama fills its local
    /// base URL; OpenAI-compatible cannot be created without an explicit
    /// endpoint and model (use [`LlmProvider::from_dict`] for that).
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn new(id: impl Into<String>, kind: ProviderKind) -> Result<Self> {
        let id = id.into();
        validate_provider_id(&id)?;
        provider_defaults(id, kind).normalize()
    }

    /// The display name used when a provider is saved without a label.
    #[must_use]
    pub fn default_label(kind: ProviderKind) -> &'static str {
        default_provider_label(kind)
    }

    /// Validate the provider and return its canonical form.
    ///
    /// Canonicalisation trims text, drops empty and duplicate enabled models,
    /// strips trailing slashes from the endpoint and fills preset defaults.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn normalize(&self) -> Result<Self> {
        validate_provider_id(&self.id)?;
        let mut label = cleaned_text(&self.label, "provider.label", MAX_PROVIDER_LABEL_CHARS)?;
        if label.is_empty() {
            label = default_provider_label(self.kind).to_owned();
        }
        let model = cleaned_text(
            &self.model,
            "provider.model",
            limits::MAX_SETTING_MODEL_CHARS,
        )?;
        let base_url = cleaned_url(&self.base_url, "provider.base_url", MAX_PROVIDER_URL_CHARS)?;
        let api_key_env = cleaned_environment_name(&self.api_key_env, "provider.api_key_env")?;
        let (mut model, mut base_url, mut api_key_env) = (model, base_url, api_key_env);
        match self.kind {
            ProviderKind::OpencodeGo => {
                if model.is_empty() {
                    model = OPENCODE_GO_MODEL.to_owned();
                }
                if base_url.is_empty() {
                    base_url = OPENCODE_GO_BASE_URL.to_owned();
                }
                if api_key_env.is_empty() {
                    api_key_env = OPENCODE_GO_API_KEY_ENV.to_owned();
                }
            }
            ProviderKind::Ollama => {
                if base_url.is_empty() {
                    base_url = OLLAMA_BASE_URL.to_owned();
                }
            }
            ProviderKind::OpenAiCompatible => {
                if base_url.is_empty() {
                    return Err(IwError::validation(
                        "provider.base_url",
                        "provider.base_url is required for the openai_compatible provider",
                    ));
                }
            }
        }
        if model.is_empty() {
            return Err(IwError::validation(
                "provider.model",
                "provider.model is required",
            ));
        }
        let enabled_models =
            normalized_model_names(&self.enabled_models, "provider.enabled_models")?;
        if !enabled_models.is_empty() && !enabled_models.contains(&model) {
            return Err(IwError::validation(
                "provider.model",
                "provider.model must be one of provider.enabled_models",
            ));
        }
        Ok(Self {
            id: self.id.clone(),
            label,
            kind: self.kind,
            model,
            enabled_models,
            base_url,
            api_key_env,
            temperature: number_in_range(
                self.temperature,
                "provider.temperature",
                MIN_TEMPERATURE,
                MAX_TEMPERATURE,
            )?,
            max_tokens: u32_in_range(
                self.max_tokens,
                "provider.max_tokens",
                MIN_MAX_TOKENS,
                MAX_MAX_TOKENS,
            )?,
            timeout_seconds: number_in_range(
                self.timeout_seconds,
                "provider.timeout_seconds",
                MIN_TIMEOUT_SECONDS,
                MAX_TIMEOUT_SECONDS,
            )?,
        })
    }

    /// Validate without producing the canonical copy.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn validate(&self) -> Result<()> {
        self.normalize()?;
        Ok(())
    }

    /// Strictly decode one provider object.
    ///
    /// Unknown keys (notably `api_key`, `api_key_configured` and
    /// `api_key_source`) are rejected with `details["field"] = "provider"`.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown key or an invalid field value.
    pub fn from_dict(value: &JsonMap) -> Result<Self> {
        reject_unknown_fields(
            value,
            &PROVIDER_FIELDS,
            "provider",
            "unknown provider setting",
        )?;
        let id = match value.get("id") {
            Some(Value::String(raw)) => validate_provider_id(raw).map(|()| raw.clone())?,
            _ => {
                return Err(IwError::validation(
                    "provider.id",
                    "provider.id is required",
                ))
            }
        };
        let kind = decode_provider_kind(value)?;
        let mut provider = provider_defaults(id, kind);
        if let Some(label) =
            optional_text(value, "label", "provider.label", MAX_PROVIDER_LABEL_CHARS)?
        {
            provider.label = label;
        }
        if let Some(model) = optional_text(
            value,
            "model",
            "provider.model",
            limits::MAX_SETTING_MODEL_CHARS,
        )? {
            provider.model = model;
        }
        if let Some(base_url) = optional_text(
            value,
            "base_url",
            "provider.base_url",
            MAX_PROVIDER_URL_CHARS,
        )? {
            provider.base_url = base_url;
        }
        if let Some(api_key_env) = optional_text(
            value,
            "api_key_env",
            "provider.api_key_env",
            MAX_ENVIRONMENT_NAME_CHARS,
        )? {
            provider.api_key_env = api_key_env;
        }
        provider.enabled_models =
            model_names_from_json(value.get("enabled_models"), "provider.enabled_models")?;
        if let Some(temperature) = decode_number(
            value,
            "temperature",
            "provider.temperature",
            MIN_TEMPERATURE,
            MAX_TEMPERATURE,
        )? {
            provider.temperature = temperature;
        }
        if let Some(max_tokens) = decode_u32(
            value,
            "max_tokens",
            "provider.max_tokens",
            MIN_MAX_TOKENS,
            MAX_MAX_TOKENS,
        )? {
            provider.max_tokens = max_tokens;
        }
        if let Some(timeout_seconds) = decode_number(
            value,
            "timeout_seconds",
            "provider.timeout_seconds",
            MIN_TIMEOUT_SECONDS,
            MAX_TIMEOUT_SECONDS,
        )? {
            provider.timeout_seconds = timeout_seconds;
        }
        provider.normalize()
    }

    /// The frozen provider DTO object (never a secret).
    #[must_use]
    pub fn to_dict(&self) -> JsonMap {
        let mut map = JsonMap::new();
        map.insert("id".to_owned(), Value::String(self.id.clone()));
        map.insert("label".to_owned(), Value::String(self.label.clone()));
        map.insert(
            "kind".to_owned(),
            Value::String(self.kind.as_str().to_owned()),
        );
        map.insert("model".to_owned(), Value::String(self.model.clone()));
        map.insert(
            "enabled_models".to_owned(),
            Value::Array(
                self.enabled_models
                    .iter()
                    .map(|model| Value::String(model.clone()))
                    .collect(),
            ),
        );
        map.insert("base_url".to_owned(), Value::String(self.base_url.clone()));
        map.insert(
            "api_key_env".to_owned(),
            Value::String(self.api_key_env.clone()),
        );
        map.insert("temperature".to_owned(), json!(self.temperature));
        map.insert("max_tokens".to_owned(), json!(self.max_tokens));
        map.insert("timeout_seconds".to_owned(), json!(self.timeout_seconds));
        map
    }

    /// The derived effective configuration this provider describes.
    #[must_use]
    pub fn to_llm_settings(&self) -> LlmSettings {
        LlmSettings {
            provider: Some(self.kind),
            model: self.model.clone(),
            enabled_models: self.enabled_models.clone(),
            base_url: self.base_url.clone(),
            api_key_env: self.api_key_env.clone(),
            temperature: self.temperature,
            max_tokens: self.max_tokens,
            timeout_seconds: self.timeout_seconds,
        }
    }
}

/// Retrieval budgets, fusion knobs and the saved model providers.
#[derive(Debug, Clone, PartialEq)]
pub struct RagSettings {
    /// Embedding configuration.
    pub embedding: EmbeddingSettings,
    /// Saved chat providers, at most [`MAX_PROVIDERS`], ids unique.
    pub providers: Vec<LlmProvider>,
    /// Id of the active provider; empty exactly when there is no provider.
    pub active_provider: String,
    /// Number of full-text chunk candidates before fusion.
    pub fts_candidate_limit: u32,
    /// Number of vector chunk candidates before fusion.
    pub vector_candidate_limit: u32,
    /// Character budget for one collected context.
    pub context_max_chars: usize,
    /// Reciprocal-rank-fusion constant.
    pub rrf_k: u32,
    /// Maximum number of chunks kept per item in one context.
    pub max_context_chunks_per_item: usize,
}

impl Default for RagSettings {
    fn default() -> Self {
        Self {
            embedding: EmbeddingSettings::default(),
            providers: Vec::new(),
            active_provider: String::new(),
            fts_candidate_limit: DEFAULT_FTS_CANDIDATE_LIMIT,
            vector_candidate_limit: DEFAULT_VECTOR_CANDIDATE_LIMIT,
            context_max_chars: DEFAULT_CONTEXT_MAX_CHARS,
            rrf_k: DEFAULT_RRF_K,
            max_context_chunks_per_item: DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM,
        }
    }
}

impl RagSettings {
    /// The active provider, if any.
    #[must_use]
    pub fn active_llm_provider(&self) -> Option<&LlmProvider> {
        self.provider_by_id(&self.active_provider)
    }

    /// The saved provider with `provider_id`, if any.
    #[must_use]
    pub fn provider_by_id(&self, provider_id: &str) -> Option<&LlmProvider> {
        if provider_id.is_empty() {
            return None;
        }
        self.providers
            .iter()
            .find(|provider| provider.id == provider_id)
    }

    /// The derived effective chat configuration (offline when no provider).
    #[must_use]
    pub fn llm(&self) -> LlmSettings {
        match self.active_llm_provider() {
            Some(provider) => provider.to_llm_settings(),
            None => LlmSettings::default(),
        }
    }

    /// Validate every component and return the canonical settings.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn normalize(&self) -> Result<Self> {
        let embedding = self.embedding.normalize()?;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut providers = Vec::with_capacity(self.providers.len());
        for provider in &self.providers {
            let provider = provider.normalize()?;
            if !seen.insert(provider.id.clone()) {
                return Err(
                    IwError::validation("providers", "provider ids must be unique")
                        .with_detail("duplicate", provider.id.clone()),
                );
            }
            providers.push(provider);
        }
        if providers.len() > MAX_PROVIDERS {
            return Err(IwError::validation(
                "providers",
                format!("at most {MAX_PROVIDERS} providers can be saved"),
            ));
        }
        if providers.is_empty() {
            if !self.active_provider.is_empty() {
                return Err(IwError::validation(
                    "active_provider",
                    "active_provider requires at least one provider",
                ));
            }
        } else {
            if self.active_provider.is_empty() {
                return Err(IwError::validation(
                    "active_provider",
                    "active_provider is required when providers are configured",
                ));
            }
            if !providers
                .iter()
                .any(|provider| provider.id == self.active_provider)
            {
                return Err(IwError::validation(
                    "active_provider",
                    "active_provider must reference a configured provider",
                ));
            }
        }
        let fts_candidate_limit = u32_in_range(
            self.fts_candidate_limit,
            "fts_candidate_limit",
            MIN_CANDIDATE_LIMIT,
            MAX_CANDIDATE_LIMIT,
        )?;
        let vector_candidate_limit = u32_in_range(
            self.vector_candidate_limit,
            "vector_candidate_limit",
            MIN_CANDIDATE_LIMIT,
            MAX_CANDIDATE_LIMIT,
        )?;
        let context_max_chars = usize_in_range(
            self.context_max_chars,
            "context_max_chars",
            MIN_CONTEXT_MAX_CHARS,
            MAX_CONTEXT_MAX_CHARS,
        )?;
        let rrf_k = u32_in_range(self.rrf_k, "rrf_k", MIN_RRF_K, MAX_RRF_K)?;
        let max_context_chunks_per_item = usize_in_range(
            self.max_context_chunks_per_item,
            "max_context_chunks_per_item",
            MIN_CONTEXT_CHUNKS_PER_ITEM,
            MAX_CONTEXT_CHUNKS_PER_ITEM,
        )?;
        Ok(Self {
            embedding,
            providers,
            active_provider: self.active_provider.clone(),
            fts_candidate_limit,
            vector_candidate_limit,
            context_max_chars,
            rrf_k,
            max_context_chunks_per_item,
        })
    }

    /// Validate without producing the canonical copy.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    pub fn validate(&self) -> Result<()> {
        self.normalize()?;
        Ok(())
    }

    /// Strictly decode a full settings object.
    ///
    /// `version` is accepted and ignored (the caller owns version policy).
    /// `llm` is accepted only as a version-1 migration source: when a
    /// `providers` key is present it is ignored entirely, however malformed it
    /// is, so a stale/forged mirror can never override the provider list.
    ///
    /// # Errors
    ///
    /// `validation_error` for unknown keys or invalid values, including a
    /// provider list that is non-empty while `active_provider` is missing.
    pub fn from_dict(value: &JsonMap) -> Result<Self> {
        reject_unknown_fields(
            value,
            &RAG_SETTINGS_FIELDS,
            "settings",
            "unknown rag setting",
        )?;
        let embedding = match value.get("embedding") {
            None => EmbeddingSettings::default(),
            Some(Value::Object(map)) => EmbeddingSettings::from_dict(map)?,
            Some(_) => {
                return Err(IwError::validation(
                    "embedding",
                    "embedding settings must be an object",
                ))
            }
        };
        let (providers, active_provider) = if value.contains_key("providers") {
            let providers = decode_providers(value.get("providers"))?;
            let active_provider = decode_active_provider(value.get("active_provider"))?;
            (providers, active_provider)
        } else if let Some(llm_value) = value.get("llm") {
            let llm = match llm_value {
                Value::Object(map) => LlmSettings::from_dict(map)?,
                _ => return Err(IwError::validation("llm", "llm settings must be an object")),
            };
            match migrate_legacy_llm(&llm)? {
                Some(provider) => {
                    let id = provider.id.clone();
                    (vec![provider], id)
                }
                None => (Vec::new(), String::new()),
            }
        } else {
            (
                Vec::new(),
                decode_active_provider(value.get("active_provider"))?,
            )
        };
        let defaults = Self::default();
        let fts_candidate_limit = decode_u32(
            value,
            "fts_candidate_limit",
            "fts_candidate_limit",
            MIN_CANDIDATE_LIMIT,
            MAX_CANDIDATE_LIMIT,
        )?
        .unwrap_or(defaults.fts_candidate_limit);
        let vector_candidate_limit = decode_u32(
            value,
            "vector_candidate_limit",
            "vector_candidate_limit",
            MIN_CANDIDATE_LIMIT,
            MAX_CANDIDATE_LIMIT,
        )?
        .unwrap_or(defaults.vector_candidate_limit);
        let context_max_chars = decode_usize(
            value,
            "context_max_chars",
            "context_max_chars",
            MIN_CONTEXT_MAX_CHARS,
            MAX_CONTEXT_MAX_CHARS,
        )?
        .unwrap_or(defaults.context_max_chars);
        let rrf_k =
            decode_u32(value, "rrf_k", "rrf_k", MIN_RRF_K, MAX_RRF_K)?.unwrap_or(defaults.rrf_k);
        let max_context_chunks_per_item = decode_usize(
            value,
            "max_context_chunks_per_item",
            "max_context_chunks_per_item",
            MIN_CONTEXT_CHUNKS_PER_ITEM,
            MAX_CONTEXT_CHUNKS_PER_ITEM,
        )?
        .unwrap_or(defaults.max_context_chunks_per_item);
        Self {
            embedding,
            providers,
            active_provider,
            fts_candidate_limit,
            vector_candidate_limit,
            context_max_chars,
            rrf_k,
            max_context_chunks_per_item,
        }
        .normalize()
    }

    /// Strictly decode a JSON value; anything but an object is invalid.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"] = "settings"` when the value is
    /// not an object, or the error of [`RagSettings::from_dict`] otherwise.
    pub fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Object(map) => Self::from_dict(map),
            _ => Err(IwError::validation(
                "settings",
                "rag settings must be an object",
            )),
        }
    }

    /// The persisted payload (without `version`), including the derived `llm`
    /// mirror for legacy readers.
    #[must_use]
    pub fn to_dict(&self) -> JsonMap {
        let mut map = JsonMap::new();
        map.insert(
            "embedding".to_owned(),
            Value::Object(self.embedding.to_dict()),
        );
        map.insert(
            "providers".to_owned(),
            Value::Array(
                self.providers
                    .iter()
                    .map(|provider| Value::Object(provider.to_dict()))
                    .collect(),
            ),
        );
        map.insert(
            "active_provider".to_owned(),
            Value::String(self.active_provider.clone()),
        );
        map.insert("llm".to_owned(), Value::Object(self.llm().to_dict()));
        map.insert(
            "fts_candidate_limit".to_owned(),
            json!(self.fts_candidate_limit),
        );
        map.insert(
            "vector_candidate_limit".to_owned(),
            json!(self.vector_candidate_limit),
        );
        map.insert(
            "context_max_chars".to_owned(),
            json!(self.context_max_chars),
        );
        map.insert("rrf_k".to_owned(), json!(self.rrf_k));
        map.insert(
            "max_context_chunks_per_item".to_owned(),
            json!(self.max_context_chunks_per_item),
        );
        map
    }

    /// [`RagSettings::to_dict`] wrapped as a JSON value.
    #[must_use]
    pub fn to_value(&self) -> Value {
        Value::Object(self.to_dict())
    }
}

/// Load the persisted settings.
///
/// A missing row, unreadable JSON, an unsupported version or any validation
/// failure falls back to [`RagSettings::default`]. A database failure is
/// returned as a `storage_error` — it is never disguised as "no settings".
///
/// # Errors
///
/// `storage_error` when reading `app_metadata` fails.
pub fn load_rag_settings(db: &Db) -> Result<RagSettings> {
    let Some(raw) = read_metadata(db, RAG_SETTINGS_KEY)? else {
        return Ok(RagSettings::default());
    };
    Ok(decode_stored_settings(&raw).unwrap_or_default())
}

/// Persist settings as `rag_settings` version 2 in one transaction.
///
/// The whole settings object is validated and canonicalised before anything is
/// written, so an invalid provider list can never replace a valid row. Only
/// non-secret configuration is written; credentials are not part of the
/// document.
///
/// # Errors
///
/// `validation_error` when `settings` is invalid, `storage_error` when the
/// database write fails.
pub fn save_rag_settings(db: &Db, settings: &RagSettings) -> Result<()> {
    let canonical = settings.normalize()?;
    let mut payload = canonical.to_dict();
    payload.insert("version".to_owned(), Value::from(RAG_SETTINGS_VERSION));
    let encoded = serde_json::to_string(&Value::Object(payload)).map_err(|error| {
        IwError::internal(format!("failed to encode the RAG settings: {error}"))
    })?;
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (RAG_SETTINGS_KEY, encoded.as_str()),
            )
            .map(|_| ())
            .map_err(|error| db.map_error("failed to write the RAG settings", &error))
    })
}

/// Whether the stored payload predates the provider list.
///
/// A legacy payload has a single `llm` object and no `providers` key, so
/// [`load_rag_settings`] migrated it into one provider. Only such migrated
/// providers may inherit the legacy single-provider credential; a provider
/// added later must never pick up a key it was not given.
///
/// # Errors
///
/// `storage_error` when reading `app_metadata` fails.
pub fn rag_settings_payload_is_legacy(db: &Db) -> Result<bool> {
    let Some(raw) = read_metadata(db, RAG_SETTINGS_KEY)? else {
        return Ok(false);
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
        return Ok(false);
    };
    Ok(!map.contains_key("providers") && map.contains_key("llm"))
}

/// Validate and merge a partial settings update.
///
/// Only `embedding`, `llm` and the five retrieval-budget keys are accepted.
/// `providers`, `active_provider` and any secret field (notably `api_key`) are
/// rejected with `details["field"] = "settings"` instead of being ignored, so a
/// caller can never believe a credential was stored.
///
/// A legacy `llm` patch modifies the **active** provider: it creates one with
/// `id = kind` when none is active, and removes only the active provider when
/// the patch selects `none` (the first remaining provider becomes active).
///
/// # Errors
///
/// `validation_error` for unknown keys, invalid shapes or invalid values.
pub fn merge_rag_settings(current: &RagSettings, patch: &JsonMap) -> Result<RagSettings> {
    let current = current.normalize()?;
    reject_unknown_fields(patch, &MERGE_FIELDS, "settings", "unknown rag setting")?;
    let mut embedding_patch: Option<&JsonMap> = None;
    if let Some(value) = patch.get("embedding") {
        let Value::Object(map) = value else {
            return Err(IwError::validation(
                "embedding",
                "embedding settings must be an object",
            ));
        };
        reject_unknown_fields(
            map,
            &EMBEDDING_FIELDS,
            "embedding",
            "unknown embedding setting",
        )?;
        embedding_patch = Some(map);
    }
    let mut llm_patch: Option<&JsonMap> = None;
    if let Some(value) = patch.get("llm") {
        let Value::Object(map) = value else {
            return Err(IwError::validation("llm", "llm settings must be an object"));
        };
        reject_unknown_fields(map, &LLM_FIELDS, "llm", "unknown llm setting")?;
        llm_patch = Some(map);
    }
    let embedding = match embedding_patch {
        Some(map) => merge_embedding(&current.embedding, map)?,
        None => current.embedding.clone(),
    };
    let (providers, active_provider) = match llm_patch {
        Some(map) => merge_llm_patch(&current, map)?,
        None => (current.providers.clone(), current.active_provider.clone()),
    };
    let mut merged = RagSettings {
        embedding,
        providers,
        active_provider,
        ..current
    };
    if let Some(value) = decode_u32(
        patch,
        "fts_candidate_limit",
        "fts_candidate_limit",
        MIN_CANDIDATE_LIMIT,
        MAX_CANDIDATE_LIMIT,
    )? {
        merged.fts_candidate_limit = value;
    }
    if let Some(value) = decode_u32(
        patch,
        "vector_candidate_limit",
        "vector_candidate_limit",
        MIN_CANDIDATE_LIMIT,
        MAX_CANDIDATE_LIMIT,
    )? {
        merged.vector_candidate_limit = value;
    }
    if let Some(value) = decode_usize(
        patch,
        "context_max_chars",
        "context_max_chars",
        MIN_CONTEXT_MAX_CHARS,
        MAX_CONTEXT_MAX_CHARS,
    )? {
        merged.context_max_chars = value;
    }
    if let Some(value) = decode_u32(patch, "rrf_k", "rrf_k", MIN_RRF_K, MAX_RRF_K)? {
        merged.rrf_k = value;
    }
    if let Some(value) = decode_usize(
        patch,
        "max_context_chunks_per_item",
        "max_context_chunks_per_item",
        MIN_CONTEXT_CHUNKS_PER_ITEM,
        MAX_CONTEXT_CHUNKS_PER_ITEM,
    )? {
        merged.max_context_chunks_per_item = value;
    }
    merged.normalize()
}

/// Strict version of [`merge_rag_settings`] for an untrusted JSON value.
///
/// A non-object patch is rejected with `details["field"] = "settings"`.
///
/// # Errors
///
/// `validation_error` when the patch is not an object, or the error of
/// [`merge_rag_settings`] otherwise.
pub fn merge_rag_settings_value(current: &RagSettings, patch: &Value) -> Result<RagSettings> {
    match patch {
        Value::Object(map) => merge_rag_settings(current, map),
        _ => Err(IwError::validation(
            "settings",
            "settings patch must be an object",
        )),
    }
}

/// Resolve an untrusted draft/RPC provider name to a chat transport kind.
///
/// `"none"` is the explicit offline mode and resolves to `Ok(None)`. Anything
/// else unknown is `invalid_rag_settings`; the rejected text is not echoed into
/// the error. This is pure configuration logic: no network probe happens here.
///
/// # Errors
///
/// `invalid_rag_settings` for a value that is neither `none` nor a known kind.
pub fn resolve_chat_provider_kind(value: &str) -> Result<Option<ProviderKind>> {
    let cleaned = value.trim().to_ascii_lowercase();
    if cleaned == "none" {
        return Ok(None);
    }
    match ProviderKind::from_wire(&cleaned) {
        Some(kind) => Ok(Some(kind)),
        None => Err(IwError::new(
            ErrorCode::InvalidRagSettings,
            "unknown chat provider",
        )),
    }
}

/// Whether an environment variable holds a non-empty value.
///
/// Only the *presence* of a value is observed; the value itself is never
/// returned to settings or DTO code.
#[must_use]
pub fn environment_key_present(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// Secret-free credential state of one provider.
///
/// `has_stored_key` is expected to come from
/// `SecretFile::api_key_configured(provider.id)`; this function never reads the
/// credential file itself and never returns a credential.
#[must_use]
pub fn provider_auth_status(
    provider: &LlmProvider,
    has_stored_key: bool,
    environment_present: impl Fn(&str) -> bool,
) -> ProviderAuthStatus {
    let source = if has_stored_key {
        ApiKeySource::Store
    } else if !provider.api_key_env.is_empty() && environment_present(&provider.api_key_env) {
        ApiKeySource::Environment
    } else {
        ApiKeySource::None
    };
    ProviderAuthStatus {
        api_key_configured: source != ApiKeySource::None,
        api_key_source: source,
    }
}

/// [`provider_auth_status`] with the real process environment.
#[must_use]
pub fn provider_auth_status_from_env(
    provider: &LlmProvider,
    has_stored_key: bool,
) -> ProviderAuthStatus {
    provider_auth_status(provider, has_stored_key, environment_key_present)
}

/// Pure configuration availability: no network request is made.
///
/// OpenAI-compatible and OpenCode Go providers need an endpoint, a model and a
/// credential (store or non-empty environment variable). Ollama is treated as a
/// local provider: it is available with a base URL and model even without a
/// key, matching the anonymous local server behaviour.
#[must_use]
pub fn provider_available(
    provider: &LlmProvider,
    has_stored_key: bool,
    environment_present: impl Fn(&str) -> bool,
) -> bool {
    if provider.base_url.is_empty() || provider.model.is_empty() {
        return false;
    }
    if provider.kind == ProviderKind::Ollama {
        return true;
    }
    if provider.api_key_env.is_empty() {
        return true;
    }
    provider_auth_status(provider, has_stored_key, environment_present).api_key_configured
}

/// [`provider_available`] with the real process environment.
#[must_use]
pub fn provider_available_from_env(provider: &LlmProvider, has_stored_key: bool) -> bool {
    provider_available(provider, has_stored_key, environment_key_present)
}

// ---------------------------------------------------------------------------
// Persistence internals
// ---------------------------------------------------------------------------

/// Read one `app_metadata` value, treating a missing key as `Ok(None)`.
fn read_metadata(db: &Db, key: &str) -> Result<Option<String>> {
    db.read(|connection| {
        connection
            .query_row(
                "SELECT (SELECT value FROM app_metadata WHERE key = ?1)",
                [key],
                |row| row.get::<_, Option<String>>(0),
            )
            .map_err(|error| db.map_error("failed to read the RAG settings", &error))
    })
}

/// Decode a stored document, enforcing the version policy.
fn decode_stored_settings(raw: &str) -> Result<RagSettings> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|_| IwError::validation("settings", "stored RAG settings are not valid JSON"))?;
    let Value::Object(mut map) = value else {
        return Err(IwError::validation(
            "settings",
            "stored RAG settings must be an object",
        ));
    };
    match map.get("version") {
        None => {}
        Some(value) => match value
            .as_u64()
            .and_then(|version| u32::try_from(version).ok())
        {
            Some(version)
                if version == RAG_SETTINGS_VERSION || version == MIGRATED_SETTINGS_VERSION => {}
            _ => {
                return Err(IwError::validation(
                    "version",
                    "unsupported RAG settings version",
                ))
            }
        },
    }
    map.remove("version");
    RagSettings::from_dict(&map)
}

/// Decode the `providers` list; `null` is the empty list.
fn decode_providers(value: Option<&Value>) -> Result<Vec<LlmProvider>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut providers = Vec::with_capacity(items.len());
            for item in items {
                let Value::Object(map) = item else {
                    return Err(IwError::validation(
                        "provider",
                        "provider settings must be an object",
                    ));
                };
                providers.push(LlmProvider::from_dict(map)?);
            }
            Ok(providers)
        }
        Some(_) => Err(IwError::validation(
            "providers",
            "providers must be a list of providers",
        )),
    }
}

/// Decode `active_provider`; a non-string value is invalid.
fn decode_active_provider(value: Option<&Value>) -> Result<String> {
    match value {
        None => Ok(String::new()),
        Some(Value::String(active)) => Ok(active.clone()),
        Some(_) => Err(IwError::validation(
            "active_provider",
            "active_provider must be text",
        )),
    }
}

/// Migrate a version-1 `llm` object into one provider (id = kind), or `None`.
fn migrate_legacy_llm(llm: &LlmSettings) -> Result<Option<LlmProvider>> {
    let Some(kind) = llm.provider else {
        return Ok(None);
    };
    let provider = LlmProvider {
        id: kind.as_str().to_owned(),
        label: String::new(),
        kind,
        model: llm.model.clone(),
        enabled_models: llm.enabled_models.clone(),
        base_url: llm.base_url.clone(),
        api_key_env: llm.api_key_env.clone(),
        temperature: llm.temperature,
        max_tokens: llm.max_tokens,
        timeout_seconds: llm.timeout_seconds,
    };
    provider.normalize().map(Some)
}

// ---------------------------------------------------------------------------
// Merge internals
// ---------------------------------------------------------------------------

/// Merge an `embedding` patch onto the current configuration.
fn merge_embedding(current: &EmbeddingSettings, patch: &JsonMap) -> Result<EmbeddingSettings> {
    let mut data = current.to_dict();
    let provider_changed = patch
        .get("provider")
        .is_some_and(|value| value.as_str() != Some(current.provider.as_str()));
    if provider_changed {
        let provider = patch
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !patch.contains_key("model") {
            data.insert(
                "model".to_owned(),
                Value::String(default_embedding_model(&provider).to_owned()),
            );
        }
        if !patch.contains_key("dimensions") {
            data.insert(
                "dimensions".to_owned(),
                json!(default_embedding_dimensions(&provider)),
            );
        }
        if provider == "local_hashing" && !patch.contains_key("base_url") {
            data.insert("base_url".to_owned(), Value::String(String::new()));
        }
    }
    for (key, value) in patch {
        data.insert(key.clone(), value.clone());
    }
    EmbeddingSettings::from_dict(&data)
}

/// Merge an `llm` patch onto the active provider, returning the new provider
/// list and active id.
fn merge_llm_patch(current: &RagSettings, patch: &JsonMap) -> Result<(Vec<LlmProvider>, String)> {
    let current_llm = current.llm();
    let mut data = current_llm.to_dict();
    let provider_changed = patch
        .get("provider")
        .is_some_and(|value| value.as_str() != Some(current_llm.provider_name()));
    if provider_changed {
        let provider = patch
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match provider.as_str() {
            "none" => {
                data.insert("model".to_owned(), Value::String(String::new()));
                data.insert("base_url".to_owned(), Value::String(String::new()));
                data.insert("api_key_env".to_owned(), Value::String(String::new()));
            }
            "opencode_go" => {
                if !patch.contains_key("model") {
                    data.insert(
                        "model".to_owned(),
                        Value::String(OPENCODE_GO_MODEL.to_owned()),
                    );
                }
                if !patch.contains_key("base_url") {
                    data.insert(
                        "base_url".to_owned(),
                        Value::String(OPENCODE_GO_BASE_URL.to_owned()),
                    );
                }
                if !patch.contains_key("api_key_env") {
                    data.insert(
                        "api_key_env".to_owned(),
                        Value::String(OPENCODE_GO_API_KEY_ENV.to_owned()),
                    );
                }
            }
            "ollama" => {
                let base_url_empty = data
                    .get("base_url")
                    .and_then(Value::as_str)
                    .is_some_and(str::is_empty);
                if base_url_empty {
                    data.insert(
                        "base_url".to_owned(),
                        Value::String(OLLAMA_BASE_URL.to_owned()),
                    );
                }
            }
            _ => {}
        }
        if !patch.contains_key("enabled_models") {
            data.insert("enabled_models".to_owned(), Value::Array(Vec::new()));
        }
    }
    for (key, value) in patch {
        data.insert(key.clone(), value.clone());
    }
    let merged_llm = LlmSettings::from_dict(&data)?;
    let active = current.active_llm_provider();
    let Some(kind) = merged_llm.provider else {
        let remaining: Vec<LlmProvider> = match active {
            Some(active) => current
                .providers
                .iter()
                .filter(|provider| provider.id != active.id)
                .cloned()
                .collect(),
            None => current.providers.clone(),
        };
        let next_active = remaining
            .first()
            .map_or_else(String::new, |provider| provider.id.clone());
        return Ok((remaining, next_active));
    };
    let mut label = active.map_or_else(String::new, |provider| provider.label.clone());
    if let Some(active_provider) = active {
        if active_provider.label == default_provider_label(active_provider.kind)
            && active_provider.kind != kind
        {
            label = default_provider_label(kind).to_owned();
        }
    }
    let id = active.map_or_else(|| kind.as_str().to_owned(), |provider| provider.id.clone());
    let updated = LlmProvider {
        id: id.clone(),
        label,
        kind,
        model: merged_llm.model,
        enabled_models: merged_llm.enabled_models,
        base_url: merged_llm.base_url,
        api_key_env: merged_llm.api_key_env,
        temperature: merged_llm.temperature,
        max_tokens: merged_llm.max_tokens,
        timeout_seconds: merged_llm.timeout_seconds,
    }
    .normalize()?;
    let mut providers = current.providers.clone();
    match active {
        Some(active_provider) => {
            let target = active_provider.id.clone();
            for provider in &mut providers {
                if provider.id == target {
                    *provider = updated;
                    break;
                }
            }
        }
        None => providers.push(updated),
    }
    Ok((providers, id))
}

/// Default embedding model when a merge patch switches provider.
fn default_embedding_model(provider: &str) -> &'static str {
    match provider {
        "local_hashing" => LOCAL_HASHING_MODEL,
        "ollama" => DEFAULT_OLLAMA_EMBEDDING_MODEL,
        _ => "",
    }
}

/// Default embedding dimensions when a merge patch switches provider.
fn default_embedding_dimensions(provider: &str) -> u32 {
    match provider {
        "local_hashing" => limits::LOCAL_HASHING_DIMENSIONS,
        "openai_compatible" => 1536,
        "ollama" => 1024,
        _ => limits::LOCAL_HASHING_DIMENSIONS,
    }
}

// ---------------------------------------------------------------------------
// Building blocks
// ---------------------------------------------------------------------------

/// Raw provider defaults before validation (preset endpoints/models/env names).
fn provider_defaults(id: String, kind: ProviderKind) -> LlmProvider {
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
    }
}

/// The default display name for a provider kind.
#[must_use]
fn default_provider_label(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpencodeGo => OPENCODE_GO_LABEL,
        ProviderKind::OpenAiCompatible => OPENAI_COMPATIBLE_LABEL,
        ProviderKind::Ollama => OLLAMA_LABEL,
    }
}

/// Reject an object member outside `allowed`, naming the unknown keys only.
fn reject_unknown_fields(
    map: &JsonMap,
    allowed: &[&str],
    field: &str,
    message: &str,
) -> Result<()> {
    let mut unknown: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    Err(IwError::validation(field, message).with_detail("unknown", json!(unknown)))
}

/// Validate a provider id against the frozen pattern, without echoing it.
fn validate_provider_id(value: &str) -> Result<()> {
    if value.is_empty() {
        return Err(IwError::validation(
            "provider.id",
            "provider.id is required",
        ));
    }
    let bytes = value.as_bytes();
    let first_ok = bytes.first().is_some_and(u8::is_ascii_lowercase);
    let rest_ok = bytes.iter().skip(1).all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_' || *byte == b'-'
    });
    if bytes.len() > limits::MAX_PROVIDER_ID_LENGTH || !first_ok || !rest_ok {
        return Err(IwError::validation(
            "provider.id",
            "provider.id must match ^[a-z][a-z0-9_-]{0,63}$",
        ));
    }
    Ok(())
}

/// Trim text, enforce a maximum length and reject NUL bytes.
fn cleaned_text(raw: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = raw.trim();
    if cleaned.chars().count() > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be at most {maximum} characters"),
        ));
    }
    if cleaned.contains('\0') {
        return Err(IwError::validation(
            field,
            format!("{field} contains a NUL byte"),
        ));
    }
    Ok(cleaned.to_owned())
}

/// Validate and canonicalise a URL: trim, enforce length, drop trailing
/// slashes, and require an `http://` or `https://` prefix.
fn cleaned_url(raw: &str, field: &str, maximum: usize) -> Result<String> {
    let text = cleaned_text(raw, field, maximum)?;
    let text = text.trim_end_matches('/').to_owned();
    if !text.is_empty() {
        let lowered = text.to_ascii_lowercase();
        if !lowered.starts_with("http://") && !lowered.starts_with("https://") {
            return Err(IwError::validation(
                field,
                format!("{field} must start with http:// or https://"),
            ));
        }
    }
    Ok(text)
}

/// Validate an optional environment-variable name (never a value).
fn cleaned_environment_name(raw: &str, field: &str) -> Result<String> {
    let text = cleaned_text(raw, field, MAX_ENVIRONMENT_NAME_CHARS)?;
    if !text.is_empty() {
        let valid = text
            .chars()
            .all(|character| character.is_alphanumeric() || character == '_');
        let starts_with_digit = text.chars().next().is_some_and(char::is_numeric);
        if !valid || starts_with_digit {
            return Err(IwError::validation(
                field,
                format!("{field} must be an environment variable name"),
            ));
        }
    }
    Ok(text)
}

/// Normalise a model pool: ordered, unique, non-empty names, bounded.
fn normalized_model_names(names: &[String], field: &str) -> Result<Vec<String>> {
    let mut cleaned: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        let name = cleaned_text(name, field, limits::MAX_SETTING_MODEL_CHARS)?;
        if !name.is_empty() && !cleaned.contains(&name) {
            cleaned.push(name);
        }
    }
    if cleaned.len() > MAX_ENABLED_MODELS {
        return Err(IwError::validation(
            field,
            format!("{field} must contain at most {MAX_ENABLED_MODELS} entries"),
        ));
    }
    Ok(cleaned)
}

/// Decode an `enabled_models`/`model list` member; `null` is the empty list.
fn model_names_from_json(value: Option<&Value>, field: &str) -> Result<Vec<String>> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(name) => names.push(name.clone()),
                    // The Python normaliser treats a null entry as an empty name
                    // and drops it; any other non-text entry is an error.
                    Value::Null => {}
                    _ => return Err(IwError::validation(field, format!("{field} must be text"))),
                }
            }
            normalized_model_names(&names, field)
        }
        Some(_) => Err(IwError::validation(
            field,
            format!("{field} must be a list of model names"),
        )),
    }
}

/// Decode an optional string member; `null` behaves like a missing key.
fn optional_text(map: &JsonMap, key: &str, field: &str, maximum: usize) -> Result<Option<String>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => cleaned_text(raw, field, maximum).map(Some),
        Some(_) => Err(IwError::validation(field, format!("{field} must be text"))),
    }
}

/// Decode an optional non-negative integer member inside `minimum..=maximum`.
fn decode_u32(
    map: &JsonMap,
    key: &str,
    field: &str,
    minimum: u32,
    maximum: u32,
) -> Result<Option<u32>> {
    match map.get(key) {
        None => Ok(None),
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(IwError::validation(
                    field,
                    format!("{field} must be an integer"),
                ));
            };
            let Ok(parsed) = u32::try_from(raw) else {
                return Err(range_error(field, minimum, maximum));
            };
            u32_in_range(parsed, field, minimum, maximum).map(Some)
        }
    }
}

/// Decode an optional non-negative integer member inside `minimum..=maximum`.
fn decode_usize(
    map: &JsonMap,
    key: &str,
    field: &str,
    minimum: usize,
    maximum: usize,
) -> Result<Option<usize>> {
    match map.get(key) {
        None => Ok(None),
        Some(value) => {
            let Some(raw) = value.as_u64() else {
                return Err(IwError::validation(
                    field,
                    format!("{field} must be an integer"),
                ));
            };
            let Ok(parsed) = usize::try_from(raw) else {
                return Err(range_error_usize(field, minimum, maximum));
            };
            usize_in_range(parsed, field, minimum, maximum).map(Some)
        }
    }
}

/// Decode an optional number member inside `minimum..=maximum`.
fn decode_number(
    map: &JsonMap,
    key: &str,
    field: &str,
    minimum: f64,
    maximum: f64,
) -> Result<Option<f64>> {
    match map.get(key) {
        None => Ok(None),
        Some(value) => {
            let Some(raw) = value.as_f64() else {
                return Err(IwError::validation(
                    field,
                    format!("{field} must be a number"),
                ));
            };
            number_in_range(raw, field, minimum, maximum).map(Some)
        }
    }
}

/// Decode an optional provider kind (`none` means offline).
fn decode_llm_provider(map: &JsonMap) -> Result<Option<ProviderKind>> {
    match map.get("provider") {
        None => Ok(None),
        Some(Value::String(raw)) => {
            let cleaned = raw.trim().to_ascii_lowercase();
            if cleaned == "none" {
                return Ok(None);
            }
            ProviderKind::from_wire(&cleaned)
                .map(Some)
                .ok_or_else(|| invalid_choice("llm.provider", &LLM_PROVIDER_NAMES))
        }
        Some(_) => Err(IwError::validation(
            "llm.provider",
            "llm.provider must be text",
        )),
    }
}

/// Decode the required provider kind.
fn decode_provider_kind(map: &JsonMap) -> Result<ProviderKind> {
    match map.get("kind") {
        Some(Value::String(raw)) => ProviderKind::from_wire(raw)
            .ok_or_else(|| invalid_choice("provider.kind", &PROVIDER_KIND_NAMES)),
        _ => Err(IwError::validation(
            "provider.kind",
            "provider.kind must be text",
        )),
    }
}

/// Decode the embedding provider kind (default: local hashing).
fn decode_embedding_provider(map: &JsonMap) -> Result<EmbeddingProviderKind> {
    match map.get("provider") {
        None => Ok(EmbeddingProviderKind::LocalHashing),
        Some(Value::String(raw)) => EmbeddingProviderKind::from_wire(raw)
            .ok_or_else(|| invalid_choice("embedding.provider", &EMBEDDING_PROVIDER_NAMES)),
        Some(_) => Err(IwError::validation(
            "embedding.provider",
            "embedding.provider must be text",
        )),
    }
}

/// The "must be one of" validation error used by every kind choice.
fn invalid_choice(field: &str, allowed: &[&str]) -> IwError {
    IwError::validation(
        field,
        format!("{field} must be one of: {}", allowed.join(", ")),
    )
    .with_detail("allowed", json!(allowed))
}

/// Bounds-check one `u32` value.
fn u32_in_range(value: u32, field: &str, minimum: u32, maximum: u32) -> Result<u32> {
    if (minimum..=maximum).contains(&value) {
        Ok(value)
    } else {
        Err(range_error(field, minimum, maximum))
    }
}

/// Bounds-check one `usize` value.
fn usize_in_range(value: usize, field: &str, minimum: usize, maximum: usize) -> Result<usize> {
    if (minimum..=maximum).contains(&value) {
        Ok(value)
    } else {
        Err(range_error_usize(field, minimum, maximum))
    }
}

/// Bounds-check one float value (NaN and infinities are out of range).
fn number_in_range(value: f64, field: &str, minimum: f64, maximum: f64) -> Result<f64> {
    if (minimum..=maximum).contains(&value) {
        Ok(value)
    } else {
        Err(IwError::validation(
            field,
            format!("{field} must be between {minimum} and {maximum}"),
        ))
    }
}

/// The range error for integer settings.
fn range_error(field: &str, minimum: u32, maximum: u32) -> IwError {
    IwError::validation(
        field,
        format!("{field} must be between {minimum} and {maximum}"),
    )
}

/// The range error for size settings.
fn range_error_usize(field: &str, minimum: usize, maximum: usize) -> IwError {
    IwError::validation(
        field,
        format!("{field} must be between {minimum} and {maximum}"),
    )
}
