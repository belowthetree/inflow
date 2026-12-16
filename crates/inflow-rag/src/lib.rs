//! Local-first retrieval, answer and model-provider contracts.
//!
//! Implementations arrive in the reviewed M4 batches. No caller gets a second
//! storage/vector abstraction: the crate uses `inflow-storage` and `inflow-domain` types.

pub mod answer;
pub mod builtin;
pub mod chat;
pub mod contracts;
pub mod embed_handler;
pub mod embeddings;
pub mod http;
pub mod hybrid;
pub mod settings;

pub use answer::{
    no_answer_text, AnswerService, DEFAULT_ANSWER_LIMIT, DEGRADED_CLOUD_POLICY_EXCLUDED,
    INSUFFICIENT_EVIDENCE, MAX_ANSWER_CHARS, MAX_ANSWER_LIMIT, MAX_EXTRACTIVE_CHARS,
    MAX_EXTRACTIVE_SENTENCES, MAX_EXTRACTIVE_SENTENCES_PER_CHUNK, MAX_FALLBACK_QUOTES,
    MAX_QUESTION_CHARS, MIN_ANSWER_LIMIT, MIN_VECTOR_EVIDENCE, NO_ANSWER_TEXT, NO_ANSWER_TEXT_EN,
};
pub use chat::{
    build_chat_provider, build_chat_provider_with_transport, discover_models,
    discover_models_with_transport, probe_chat, probe_chat_with_transport, ChatConfig, ChatProbe,
    OllamaChat, OpenAICompatibleChat, DEFAULT_CHAT_MAX_TOKENS, DEFAULT_CHAT_TEMPERATURE,
    DEFAULT_CHAT_TIMEOUT_SECONDS, MAX_CHAT_MESSAGE_CHARS, MAX_CHAT_REPLY_CHARS,
    MAX_CHAT_TOOL_CALLS, MAX_PROBE_REPLY_CHARS, OLLAMA_CHAT_PROVIDER_ID,
    OPENAI_COMPATIBLE_CHAT_PROVIDER_ID, OPENCODE_GO_CHAT_PROVIDER_ID, OPENCODE_SESSION_HEADER,
    OPENCODE_SESSION_PREFIX, PROBE_MAX_TOKENS, PROBE_MESSAGE,
};
pub use contracts::{
    AnswerCitation, AnswerMode, AnswerStatus, ChatProvider, ChatReply, Citation, EmbeddingProvider,
    HybridHit, HybridSearchResult, RagAnswer, SearchMode, ToolCall,
};
pub use embed_handler::EmbedHandler;
pub use embeddings::{
    build_embedding_provider, build_embedding_provider_from_name,
    build_embedding_provider_with_models, build_embedding_provider_with_transport,
    cosine_similarity, normalize_vector, validate_dimensions, validate_text, validate_texts,
    HashingEmbedding, OllamaEmbedding, OpenAICompatibleEmbedding, RemoteEmbeddingConfig,
    DEFAULT_EMBED_BATCH_SIZE, DEFAULT_OLLAMA_EMBEDDING_DIMENSIONS, DEFAULT_OLLAMA_EMBEDDING_MODEL,
    DEFAULT_REMOTE_EMBEDDING_TIMEOUT_SECONDS, LOCAL_HASHING_DIMENSIONS, LOCAL_HASHING_MODEL,
    LOCAL_HASHING_PROVIDER_ID, MAX_EMBEDDING_DIMENSIONS, MAX_EMBEDDING_TEXTS,
    MAX_EMBEDDING_TEXT_CHARS, MAX_EMBED_BATCH, MIN_EMBEDDING_DIMENSIONS, OLLAMA_PROVIDER_ID,
    OPENAI_COMPATIBLE_PROVIDER_ID,
};
pub use http::{
    HttpRequest, HttpTransport, ReqwestTransport, CONNECTION_PROBE_TIMEOUT_SECONDS,
    MAX_DISCOVERED_MODELS, MAX_HTTP_BODY_BYTES, MAX_STREAM_BYTES, MAX_STREAM_LINE_CHARS,
    MODEL_DISCOVERY_TIMEOUT_SECONDS, SAFE_ERROR_BODY_CHARS, USER_AGENT,
};
pub use hybrid::{
    HybridSearcher, DEFAULT_CONTEXT_MAX_CHARS, DEFAULT_FTS_CANDIDATE_LIMIT,
    DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM, DEFAULT_RRF_K, DEFAULT_VECTOR_CANDIDATE_LIMIT,
    DEGRADED_EMBEDDING_PROVIDER_UNAVAILABLE, DEGRADED_MODE_FTS, DEGRADED_VECTOR_DISABLED,
    DEGRADED_VECTOR_INDEX_INCOMPLETE, DEGRADED_VECTOR_INDEX_UNAVAILABLE,
    DEGRADED_VECTOR_SEARCH_ERROR,
};
pub use settings::{
    environment_key_present, load_rag_settings, merge_rag_settings, merge_rag_settings_value,
    parse_reasoning_effort, provider_auth_status, provider_auth_status_from_env,
    provider_available, provider_available_from_env, rag_settings_payload_is_legacy,
    resolve_chat_provider_kind, save_rag_settings, ApiKeySource, EmbeddingDevice,
    EmbeddingProviderKind, EmbeddingSettings, LlmProvider, LlmSettings, ProviderAuthStatus,
    ProviderKind, RagSettings, ReasoningEffort, MAX_ENABLED_MODELS, MAX_PROVIDERS, OLLAMA_BASE_URL,
    OPENCODE_GO_API_KEY_ENV, OPENCODE_GO_BASE_URL, OPENCODE_GO_MODEL, RAG_SETTINGS_KEY,
    RAG_SETTINGS_VERSION,
};
