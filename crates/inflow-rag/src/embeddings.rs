//! Deterministic local embeddings, remote embedding providers, vector helpers
//! and batch validation.
//!
//! The core must stay useful without a model download or network access, so the
//! default provider is the **local hashing embedder** of
//! `infoworld.rag.embeddings`: a lexical feature hasher (case-folded word
//! tokens plus CJK character unigrams and overlapping bigrams), not a semantic
//! model. It is bit-compatible with the Python implementation — same token
//! features, same BLAKE2b-64 location/sign, same sub-linear term frequency and
//! the same float64 normalisation before the vector is narrowed to `f32` — so a
//! data directory produced by either implementation yields the same similarity
//! ordering (`tests/embeddings.rs` pins Python-generated reference values).
//!
//! Remote providers are opt-in. [`OpenAICompatibleEmbedding`] and
//! [`OllamaEmbedding`] reuse the replaceable [`HttpTransport`] from
//! [`crate::http`], split input into bounded batches, validate the response
//! strictly and normalise every vector before storage. They never read a
//! database and never invent input: the request body contains only the texts
//! the caller passed. Credentials live in memory only: the configuration stores
//! an environment-variable name, and no error or `Debug` rendering includes a
//! key, header or the full response body. Cloud-policy filtering is an answer
//! layer concern (T6), not an embedding-provider concern.
//!
//! Vectors always leave a provider L2-normalised with a fixed width and finite
//! `f32` components, which is exactly the [`Embedder`] contract that
//! `inflow-storage` relies on when it compares stored vectors with a plain dot
//! product.
//!
//! ## Limits
//!
//! Dimensions must be 16–8192, one text at most 32,000 Unicode scalar values
//! and one call at most 1024 texts (all matching Python). The numeric values
//! live in `inflow-domain/limits.rs` and are re-exported here for provider callers.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use blake2::digest::consts::U8;
use blake2::{Blake2b, Digest};

use inflow_domain::error::{ErrorCode, IwError, Result};
pub use inflow_domain::limits::{
    DEFAULT_EMBED_BATCH_SIZE, LOCAL_HASHING_DIMENSIONS, MAX_EMBEDDING_DIMENSIONS,
    MAX_EMBEDDING_TEXTS, MAX_EMBEDDING_TEXT_CHARS, MAX_EMBED_BATCH, MIN_EMBEDDING_DIMENSIONS,
};
use inflow_domain::models::JsonMap;
use inflow_domain::redact_sensitive;
use inflow_storage::vectors::Embedder;
use serde_json::{json, Value};

use crate::contracts::EmbeddingProvider;
use crate::http::{HttpRequest, HttpTransport, ReqwestTransport};
use crate::settings::{
    EmbeddingProviderKind, EmbeddingSettings, MAX_TIMEOUT_SECONDS, MIN_TIMEOUT_SECONDS,
    OLLAMA_BASE_URL,
};

/// Stable provider id recorded on every embedding generation it builds.
pub const LOCAL_HASHING_PROVIDER_ID: &str = "local_hashing";

/// Model-name prefix; the full model is `hashing-v2-<dimensions>`.
pub const LOCAL_HASHING_MODEL: &str = "hashing-v2";

/// Weight of one CJK character unigram.
const CJK_UNIGRAM_WEIGHT: f64 = 0.5;

/// Weight of one overlapping CJK character bigram.
const CJK_BIGRAM_WEIGHT: f64 = 1.0;

/// Weight of one case-folded word token.
const WORD_WEIGHT: f64 = 1.0;

/// BLAKE2b digest width used to locate a feature (Python `digest_size=8`).
const DIGEST_BYTES: usize = 8;

/// Bit of the little-endian digest integer that selects the feature sign.
const SIGN_BIT: u32 = 63;

/// BLAKE2b with a fixed 8-byte output, the exact Python `blake2b(..., digest_size=8)`.
type Blake2b64 = Blake2b<U8>;

/// Deterministic offline feature hashing with the Python `HashingEmbedding`
/// semantics.
///
/// The provider is always available and always deterministic: the same text
/// produces the same vector on every call and on every machine. An empty (or
/// punctuation-only) text produces the all-zero vector of the configured width;
/// the model identity is unchanged in that case, exactly like Python.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashingEmbedding {
    dimensions: u32,
    model: String,
}

impl HashingEmbedding {
    /// The default provider: 384 dimensions, model `hashing-v2-384`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            dimensions: LOCAL_HASHING_DIMENSIONS,
            model: format!("{LOCAL_HASHING_MODEL}-{LOCAL_HASHING_DIMENSIONS}"),
        }
    }

    /// Build a provider with a custom width (16–8192).
    ///
    /// The model name follows the width, so two providers with different
    /// dimensions can never share an embedding generation.
    ///
    /// # Errors
    ///
    /// `invalid_embedding_dimensions` when `dimensions` is outside 16–8192.
    pub fn with_dimensions(dimensions: u32) -> Result<Self> {
        validate_dimensions(dimensions)?;
        Ok(Self {
            dimensions,
            model: format!("{LOCAL_HASHING_MODEL}-{dimensions}"),
        })
    }

    /// The configured vector width.
    #[must_use]
    pub fn dimensions(&self) -> u32 {
        self.dimensions
    }

    /// Embed one already-validated text.
    fn embed_one(&self, text: &str) -> Vec<f32> {
        let mut features = FeatureCounts::default();
        for token in word_tokens(text) {
            collect_token_features(&mut features, token);
        }

        let width = self.dimensions as usize;
        let mut accumulator = vec![0.0_f64; width];
        for (feature, count) in features.entries() {
            let digest = Blake2b64::digest(feature.as_bytes());
            let mut raw = [0_u8; DIGEST_BYTES];
            raw.copy_from_slice(&digest);
            let value = u64::from_le_bytes(raw);
            let index = (value % u64::from(self.dimensions)) as usize;
            let sign = if (value >> SIGN_BIT) & 1 == 0 {
                1.0
            } else {
                -1.0
            };
            // Sub-linear term frequency, standard for hashed features.
            accumulator[index] += sign * (1.0 + count.ln());
        }
        normalize_f64_to_f32(&accumulator)
    }
}

impl Default for HashingEmbedding {
    fn default() -> Self {
        Self::new()
    }
}

impl Embedder for HashingEmbedding {
    fn provider_id(&self) -> &str {
        LOCAL_HASHING_PROVIDER_ID
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn dimensions(&self) -> u32 {
        self.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        validate_texts(texts)?;
        Ok(texts
            .iter()
            .map(|text| self.embed_one(text))
            .collect::<Vec<_>>())
    }
}

impl EmbeddingProvider for HashingEmbedding {
    fn available(&self) -> bool {
        true
    }
}

// ----------------------------------------------------------------------
// Remote providers (opt-in; a request is sent only when one is invoked)
// ----------------------------------------------------------------------

/// Stable provider id of the OpenAI-compatible remote embedder.
pub const OPENAI_COMPATIBLE_PROVIDER_ID: &str = "openai_compatible";

/// Stable provider id of the Ollama remote embedder.
pub const OLLAMA_PROVIDER_ID: &str = "ollama";

/// Model used by [`OllamaEmbedding`] when no model is configured.
pub const DEFAULT_OLLAMA_EMBEDDING_MODEL: &str = "bge-m3";

/// Vector width the Python `OllamaEmbedding` assumes by default.
pub const DEFAULT_OLLAMA_EMBEDDING_DIMENSIONS: u32 = 1024;

/// Default timeout of one remote embedding request, matching Python.
pub const DEFAULT_REMOTE_EMBEDDING_TIMEOUT_SECONDS: f64 = 30.0;

/// Python `_clean_model` cap (the settings payload has a wider model budget).
const MAX_REMOTE_EMBEDDING_MODEL_CHARS: usize = 200;

/// Python `_clean_env_name` cap.
const MAX_REMOTE_API_KEY_ENV_CHARS: usize = 128;

/// Secret-free configuration of one remote embedding provider.
///
/// The configuration stores the *name* of the environment variable that may
/// hold the credential, never the credential itself. A request reads the
/// variable at call time and puts the value only into the in-memory
/// `Authorization` header; nothing is persisted or rendered in `Debug`.
#[derive(Clone)]
pub struct RemoteEmbeddingConfig {
    base_url: String,
    model: String,
    dimensions: u32,
    api_key_env: String,
    timeout_seconds: f64,
    batch_size: usize,
}

impl RemoteEmbeddingConfig {
    /// OpenAI-compatible defaults: no key, 30 s timeout, 32 texts per request.
    #[must_use]
    pub fn openai_compatible(
        base_url: impl Into<String>,
        model: impl Into<String>,
        dimensions: u32,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            dimensions,
            api_key_env: String::new(),
            timeout_seconds: DEFAULT_REMOTE_EMBEDDING_TIMEOUT_SECONDS,
            batch_size: DEFAULT_EMBED_BATCH_SIZE,
        }
    }

    /// The Python Ollama defaults: local server, `bge-m3`, 1024 dimensions.
    #[must_use]
    pub fn ollama() -> Self {
        Self::openai_compatible(
            OLLAMA_BASE_URL,
            DEFAULT_OLLAMA_EMBEDDING_MODEL,
            DEFAULT_OLLAMA_EMBEDDING_DIMENSIONS,
        )
    }

    /// Ollama with an explicit endpoint/model/width (settings-derived).
    #[must_use]
    pub fn ollama_with(
        base_url: impl Into<String>,
        model: impl Into<String>,
        dimensions: u32,
    ) -> Self {
        Self::openai_compatible(base_url, model, dimensions)
    }

    /// Name the environment variable that may hold the credential.
    #[must_use]
    pub fn with_api_key_env(mut self, name: impl Into<String>) -> Self {
        self.api_key_env = name.into();
        self
    }

    /// Override the request timeout in seconds.
    #[must_use]
    pub fn with_timeout_seconds(mut self, seconds: f64) -> Self {
        self.timeout_seconds = seconds;
        self
    }

    /// Override the number of texts sent in one HTTP request.
    #[must_use]
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    /// Canonicalise and validate the configuration.
    ///
    /// # Errors
    ///
    /// `invalid_embedding_dimensions`, or `invalid_rag_settings` for a bad
    /// endpoint, model, environment-variable name, timeout or batch size.
    pub fn normalized(self) -> Result<Self> {
        let base_url = clean_remote_base_url(&self.base_url)?;
        let model = clean_remote_model(&self.model)?;
        validate_dimensions(self.dimensions)?;
        let api_key_env = clean_remote_env_name(&self.api_key_env)?;
        let timeout_seconds = clean_remote_timeout(self.timeout_seconds)?;
        let batch_size = clean_remote_batch_size(self.batch_size)?;
        Ok(Self {
            base_url,
            model,
            dimensions: self.dimensions,
            api_key_env,
            timeout_seconds,
            batch_size,
        })
    }

    /// Canonical base URL (trailing slashes removed).
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Model identity sent to the endpoint.
    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Configured vector width.
    #[must_use]
    pub fn dimensions(&self) -> u32 {
        self.dimensions
    }

    /// Name of the environment variable that may hold the credential.
    #[must_use]
    pub fn api_key_env(&self) -> &str {
        &self.api_key_env
    }

    /// Request timeout in seconds.
    #[must_use]
    pub fn timeout_seconds(&self) -> f64 {
        self.timeout_seconds
    }

    /// Number of texts per HTTP request.
    #[must_use]
    pub fn batch_size(&self) -> usize {
        self.batch_size
    }
}

impl fmt::Debug for RemoteEmbeddingConfig {
    /// Structural summary only: the endpoint and environment variable name are
    /// configuration, but keeping them out of `Debug` makes accidental log
    /// capture of a credential-shaped URL impossible.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RemoteEmbeddingConfig")
            .field("model", &redact_sensitive(&self.model, 200))
            .field("dimensions", &self.dimensions)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("batch_size", &self.batch_size)
            .finish()
    }
}

/// OpenAI-compatible embedding: `POST {base_url}/embeddings`.
///
/// Requests are batched (default 32, hard cap 64). Response `data` entries must
/// carry exactly the indices `0..batch_len-1`; they are reordered by `index`,
/// so the caller's input order is preserved even when the server answers out of
/// order. Every returned vector is validated, L2-normalised and required to
/// match the configured width before it can reach storage.
#[derive(Clone)]
pub struct OpenAICompatibleEmbedding {
    config: RemoteEmbeddingConfig,
    transport: Arc<dyn HttpTransport>,
}

impl OpenAICompatibleEmbedding {
    /// Build the production provider (creates the shared `reqwest` transport).
    ///
    /// # Errors
    ///
    /// `invalid_embedding_dimensions` / `invalid_rag_settings`, or
    /// `model_http_error` when the HTTP client cannot be created.
    pub fn new(config: RemoteEmbeddingConfig) -> Result<Self> {
        Self::with_transport(config, Arc::new(ReqwestTransport::new()?))
    }

    /// Build the provider against an injected transport (tests, future reuse).
    ///
    /// # Errors
    ///
    /// `invalid_embedding_dimensions` / `invalid_rag_settings`.
    pub fn with_transport(
        config: RemoteEmbeddingConfig,
        transport: Arc<dyn HttpTransport>,
    ) -> Result<Self> {
        Ok(Self {
            config: config.normalized()?,
            transport,
        })
    }

    /// The canonical secret-free configuration.
    #[must_use]
    pub fn config(&self) -> &RemoteEmbeddingConfig {
        &self.config
    }

    fn embed_validated(&self, texts: &[String], field: &str) -> Result<Vec<Vec<f32>>> {
        embed_openai(&self.config, self.transport.as_ref(), texts, field)
    }
}

impl fmt::Debug for OpenAICompatibleEmbedding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenAICompatibleEmbedding")
            .field("provider_id", &OPENAI_COMPATIBLE_PROVIDER_ID)
            .field("model", &redact_sensitive(&self.config.model, 200))
            .field("dimensions", &self.config.dimensions)
            .field("timeout_seconds", &self.config.timeout_seconds)
            .field("batch_size", &self.config.batch_size)
            .finish()
    }
}

impl Embedder for OpenAICompatibleEmbedding {
    fn provider_id(&self) -> &str {
        OPENAI_COMPATIBLE_PROVIDER_ID
    }

    fn is_remote(&self) -> bool {
        !is_loopback_url(&self.config.base_url)
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn dimensions(&self) -> u32 {
        self.config.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        validate_texts(texts)?;
        self.embed_validated(texts, "documents")
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        validate_text(query, "query")?;
        single_query_vector(
            self.embed_validated(&[query.to_owned()], "query")?,
            self.provider_id(),
        )
    }
}

impl EmbeddingProvider for OpenAICompatibleEmbedding {
    fn available(&self) -> bool {
        openai_available(&self.config)
    }
}

/// Ollama embedding: `POST {base_url}/api/embed`.
///
/// A local Ollama server needs no credential, so the provider is available as
/// soon as a base URL and model are configured. If `api_key_env` is set and the
/// variable is non-empty, the same `Authorization` header as the
/// OpenAI-compatible provider is sent; otherwise none is.
#[derive(Clone)]
pub struct OllamaEmbedding {
    config: RemoteEmbeddingConfig,
    transport: Arc<dyn HttpTransport>,
}

impl OllamaEmbedding {
    /// Build the production provider with the Python Ollama defaults.
    ///
    /// # Errors
    ///
    /// `model_http_error` when the HTTP client cannot be created.
    pub fn new(config: RemoteEmbeddingConfig) -> Result<Self> {
        Self::with_transport(config, Arc::new(ReqwestTransport::new()?))
    }

    /// Build the provider against an injected transport (tests, future reuse).
    ///
    /// # Errors
    ///
    /// `invalid_embedding_dimensions` / `invalid_rag_settings`.
    pub fn with_transport(
        config: RemoteEmbeddingConfig,
        transport: Arc<dyn HttpTransport>,
    ) -> Result<Self> {
        Ok(Self {
            config: config.normalized()?,
            transport,
        })
    }

    /// The canonical secret-free configuration.
    #[must_use]
    pub fn config(&self) -> &RemoteEmbeddingConfig {
        &self.config
    }

    fn embed_validated(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        embed_ollama(&self.config, self.transport.as_ref(), texts)
    }
}

impl fmt::Debug for OllamaEmbedding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OllamaEmbedding")
            .field("provider_id", &OLLAMA_PROVIDER_ID)
            .field("model", &redact_sensitive(&self.config.model, 200))
            .field("dimensions", &self.config.dimensions)
            .field("timeout_seconds", &self.config.timeout_seconds)
            .field("batch_size", &self.config.batch_size)
            .finish()
    }
}

impl Embedder for OllamaEmbedding {
    fn provider_id(&self) -> &str {
        OLLAMA_PROVIDER_ID
    }

    fn is_remote(&self) -> bool {
        !is_loopback_url(&self.config.base_url)
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn dimensions(&self) -> u32 {
        self.config.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        validate_texts(texts)?;
        self.embed_validated(texts)
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        validate_text(query, "query")?;
        single_query_vector(
            self.embed_validated(&[query.to_owned()])?,
            self.provider_id(),
        )
    }
}

impl EmbeddingProvider for OllamaEmbedding {
    fn available(&self) -> bool {
        ollama_available(&self.config)
    }
}

/// Build the provider selected by `settings.provider`.
///
/// The default [`EmbeddingSettings`] is the offline local hashing embedder;
/// remote providers create the production transport lazily, only for the
/// remote arms.
///
/// # Errors
///
/// `invalid_embedding_dimensions` / `invalid_rag_settings`, or
/// `model_http_error` when the HTTP client cannot be created.
pub fn build_embedding_provider(
    settings: &EmbeddingSettings,
) -> Result<Arc<dyn EmbeddingProvider>> {
    build_embedding_provider_for(settings.provider, settings, None, None)
}

/// Build a provider that can resolve a built-in ONNX model directory.
///
/// `models_root` is the parent directory holding one subdirectory per built-in
/// model (`<data>/models/embeddings`). It is ignored by every non-built-in
/// provider, so callers can pass it unconditionally.
///
/// # Errors
///
/// The same errors as [`build_embedding_provider`], plus
/// `embedding_unavailable` when a built-in provider is requested without a
/// model root or with an unknown catalog id.
pub fn build_embedding_provider_with_models(
    settings: &EmbeddingSettings,
    models_root: Option<&std::path::Path>,
) -> Result<Arc<dyn EmbeddingProvider>> {
    build_embedding_provider_for(settings.provider, settings, None, models_root)
}

/// Build a provider from a raw storage wire name plus settings.
///
/// [`EmbeddingSettings`] already carries a typed provider, so the plain
/// [`build_embedding_provider`] cannot receive an unknown kind. This entry keeps
/// the Python-compatible behaviour for a caller holding a legacy string: an
/// unknown name is `invalid_rag_settings`, with the rejected value passed
/// through [`redact_sensitive`] so a path-shaped value is not echoed.
///
/// # Errors
///
/// `invalid_rag_settings` for an unknown provider name, plus the errors of
/// [`build_embedding_provider`].
pub fn build_embedding_provider_from_name(
    name: &str,
    settings: &EmbeddingSettings,
) -> Result<Arc<dyn EmbeddingProvider>> {
    let kind = EmbeddingProviderKind::from_wire(name).ok_or_else(|| {
        IwError::new(ErrorCode::InvalidRagSettings, "unknown embedding provider")
            .with_detail("provider", redact_sensitive(name, 64))
    })?;
    build_embedding_provider_for(kind, settings, None, None)
}

/// Build a provider against an injected transport (tests and future reuse).
///
/// The local arm ignores the transport; the remote arms validate the settings
/// exactly like [`build_embedding_provider`].
///
/// # Errors
///
/// `invalid_embedding_dimensions` / `invalid_rag_settings`.
pub fn build_embedding_provider_with_transport(
    settings: &EmbeddingSettings,
    transport: Arc<dyn HttpTransport>,
) -> Result<Arc<dyn EmbeddingProvider>> {
    build_embedding_provider_for(settings.provider, settings, Some(transport), None)
}

fn build_embedding_provider_for(
    kind: EmbeddingProviderKind,
    settings: &EmbeddingSettings,
    transport: Option<Arc<dyn HttpTransport>>,
    models_root: Option<&std::path::Path>,
) -> Result<Arc<dyn EmbeddingProvider>> {
    match kind {
        EmbeddingProviderKind::LocalHashing => Ok(Arc::new(HashingEmbedding::with_dimensions(
            settings.dimensions,
        )?)),
        EmbeddingProviderKind::BuiltinOnnx => {
            let spec = crate::builtin::catalog::model(&settings.model).ok_or_else(|| {
                IwError::new(
                    ErrorCode::EmbeddingUnavailable,
                    "unknown built-in embedding model",
                )
                .with_detail("model", settings.model.clone())
            })?;
            if settings.dimensions != spec.dimensions {
                return Err(IwError::new(
                    ErrorCode::EmbeddingDimensionMismatch,
                    "built-in embedding dimensions do not match the catalog",
                )
                .with_detail("expected", spec.dimensions)
                .with_detail("actual", settings.dimensions));
            }
            let root = models_root.ok_or_else(|| {
                IwError::new(
                    ErrorCode::EmbeddingUnavailable,
                    "built-in embedding models are not configured",
                )
            })?;
            Ok(crate::builtin::provider::shared_provider(
                spec,
                root.join(spec.id),
                settings.device,
            ))
        }
        EmbeddingProviderKind::OpenAiCompatible => {
            let transport = match transport {
                Some(transport) => transport,
                None => Arc::new(ReqwestTransport::new()?),
            };
            Ok(Arc::new(OpenAICompatibleEmbedding::with_transport(
                remote_config_from_settings(settings),
                transport,
            )?))
        }
        EmbeddingProviderKind::Ollama => {
            let transport = match transport {
                Some(transport) => transport,
                None => Arc::new(ReqwestTransport::new()?),
            };
            let mut config = remote_config_from_settings(settings);
            if config.base_url.trim().is_empty() {
                config.base_url = OLLAMA_BASE_URL.to_owned();
            }
            if config.model.trim().is_empty() {
                config.model = DEFAULT_OLLAMA_EMBEDDING_MODEL.to_owned();
            }
            Ok(Arc::new(OllamaEmbedding::with_transport(
                config, transport,
            )?))
        }
    }
}

fn remote_config_from_settings(settings: &EmbeddingSettings) -> RemoteEmbeddingConfig {
    RemoteEmbeddingConfig {
        base_url: settings.base_url.clone(),
        model: settings.model.clone(),
        dimensions: settings.dimensions,
        api_key_env: settings.api_key_env.clone(),
        timeout_seconds: settings.timeout_seconds,
        batch_size: DEFAULT_EMBED_BATCH_SIZE,
    }
}

// ----------------------------------------------------------------------
// Remote provider internals
// ----------------------------------------------------------------------

fn api_key(config: &RemoteEmbeddingConfig) -> Option<String> {
    let name = config.api_key_env.trim();
    if name.is_empty() {
        return None;
    }
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Whether a configured endpoint stays on this machine.
///
/// Loopback providers (default Ollama, LM Studio, a local vLLM/TEI) may index
/// `local_only` items: the bytes never leave the host. Anything else — including
/// a private-LAN address — is treated as remote. A URL that cannot be parsed is
/// conservatively remote.
fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    match parsed.host_str() {
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]") => true,
        Some(host) => host.starts_with("127."),
        None => false,
    }
}

fn openai_available(config: &RemoteEmbeddingConfig) -> bool {
    !config.base_url.is_empty()
        && !config.model.is_empty()
        && (config.api_key_env.is_empty() || api_key(config).is_some())
}

fn ollama_available(config: &RemoteEmbeddingConfig) -> bool {
    !config.base_url.is_empty() && !config.model.is_empty()
}

fn embed_openai(
    config: &RemoteEmbeddingConfig,
    transport: &dyn HttpTransport,
    texts: &[String],
    field: &str,
) -> Result<Vec<Vec<f32>>> {
    if !openai_available(config) {
        return Err(embedding_unavailable(OPENAI_COMPATIBLE_PROVIDER_ID));
    }
    let mut vectors = Vec::with_capacity(texts.len());
    for batch in texts.chunks(config.batch_size) {
        let request = HttpRequest::post(
            format!("{}/embeddings", config.base_url),
            json!({"model": &config.model, "input": batch}),
            config.timeout_seconds,
        );
        let response = transport
            .post_json(&with_authorization(config, request))
            .map_err(|error| remote_provider_error(OPENAI_COMPATIBLE_PROVIDER_ID, &error))?;
        vectors.extend(parse_openai_embeddings(
            &response,
            batch.len(),
            config.dimensions,
            field,
            OPENAI_COMPATIBLE_PROVIDER_ID,
        )?);
    }
    Ok(vectors)
}

fn embed_ollama(
    config: &RemoteEmbeddingConfig,
    transport: &dyn HttpTransport,
    texts: &[String],
) -> Result<Vec<Vec<f32>>> {
    if !ollama_available(config) {
        return Err(embedding_unavailable(OLLAMA_PROVIDER_ID));
    }
    let mut vectors = Vec::with_capacity(texts.len());
    for batch in texts.chunks(config.batch_size) {
        let request = HttpRequest::post(
            format!("{}/api/embed", config.base_url),
            json!({"model": &config.model, "input": batch}),
            config.timeout_seconds,
        );
        let response = transport
            .post_json(&with_authorization(config, request))
            .map_err(|error| remote_provider_error(OLLAMA_PROVIDER_ID, &error))?;
        vectors.extend(parse_ollama_embeddings(
            &response,
            batch.len(),
            config.dimensions,
            OLLAMA_PROVIDER_ID,
        )?);
    }
    Ok(vectors)
}

fn with_authorization(config: &RemoteEmbeddingConfig, request: HttpRequest) -> HttpRequest {
    match api_key(config) {
        Some(key) => request.with_header("Authorization", format!("Bearer {key}")),
        None => request,
    }
}

fn parse_openai_embeddings(
    response: &JsonMap,
    expected_count: usize,
    dimensions: u32,
    field: &str,
    provider: &str,
) -> Result<Vec<Vec<f32>>> {
    let data = match response.get("data") {
        Some(Value::Array(items)) if items.len() == expected_count => items,
        _ => {
            return Err(payload_error(
                provider,
                Some(field),
                "embedding endpoint returned an unexpected payload",
            ))
        }
    };
    let mut slots: Vec<Option<Vec<f32>>> = vec![None; expected_count];
    for item in data {
        let Value::Object(entry) = item else {
            return Err(index_error(provider));
        };
        let index = match entry.get("index") {
            Some(Value::Number(number)) => number
                .as_u64()
                .and_then(|value| usize::try_from(value).ok()),
            _ => None,
        };
        let Some(slot) = index.and_then(|index| slots.get_mut(index)) else {
            return Err(index_error(provider));
        };
        if slot.is_some() {
            return Err(index_error(provider));
        }
        let vector = finish_openai_vector(entry.get("embedding"), dimensions, provider)?;
        *slot = Some(vector);
    }
    let mut vectors = Vec::with_capacity(expected_count);
    for (index, slot) in slots.into_iter().enumerate() {
        match slot {
            Some(vector) => vectors.push(vector),
            None => {
                return Err(index_error(provider)
                    .with_detail("missing_index", u64::try_from(index).unwrap_or(u64::MAX)))
            }
        }
    }
    Ok(vectors)
}

fn finish_openai_vector(
    value: Option<&Value>,
    dimensions: u32,
    provider: &str,
) -> Result<Vec<f32>> {
    let Some(value) = value.filter(|value| value.is_array()) else {
        return Err(IwError::new(
            ErrorCode::EmbeddingProviderError,
            "embedding endpoint returned an invalid vector",
        )
        .with_detail("provider", provider));
    };
    let vector = normalize_json_vector(value, "vector")?;
    ensure_dimensions(dimensions, vector.len())?;
    Ok(vector)
}

fn parse_ollama_embeddings(
    response: &JsonMap,
    expected_count: usize,
    dimensions: u32,
    provider: &str,
) -> Result<Vec<Vec<f32>>> {
    let embeddings = match response.get("embeddings") {
        Some(Value::Array(items)) if items.len() == expected_count => items,
        _ => {
            return Err(payload_error(
                provider,
                None,
                "Ollama returned an unexpected embedding payload",
            ))
        }
    };
    let mut vectors = Vec::with_capacity(expected_count);
    for value in embeddings {
        let vector = normalize_json_vector(value, "vector")?;
        ensure_dimensions(dimensions, vector.len())?;
        vectors.push(vector);
    }
    Ok(vectors)
}

fn normalize_json_vector(value: &Value, field: &str) -> Result<Vec<f32>> {
    let Value::Array(items) = value else {
        return Err(
            embedding_error("embedding vector must contain numbers").with_detail("field", field)
        );
    };
    if items.is_empty() {
        return Err(
            embedding_error("embedding vector must not be empty").with_detail("field", field)
        );
    }
    let mut components = Vec::with_capacity(items.len());
    for item in items {
        let Some(component) = item.as_f64() else {
            return Err(embedding_error("embedding vector must contain numbers")
                .with_detail("field", field));
        };
        if !component.is_finite() {
            return Err(
                embedding_error("embedding vector contains a non-finite value")
                    .with_detail("field", field),
            );
        }
        components.push(component);
    }
    let norm = components
        .iter()
        .map(|component| component * component)
        .sum::<f64>()
        .sqrt();
    if norm <= 0.0 {
        return Ok(vec![0.0; components.len()]);
    }
    Ok(components
        .iter()
        .map(|component| (component / norm) as f32)
        .collect())
}

fn ensure_dimensions(expected: u32, actual: usize) -> Result<()> {
    if actual != usize::try_from(expected).unwrap_or(usize::MAX) {
        return Err(IwError::new(
            ErrorCode::EmbeddingDimensionMismatch,
            "embedding dimensions do not match the configured value",
        )
        .with_detail("expected", expected)
        .with_detail("actual", u64::try_from(actual).unwrap_or(u64::MAX)));
    }
    Ok(())
}

fn single_query_vector(mut vectors: Vec<Vec<f32>>, provider: &str) -> Result<Vec<f32>> {
    if vectors.len() == 1 {
        if let Some(vector) = vectors.pop() {
            return Ok(vector);
        }
    }
    Err(IwError::new(
        ErrorCode::EmbeddingProviderError,
        "embedding provider returned a wrong number of query vectors",
    )
    .with_detail("provider", provider))
}

fn embedding_unavailable(provider: &str) -> IwError {
    IwError::new(
        ErrorCode::EmbeddingUnavailable,
        "embedding provider is not configured",
    )
    .with_detail("provider", provider)
}

fn remote_provider_error(provider: &str, error: &IwError) -> IwError {
    let mut wrapped = IwError::new(ErrorCode::EmbeddingProviderError, error.message())
        .with_detail("provider", provider);
    if let Some(status) = error.details().get("status").and_then(Value::as_u64) {
        wrapped = wrapped.with_detail("status", status);
    }
    wrapped
}

fn payload_error(provider: &str, field: Option<&str>, message: &str) -> IwError {
    let mut error =
        IwError::new(ErrorCode::EmbeddingProviderError, message).with_detail("provider", provider);
    if let Some(field) = field {
        error = error.with_detail("field", field);
    }
    error
}

fn index_error(provider: &str) -> IwError {
    payload_error(
        provider,
        Some("index"),
        "embedding endpoint returned an unexpected payload",
    )
}

fn clean_remote_base_url(raw: &str) -> Result<String> {
    let cleaned = raw.trim().trim_end_matches('/').to_owned();
    if !cleaned.is_empty() {
        let lowered = cleaned.to_ascii_lowercase();
        if !lowered.starts_with("http://") && !lowered.starts_with("https://") {
            return Err(invalid_rag_settings(
                "base_url must start with http:// or https://",
            ));
        }
    }
    Ok(cleaned)
}

fn clean_remote_model(raw: &str) -> Result<String> {
    let cleaned = raw.trim().to_owned();
    if cleaned.chars().count() > MAX_REMOTE_EMBEDDING_MODEL_CHARS {
        return Err(invalid_rag_settings("model must be at most 200 characters"));
    }
    Ok(cleaned)
}

fn clean_remote_env_name(raw: &str) -> Result<String> {
    let cleaned = raw.trim().to_owned();
    if cleaned.is_empty() {
        return Ok(cleaned);
    }
    let mut characters = cleaned.chars();
    let first_ok = characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic() || character == '_');
    let rest_ok = characters.all(|character| character.is_ascii_alphanumeric() || character == '_');
    if cleaned.chars().count() > MAX_REMOTE_API_KEY_ENV_CHARS || !first_ok || !rest_ok {
        return Err(invalid_rag_settings(
            "api_key_env must be an environment variable name",
        ));
    }
    Ok(cleaned)
}

fn clean_remote_timeout(raw: f64) -> Result<f64> {
    if !raw.is_finite() || !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&raw) {
        return Err(invalid_rag_settings(
            "timeout_seconds must be between 1 and 300",
        ));
    }
    Ok(raw)
}

fn clean_remote_batch_size(raw: usize) -> Result<usize> {
    if !(1..=MAX_EMBED_BATCH).contains(&raw) {
        return Err(invalid_rag_settings(format!(
            "batch_size must be between 1 and {MAX_EMBED_BATCH}"
        )));
    }
    Ok(raw)
}

fn invalid_rag_settings(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::InvalidRagSettings, message)
}

// ----------------------------------------------------------------------
// Vector helpers
// ----------------------------------------------------------------------

/// Validate, convert to `f32` and L2-normalise a vector.
///
/// An all-zero vector normalises to zeros (Python returns zeros instead of
/// failing), non-finite components are rejected and an empty vector is invalid.
///
/// # Errors
///
/// `embedding_error` for an empty or non-finite vector.
pub fn normalize_vector(vector: &[f32]) -> Result<Vec<f32>> {
    if vector.is_empty() {
        return Err(
            embedding_error("embedding vector must not be empty").with_detail("field", "vector")
        );
    }
    if vector.iter().any(|component| !component.is_finite()) {
        return Err(
            embedding_error("embedding vector contains a non-finite value")
                .with_detail("field", "vector"),
        );
    }
    Ok(normalize_f32(vector))
}

/// Cosine similarity of two vectors (already-normalised, so a plain dot product).
///
/// # Errors
///
/// `embedding_dimension_mismatch` when the two vectors have different lengths.
pub fn cosine_similarity(left: &[f32], right: &[f32]) -> Result<f64> {
    if left.len() != right.len() {
        return Err(embedding_dimension_mismatch(left.len(), right.len()));
    }
    Ok(left
        .iter()
        .zip(right)
        .map(|(a, b)| f64::from(*a) * f64::from(*b))
        .sum())
}

/// Validate one embedding text (at most 32,000 Unicode scalar values).
///
/// # Errors
///
/// `embedding_error` with `details["field"]` and `details["maximum"]` when the
/// text is too long.
pub fn validate_text(text: &str, field: &str) -> Result<()> {
    if text.chars().count() > MAX_EMBEDDING_TEXT_CHARS {
        return Err(embedding_error("text exceeds the embedding length limit")
            .with_detail("field", field)
            .with_detail("maximum", MAX_EMBEDDING_TEXT_CHARS));
    }
    Ok(())
}

/// Validate a whole embedding batch (1–1024 texts, each within the text limit).
///
/// # Errors
///
/// `embedding_error` for an empty or oversized batch and for an oversized text
/// (with the `texts[<index>]` field in `details`).
pub fn validate_texts(texts: &[String]) -> Result<()> {
    if texts.is_empty() {
        return Err(embedding_error("texts must not be empty"));
    }
    if texts.len() > MAX_EMBEDDING_TEXTS {
        return Err(embedding_error("too many texts in one embedding call")
            .with_detail("maximum", MAX_EMBEDDING_TEXTS));
    }
    for (index, text) in texts.iter().enumerate() {
        validate_text(text, &format!("texts[{index}]"))?;
    }
    Ok(())
}

/// Validate an embedding width (16–8192).
///
/// # Errors
///
/// `invalid_embedding_dimensions` when `dimensions` is outside the range.
pub fn validate_dimensions(dimensions: u32) -> Result<()> {
    if !(MIN_EMBEDDING_DIMENSIONS..=MAX_EMBEDDING_DIMENSIONS).contains(&dimensions) {
        return Err(IwError::new(
            ErrorCode::InvalidEmbeddingDimensions,
            format!(
                "dimensions must be an integer between {MIN_EMBEDDING_DIMENSIONS} and \
                 {MAX_EMBEDDING_DIMENSIONS}"
            ),
        ));
    }
    Ok(())
}

// ----------------------------------------------------------------------
// Hashing internals
// ----------------------------------------------------------------------

/// Ordered feature counts: insertion order is the feature's first-seen order,
/// matching Python's `dict` iteration order (only relevant for the rounding of
/// two features that collide on the same dimension).
#[derive(Default)]
struct FeatureCounts {
    order: Vec<String>,
    counts: HashMap<String, f64>,
}

impl FeatureCounts {
    fn add(&mut self, feature: &str, weight: f64) {
        if let Some(count) = self.counts.get_mut(feature) {
            *count += weight;
            return;
        }
        self.counts.insert(feature.to_owned(), weight);
        self.order.push(feature.to_owned());
    }

    fn entries(&self) -> impl Iterator<Item = (&str, f64)> {
        self.order.iter().filter_map(|feature| {
            self.counts
                .get(feature)
                .map(|count| (feature.as_str(), *count))
        })
    }
}

/// Append the features of one `\w+` token, replicating Python `_embed_one`.
///
/// A token containing CJK characters contributes every maximal CJK run as
/// char-unigrams (0.5 each) and overlapping bigrams (1.0 each), plus the
/// non-CJK remainder of the whole token as one case-folded word feature. A token
/// without CJK contributes one case-folded word feature.
fn collect_token_features(features: &mut FeatureCounts, token: &str) {
    let mut runs: Vec<String> = Vec::new();
    let mut remainder = String::new();
    let mut previous_cjk = false;
    for character in token.chars() {
        if is_cjk(character) {
            if previous_cjk {
                if let Some(run) = runs.last_mut() {
                    run.push(character);
                }
            } else {
                runs.push(character.to_string());
            }
            previous_cjk = true;
        } else {
            remainder.push(character);
            previous_cjk = false;
        }
    }

    if runs.is_empty() {
        features.add(&casefold(token), WORD_WEIGHT);
        return;
    }
    for run in &runs {
        let characters: Vec<char> = run.chars().collect();
        for character in &characters {
            features.add(&character.to_string(), CJK_UNIGRAM_WEIGHT);
        }
        for pair in characters.windows(2) {
            let feature: String = pair.iter().collect();
            features.add(&feature, CJK_BIGRAM_WEIGHT);
        }
    }
    // Python strips only whitespace, which cannot occur inside a `\w+` token;
    // keeping the guard mirrors the reference implementation.
    let remainder = remainder.trim();
    if !remainder.is_empty() {
        features.add(&casefold(remainder), WORD_WEIGHT);
    }
}

/// Unicode word tokens, the Rust equivalent of Python `re.findall(r"\w+")`.
///
/// Python's `\w` is `str.isalnum()` plus `_`; `char::is_alphanumeric()` is the
/// same classification for the alphabets this project stores.
fn word_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .filter(|token| !token.is_empty())
}

/// Whether `character` belongs to the CJK ranges of Python `_CJK_RE`.
fn is_cjk(character: char) -> bool {
    matches!(
        u32::from(character),
        0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xAC00..=0xD7AF
            | 0x2_0000..=0x2_FA1F
    )
}

/// Python-compatible case folding for the word features.
///
/// Lowercasing plus the full-case-folding expansions that matter to text
/// search (German `ß`/`ẞ`, Greek final sigma and the Latin ligatures). Everything
/// else folds exactly like Unicode lowercase, which is what Python
/// `str.casefold()` returns for the overwhelming majority of code points.
fn casefold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for character in text.chars() {
        for lowered in character.to_lowercase() {
            match lowered {
                'ß' => folded.push_str("ss"),
                'ς' => folded.push('σ'),
                'ﬀ' => folded.push_str("ff"),
                'ﬁ' => folded.push_str("fi"),
                'ﬂ' => folded.push_str("fl"),
                'ﬃ' => folded.push_str("ffi"),
                'ﬄ' => folded.push_str("ffl"),
                'ﬅ' | 'ﬆ' => folded.push_str("st"),
                _ => folded.push(lowered),
            }
        }
    }
    folded
}

/// L2-normalise already-finite `f32` values (zero norm stays zero).
fn normalize_f32(vector: &[f32]) -> Vec<f32> {
    let norm = vector
        .iter()
        .map(|component| f64::from(*component) * f64::from(*component))
        .sum::<f64>()
        .sqrt();
    if norm <= 0.0 {
        return vec![0.0; vector.len()];
    }
    vector
        .iter()
        .map(|component| (f64::from(*component) / norm) as f32)
        .collect()
}

/// L2-normalise an accumulator in `f64`, then narrow to the exported `f32`
/// (Python normalises in float64 and only `struct.pack` narrows afterwards).
fn normalize_f64_to_f32(values: &[f64]) -> Vec<f32> {
    let norm = values
        .iter()
        .map(|component| component * component)
        .sum::<f64>()
        .sqrt();
    if norm <= 0.0 {
        return vec![0.0; values.len()];
    }
    values
        .iter()
        .map(|component| (component / norm) as f32)
        .collect()
}

fn embedding_error(message: impl Into<String>) -> IwError {
    IwError::new(ErrorCode::EmbeddingError, message)
}

fn embedding_dimension_mismatch(expected: usize, actual: usize) -> IwError {
    IwError::new(
        ErrorCode::EmbeddingDimensionMismatch,
        "embedding dimensions do not match",
    )
    .with_detail("left", expected)
    .with_detail("right", actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_embedding_endpoints_are_not_remote() {
        for url in [
            "http://127.0.0.1:11434",
            "http://127.0.0.1:1234/v1",
            "http://localhost:11434",
            "http://[::1]:8080/v1",
        ] {
            assert!(is_loopback_url(url), "{url} must stay local");
        }
        for url in [
            "https://api.openai.com/v1",
            "http://192.168.1.5:11434",
            "http://10.0.0.8:8000/v1",
            "not a url",
        ] {
            assert!(!is_loopback_url(url), "{url} must be remote");
        }
    }

    #[test]
    fn tokenization_keeps_underscores_and_letters() {
        assert_eq!(
            word_tokens("Hello_world 向量召回 pdf文档").collect::<Vec<_>>(),
            vec!["Hello_world", "向量召回", "pdf文档"]
        );
    }

    #[test]
    fn cjk_ranges_match_the_python_expression() {
        for character in ['あ', 'ア', '中', '豈', '한', '𠀋'] {
            assert!(is_cjk(character), "{character} must be CJK");
        }
        for character in ['a', '1', 'é', '،'] {
            assert!(!is_cjk(character), "{character} must not be CJK");
        }
    }

    #[test]
    fn casefold_expands_the_search_relevant_special_cases() {
        assert_eq!(casefold("PDF"), "pdf");
        assert_eq!(casefold("Straße"), "strasse");
        assert_eq!(casefold("ΣΟΦΟΣ"), "σοφοσ");
        assert_eq!(casefold("ﬃ"), "ffi");
    }

    #[test]
    fn zero_vector_normalises_to_zero_and_stays_finite() {
        assert_eq!(
            normalize_vector(&[0.0, 0.0, 0.0]).expect("zeros stay zeros"),
            vec![0.0, 0.0, 0.0]
        );
        let normalized = normalize_vector(&[3.0, 4.0]).expect("normalises");
        assert!((normalized[0] - 0.6).abs() < 1e-6);
        assert!((normalized[1] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn dimension_validation_reports_the_stable_code() {
        for dimensions in [0, 15, 8_193, u32::MAX] {
            assert_eq!(
                validate_dimensions(dimensions)
                    .expect_err("invalid width")
                    .code(),
                ErrorCode::InvalidEmbeddingDimensions
            );
        }
        assert!(validate_dimensions(MIN_EMBEDDING_DIMENSIONS).is_ok());
        assert!(validate_dimensions(MAX_EMBEDDING_DIMENSIONS).is_ok());
    }
}
