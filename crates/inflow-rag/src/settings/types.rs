//! Settings data types: provider kinds, embedding/LLM configuration, saved
//! providers and the persisted `rag_settings` document.

use std::collections::BTreeSet;
use std::fmt;

use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use serde_json::{json, Value};

use crate::embeddings::LOCAL_HASHING_MODEL;
use crate::hybrid::{
    DEFAULT_CONTEXT_MAX_CHARS, DEFAULT_FTS_CANDIDATE_LIMIT, DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM,
    DEFAULT_RRF_K, DEFAULT_VECTOR_CANDIDATE_LIMIT,
};

use super::catalog::{
    default_provider_label, provider_defaults, DEFAULT_EMBEDDING_TIMEOUT_SECONDS,
    DEFAULT_PROVIDER_MAX_TOKENS, DEFAULT_PROVIDER_TEMPERATURE, DEFAULT_PROVIDER_TIMEOUT_SECONDS,
    MAX_ENVIRONMENT_NAME_CHARS, MAX_PROVIDERS, MAX_PROVIDER_LABEL_CHARS, MAX_PROVIDER_URL_CHARS,
    OLLAMA_BASE_URL, OPENCODE_GO_API_KEY_ENV, OPENCODE_GO_BASE_URL, OPENCODE_GO_MODEL,
};
use super::store::{decode_active_provider, decode_providers, migrate_legacy_llm};
use super::validation::{
    cleaned_environment_name, cleaned_text, cleaned_url, decode_bool, decode_embedding_device,
    decode_embedding_provider, decode_llm_provider, decode_number, decode_provider_kind,
    decode_reasoning_effort, decode_u32, decode_usize, model_names_from_json,
    normalized_model_names, number_in_range, optional_text, recency_half_life_in_range,
    reject_unknown_fields, u32_in_range, usize_in_range, validate_provider_id, EMBEDDING_FIELDS,
    LLM_FIELDS, MAX_CANDIDATE_LIMIT, MAX_CONTEXT_CHUNKS_PER_ITEM, MAX_CONTEXT_MAX_CHARS,
    MAX_LABEL_BOOST, MAX_MAX_TOKENS, MAX_MEMORY_DEMAND_BOOST, MAX_MEMORY_DEMAND_LIMIT,
    MAX_RECENCY_HALF_LIFE_DAYS, MAX_RRF_K, MAX_TEMPERATURE, MAX_TIMEOUT_SECONDS,
    MAX_VECTOR_MIN_SIMILARITY, MIN_CANDIDATE_LIMIT, MIN_CONTEXT_CHUNKS_PER_ITEM,
    MIN_CONTEXT_MAX_CHARS, MIN_MAX_TOKENS, MIN_MEMORY_DEMAND_LIMIT, MIN_RRF_K, MIN_TEMPERATURE,
    MIN_TIMEOUT_SECONDS, PROVIDER_FIELDS, RAG_SETTINGS_FIELDS,
};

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
    /// An in-process ONNX model from the built-in catalog.
    BuiltinOnnx,
    /// Any OpenAI-compatible `/embeddings` endpoint.
    OpenAiCompatible,
    /// Local Ollama `/api/embed` endpoint.
    Ollama,
}

impl EmbeddingProviderKind {
    /// Every embedding provider kind, in canonical order.
    pub const ALL: [Self; 4] = [
        Self::LocalHashing,
        Self::BuiltinOnnx,
        Self::OpenAiCompatible,
        Self::Ollama,
    ];

    /// The stable snake_case wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalHashing => "local_hashing",
            Self::BuiltinOnnx => "builtin_onnx",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }

    /// Parse a wire value case-insensitively; `None` for anything unknown.
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "local_hashing" => Some(Self::LocalHashing),
            "builtin_onnx" => Some(Self::BuiltinOnnx),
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

/// Which accelerator the built-in ONNX provider should use.
///
/// Only the built-in provider has a device: hashing is CPU-only by design and
/// remote providers own their own hardware. The value is still stored for every
/// embedding configuration so switching back to a built-in model keeps the
/// user's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EmbeddingDevice {
    /// Try the GPU execution provider and fall back to CPU when unusable.
    #[default]
    Auto,
    /// Use the CPU execution provider only.
    Cpu,
}

impl EmbeddingDevice {
    /// Every device choice, in canonical order (the default first).
    pub const ALL: [Self; 2] = [Self::Auto, Self::Cpu];

    /// The stable snake_case wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
        }
    }

    /// Parse a wire value case-insensitively; `None` for anything unknown.
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }
}

impl fmt::Display for EmbeddingDevice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// How much reasoning effort the user wants the model to spend.
///
/// `Auto` (the default, and the value of every older payload) means "follow the
/// model's own default": no reasoning field is added to a request. The other
/// levels are forwarded as-is, because only the model can decide whether it
/// understands them; nothing here claims a capability locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ReasoningEffort {
    /// Send nothing and let the model use its own default.
    #[default]
    Auto,
    /// A short, cheap reasoning budget.
    Low,
    /// A balanced reasoning budget.
    Medium,
    /// A generous reasoning budget.
    High,
    /// The largest reasoning budget the model offers.
    Max,
}

impl ReasoningEffort {
    /// Every effort level, in canonical order (the default first).
    pub const ALL: [Self; 5] = [Self::Auto, Self::Low, Self::Medium, Self::High, Self::Max];

    /// The accepted wire values, in canonical order.
    pub const WIRE_NAMES: [&'static str; 5] = ["auto", "low", "medium", "high", "max"];

    /// The stable snake_case wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }

    /// Parse a wire value case-insensitively; `None` for anything unknown.
    #[must_use]
    pub fn from_wire(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    /// Whether the request must stay silent about the effort level.
    #[must_use]
    pub fn is_auto(self) -> bool {
        self == Self::Auto
    }

    /// The value a chat request forwards, or `None` for [`Self::Auto`].
    #[must_use]
    pub fn request_value(self) -> Option<&'static str> {
        if self.is_auto() {
            None
        } else {
            Some(self.as_str())
        }
    }
}

impl fmt::Display for ReasoningEffort {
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
    /// Accelerator used by the built-in ONNX provider (`auto` or `cpu`).
    pub device: EmbeddingDevice,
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
            device: EmbeddingDevice::Auto,
        }
    }
}

impl EmbeddingSettings {
    /// Build and validate an embedding configuration.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` naming the offending setting.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        provider: EmbeddingProviderKind,
        model: impl Into<String>,
        dimensions: u32,
        base_url: impl Into<String>,
        api_key_env: impl Into<String>,
        timeout_seconds: f64,
        device: EmbeddingDevice,
    ) -> Result<Self> {
        Self {
            provider,
            model: model.into(),
            dimensions,
            base_url: base_url.into(),
            api_key_env: api_key_env.into(),
            timeout_seconds,
            device,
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
        let mut dimensions = dimensions;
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
            EmbeddingProviderKind::BuiltinOnnx => {
                if !base_url.is_empty() {
                    return Err(IwError::validation(
                        "embedding.base_url",
                        "embedding.base_url is not used by a built-in model",
                    ));
                }
                if !api_key_env.is_empty() {
                    return Err(IwError::validation(
                        "embedding.api_key_env",
                        "embedding.api_key_env is not used by a built-in model",
                    ));
                }
                let spec = crate::builtin::catalog::model(&model).ok_or_else(|| {
                    let allowed: Vec<&str> = crate::builtin::catalog::models()
                        .iter()
                        .map(|model| model.id)
                        .collect();
                    IwError::validation("embedding.model", "unknown built-in embedding model")
                        .with_detail("allowed", allowed)
                })?;
                if dimensions != spec.dimensions {
                    return Err(IwError::validation(
                        "embedding.dimensions",
                        "embedding.dimensions is fixed by the built-in model",
                    )
                    .with_detail("expected", spec.dimensions));
                }
                dimensions = spec.dimensions;
                spec.id.to_owned()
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
            device: self.device,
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
        let (default_model, default_dimensions) = match provider {
            EmbeddingProviderKind::BuiltinOnnx => {
                let spec = crate::builtin::catalog::default_model();
                (spec.id, spec.dimensions)
            }
            _ => (LOCAL_HASHING_MODEL, limits::LOCAL_HASHING_DIMENSIONS),
        };
        let model = optional_text(
            value,
            "model",
            "embedding.model",
            limits::MAX_SETTING_MODEL_CHARS,
        )?
        .unwrap_or_else(|| default_model.to_owned());
        let dimensions = decode_u32(
            value,
            "dimensions",
            "embedding.dimensions",
            limits::MIN_EMBEDDING_DIMENSIONS,
            limits::MAX_EMBEDDING_DIMENSIONS,
        )?
        .unwrap_or(default_dimensions);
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
        let device = decode_embedding_device(value)?;
        Self {
            provider,
            model,
            dimensions,
            base_url,
            api_key_env,
            timeout_seconds,
            device,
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
        map.insert(
            "device".to_owned(),
            Value::String(self.device.as_str().to_owned()),
        );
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
    /// How much reasoning the model should spend (`auto` sends nothing).
    pub reasoning_effort: ReasoningEffort,
    /// Whether image previews can be sent to this model.
    pub vision_enabled: bool,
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
            reasoning_effort: ReasoningEffort::Auto,
            vision_enabled: true,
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
            reasoning_effort: self.reasoning_effort,
            vision_enabled: self.vision_enabled,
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
        let reasoning_effort =
            decode_reasoning_effort(value, "llm.reasoning_effort")?.unwrap_or_default();
        let vision_enabled =
            decode_bool(value, "vision_enabled", "llm.vision_enabled")?.unwrap_or(true);
        Self {
            provider,
            model,
            enabled_models,
            base_url,
            api_key_env,
            temperature,
            max_tokens,
            timeout_seconds,
            reasoning_effort,
            vision_enabled,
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
        map.insert(
            "reasoning_effort".to_owned(),
            Value::String(self.reasoning_effort.as_str().to_owned()),
        );
        map.insert("vision_enabled".to_owned(), json!(self.vision_enabled));
        map
    }
}

/// One saved chat-model provider. Every field is non-secret.
///
/// `id` is a stable identifier generated by the UI (or, for a version-1
/// migration, equal to the provider kind). It names the independent credential
/// slot `llm_api_key:<id>` and must stay compatible with
/// [`inflow_storage::secrets::provider_secret_name`].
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
    /// How much reasoning the model should spend (`auto` sends nothing).
    pub reasoning_effort: ReasoningEffort,
    /// Whether image previews can be sent to this provider.
    pub vision_enabled: bool,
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
            reasoning_effort: self.reasoning_effort,
            vision_enabled: self.vision_enabled,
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
        if let Some(reasoning_effort) = decode_reasoning_effort(value, "provider.reasoning_effort")?
        {
            provider.reasoning_effort = reasoning_effort;
        }
        if let Some(vision_enabled) =
            decode_bool(value, "vision_enabled", "provider.vision_enabled")?
        {
            provider.vision_enabled = vision_enabled;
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
        map.insert(
            "reasoning_effort".to_owned(),
            Value::String(self.reasoning_effort.as_str().to_owned()),
        );
        map.insert("vision_enabled".to_owned(), json!(self.vision_enabled));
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
            reasoning_effort: self.reasoning_effort,
            vision_enabled: self.vision_enabled,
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
    /// Half-life in days of the recency decay applied after fusion; `0` = off.
    pub recency_half_life_days: f64,
    /// Multiplicative boost for hits whose category or a tag contains a query
    /// token; `0` = off.
    pub label_boost: f64,
    /// Lowest vector similarity kept before fusion; `0` = off.
    pub vector_min_similarity: f64,
    /// Multiplicative boost for hits that match an active memory demand; `0` =
    /// off (the default, so retrieval is unchanged until a user opts in).
    pub memory_demand_boost: f64,
    /// Number of active demand entries the boost considers.
    pub memory_demand_limit: u32,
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
            recency_half_life_days: 0.0,
            label_boost: 0.0,
            vector_min_similarity: 0.0,
            memory_demand_boost: 0.0,
            memory_demand_limit: 5,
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
        let recency_half_life_days =
            recency_half_life_in_range(self.recency_half_life_days, "recency_half_life_days")?;
        let label_boost = number_in_range(self.label_boost, "label_boost", 0.0, MAX_LABEL_BOOST)?;
        let vector_min_similarity = number_in_range(
            self.vector_min_similarity,
            "vector_min_similarity",
            0.0,
            MAX_VECTOR_MIN_SIMILARITY,
        )?;
        let memory_demand_boost = number_in_range(
            self.memory_demand_boost,
            "memory_demand_boost",
            0.0,
            MAX_MEMORY_DEMAND_BOOST,
        )?;
        let memory_demand_limit = u32_in_range(
            self.memory_demand_limit,
            "memory_demand_limit",
            MIN_MEMORY_DEMAND_LIMIT,
            MAX_MEMORY_DEMAND_LIMIT,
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
            recency_half_life_days,
            label_boost,
            vector_min_similarity,
            memory_demand_boost,
            memory_demand_limit,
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
        let recency_half_life_days = decode_number(
            value,
            "recency_half_life_days",
            "recency_half_life_days",
            0.0,
            MAX_RECENCY_HALF_LIFE_DAYS,
        )?
        .unwrap_or(defaults.recency_half_life_days);
        let label_boost = decode_number(value, "label_boost", "label_boost", 0.0, MAX_LABEL_BOOST)?
            .unwrap_or(defaults.label_boost);
        let vector_min_similarity = decode_number(
            value,
            "vector_min_similarity",
            "vector_min_similarity",
            0.0,
            MAX_VECTOR_MIN_SIMILARITY,
        )?
        .unwrap_or(defaults.vector_min_similarity);
        let memory_demand_boost = decode_number(
            value,
            "memory_demand_boost",
            "memory_demand_boost",
            0.0,
            MAX_MEMORY_DEMAND_BOOST,
        )?
        .unwrap_or(defaults.memory_demand_boost);
        let memory_demand_limit = decode_u32(
            value,
            "memory_demand_limit",
            "memory_demand_limit",
            MIN_MEMORY_DEMAND_LIMIT,
            MAX_MEMORY_DEMAND_LIMIT,
        )?
        .unwrap_or(defaults.memory_demand_limit);
        Self {
            embedding,
            providers,
            active_provider,
            fts_candidate_limit,
            vector_candidate_limit,
            context_max_chars,
            rrf_k,
            max_context_chunks_per_item,
            recency_half_life_days,
            label_boost,
            vector_min_similarity,
            memory_demand_boost,
            memory_demand_limit,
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
        map.insert(
            "recency_half_life_days".to_owned(),
            json!(self.recency_half_life_days),
        );
        map.insert("label_boost".to_owned(), json!(self.label_boost));
        map.insert(
            "vector_min_similarity".to_owned(),
            json!(self.vector_min_similarity),
        );
        map.insert(
            "memory_demand_boost".to_owned(),
            json!(self.memory_demand_boost),
        );
        map.insert(
            "memory_demand_limit".to_owned(),
            json!(self.memory_demand_limit),
        );
        map
    }

    /// [`RagSettings::to_dict`] wrapped as a JSON value.
    #[must_use]
    pub fn to_value(&self) -> Value {
        Value::Object(self.to_dict())
    }
}
