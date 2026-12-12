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
//!   "providers": [{"id": "go", "kind": "opencode_go", ...,
//!                  "reasoning_effort": "auto"}],
//!   "active_provider": "go",
//!   "llm": {"provider": "opencode_go", "model": "...", "reasoning_effort": "auto", ...},
//!   "fts_candidate_limit": 60, "vector_candidate_limit": 60,
//!   "context_max_chars": 6000, "rrf_k": 60,
//!   "max_context_chunks_per_item": 2,
//!   "recency_half_life_days": 0.0, "label_boost": 0.0,
//!   "vector_min_similarity": 0.0,
//!   "memory_demand_boost": 0.0, "memory_demand_limit": 5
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
//!   `secrets.json` store (`inflow_storage::secrets::SecretFile`) under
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

mod catalog;
mod secrets;
mod store;
mod types;
mod validation;

pub use catalog::{
    MAX_ENABLED_MODELS, MAX_ENVIRONMENT_NAME_CHARS, MAX_PROVIDERS, MAX_PROVIDER_LABEL_CHARS,
    MAX_PROVIDER_URL_CHARS, OLLAMA_BASE_URL, OLLAMA_LABEL, OPENAI_COMPATIBLE_LABEL,
    OPENCODE_GO_API_KEY_ENV, OPENCODE_GO_BASE_URL, OPENCODE_GO_LABEL, OPENCODE_GO_MODEL,
};
pub use secrets::{
    environment_key_present, provider_auth_status, provider_auth_status_from_env,
    provider_available, provider_available_from_env,
};
pub use store::{
    load_rag_settings, rag_settings_payload_is_legacy, save_rag_settings, RAG_SETTINGS_KEY,
    RAG_SETTINGS_VERSION,
};
pub use types::{
    ApiKeySource, EmbeddingDevice, EmbeddingProviderKind, EmbeddingSettings, LlmProvider,
    LlmSettings, ProviderAuthStatus, ProviderKind, RagSettings, ReasoningEffort,
};
pub use validation::{
    merge_rag_settings, merge_rag_settings_value, parse_reasoning_effort,
    resolve_chat_provider_kind, MAX_CANDIDATE_LIMIT, MAX_CONTEXT_CHUNKS_PER_ITEM,
    MAX_CONTEXT_MAX_CHARS, MAX_LABEL_BOOST, MAX_MAX_TOKENS, MAX_MEMORY_DEMAND_BOOST,
    MAX_MEMORY_DEMAND_LIMIT, MAX_RECENCY_HALF_LIFE_DAYS, MAX_RRF_K, MAX_TEMPERATURE,
    MAX_TIMEOUT_SECONDS, MAX_VECTOR_MIN_SIMILARITY, MIN_CANDIDATE_LIMIT,
    MIN_CONTEXT_CHUNKS_PER_ITEM, MIN_CONTEXT_MAX_CHARS, MIN_MAX_TOKENS, MIN_MEMORY_DEMAND_LIMIT,
    MIN_RECENCY_HALF_LIFE_DAYS, MIN_RRF_K, MIN_TEMPERATURE, MIN_TIMEOUT_SECONDS,
};
