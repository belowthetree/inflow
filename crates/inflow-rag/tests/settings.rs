//! Integration tests for `rag_settings` version 2: validation, persistence,
//! version-1 migration, merge semantics and the secret boundary.
//!
//! Persistence tests use a throw-away SQLite database created by
//! `inflow_testkit::TempDataDir`, exactly like the rest of the workspace; the
//! credential-boundary test writes through a real provider-scoped
//! `SecretFile` in the same temporary directory and never prints a plaintext
//! key. The validation/merge cases mirror `tests/test_rag_settings.py`, with
//! the same JSON payload shapes and field-level error assertions. No test talks
//! to a network or to a real user data directory.

use std::collections::BTreeSet;

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError};
use inflow_rag::settings::{
    environment_key_present, load_rag_settings, merge_rag_settings, merge_rag_settings_value,
    provider_auth_status, provider_auth_status_from_env, provider_available,
    provider_available_from_env, rag_settings_payload_is_legacy, resolve_chat_provider_kind,
    save_rag_settings, ApiKeySource, EmbeddingDevice, EmbeddingProviderKind, EmbeddingSettings,
    LlmProvider, LlmSettings, ProviderKind, RagSettings, ReasoningEffort, MAX_ENABLED_MODELS,
    MAX_PROVIDERS, OLLAMA_BASE_URL, OPENCODE_GO_API_KEY_ENV, OPENCODE_GO_BASE_URL,
    OPENCODE_GO_MODEL, RAG_SETTINGS_KEY, RAG_SETTINGS_VERSION,
};
use inflow_storage::db::Db;
use inflow_storage::secrets::provider_secret_name;
#[cfg(any(windows, target_os = "macos"))]
use inflow_storage::secrets::SecretFile;
use inflow_testkit::{EnvVarGuard, TempDataDir};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Extract a JSON object, failing loudly for helpers that demand one.
fn object(value: Value) -> JsonMap {
    match value {
        Value::Object(map) => map,
        other => panic!("expected a JSON object, got {other}"),
    }
}

fn decode_ok(value: Value) -> RagSettings {
    RagSettings::from_value(&value).expect("valid settings payload")
}

fn decode_error(value: Value) -> IwError {
    RagSettings::from_value(&value).expect_err("invalid settings payload must be rejected")
}

fn merge_ok(current: &RagSettings, patch: Value) -> RagSettings {
    merge_rag_settings(current, &object(patch)).expect("valid settings patch")
}

fn merge_error(current: &RagSettings, patch: Value) -> IwError {
    merge_rag_settings(current, &object(patch))
        .expect_err("invalid settings patch must be rejected")
}

fn provider(value: Value) -> LlmProvider {
    LlmProvider::from_dict(&object(value)).expect("valid provider payload")
}

fn provider_error(value: Value) -> IwError {
    LlmProvider::from_dict(&object(value)).expect_err("invalid provider must be rejected")
}

fn llm(value: Value) -> LlmSettings {
    LlmSettings::from_dict(&object(value)).expect("valid llm payload")
}

fn llm_error(value: Value) -> IwError {
    LlmSettings::from_dict(&object(value)).expect_err("invalid llm payload must be rejected")
}

fn field(error: &IwError) -> String {
    error
        .details()
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Render an error including its details, for secret-leak assertions.
fn rendered(error: &IwError) -> String {
    format!(
        "{} {}",
        error.message(),
        Value::Object(error.details().clone())
    )
}

/// A fully populated v2 settings object used by round-trip and persistence
/// tests. Building it through `from_dict` also exercises the strict decoder.
fn sample_settings() -> RagSettings {
    decode_ok(json!({
        "embedding": {
            "provider": "openai_compatible",
            "model": "text-embedding-3-small",
            "dimensions": 1536,
            "base_url": "https://api.example.test/v1/",
            "api_key_env": "INFOWORLD_EMBED_KEY",
            "timeout_seconds": 12.5
        },
        "providers": [{
            "id": "compat",
            "kind": "openai_compatible",
            "model": "gpt-4o-mini",
            "label": "自建",
            "enabled_models": ["gpt-4o-mini"],
            "base_url": "https://api.example.test/v1",
            "api_key_env": "INFOWORLD_LLM_KEY",
            "temperature": 0.3,
            "max_tokens": 256,
            "reasoning_effort": "medium"
        }],
        "active_provider": "compat",
        "fts_candidate_limit": 40,
        "vector_candidate_limit": 80,
        "context_max_chars": 4000,
        "rrf_k": 30,
        "max_context_chunks_per_item": 3
    }))
}

fn go_settings(model: &str) -> RagSettings {
    decode_ok(json!({
        "providers": [{"id": "go", "kind": "opencode_go", "model": model}],
        "active_provider": "go"
    }))
}

/// A throw-away database plus the temp directory that keeps it alive.
struct Store {
    db: Db,
    _dir: TempDataDir,
}

impl Store {
    fn new() -> Self {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open a temporary database");
        Self { db, _dir: dir }
    }

    /// The temporary data directory (for credential-store tests).
    #[cfg(any(windows, target_os = "macos"))]
    fn directory(&self) -> &std::path::Path {
        self._dir.path()
    }

    /// Insert or replace the raw `rag_settings` payload, for corrupt-data tests.
    fn insert_raw(&self, payload: &str) {
        self.db
            .write(|transaction| {
                transaction
                    .execute(
                        "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        (RAG_SETTINGS_KEY, payload),
                    )
                    .map(|_| ())
                    .map_err(|error| IwError::storage(format!("seed the settings row: {error}")))
            })
            .expect("seed the settings payload");
    }

    /// Store a BLOB where the settings TEXT is expected: a real database error.
    fn insert_blob(&self) {
        self.db
            .write(|transaction| {
                transaction
                    .execute(
                        "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        (RAG_SETTINGS_KEY, b"not-a-string".as_slice()),
                    )
                    .map(|_| ())
                    .map_err(|error| IwError::storage(format!("seed a blob payload: {error}")))
            })
            .expect("seed the blob payload");
    }

    /// The raw stored payload, if any.
    fn raw(&self) -> Option<String> {
        self.db
            .read(|connection| {
                connection
                    .query_row(
                        "SELECT (SELECT value FROM app_metadata WHERE key = ?1)",
                        [RAG_SETTINGS_KEY],
                        |row| row.get::<_, Option<String>>(0),
                    )
                    .map_err(|error| IwError::storage(format!("read the raw settings: {error}")))
            })
            .expect("read the raw settings row")
    }

    /// How many `rag_settings` rows exist (the upsert must never duplicate it).
    fn row_count(&self) -> i64 {
        self.db
            .read(|connection| {
                connection
                    .query_row(
                        "SELECT COUNT(*) FROM app_metadata WHERE key = ?1",
                        [RAG_SETTINGS_KEY],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(|error| IwError::storage(format!("count the settings rows: {error}")))
            })
            .expect("count the settings rows")
    }

    /// Every `app_metadata` value, so tests can prove a secret never reaches
    /// the main database.
    fn metadata_values(&self) -> Vec<String> {
        self.db
            .read(|connection| {
                let mut statement = connection
                    .prepare("SELECT value FROM app_metadata")
                    .map_err(|error| IwError::storage(format!("prepare metadata read: {error}")))?;
                let rows = statement
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(|error| IwError::storage(format!("read metadata: {error}")))?;
                let mut values = Vec::new();
                for row in rows {
                    values.push(
                        row.map_err(|error| IwError::storage(format!("read a value: {error}")))?,
                    );
                }
                Ok(values)
            })
            .expect("read every metadata value")
    }
}

// ---------------------------------------------------------------------------
// Defaults, JSON shape and the derived `llm` mirror
// ---------------------------------------------------------------------------

#[test]
fn defaults_are_offline_local_hashing_and_match_the_python_shape() {
    let settings = RagSettings::default();
    assert_eq!(
        settings.embedding.provider,
        EmbeddingProviderKind::LocalHashing
    );
    assert_eq!(settings.embedding.model, "hashing-v2");
    assert_eq!(settings.embedding.dimensions, 384);
    assert_eq!(settings.embedding.base_url, "");
    assert_eq!(settings.embedding.api_key_env, "");
    assert_eq!(settings.embedding.timeout_seconds, 30.0);
    assert!(settings.providers.is_empty());
    assert_eq!(settings.active_provider, "");
    assert!(settings.active_llm_provider().is_none());
    assert_eq!(settings.llm(), LlmSettings::default());
    assert_eq!(settings.llm().provider_name(), "none");
    assert_eq!(settings.fts_candidate_limit, 60);
    assert_eq!(settings.vector_candidate_limit, 60);
    assert_eq!(settings.context_max_chars, 6000);
    assert_eq!(settings.rrf_k, 60);
    assert_eq!(settings.max_context_chunks_per_item, 2);
    assert_eq!(settings.recency_half_life_days, 0.0);
    assert_eq!(settings.label_boost, 0.0);
    assert_eq!(settings.vector_min_similarity, 0.0);
    assert_eq!(settings.memory_demand_boost, 0.0);
    assert_eq!(settings.memory_demand_limit, 5);
    assert_eq!(settings.llm().reasoning_effort, ReasoningEffort::Auto);

    // The complete v2 payload shape, frozen with the Python `to_dict()`.
    let expected = json!({
        "embedding": {
            "provider": "local_hashing",
            "model": "hashing-v2",
            "dimensions": 384,
            "base_url": "",
            "api_key_env": "",
            "timeout_seconds": 30.0,
            "device": "auto"
        },
        "providers": [],
        "active_provider": "",
        "llm": {
            "provider": "none",
            "model": "",
            "enabled_models": [],
            "base_url": "",
            "api_key_env": "",
            "temperature": 0.0,
            "max_tokens": 1024,
            "timeout_seconds": 60.0,
            "reasoning_effort": "auto",
            "vision_enabled": true
        },
        "fts_candidate_limit": 60,
        "vector_candidate_limit": 60,
        "context_max_chars": 6000,
        "rrf_k": 60,
        "max_context_chunks_per_item": 2,
        "recency_half_life_days": 0.0,
        "label_boost": 0.0,
        "vector_min_similarity": 0.0,
        "memory_demand_boost": 0.0,
        "memory_demand_limit": 5
    });
    assert_eq!(settings.to_value(), expected);
    // `version` belongs to the stored document, not to the DTO.
    assert!(settings.to_dict().get("version").is_none());
    // The payload must survive storage; decoding it reproduces the defaults.
    assert_eq!(
        RagSettings::from_dict(&settings.to_dict()).expect("decode the default payload"),
        settings
    );
}

#[test]
fn defaults_stay_offline_even_with_an_opencode_key_in_the_environment() {
    let _guard = EnvVarGuard::set("OPENCODE_API_KEY", "environment-must-not-enable-cloud");
    let settings = RagSettings::default();
    assert!(settings.providers.is_empty());
    assert_eq!(settings.active_provider, "");
    assert_eq!(settings.llm().provider_name(), "none");
    assert_eq!(settings.to_value()["llm"]["provider"], json!("none"));
    // Nothing in the default configuration even consults the environment.
    assert!(settings.active_llm_provider().is_none());
}

#[test]
fn v2_payload_round_trips_through_json() {
    let settings = sample_settings();
    // A trailing slash was canonicalised away by the strict decoder.
    assert_eq!(settings.embedding.base_url, "https://api.example.test/v1");
    let value = settings.to_value();
    let encoded = serde_json::to_string(&value).expect("serialise the settings");
    let parsed: Value = serde_json::from_str(&encoded).expect("parse the settings");
    assert_eq!(RagSettings::from_value(&parsed).expect("decode"), settings);

    let provider_payload = value["providers"][0]
        .as_object()
        .expect("one provider object");
    let keys: BTreeSet<&str> = provider_payload.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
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
            "reasoning_effort",
            "vision_enabled",
        ])
    );
    assert_eq!(provider_payload["enabled_models"], json!(["gpt-4o-mini"]));
    assert_eq!(provider_payload["reasoning_effort"], json!("medium"));
    assert_eq!(value["active_provider"], json!("compat"));
    // The derived mirror equals the active provider's effective settings.
    let active = settings.active_llm_provider().expect("active provider");
    assert_eq!(
        value["llm"],
        Value::Object(active.to_llm_settings().to_dict())
    );
    assert_eq!(settings.llm().provider_name(), "openai_compatible");
    assert_eq!(settings.llm().model, "gpt-4o-mini");
    // Never a secret field anywhere in the payload.
    let text = value.to_string();
    assert!(!text.contains("\"api_key\":"), "no raw api_key field");
    assert!(!text.contains("sk-"), "no credential value");
}

#[test]
fn llm_mirror_tracks_the_active_provider_and_ignores_forged_mirrors() {
    let go = provider(json!({"id": "go", "kind": "opencode_go"}));
    let local = provider(json!({"id": "go-local", "kind": "ollama", "model": "qwen2.5"}));
    let settings = decode_ok(json!({
        "providers": [go.to_dict(), local.to_dict()],
        "active_provider": "go-local"
    }));
    assert_eq!(settings.llm().provider_name(), "ollama");
    assert_eq!(settings.llm().model, "qwen2.5");
    assert_eq!(
        settings.to_value()["llm"]["base_url"],
        json!(OLLAMA_BASE_URL)
    );

    // A providers payload wins over any `llm` mirror, even a malformed one.
    let decoded = decode_ok(json!({
        "providers": [{"id": "local", "kind": "ollama", "model": "qwen2.5"}],
        "active_provider": "local",
        "llm": "a stale or forged mirror is ignored entirely"
    }));
    assert_eq!(decoded.active_provider, "local");
    assert_eq!(decoded.llm().provider_name(), "ollama");
    assert_eq!(decoded.llm().model, "qwen2.5");
}

#[test]
fn provider_keys_and_defaults_match_the_frozen_dto() {
    let go = LlmProvider::new("go", ProviderKind::OpencodeGo).expect("preset provider");
    assert_eq!(go.label, "OpenCode Go");
    assert_eq!(go.model, OPENCODE_GO_MODEL);
    assert_eq!(go.base_url, OPENCODE_GO_BASE_URL);
    assert_eq!(go.api_key_env, OPENCODE_GO_API_KEY_ENV);
    assert!(go.enabled_models.is_empty());
    assert_eq!(go.temperature, 0.0);
    assert_eq!(go.max_tokens, 1024);
    assert_eq!(go.timeout_seconds, 60.0);
    assert_eq!(
        LlmProvider::default_label(ProviderKind::OpencodeGo),
        "OpenCode Go"
    );
    assert_eq!(
        LlmProvider::default_label(ProviderKind::OpenAiCompatible),
        "OpenAI 兼容"
    );
    assert_eq!(LlmProvider::default_label(ProviderKind::Ollama), "Ollama");

    let compatible = provider(json!({
        "id": "compat",
        "kind": "openai_compatible",
        "model": "gpt-4o-mini",
        "base_url": "https://api.example.test/v1/",
        "label": "自建网关"
    }));
    assert_eq!(compatible.label, "自建网关");
    assert_eq!(compatible.base_url, "https://api.example.test/v1");
    assert_eq!(compatible.api_key_env, "");

    let ollama = provider(json!({"id": "local", "kind": "ollama", "model": "qwen2.5"}));
    assert_eq!(ollama.label, "Ollama");
    assert_eq!(ollama.base_url, OLLAMA_BASE_URL);

    // OpenAI-compatible cannot exist without an endpoint; Ollama without a model.
    let error = LlmProvider::new("compat", ProviderKind::OpenAiCompatible)
        .expect_err("a compatible provider needs an endpoint");
    assert_eq!(field(&error), "provider.base_url");
    let error = LlmProvider::new("local", ProviderKind::Ollama)
        .expect_err("an Ollama provider needs a model");
    assert_eq!(field(&error), "provider.model");
}

// ---------------------------------------------------------------------------
// Strict decoding and field validation
// ---------------------------------------------------------------------------

#[test]
fn rag_from_dict_rejects_unknown_and_secret_keys() {
    let error = decode_error(json!({"unknown_field": 1}));
    assert_eq!(field(&error), "settings");
    assert_eq!(error.details()["unknown"], json!(["unknown_field"]));

    let secret = "sk-secret-from-a-client";
    let error = decode_error(json!({"api_key": secret}));
    assert_eq!(field(&error), "settings");
    assert_eq!(error.details()["unknown"], json!(["api_key"]));
    assert!(!rendered(&error).contains(secret));

    let error = decode_error(json!({"embedding": {"api_key": secret}}));
    assert_eq!(field(&error), "embedding");
    assert_eq!(error.details()["unknown"], json!(["api_key"]));
    assert!(!rendered(&error).contains(secret));

    let error = decode_error(json!({"llm": {"api_key": secret}}));
    assert_eq!(field(&error), "llm");
    assert_eq!(error.details()["unknown"], json!(["api_key"]));
    assert!(!rendered(&error).contains(secret));

    // A provider may never smuggle a credential (or a derived read-only state)
    // back through the provider list either.
    for unknown_key in ["api_key", "api_key_configured", "api_key_source"] {
        let error = decode_error(json!({
            "providers": [{"id": "go", "kind": "opencode_go", unknown_key: secret}],
            "active_provider": "go"
        }));
        assert_eq!(field(&error), "provider");
        assert_eq!(error.details()["unknown"], json!([unknown_key]));
        assert!(!rendered(&error).contains(secret));
    }

    // Non-object payloads and malformed provider lists are rejected.
    assert_eq!(
        field(&RagSettings::from_value(&json!("not-an-object")).expect_err("string payload")),
        "settings"
    );
    assert_eq!(
        field(&decode_error(json!({"providers": {"id": "go"}}))),
        "providers"
    );
    assert_eq!(field(&decode_error(json!({"providers": [1]}))), "provider");
    assert_eq!(
        field(&decode_error(
            json!({"providers": [{"id": "go", "kind": "opencode_go"}], "active_provider": 3})
        )),
        "active_provider"
    );
}

#[test]
fn embedding_settings_reject_invalid_values() {
    let cases: Vec<(Value, &str)> = vec![
        (json!({"provider": "magic"}), "embedding.provider"),
        (json!({"provider": ""}), "embedding.provider"),
        (json!({"provider": 1}), "embedding.provider"),
        (json!({"dimensions": 0}), "embedding.dimensions"),
        (json!({"dimensions": 15}), "embedding.dimensions"),
        (json!({"dimensions": 8193}), "embedding.dimensions"),
        (json!({"dimensions": true}), "embedding.dimensions"),
        (json!({"dimensions": "384"}), "embedding.dimensions"),
        (json!({"timeout_seconds": 0}), "embedding.timeout_seconds"),
        (json!({"timeout_seconds": 301}), "embedding.timeout_seconds"),
        (json!({"api_key_env": "1BAD"}), "embedding.api_key_env"),
        (json!({"api_key_env": "BAD-NAME"}), "embedding.api_key_env"),
        (
            json!({"api_key_env": "WITH SPACE"}),
            "embedding.api_key_env",
        ),
        (
            json!({"base_url": "http://127.0.0.1:11434"}),
            "embedding.base_url",
        ),
        (
            json!({"provider": "ollama", "base_url": "ftp://example.test"}),
            "embedding.base_url",
        ),
        (
            json!({"provider": "openai_compatible"}),
            "embedding.base_url",
        ),
        (
            json!({
                "provider": "openai_compatible",
                "base_url": "https://api.test/v1",
                "model": ""
            }),
            "embedding.model",
        ),
        (
            json!({"provider": "ollama", "model": ""}),
            "embedding.model",
        ),
        (json!({"api_key": "sk-secret"}), "embedding"),
    ];
    for (payload, expected_field) in cases {
        let error = EmbeddingSettings::from_dict(&object(payload.clone()))
            .expect_err("invalid embedding settings");
        assert_eq!(field(&error), expected_field, "payload {payload}");
    }
}

#[test]
fn embedding_device_defaults_to_auto_and_round_trips() {
    let defaults = decode_ok(json!({
        "embedding": {"provider": "builtin_onnx", "model": "bge-small-zh-v1.5"}
    }));
    assert_eq!(defaults.embedding.device, EmbeddingDevice::Auto);
    assert_eq!(defaults.embedding.to_dict()["device"], json!("auto"));

    let cpu = decode_ok(json!({
        "embedding": {
            "provider": "builtin_onnx",
            "model": "bge-small-zh-v1.5",
            "device": "cpu"
        }
    }));
    assert_eq!(cpu.embedding.device, EmbeddingDevice::Cpu);
    assert_eq!(
        EmbeddingSettings::from_dict(&cpu.embedding.to_dict()).expect("re-decode the embedding"),
        cpu.embedding
    );

    // The device survives an unrelated patch and can be switched explicitly.
    let kept = merge_ok(&cpu, json!({"embedding": {"timeout_seconds": 10.0}}));
    assert_eq!(kept.embedding.device, EmbeddingDevice::Cpu);
    let switched = merge_ok(&cpu, json!({"embedding": {"device": "auto"}}));
    assert_eq!(switched.embedding.device, EmbeddingDevice::Auto);

    for invalid in ["gpu", "cuda", "directml"] {
        let error = decode_error(json!({
            "embedding": {
                "provider": "builtin_onnx",
                "model": "bge-small-zh-v1.5",
                "device": invalid
            }
        }));
        assert_eq!(field(&error), "embedding.device");
        assert!(
            !rendered(&error).contains(invalid),
            "the rejected device must not be echoed"
        );
    }
}

#[test]
fn builtin_embedding_settings_are_pinned_to_the_catalog() {
    let builtin = decode_ok(json!({
        "embedding": {"provider": "builtin_onnx", "model": "bge-small-zh-v1.5"}
    }));
    assert_eq!(
        builtin.embedding.provider,
        EmbeddingProviderKind::BuiltinOnnx
    );
    assert_eq!(builtin.embedding.model, "bge-small-zh-v1.5");
    assert_eq!(builtin.embedding.dimensions, 512);
    assert_eq!(builtin.embedding.base_url, "");
    assert_eq!(builtin.embedding.api_key_env, "");

    let unknown = EmbeddingSettings::from_dict(&object(json!({
        "provider": "builtin_onnx",
        "model": "not-a-catalog-model"
    })))
    .expect_err("unknown built-in model");
    assert_eq!(field(&unknown), "embedding.model");

    let wrong_width = EmbeddingSettings::from_dict(&object(json!({
        "provider": "builtin_onnx",
        "model": "bge-m3",
        "dimensions": 512
    })))
    .expect_err("catalog dimensions are fixed");
    assert_eq!(field(&wrong_width), "embedding.dimensions");

    let remote = decode_ok(json!({
        "embedding": {
            "provider": "openai_compatible",
            "base_url": "https://api.example.test/v1",
            "model": "text-embedding-3-small",
            "dimensions": 1536,
            "api_key_env": "EMBED_KEY"
        }
    }));
    let merged = merge_ok(&remote, json!({"embedding": {"provider": "builtin_onnx"}}));
    assert_eq!(
        merged.embedding.provider,
        EmbeddingProviderKind::BuiltinOnnx
    );
    assert_eq!(merged.embedding.model, "bge-small-zh-v1.5");
    assert_eq!(merged.embedding.dimensions, 512);
    assert_eq!(merged.embedding.base_url, "");
    assert_eq!(merged.embedding.api_key_env, "");
}

#[test]
fn embedding_settings_accept_remote_configuration_and_boundaries() {
    let ollama = EmbeddingSettings::from_parts(
        EmbeddingProviderKind::Ollama,
        "bge-m3",
        1024,
        "",
        "",
        30.0,
        EmbeddingDevice::Auto,
    )
    .expect("a valid Ollama embedding configuration");
    assert_eq!(ollama.to_dict()["provider"], json!("ollama"));
    assert_eq!(ollama.to_dict()["dimensions"], json!(1024));

    let compatible = EmbeddingSettings::from_parts(
        EmbeddingProviderKind::OpenAiCompatible,
        "text-embedding-3-small",
        1536,
        "https://api.example.test/v1/",
        "INFOWORLD_EMBED_KEY",
        12.5,
        EmbeddingDevice::Auto,
    )
    .expect("a valid compatible embedding configuration");
    assert_eq!(compatible.base_url, "https://api.example.test/v1");
    assert_eq!(
        compatible.to_dict()["api_key_env"],
        json!("INFOWORLD_EMBED_KEY")
    );

    // 16 and 8192 are valid dimensions; local hashing keeps its model identity.
    for dimensions in [16, 8192] {
        let local = decode_ok(json!({"embedding": {"dimensions": dimensions}}));
        assert_eq!(local.embedding.dimensions, dimensions);
        assert_eq!(local.embedding.model, "hashing-v2");
    }
    // The local hashing model identity is an internal build version: a stored
    // custom name is replaced instead of making the payload lie.
    let forced = decode_ok(json!({"embedding": {"model": "custom-hashing"}}));
    assert_eq!(forced.embedding.model, "hashing-v2");
}

#[test]
fn llm_settings_validate_endpoints_models_and_enabled_models() {
    let error = llm_error(json!({"provider": "openai_compatible"}));
    assert_eq!(field(&error), "llm.base_url");
    let error = llm_error(json!({
        "provider": "openai_compatible",
        "base_url": "https://api.example.test/v1"
    }));
    assert_eq!(field(&error), "llm.model");

    let error = llm_error(json!({"provider": "none", "model": "gpt-4o-mini"}));
    assert_eq!(field(&error), "llm.provider");
    let error = llm_error(json!({"provider": "none", "base_url": "https://x.test/v1"}));
    assert_eq!(field(&error), "llm.provider");
    let error = llm_error(json!({"provider": "none", "enabled_models": ["glm-5.1"]}));
    assert_eq!(field(&error), "llm.enabled_models");
    assert_eq!(
        field(&llm_error(json!({"provider": "magic"}))),
        "llm.provider"
    );

    let go = llm(json!({"provider": "opencode_go"}));
    assert_eq!(go.base_url, OPENCODE_GO_BASE_URL);
    assert_eq!(go.api_key_env, OPENCODE_GO_API_KEY_ENV);
    assert_eq!(go.model, OPENCODE_GO_MODEL);
    let edited = llm(json!({"provider": "opencode_go", "model": "custom-model"}));
    assert_eq!(edited.model, "custom-model");

    let ollama = llm(json!({"provider": "ollama", "model": "qwen2.5"}));
    assert_eq!(ollama.base_url, OLLAMA_BASE_URL);
    let compatible = llm(json!({
        "provider": "openai_compatible",
        "model": "gpt-4o-mini",
        "base_url": "https://api.example.test/v1",
        "temperature": 0.3,
        "max_tokens": 256
    }));
    assert_eq!(compatible.max_tokens, 256);
    assert_eq!(compatible.temperature, 0.3);

    // Enabled models are ordered, de-duplicated and must contain the model.
    let enabled = llm(json!({
        "provider": "opencode_go",
        "model": "glm-5.1",
        "enabled_models": ["glm-5.1", " glm-4.6 ", "glm-5.1"]
    }));
    assert_eq!(enabled.enabled_models, vec!["glm-5.1", "glm-4.6"]);
    assert_eq!(
        enabled.to_dict()["enabled_models"],
        json!(["glm-5.1", "glm-4.6"])
    );
    assert_eq!(
        LlmSettings::from_dict(&enabled.to_dict()).expect("re-decode"),
        enabled
    );
    let error = llm_error(json!({
        "provider": "opencode_go",
        "model": "glm-4.6",
        "enabled_models": ["glm-5.1"]
    }));
    assert_eq!(field(&error), "llm.model");
    assert_eq!(
        field(&llm_error(
            json!({"provider": "opencode_go", "enabled_models": "glm-5.1"})
        )),
        "llm.enabled_models"
    );
    assert_eq!(
        field(&llm_error(
            json!({"provider": "opencode_go", "enabled_models": [1]})
        )),
        "llm.enabled_models"
    );
}

#[test]
fn provider_rejects_invalid_values() {
    let long_model = "m".repeat(300);
    let cases: Vec<(Value, &str)> = vec![
        (json!({"id": "", "kind": "opencode_go"}), "provider.id"),
        (json!({"id": "Upper", "kind": "opencode_go"}), "provider.id"),
        (
            json!({"id": "1leading", "kind": "opencode_go"}),
            "provider.id",
        ),
        (
            json!({"id": "_leading", "kind": "opencode_go"}),
            "provider.id",
        ),
        (
            json!({"id": "has space", "kind": "opencode_go"}),
            "provider.id",
        ),
        (
            json!({"id": "trailing\n", "kind": "opencode_go"}),
            "provider.id",
        ),
        (
            json!({"id": "a".repeat(65), "kind": "opencode_go"}),
            "provider.id",
        ),
        (json!({"kind": "opencode_go"}), "provider.id"),
        (json!({"id": "ok", "kind": "magic"}), "provider.kind"),
        (json!({"id": "ok", "kind": "none"}), "provider.kind"),
        (json!({"id": "ok", "kind": 1}), "provider.kind"),
        (
            json!({"id": "ok", "kind": "opencode_go", "label": "x".repeat(65)}),
            "provider.label",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "temperature": -0.1}),
            "provider.temperature",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "temperature": 2.5}),
            "provider.temperature",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "temperature": true}),
            "provider.temperature",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "max_tokens": 15}),
            "provider.max_tokens",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "max_tokens": 9000}),
            "provider.max_tokens",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "timeout_seconds": 0}),
            "provider.timeout_seconds",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "timeout_seconds": 301}),
            "provider.timeout_seconds",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "api_key_env": "1BAD"}),
            "provider.api_key_env",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "api_key_env": "BAD-NAME"}),
            "provider.api_key_env",
        ),
        (
            json!({"id": "ok", "kind": "openai_compatible", "model": "gpt-4o"}),
            "provider.base_url",
        ),
        (
            json!({
                "id": "ok",
                "kind": "openai_compatible",
                "model": "gpt-4o",
                "base_url": "ftp://example.test"
            }),
            "provider.base_url",
        ),
        (
            json!({"id": "ok", "kind": "openai_compatible", "base_url": "https://api.example.test/v1"}),
            "provider.model",
        ),
        (json!({"id": "ok", "kind": "ollama"}), "provider.model"),
        (
            json!({"id": "ok", "kind": "ollama", "model": long_model}),
            "provider.model",
        ),
        (
            json!({
                "id": "ok",
                "kind": "opencode_go",
                "model": "glm-5.1",
                "enabled_models": ["glm-4.6"]
            }),
            "provider.model",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "enabled_models": "glm-5.1"}),
            "provider.enabled_models",
        ),
        (
            json!({"id": "ok", "kind": "opencode_go", "enabled_models": [1]}),
            "provider.enabled_models",
        ),
    ];
    for (payload, expected_field) in cases {
        let error = provider_error(payload.clone());
        assert_eq!(field(&error), expected_field, "payload {payload}");
    }
}

#[test]
fn provider_enabled_models_are_normalised_and_bounded() {
    let normalised = provider(json!({
        "id": "go",
        "kind": "opencode_go",
        "model": "glm-5.1",
        "enabled_models": ["glm-5.1", " glm-4.6 ", "glm-5.1"]
    }));
    assert_eq!(normalised.enabled_models, vec!["glm-5.1", "glm-4.6"]);
    assert_eq!(
        normalised.to_dict()["enabled_models"],
        json!(["glm-5.1", "glm-4.6"])
    );
    assert_eq!(provider(Value::Object(normalised.to_dict())), normalised);

    let too_many: Vec<String> = (0..MAX_ENABLED_MODELS + 1)
        .map(|index| format!("model-{index}"))
        .collect();
    let error = provider_error(json!({
        "id": "go",
        "kind": "opencode_go",
        "model": "model-0",
        "enabled_models": too_many
    }));
    assert_eq!(field(&error), "provider.enabled_models");
}

#[test]
fn provider_ids_are_unique_and_bounded() {
    let go = provider(json!({"id": "go", "kind": "opencode_go"}));
    let error = decode_error(json!({
        "providers": [go.to_dict(), go.to_dict()],
        "active_provider": "go"
    }));
    assert_eq!(field(&error), "providers");
    assert_eq!(error.details()["duplicate"], json!("go"));

    let many: Vec<Value> = (0..=MAX_PROVIDERS)
        .map(|index| json!({"id": format!("p{index}"), "kind": "ollama", "model": "qwen2.5"}))
        .collect();
    let error = decode_error(json!({"providers": many, "active_provider": "p0"}));
    assert_eq!(field(&error), "providers");
}

#[test]
fn active_provider_must_reference_a_saved_provider() {
    let provider = provider(json!({"id": "go", "kind": "opencode_go"}));
    let error = decode_error(json!({
        "providers": [provider.to_dict()],
        "active_provider": ""
    }));
    assert_eq!(field(&error), "active_provider");
    let error = decode_error(json!({
        "providers": [provider.to_dict()],
        "active_provider": "missing"
    }));
    assert_eq!(field(&error), "active_provider");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert!(
        error.details().get("active_provider").is_none(),
        "the rejected id must not be echoed into diagnostics"
    );
    let error = decode_error(json!({"active_provider": "go"}));
    assert_eq!(field(&error), "active_provider");
    assert_eq!(
        field(&decode_error(json!({"providers": "go"}))),
        "providers"
    );
}

#[test]
fn optional_provider_members_accept_null_like_the_python_decoder() {
    // `providers: null` is the offline empty list.
    let offline = decode_ok(json!({"providers": null, "active_provider": ""}));
    assert!(offline.providers.is_empty());
    assert_eq!(offline.active_provider, "");

    // A null enabled-model entry is dropped; ordering and de-duplication stay.
    let provider = provider(json!({
        "id": "go",
        "kind": "opencode_go",
        "model": "glm-5.1",
        "enabled_models": ["glm-5.1", null, "glm-5.1", "glm-4.6"]
    }));
    assert_eq!(provider.enabled_models, vec!["glm-5.1", "glm-4.6"]);
}

#[test]
fn active_provider_views_derive_the_effective_configuration() {
    let go = provider(json!({"id": "go", "kind": "opencode_go", "model": "glm-5.1"}));
    let local = provider(json!({"id": "local", "kind": "ollama", "model": "qwen2.5"}));
    let settings = decode_ok(json!({
        "providers": [go.to_dict(), local.to_dict()],
        "active_provider": "local"
    }));
    assert_eq!(settings.active_llm_provider(), Some(&local));
    assert_eq!(settings.provider_by_id("go"), Some(&go));
    assert_eq!(settings.provider_by_id("missing"), None);
    assert_eq!(settings.provider_by_id(""), None);
    assert_eq!(settings.llm().provider_name(), "ollama");
    assert_eq!(settings.llm().model, "qwen2.5");
}

#[test]
fn budget_ranges_are_enforced_and_boundaries_accepted() {
    let accepted = decode_ok(json!({
        "fts_candidate_limit": 1,
        "vector_candidate_limit": 200,
        "context_max_chars": 256,
        "rrf_k": 200,
        "max_context_chunks_per_item": 20
    }));
    assert_eq!(accepted.fts_candidate_limit, 1);
    assert_eq!(accepted.vector_candidate_limit, 200);
    assert_eq!(accepted.context_max_chars, 256);
    assert_eq!(accepted.rrf_k, 200);
    assert_eq!(accepted.max_context_chunks_per_item, 20);

    let cases: Vec<(Value, &str)> = vec![
        (json!({"fts_candidate_limit": 0}), "fts_candidate_limit"),
        (json!({"fts_candidate_limit": 201}), "fts_candidate_limit"),
        (
            json!({"vector_candidate_limit": 0}),
            "vector_candidate_limit",
        ),
        (json!({"context_max_chars": 255}), "context_max_chars"),
        (json!({"context_max_chars": 32001}), "context_max_chars"),
        (json!({"rrf_k": 0}), "rrf_k"),
        (json!({"rrf_k": 201}), "rrf_k"),
        (
            json!({"max_context_chunks_per_item": 0}),
            "max_context_chunks_per_item",
        ),
        (
            json!({"max_context_chunks_per_item": 21}),
            "max_context_chunks_per_item",
        ),
        (json!({"rrf_k": true}), "rrf_k"),
        (json!({"context_max_chars": "6000"}), "context_max_chars"),
    ];
    for (payload, expected_field) in cases {
        let error = decode_error(payload.clone());
        assert_eq!(field(&error), expected_field, "payload {payload}");
    }
}

// ---------------------------------------------------------------------------
// Post-fusion rerank settings (recency / label boost / vector floor)
// ---------------------------------------------------------------------------

#[test]
fn rerank_settings_default_to_off_and_round_trip() {
    let defaults = RagSettings::default();
    assert_eq!(defaults.recency_half_life_days, 0.0);
    assert_eq!(defaults.label_boost, 0.0);
    assert_eq!(defaults.vector_min_similarity, 0.0);
    let payload = defaults.to_dict();
    assert_eq!(payload["recency_half_life_days"], json!(0.0));
    assert_eq!(payload["label_boost"], json!(0.0));
    assert_eq!(payload["vector_min_similarity"], json!(0.0));
    assert_eq!(decode_ok(Value::Object(payload)), defaults);

    let enabled = decode_ok(json!({
        "recency_half_life_days": 30.0,
        "label_boost": 0.5,
        "vector_min_similarity": 0.35
    }));
    assert!((enabled.recency_half_life_days - 30.0).abs() < f64::EPSILON);
    assert!((enabled.label_boost - 0.5).abs() < f64::EPSILON);
    assert!((enabled.vector_min_similarity - 0.35).abs() < f64::EPSILON);
    assert_eq!(enabled.to_dict()["recency_half_life_days"], json!(30.0));
    assert_eq!(enabled.to_dict()["label_boost"], json!(0.5));
    assert_eq!(enabled.to_dict()["vector_min_similarity"], json!(0.35));
    // The stored payload reproduces the same settings, exactly like a restart.
    assert_eq!(
        decode_ok(Value::Object(enabled.to_dict())),
        enabled,
        "the three keys survive a to_dict/from_dict round trip"
    );
}

#[test]
fn a_stored_payload_without_the_rerank_keys_decodes_to_the_off_defaults() {
    // Version-2 payloads written before these keys existed must keep working
    // and must not enable any rerank step.
    let stored = decode_ok(json!({
        "embedding": {"provider": "local_hashing"},
        "providers": [{"id": "go", "kind": "opencode_go"}],
        "active_provider": "go",
        "fts_candidate_limit": 40,
        "vector_candidate_limit": 80,
        "context_max_chars": 4000,
        "rrf_k": 30,
        "max_context_chunks_per_item": 3
    }));
    assert_eq!(stored.recency_half_life_days, 0.0);
    assert_eq!(stored.label_boost, 0.0);
    assert_eq!(stored.vector_min_similarity, 0.0);
    assert_eq!(stored.rrf_k, 30, "the existing keys still decode");
    assert_eq!(stored.fts_candidate_limit, 40);
}

#[test]
fn merge_accepts_and_applies_the_rerank_keys() {
    let merged = merge_ok(
        &RagSettings::default(),
        json!({
            "recency_half_life_days": 30,
            "label_boost": 0.5,
            "vector_min_similarity": 0.35
        }),
    );
    assert!((merged.recency_half_life_days - 30.0).abs() < f64::EPSILON);
    assert!((merged.label_boost - 0.5).abs() < f64::EPSILON);
    assert!((merged.vector_min_similarity - 0.35).abs() < f64::EPSILON);
    // Unrelated budgets keep their defaults.
    assert_eq!(merged.rrf_k, 60);
    assert_eq!(merged.fts_candidate_limit, 60);

    // A later patch that only touches one key leaves the other two alone.
    let kept = merge_ok(&merged, json!({"label_boost": 0.0}));
    assert_eq!(kept.label_boost, 0.0);
    assert!((kept.recency_half_life_days - 30.0).abs() < f64::EPSILON);
    assert!((kept.vector_min_similarity - 0.35).abs() < f64::EPSILON);
}

#[test]
fn rerank_settings_accept_the_boundaries() {
    let accepted = decode_ok(json!({
        "recency_half_life_days": 3650,
        "label_boost": 2.0,
        "vector_min_similarity": 1.0
    }));
    assert!((accepted.recency_half_life_days - 3650.0).abs() < f64::EPSILON);
    assert!((accepted.label_boost - 2.0).abs() < f64::EPSILON);
    assert!((accepted.vector_min_similarity - 1.0).abs() < f64::EPSILON);

    let off = decode_ok(json!({
        "recency_half_life_days": 0.0,
        "label_boost": 0.0,
        "vector_min_similarity": 0.0
    }));
    assert_eq!(off, RagSettings::default());

    let shortest = decode_ok(json!({"recency_half_life_days": 1}));
    assert!((shortest.recency_half_life_days - 1.0).abs() < f64::EPSILON);
}

#[test]
fn rerank_settings_reject_out_of_range_and_wrong_typed_values() {
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"recency_half_life_days": 0.5}),
            "recency_half_life_days",
        ),
        (
            json!({"recency_half_life_days": 3651}),
            "recency_half_life_days",
        ),
        (
            json!({"recency_half_life_days": -1}),
            "recency_half_life_days",
        ),
        (
            json!({"recency_half_life_days": "30"}),
            "recency_half_life_days",
        ),
        (json!({"label_boost": 2.5}), "label_boost"),
        (json!({"label_boost": -0.1}), "label_boost"),
        (json!({"label_boost": false}), "label_boost"),
        (
            json!({"vector_min_similarity": 1.5}),
            "vector_min_similarity",
        ),
        (
            json!({"vector_min_similarity": -0.1}),
            "vector_min_similarity",
        ),
        (
            json!({"vector_min_similarity": "0.5"}),
            "vector_min_similarity",
        ),
    ];
    for (payload, expected_field) in cases {
        let error = decode_error(payload.clone());
        assert_eq!(field(&error), expected_field, "payload {payload}");
        assert_eq!(error.code(), ErrorCode::ValidationError);
    }

    // A non-finite half-life is rejected by `normalize` (JSON cannot carry NaN,
    // so this is the struct-level entry point the decoder also uses).
    let nan = RagSettings {
        recency_half_life_days: f64::NAN,
        ..RagSettings::default()
    };
    let error = nan.normalize().expect_err("NaN is out of range");
    assert_eq!(field(&error), "recency_half_life_days");
    let infinite = RagSettings {
        label_boost: f64::INFINITY,
        ..RagSettings::default()
    };
    let error = infinite.normalize().expect_err("infinity is out of range");
    assert_eq!(field(&error), "label_boost");

    // Merge patches enforce the same ranges.
    let error = merge_error(
        &RagSettings::default(),
        json!({"recency_half_life_days": 0.5}),
    );
    assert_eq!(field(&error), "recency_half_life_days");
    let error = merge_error(&RagSettings::default(), json!({"label_boost": 2.5}));
    assert_eq!(field(&error), "label_boost");
    let error = merge_error(
        &RagSettings::default(),
        json!({"vector_min_similarity": 1.5}),
    );
    assert_eq!(field(&error), "vector_min_similarity");

    // Unknown keys next to the new ones are still rejected, not ignored.
    let error = decode_error(json!({"rerank_boost": 1}));
    assert_eq!(field(&error), "settings");
    assert_eq!(error.details()["unknown"], json!(["rerank_boost"]));
}

// ---------------------------------------------------------------------------
// Memory-driven retrieval settings (demand boost / demand limit)
// ---------------------------------------------------------------------------

#[test]
fn memory_demand_settings_default_to_off_and_round_trip() {
    // The default is "off": retrieval is bit-for-bit unchanged unless a user
    // opts in, and the limit is the page size the boost would read.
    let defaults = RagSettings::default();
    assert_eq!(defaults.memory_demand_boost, 0.0);
    assert_eq!(defaults.memory_demand_limit, 5);
    let payload = defaults.to_dict();
    assert_eq!(payload["memory_demand_boost"], json!(0.0));
    assert_eq!(payload["memory_demand_limit"], json!(5));
    assert_eq!(decode_ok(Value::Object(payload)), defaults);

    let enabled = decode_ok(json!({
        "memory_demand_boost": 0.6,
        "memory_demand_limit": 12
    }));
    assert!((enabled.memory_demand_boost - 0.6).abs() < f64::EPSILON);
    assert_eq!(enabled.memory_demand_limit, 12);
    assert_eq!(enabled.to_dict()["memory_demand_boost"], json!(0.6));
    assert_eq!(enabled.to_dict()["memory_demand_limit"], json!(12));
    // The stored payload reproduces the same settings, exactly like a restart.
    assert_eq!(
        decode_ok(Value::Object(enabled.to_dict())),
        enabled,
        "the two keys survive a to_dict/from_dict round trip"
    );
}

#[test]
fn a_stored_payload_without_the_memory_demand_keys_decodes_to_the_off_defaults() {
    // Version-2 payloads written before these keys existed must keep working
    // and must not enable the boost.
    let stored = decode_ok(json!({
        "providers": [{"id": "go", "kind": "opencode_go"}],
        "active_provider": "go",
        "rrf_k": 30
    }));
    assert_eq!(stored.memory_demand_boost, 0.0);
    assert_eq!(stored.memory_demand_limit, 5);
    assert_eq!(stored.rrf_k, 30, "the existing keys still decode");
}

#[test]
fn merge_accepts_and_applies_the_memory_demand_keys() {
    let merged = merge_ok(
        &RagSettings::default(),
        json!({"memory_demand_boost": 0.75, "memory_demand_limit": 3}),
    );
    assert!((merged.memory_demand_boost - 0.75).abs() < f64::EPSILON);
    assert_eq!(merged.memory_demand_limit, 3);
    // Unrelated settings keep their defaults.
    assert_eq!(merged.rrf_k, 60);
    assert_eq!(merged.fts_candidate_limit, 60);
    assert_eq!(merged.recency_half_life_days, 0.0);

    // A later patch that only touches one key leaves the other alone.
    let kept = merge_ok(&merged, json!({"memory_demand_limit": 1}));
    assert_eq!(kept.memory_demand_limit, 1);
    assert!((kept.memory_demand_boost - 0.75).abs() < f64::EPSILON);

    // `0` is the explicit way to turn the boost back off.
    let off = merge_ok(&merged, json!({"memory_demand_boost": 0.0}));
    assert_eq!(off.memory_demand_boost, 0.0);
    assert_eq!(off.memory_demand_limit, 3);
}

#[test]
fn memory_demand_settings_accept_the_boundaries() {
    let accepted = decode_ok(json!({
        "memory_demand_boost": 1.0,
        "memory_demand_limit": 20
    }));
    assert_eq!(accepted.memory_demand_boost, 1.0);
    assert_eq!(accepted.memory_demand_limit, 20);

    let shortest = decode_ok(json!({"memory_demand_limit": 1}));
    assert_eq!(shortest.memory_demand_limit, 1);
    assert_eq!(shortest.memory_demand_boost, 0.0);
}

#[test]
fn memory_demand_settings_reject_out_of_range_and_wrong_typed_values() {
    let cases: Vec<(Value, &str)> = vec![
        (json!({"memory_demand_boost": 1.5}), "memory_demand_boost"),
        (json!({"memory_demand_boost": -0.1}), "memory_demand_boost"),
        (json!({"memory_demand_boost": "0.5"}), "memory_demand_boost"),
        (json!({"memory_demand_boost": false}), "memory_demand_boost"),
        (json!({"memory_demand_limit": 0}), "memory_demand_limit"),
        (json!({"memory_demand_limit": 21}), "memory_demand_limit"),
        (json!({"memory_demand_limit": "5"}), "memory_demand_limit"),
        (json!({"memory_demand_limit": true}), "memory_demand_limit"),
    ];
    for (payload, expected_field) in cases {
        let error = decode_error(payload.clone());
        assert_eq!(field(&error), expected_field, "payload {payload}");
        assert_eq!(error.code(), ErrorCode::ValidationError);
    }

    // JSON cannot carry NaN/infinity, so `normalize` is the struct-level entry
    // point that must reject a non-finite boost as well.
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let settings = RagSettings {
            memory_demand_boost: value,
            ..RagSettings::default()
        };
        let error = settings.normalize().expect_err("non-finite boost");
        assert_eq!(field(&error), "memory_demand_boost");
    }
    let limit = RagSettings {
        memory_demand_limit: 0,
        ..RagSettings::default()
    };
    let error = limit.normalize().expect_err("zero limit");
    assert_eq!(field(&error), "memory_demand_limit");

    // Merge patches enforce the same ranges.
    let error = merge_error(&RagSettings::default(), json!({"memory_demand_boost": 1.5}));
    assert_eq!(field(&error), "memory_demand_boost");
    let error = merge_error(&RagSettings::default(), json!({"memory_demand_limit": 0}));
    assert_eq!(field(&error), "memory_demand_limit");
    let error = merge_error(&RagSettings::default(), json!({"memory_demand_limit": 21}));
    assert_eq!(field(&error), "memory_demand_limit");
}

// ---------------------------------------------------------------------------
// Reasoning effort (2026-12-09)
// ---------------------------------------------------------------------------

#[test]
fn reasoning_effort_defaults_to_auto_and_round_trips() {
    // Missing everywhere reads as the documented `auto` default.
    let settings = decode_ok(json!({
        "providers": [{"id": "go", "kind": "opencode_go", "model": "m"}],
        "active_provider": "go"
    }));
    assert_eq!(
        settings.providers[0].reasoning_effort,
        ReasoningEffort::Auto
    );
    assert_eq!(settings.llm().reasoning_effort, ReasoningEffort::Auto);
    assert_eq!(
        settings.to_value()["providers"][0]["reasoning_effort"],
        json!("auto"),
        "the payload always writes the field, even for an old document"
    );
    assert_eq!(
        settings.to_value()["llm"]["reasoning_effort"],
        json!("auto")
    );

    // A stored payload from before this field existed decodes to `auto`.
    let stored = json!({
        "version": 2,
        "providers": [{
            "id": "go",
            "label": "Old",
            "kind": "opencode_go",
            "model": "m",
            "enabled_models": ["m"],
            "base_url": "https://opencode.ai/inference/go/openai/v1",
            "api_key_env": "OPENCODE_API_KEY",
            "temperature": 0.0,
            "max_tokens": 1024,
            "timeout_seconds": 60.0
        }],
        "active_provider": "go"
    });
    let decoded = RagSettings::from_value(&stored).expect("an older document still decodes");
    assert_eq!(decoded.providers[0].reasoning_effort, ReasoningEffort::Auto);

    // Every stored level round-trips through the JSON document unchanged.
    for effort in ReasoningEffort::ALL {
        let payload = json!({
            "providers": [{
                "id": "go",
                "kind": "opencode_go",
                "model": "m",
                "reasoning_effort": effort.as_str()
            }],
            "active_provider": "go"
        });
        let decoded = decode_ok(payload);
        assert_eq!(decoded.providers[0].reasoning_effort, effort);
        assert_eq!(decoded.llm().reasoning_effort, effort);
        let round_tripped =
            RagSettings::from_dict(&decoded.to_dict()).expect("re-decode the written payload");
        assert_eq!(round_tripped, decoded);
        assert_eq!(
            decoded.to_value()["providers"][0]["reasoning_effort"],
            json!(effort.as_str())
        );
    }
    assert_eq!(
        ReasoningEffort::ALL.map(ReasoningEffort::as_str),
        ["auto", "low", "medium", "high", "max"],
        "the five stable wire values"
    );
}

#[test]
fn reasoning_effort_normalises_case_and_whitespace_but_rejects_unknown_values() {
    let provider = provider(json!({
        "id": "go",
        "kind": "opencode_go",
        "reasoning_effort": "  HIGH "
    }));
    assert_eq!(provider.reasoning_effort, ReasoningEffort::High);
    let llm = llm(json!({"provider": "ollama", "model": "m", "reasoning_effort": "Max"}));
    assert_eq!(llm.reasoning_effort, ReasoningEffort::Max);

    for invalid in [
        json!({"id": "go", "kind": "opencode_go", "reasoning_effort": "extreme"}),
        json!({"id": "go", "kind": "opencode_go", "reasoning_effort": ""}),
        json!({"id": "go", "kind": "opencode_go", "reasoning_effort": 1}),
        json!({"id": "go", "kind": "opencode_go", "reasoning_effort": null}),
    ] {
        let error = provider_error(invalid.clone());
        assert_eq!(error.code(), ErrorCode::ValidationError, "{invalid}");
        assert_eq!(field(&error), "provider.reasoning_effort", "{invalid}");
    }
    let error = provider_error(json!({
        "id": "go",
        "kind": "opencode_go",
        "reasoning_effort": "extreme"
    }));
    assert_eq!(
        error.details()["allowed"],
        json!(["auto", "low", "medium", "high", "max"])
    );
    assert!(
        !rendered(&error).contains("extreme"),
        "the value is not echoed"
    );

    let error = llm_error(json!({
        "provider": "ollama",
        "model": "m",
        "reasoning_effort": "extreme"
    }));
    assert_eq!(field(&error), "llm.reasoning_effort");

    // An `llm` merge patch is field-scoped too, and the unknown-key policy is
    // unchanged (a misspelling is still rejected, not ignored).
    let error = merge_error(
        &RagSettings::default(),
        json!({"llm": {"provider": "ollama", "model": "m", "reasoning_effort": "extreme"}}),
    );
    assert_eq!(field(&error), "llm.reasoning_effort");
    let error = decode_error(json!({
        "providers": [{"id": "go", "kind": "opencode_go", "reasoning": "high"}],
        "active_provider": "go"
    }));
    assert_eq!(field(&error), "provider");
    assert_eq!(error.details()["unknown"], json!(["reasoning"]));
}

#[test]
fn merge_accepts_and_preserves_the_reasoning_effort() {
    let current = decode_ok(json!({
        "providers": [{
            "id": "go",
            "kind": "opencode_go",
            "model": "m",
            "reasoning_effort": "high"
        }],
        "active_provider": "go"
    }));
    // A patch that does not mention the field keeps the saved level.
    let merged = merge_ok(&current, json!({"llm": {"max_tokens": 512}}));
    assert_eq!(merged.llm().reasoning_effort, ReasoningEffort::High);
    assert_eq!(merged.providers[0].reasoning_effort, ReasoningEffort::High);
    // A patch that does mention it changes it.
    let merged = merge_ok(&current, json!({"llm": {"reasoning_effort": "low"}}));
    assert_eq!(merged.llm().reasoning_effort, ReasoningEffort::Low);
    // Switching the active provider kind keeps the configured level.
    let merged = merge_ok(
        &current,
        json!({"llm": {"provider": "ollama", "model": "qwen2.5"}}),
    );
    assert_eq!(merged.llm().provider_name(), "ollama");
    assert_eq!(merged.llm().reasoning_effort, ReasoningEffort::High);
    // A provider switch on a fresh settings object creates `auto`.
    let merged = merge_ok(
        &RagSettings::default(),
        json!({"llm": {"provider": "ollama", "model": "qwen2.5"}}),
    );
    assert_eq!(merged.llm().reasoning_effort, ReasoningEffort::Auto);
}

#[test]
fn v1_settings_migrate_the_reasoning_effort() {
    let legacy = llm(json!({
        "provider": "ollama",
        "model": "qwen2.5",
        "reasoning_effort": "medium"
    }));
    assert_eq!(legacy.reasoning_effort, ReasoningEffort::Medium);
    let migrated = decode_ok(json!({
        "llm": {
            "provider": "ollama",
            "model": "qwen2.5",
            "reasoning_effort": "medium"
        },
        "active_provider": "ollama"
    }));
    assert_eq!(
        migrated.providers[0].reasoning_effort,
        ReasoningEffort::Medium
    );
    assert_eq!(migrated.llm().reasoning_effort, ReasoningEffort::Medium);
    // A version-1 payload without the field still migrates to `auto`.
    let migrated = decode_ok(json!({"llm": {"provider": "ollama", "model": "qwen2.5"}}));
    assert_eq!(
        migrated.providers[0].reasoning_effort,
        ReasoningEffort::Auto
    );
}

#[test]
fn vision_enabled_defaults_to_true_and_round_trips() {
    let settings = RagSettings::default();
    assert!(settings.llm().vision_enabled);
    let disabled = decode_ok(json!({
        "providers": [{
            "id": "ollama",
            "kind": "ollama",
            "model": "qwen2.5vl",
            "vision_enabled": false
        }],
        "active_provider": "ollama"
    }));
    assert!(!disabled.providers[0].vision_enabled);
    assert!(!disabled.llm().vision_enabled);
    assert_eq!(
        disabled.to_value()["providers"][0]["vision_enabled"],
        json!(false)
    );
    let merged = merge_ok(&disabled, json!({"llm": {"vision_enabled": true}}));
    assert!(merged.llm().vision_enabled);
    assert!(merged.providers[0].vision_enabled);
    let error = decode_error(json!({
        "providers": [{"id": "go", "kind": "opencode_go", "vision_enabled": "yes"}]
    }));
    assert_eq!(field(&error), "provider.vision_enabled");
}

// ---------------------------------------------------------------------------
// Merge semantics (the legacy `llm` patch maps onto the active provider)
// ---------------------------------------------------------------------------

#[test]
fn merge_provider_switch_clears_enabled_models() {
    let current = decode_ok(json!({
        "providers": [{
            "id": "go",
            "kind": "opencode_go",
            "model": "glm-5.1",
            "enabled_models": ["glm-5.1", "glm-4.6"]
        }],
        "active_provider": "go"
    }));
    let merged = merge_ok(
        &current,
        json!({"llm": {"provider": "ollama", "model": "qwen2.5"}}),
    );
    assert!(merged.llm().enabled_models.is_empty());
    assert_eq!(merged.llm().provider_name(), "ollama");
    // The provider id names the credential slot, so re-pointing the active
    // provider at another kind keeps it.
    assert_eq!(merged.active_provider, "go");
    assert_eq!(merged.providers[0].id, "go");
    assert_eq!(merged.providers[0].label, "Ollama");
    // A legacy patch only fills provider-specific defaults for empty fields,
    // so an inherited endpoint survives the kind switch (Python parity).
    assert_eq!(merged.providers[0].base_url, OPENCODE_GO_BASE_URL);
}

#[test]
fn merge_enabled_models_patch_keeps_the_active_model() {
    let current = go_settings("glm-5.1");
    let merged = merge_ok(
        &current,
        json!({"llm": {"model": "glm-4.6", "enabled_models": ["glm-4.6", "glm-5.1"]}}),
    );
    assert_eq!(merged.llm().model, "glm-4.6");
    assert_eq!(merged.llm().enabled_models, vec!["glm-4.6", "glm-5.1"]);
    assert_eq!(merged.providers[0].model, "glm-4.6");
}

#[test]
fn merge_partial_top_level_update_preserves_other_fields() {
    let merged = merge_ok(&RagSettings::default(), json!({"fts_candidate_limit": 7}));
    assert_eq!(merged.fts_candidate_limit, 7);
    assert_eq!(merged.vector_candidate_limit, 60);
    assert_eq!(merged.context_max_chars, 6000);
    assert_eq!(merged.rrf_k, 60);
    assert_eq!(merged.max_context_chunks_per_item, 2);
    assert_eq!(merged.embedding, EmbeddingSettings::default());
    assert!(merged.providers.is_empty());
    assert_eq!(merged.llm(), LlmSettings::default());
}

#[test]
fn merge_provider_switch_fills_embedding_defaults() {
    let ollama = merge_ok(
        &RagSettings::default(),
        json!({"embedding": {"provider": "ollama"}}),
    );
    assert_eq!(ollama.embedding.provider, EmbeddingProviderKind::Ollama);
    assert_eq!(ollama.embedding.model, "bge-m3");
    assert_eq!(ollama.embedding.dimensions, 1024);

    // Switching back restores the hashing defaults and clears the unused URL.
    let back = merge_ok(&ollama, json!({"embedding": {"provider": "local_hashing"}}));
    assert_eq!(back.embedding.provider, EmbeddingProviderKind::LocalHashing);
    assert_eq!(back.embedding.model, "hashing-v2");
    assert_eq!(back.embedding.dimensions, 384);
    assert_eq!(back.embedding.base_url, "");

    let custom = merge_ok(
        &RagSettings::default(),
        json!({
            "embedding": {
                "provider": "ollama",
                "model": "nomic-embed-text",
                "dimensions": 768
            }
        }),
    );
    assert_eq!(custom.embedding.model, "nomic-embed-text");
    assert_eq!(custom.embedding.dimensions, 768);
}

#[test]
fn merge_embedding_patch_keeps_unchanged_fields() {
    let current = decode_ok(json!({
        "embedding": {
            "provider": "ollama",
            "model": "bge-m3",
            "dimensions": 1024,
            "timeout_seconds": 10.0
        }
    }));
    let merged = merge_ok(&current, json!({"embedding": {"dimensions": 512}}));
    assert_eq!(merged.embedding.provider, EmbeddingProviderKind::Ollama);
    assert_eq!(merged.embedding.model, "bge-m3");
    assert_eq!(merged.embedding.dimensions, 512);
    assert_eq!(merged.embedding.timeout_seconds, 10.0);
}

#[test]
fn merge_switching_to_openai_compatible_requires_model_and_url() {
    let error = merge_error(
        &RagSettings::default(),
        json!({"embedding": {"provider": "openai_compatible"}}),
    );
    assert_eq!(field(&error), "embedding.base_url");
    let error = merge_error(
        &RagSettings::default(),
        json!({
            "embedding": {
                "provider": "openai_compatible",
                "base_url": "https://api.example.test/v1"
            }
        }),
    );
    assert_eq!(field(&error), "embedding.model");

    // A complete switch uses the Python default dimensions for the provider.
    let switched = merge_ok(
        &RagSettings::default(),
        json!({
            "embedding": {
                "provider": "openai_compatible",
                "model": "text-embedding-3-small",
                "base_url": "https://api.example.test/v1"
            }
        }),
    );
    assert_eq!(switched.embedding.dimensions, 1536);
    assert_eq!(switched.embedding.model, "text-embedding-3-small");
}

#[test]
fn merge_llm_provider_switch_uses_defaults_and_offline_clears_the_active() {
    let ollama = merge_ok(
        &RagSettings::default(),
        json!({"llm": {"provider": "ollama", "model": "qwen2.5"}}),
    );
    assert_eq!(ollama.llm().provider_name(), "ollama");
    assert_eq!(ollama.llm().base_url, OLLAMA_BASE_URL);
    assert_eq!(ollama.llm().model, "qwen2.5");
    // No active provider existed, so one was created with id = kind.
    assert_eq!(ollama.active_provider, "ollama");
    assert_eq!(
        ollama
            .providers
            .iter()
            .map(|provider| provider.id.as_str())
            .collect::<Vec<_>>(),
        vec!["ollama"]
    );
    assert_eq!(ollama.providers[0].label, "Ollama");

    // Selecting OpenCode Go from offline creates an id = kind provider with
    // the preset endpoint, model and environment variable name.
    let go = merge_ok(
        &RagSettings::default(),
        json!({"llm": {"provider": "opencode_go"}}),
    );
    assert_eq!(go.active_provider, "opencode_go");
    assert_eq!(go.providers[0].id, "opencode_go");
    assert_eq!(go.providers[0].model, OPENCODE_GO_MODEL);
    assert_eq!(go.providers[0].base_url, OPENCODE_GO_BASE_URL);
    assert_eq!(go.providers[0].label, "OpenCode Go");

    let cleared = merge_ok(&ollama, json!({"llm": {"provider": "none"}}));
    assert_eq!(cleared.llm(), LlmSettings::default());
    assert!(cleared.providers.is_empty());
    assert_eq!(cleared.active_provider, "");
}

#[test]
fn merge_switching_to_opencode_go_replaces_the_inherited_endpoint() {
    let current = decode_ok(json!({
        "providers": [{
            "id": "api",
            "kind": "openai_compatible",
            "model": "other-model",
            "base_url": "https://other.example/v1",
            "api_key_env": "OTHER_KEY"
        }],
        "active_provider": "api"
    }));
    let merged = merge_ok(&current, json!({"llm": {"provider": "opencode_go"}}));
    assert_eq!(merged.llm().provider_name(), "opencode_go");
    assert_eq!(merged.llm().model, OPENCODE_GO_MODEL);
    assert_eq!(merged.llm().base_url, OPENCODE_GO_BASE_URL);
    assert_eq!(merged.llm().api_key_env, OPENCODE_GO_API_KEY_ENV);
    assert_eq!(merged.active_provider, "api");
    assert_eq!(merged.providers[0].id, "api");
    assert_eq!(merged.providers[0].kind, ProviderKind::OpencodeGo);
}

#[test]
fn merge_offline_patch_removes_only_the_active_provider() {
    let go = provider(json!({"id": "go", "kind": "opencode_go"}));
    let local = provider(json!({"id": "local", "kind": "ollama", "model": "qwen2.5"}));
    let current = decode_ok(json!({
        "providers": [go.to_dict(), local.to_dict()],
        "active_provider": "local"
    }));
    let merged = merge_ok(&current, json!({"llm": {"provider": "none"}}));
    assert_eq!(
        merged
            .providers
            .iter()
            .map(|provider| provider.id.as_str())
            .collect::<Vec<_>>(),
        vec!["go"]
    );
    assert_eq!(merged.active_provider, "go");
    assert_eq!(merged.llm().provider_name(), "opencode_go");
}

#[test]
fn merge_llm_patch_keeps_custom_label_and_other_providers() {
    let go = provider(json!({
        "id": "go",
        "kind": "opencode_go",
        "model": "glm-5.1",
        "label": "我的 Go"
    }));
    let local = provider(json!({"id": "local", "kind": "ollama", "model": "qwen2.5"}));
    let current = decode_ok(json!({
        "providers": [go.to_dict(), local.to_dict()],
        "active_provider": "go"
    }));
    let merged = merge_ok(&current, json!({"llm": {"temperature": 0.75}}));
    assert_eq!(merged.providers[0].label, "我的 Go");
    assert_eq!(merged.providers[0].temperature, 0.75);
    assert_eq!(merged.providers[1], local);
    assert_eq!(merged.active_provider, "go");
}

#[test]
fn merge_rejects_unknown_and_secret_keys() {
    let secret = "sk-live-must-never-be-saved";
    let cases: Vec<(Value, &str)> = vec![
        (json!({"unknown": 1}), "settings"),
        (json!({"api_key": secret}), "settings"),
        (json!({"providers": []}), "settings"),
        (json!({"active_provider": "go"}), "settings"),
        (json!({"embedding": {"api_key": secret}}), "embedding"),
        (json!({"embedding": {"bogus": 1}}), "embedding"),
        (json!({"llm": {"api_key": secret}}), "llm"),
        (json!({"llm": {"bogus": 1}}), "llm"),
    ];
    for (patch, expected_field) in cases {
        let error = merge_error(&RagSettings::default(), patch.clone());
        assert_eq!(field(&error), expected_field, "patch {patch}");
        assert!(!rendered(&error).contains(secret));
    }
}

#[test]
fn merge_rejects_invalid_patch_shapes_and_values() {
    let error = merge_rag_settings_value(&RagSettings::default(), &json!(["not", "a", "mapping"]))
        .expect_err("a non-object patch is rejected");
    assert_eq!(field(&error), "settings");

    assert_eq!(
        field(&merge_error(
            &RagSettings::default(),
            json!({"embedding": "ollama"})
        )),
        "embedding"
    );
    assert_eq!(
        field(&merge_error(&RagSettings::default(), json!({"llm": null}))),
        "llm"
    );
    assert_eq!(
        field(&merge_error(&RagSettings::default(), json!({"rrf_k": 0}))),
        "rrf_k"
    );
    assert_eq!(
        field(&merge_error(
            &RagSettings::default(),
            json!({"fts_candidate_limit": true})
        )),
        "fts_candidate_limit"
    );
}

// ---------------------------------------------------------------------------
// Persistence, corrupt payloads and version migration
// ---------------------------------------------------------------------------

#[test]
fn load_returns_defaults_when_the_key_is_missing() {
    let store = Store::new();
    assert_eq!(
        load_rag_settings(&store.db).expect("load missing settings"),
        RagSettings::default()
    );
    assert!(!rag_settings_payload_is_legacy(&store.db).expect("legacy detection"));
}

#[test]
fn save_and_load_round_trip_writes_version_two_only() {
    let store = Store::new();
    let settings = sample_settings();
    save_rag_settings(&store.db, &settings).expect("save the settings");
    assert_eq!(
        load_rag_settings(&store.db).expect("load the settings"),
        settings
    );

    let raw = store.raw().expect("the settings row exists");
    let parsed: Value = serde_json::from_str(&raw).expect("parse the stored settings");
    assert_eq!(parsed["version"], json!(RAG_SETTINGS_VERSION));
    assert_eq!(parsed["active_provider"], json!("compat"));
    assert_eq!(parsed["llm"]["provider"], json!("openai_compatible"));
    assert_eq!(
        parsed["providers"][0]["api_key_env"],
        json!("INFOWORLD_LLM_KEY")
    );
    assert!(raw.contains("INFOWORLD_EMBED_KEY"));
    assert!(!raw.contains("sk-"));
    assert!(!raw.contains("\"api_key\":"));
    assert_eq!(store.row_count(), 1);
}

#[test]
fn saving_twice_updates_the_single_row() {
    let store = Store::new();
    save_rag_settings(&store.db, &RagSettings::default()).expect("save the defaults");
    let updated = merge_ok(&RagSettings::default(), json!({"rrf_k": 30}));
    save_rag_settings(&store.db, &updated).expect("save the update");
    assert_eq!(load_rag_settings(&store.db).expect("load"), updated);
    assert_eq!(store.row_count(), 1);
}

#[test]
fn invalid_settings_never_replace_the_persisted_row() {
    let store = Store::new();
    let valid = sample_settings();
    save_rag_settings(&store.db, &valid).expect("save the valid settings");
    let before = store.raw().expect("the valid row exists");

    // Duplicate provider ids are rejected before the transaction starts.
    let mut duplicate = valid.clone();
    duplicate.providers.push(valid.providers[0].clone());
    let error =
        save_rag_settings(&store.db, &duplicate).expect_err("duplicate providers must not save");
    assert_eq!(field(&error), "providers");
    assert_eq!(error.details()["duplicate"], json!("compat"));
    assert_eq!(store.raw().as_deref(), Some(before.as_str()));

    // Out-of-range budgets are rejected the same way.
    let invalid_budget = RagSettings {
        rrf_k: 0,
        ..RagSettings::default()
    };
    let error =
        save_rag_settings(&store.db, &invalid_budget).expect_err("an invalid budget must not save");
    assert_eq!(field(&error), "rrf_k");
    assert_eq!(store.raw().as_deref(), Some(before.as_str()));
    assert_eq!(load_rag_settings(&store.db).expect("load unchanged"), valid);
}

#[test]
fn corrupt_or_unsupported_settings_fall_back_to_defaults() {
    let payloads = [
        "not json".to_owned(),
        "[]".to_owned(),
        "null".to_owned(),
        json!({"version": 99}).to_string(),
        json!({"version": 99, "embedding": {"provider": "magic"}}).to_string(),
        json!({"version": 1, "unknown": 1}).to_string(),
        json!({"version": 1, "embedding": {"api_key": "sk-secret"}}).to_string(),
        json!({"version": 1, "embedding": {"dimensions": 3}}).to_string(),
        json!({"version": true}).to_string(),
        json!({"version": "2"}).to_string(),
        json!({"version": 2, "providers": "nope"}).to_string(),
        json!({
            "version": 2,
            "providers": [{"id": "Bad Id", "kind": "opencode_go"}],
            "active_provider": "Bad Id"
        })
        .to_string(),
        json!({
            "version": 2,
            "providers": [{"id": "go", "kind": "opencode_go"}],
            "active_provider": "missing"
        })
        .to_string(),
    ];
    for payload in payloads {
        let store = Store::new();
        store.insert_raw(&payload);
        assert_eq!(
            load_rag_settings(&store.db).expect("load corrupt settings"),
            RagSettings::default(),
            "payload {payload}"
        );
    }
}

#[test]
fn v1_settings_migrate_to_a_single_active_provider() {
    let store = Store::new();
    store.insert_raw(
        &json!({
            "version": 1,
            "embedding": {"provider": "local_hashing", "dimensions": 384},
            "llm": {
                "provider": "openai_compatible",
                "model": "gpt-4o-mini",
                "enabled_models": ["gpt-4o-mini"],
                "base_url": "https://api.example.test/v1",
                "api_key_env": "INFOWORLD_LLM_KEY",
                "temperature": 0.25,
                "max_tokens": 512,
                "timeout_seconds": 12.0
            }
        })
        .to_string(),
    );
    assert!(rag_settings_payload_is_legacy(&store.db).expect("legacy payload"));
    let loaded = load_rag_settings(&store.db).expect("load the v1 settings");
    assert_eq!(loaded.active_provider, "openai_compatible");
    assert_eq!(
        loaded
            .providers
            .iter()
            .map(|provider| provider.id.as_str())
            .collect::<Vec<_>>(),
        vec!["openai_compatible"]
    );
    let provider = &loaded.providers[0];
    assert_eq!(provider.kind, ProviderKind::OpenAiCompatible);
    assert_eq!(provider.model, "gpt-4o-mini");
    assert_eq!(provider.enabled_models, vec!["gpt-4o-mini"]);
    assert_eq!(provider.base_url, "https://api.example.test/v1");
    assert_eq!(provider.api_key_env, "INFOWORLD_LLM_KEY");
    assert_eq!(provider.label, "OpenAI 兼容");
    assert_eq!(provider.temperature, 0.25);
    assert_eq!(provider.max_tokens, 512);
    assert_eq!(provider.timeout_seconds, 12.0);
    assert_eq!(loaded.llm().provider_name(), "openai_compatible");
    assert_eq!(loaded.llm().model, "gpt-4o-mini");
}

#[test]
fn v1_opencode_go_preset_migrates_with_preset_values() {
    let store = Store::new();
    store.insert_raw(
        &json!({
            "version": 1,
            "llm": {"provider": "opencode_go", "model": "custom-go"}
        })
        .to_string(),
    );
    let loaded = load_rag_settings(&store.db).expect("load the v1 preset");
    assert_eq!(loaded.active_provider, "opencode_go");
    let provider = &loaded.providers[0];
    assert_eq!(provider.model, "custom-go");
    assert_eq!(provider.base_url, OPENCODE_GO_BASE_URL);
    assert_eq!(provider.api_key_env, OPENCODE_GO_API_KEY_ENV);
    assert_eq!(provider.label, "OpenCode Go");
}

#[test]
fn v1_offline_settings_migrate_to_no_providers() {
    let store = Store::new();
    store.insert_raw(
        &json!({
            "version": 1,
            "llm": {"provider": "none"}
        })
        .to_string(),
    );
    let loaded = load_rag_settings(&store.db).expect("load the offline v1 settings");
    assert!(loaded.providers.is_empty());
    assert_eq!(loaded.active_provider, "");
    assert_eq!(loaded.llm(), LlmSettings::default());
}

#[test]
fn v2_payload_ignores_the_derived_llm_mirror() {
    let store = Store::new();
    store.insert_raw(
        &json!({
            "version": 2,
            "providers": [{"id": "local", "kind": "ollama", "model": "qwen2.5"}],
            "active_provider": "local",
            "llm": {
                "provider": "opencode_go",
                "model": OPENCODE_GO_MODEL,
                "base_url": OPENCODE_GO_BASE_URL,
                "api_key_env": OPENCODE_GO_API_KEY_ENV
            }
        })
        .to_string(),
    );
    let loaded = load_rag_settings(&store.db).expect("load the v2 settings");
    assert_eq!(loaded.active_provider, "local");
    assert_eq!(loaded.llm().provider_name(), "ollama");
    assert_eq!(loaded.llm().model, "qwen2.5");
}

#[test]
fn v2_payload_without_model_fields_decodes_empty() {
    let store = Store::new();
    store.insert_raw(&json!({"version": 2}).to_string());
    assert_eq!(
        load_rag_settings(&store.db).expect("load an empty v2 payload"),
        RagSettings::default()
    );
    assert!(!rag_settings_payload_is_legacy(&store.db).expect("legacy detection"));
}

#[test]
fn legacy_payload_detection_matches_the_python_rules() {
    let store = Store::new();
    store.insert_raw("not json");
    assert!(!rag_settings_payload_is_legacy(&store.db).expect("corrupt payload"));
    store.insert_raw("[]");
    assert!(!rag_settings_payload_is_legacy(&store.db).expect("non-object payload"));
    store.insert_raw(&json!({"version": 1, "llm": {"provider": "opencode_go"}}).to_string());
    assert!(rag_settings_payload_is_legacy(&store.db).expect("v1 llm payload"));
    // A v2 payload deliberately written without `providers` still has the
    // legacy single-`llm` shape and may inherit the legacy key.
    store.insert_raw(&json!({"version": 2, "llm": {"provider": "none"}}).to_string());
    assert!(rag_settings_payload_is_legacy(&store.db).expect("v2 llm payload"));
    store.insert_raw(&json!({"version": 2, "providers": [], "active_provider": ""}).to_string());
    assert!(!rag_settings_payload_is_legacy(&store.db).expect("provider list payload"));
}

#[test]
fn database_failures_are_returned_instead_of_defaults() {
    let store = Store::new();
    store.insert_blob();
    let error = load_rag_settings(&store.db).expect_err("a blob value is a database error");
    assert_eq!(error.code(), ErrorCode::StorageError);
    let error = rag_settings_payload_is_legacy(&store.db)
        .expect_err("legacy detection must surface database errors");
    assert_eq!(error.code(), ErrorCode::StorageError);
}

#[test]
fn multiple_providers_save_atomically_with_presets() {
    let store = Store::new();
    let settings = decode_ok(json!({
        "providers": [
            {"id": "go", "kind": "opencode_go"},
            {"id": "local", "kind": "ollama", "model": "qwen2.5"}
        ],
        "active_provider": "local"
    }));
    save_rag_settings(&store.db, &settings).expect("save both providers");
    let loaded = load_rag_settings(&store.db).expect("load both providers");
    assert_eq!(loaded, settings);
    assert_eq!(loaded.providers.len(), 2);
    let go = loaded.provider_by_id("go").expect("go provider");
    assert_eq!(go.model, OPENCODE_GO_MODEL);
    assert_eq!(go.base_url, OPENCODE_GO_BASE_URL);
    assert_eq!(
        loaded.provider_by_id("local").expect("local").label,
        "Ollama"
    );

    let raw = store.raw().expect("the settings row exists");
    let parsed: Value = serde_json::from_str(&raw).expect("parse the stored settings");
    assert_eq!(parsed["version"], json!(2));
    assert_eq!(
        parsed["providers"]
            .as_array()
            .expect("provider array")
            .len(),
        2
    );
    assert_eq!(parsed["active_provider"], json!("local"));
    for entry in parsed["providers"].as_array().expect("provider array") {
        let map = entry.as_object().expect("provider object");
        assert!(map.get("api_key").is_none(), "no raw api_key field");
        assert!(map.get("api_key_env").is_some());
    }
    for value in store.metadata_values() {
        assert!(!value.contains("sk-"), "no credential in app_metadata");
    }
}

// ---------------------------------------------------------------------------
// Credential boundary and provider state
// ---------------------------------------------------------------------------

#[test]
fn provider_secret_slot_names_stay_compatible_with_storage() {
    let valid_ids = [
        "go".to_owned(),
        "local".to_owned(),
        "compat_2".to_owned(),
        "a-b".to_owned(),
        "a".repeat(64),
    ];
    for id in &valid_ids {
        let provider = LlmProvider::new(id, ProviderKind::OpencodeGo).expect("valid provider id");
        assert_eq!(
            provider_secret_name(&provider.id).expect("the storage accepts the id"),
            format!("llm_api_key:{id}")
        );
    }
    let invalid_ids = [
        String::new(),
        "GO".to_owned(),
        "1go".to_owned(),
        "_go".to_owned(),
        "has space".to_owned(),
        "go:extra".to_owned(),
        "a".repeat(65),
    ];
    for id in &invalid_ids {
        let error =
            LlmProvider::new(id, ProviderKind::OpencodeGo).expect_err("invalid provider id");
        assert_eq!(field(&error), "provider.id");
        assert!(
            provider_secret_name(id).is_err(),
            "storage and settings must agree about invalid ids"
        );
    }
}

#[test]
fn provider_auth_status_reports_sources_without_returning_secrets() {
    let go = provider(json!({"id": "go", "kind": "opencode_go"}));
    let stored = provider_auth_status(&go, true, |_| false);
    assert!(stored.api_key_configured);
    assert_eq!(stored.api_key_source, ApiKeySource::Store);
    assert_eq!(stored.to_dict()["api_key_source"], json!("store"));
    assert_eq!(stored.to_dict()["api_key_configured"], json!(true));

    let environment = provider_auth_status(&go, false, |name| name == OPENCODE_GO_API_KEY_ENV);
    assert!(environment.api_key_configured);
    assert_eq!(environment.api_key_source, ApiKeySource::Environment);

    let missing = provider_auth_status(&go, false, |_| false);
    assert!(!missing.api_key_configured);
    assert_eq!(missing.api_key_source, ApiKeySource::None);
    assert_eq!(missing.to_dict()["api_key_source"], json!("none"));

    // The status DTO only has state fields: no credential, no plaintext key.
    let status_dict = stored.to_dict();
    let keys: BTreeSet<&str> = status_dict.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from(["api_key_configured", "api_key_source"])
    );
}

#[test]
fn provider_availability_is_pure_configuration_logic() {
    let go = provider(json!({"id": "go", "kind": "opencode_go"}));
    assert!(!provider_available(&go, false, |_| false));
    assert!(provider_available(&go, true, |_| false));
    assert!(provider_available(&go, false, |name| {
        name == OPENCODE_GO_API_KEY_ENV
    }));

    // An OpenAI-compatible provider without an api_key_env needs no credential.
    let anonymous = provider(json!({
        "id": "compat",
        "kind": "openai_compatible",
        "model": "gpt-4o-mini",
        "base_url": "https://api.example.test/v1"
    }));
    assert!(provider_available(&anonymous, false, |_| false));

    // Ollama is a local provider: anonymous access stays available.
    let ollama = provider(json!({"id": "local", "kind": "ollama", "model": "qwen2.5"}));
    assert!(provider_available(&ollama, false, |_| false));
}

#[test]
fn provider_state_from_the_real_environment_does_not_probe_network() {
    let provider = provider(json!({
        "id": "envkey",
        "kind": "openai_compatible",
        "model": "gpt-4o-mini",
        "base_url": "https://api.example.test/v1",
        "api_key_env": "INFOWORLD_TEST_MODEL_KEY_M4T3"
    }));
    let name = "INFOWORLD_TEST_MODEL_KEY_M4T3";
    {
        let _absent = EnvVarGuard::remove(name);
        assert!(!environment_key_present(name));
        assert!(!provider_available_from_env(&provider, false));
        assert_eq!(
            provider_auth_status_from_env(&provider, false).api_key_source,
            ApiKeySource::None
        );
    }
    {
        let _present = EnvVarGuard::set(name, "environment-test-value");
        assert!(environment_key_present(name));
        assert!(provider_available_from_env(&provider, false));
        assert_eq!(
            provider_auth_status_from_env(&provider, false).api_key_source,
            ApiKeySource::Environment
        );
        // A stored key wins over the environment without reading either value.
        assert_eq!(
            provider_auth_status_from_env(&provider, true).api_key_source,
            ApiKeySource::Store
        );
    }
    {
        let _empty = EnvVarGuard::set(name, "");
        assert!(!environment_key_present(name));
        assert!(!provider_available_from_env(&provider, false));
    }
}

#[test]
fn resolve_chat_provider_kind_rejects_unknown_providers_as_invalid_rag_settings() {
    assert_eq!(
        resolve_chat_provider_kind("opencode_go").expect("known provider"),
        Some(ProviderKind::OpencodeGo)
    );
    assert_eq!(
        resolve_chat_provider_kind("  Ollama ").expect("known provider"),
        Some(ProviderKind::Ollama)
    );
    assert_eq!(
        resolve_chat_provider_kind("openai_compatible").expect("known provider"),
        Some(ProviderKind::OpenAiCompatible)
    );
    assert_eq!(resolve_chat_provider_kind("none").expect("offline"), None);
    for value in ["magic", "openai"] {
        let error = resolve_chat_provider_kind(value).expect_err("unknown provider");
        assert_eq!(error.code(), ErrorCode::InvalidRagSettings);
        assert!(!rendered(&error).contains(value), "must not echo {value:?}");
    }
    let error = resolve_chat_provider_kind("").expect_err("empty provider");
    assert_eq!(error.code(), ErrorCode::InvalidRagSettings);
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn independent_secret_slots_stay_out_of_settings_dto_and_database() {
    let store = Store::new();
    let secrets = SecretFile::new(store.directory().join("secrets.json"));
    let stored_key = "super-secret-provider-key-m4t3";

    let settings = decode_ok(json!({
        "providers": [{"id": "go", "kind": "opencode_go"}],
        "active_provider": "go"
    }));
    save_rag_settings(&store.db, &settings).expect("save settings without a credential");
    let active = settings.active_llm_provider().expect("active provider");

    // No credential yet: configuration-only status.
    assert!(!secrets
        .api_key_configured("go")
        .expect("read the credential state"));
    let status = provider_auth_status(active, false, |_| false);
    assert_eq!(status.api_key_source, ApiKeySource::None);
    assert!(!provider_available(active, false, |_| false));

    // The key is written through the provider-scoped secret API only.
    secrets
        .write_provider_api_key("go", stored_key)
        .expect("write the provider key");
    assert!(secrets
        .api_key_configured("go")
        .expect("read the credential state"));
    let status = provider_auth_status(active, true, |_| false);
    assert_eq!(status.api_key_source, ApiKeySource::Store);
    assert!(provider_available(active, true, |_| false));
    let read_back = secrets
        .read_provider_api_key("go")
        .expect("read the in-process credential");
    assert!(read_back.as_deref() == Some(stored_key));

    // The settings DTO, the stored payload and every metadata value stay free
    // of the credential.
    let dto = settings.to_value().to_string();
    assert!(!dto.contains(stored_key));
    assert!(!dto.contains("\"api_key\":"));
    let raw = store.raw().expect("the stored settings row exists");
    assert!(!raw.contains(stored_key));
    assert!(!raw.contains("\"api_key\":"));
    assert!(!status
        .to_dict()
        .values()
        .any(|value| value.as_str() == Some(stored_key)));
    for value in store.metadata_values() {
        assert!(!value.contains(stored_key), "no credential in app_metadata");
    }
    let secret_file = std::fs::read_to_string(secrets.path()).expect("read the secret file");
    assert!(
        !secret_file.contains(stored_key),
        "the file holds no plaintext"
    );
    assert!(secret_file.contains("llm_api_key:go"));

    // Clearing the provider slot removes only this provider's credential.
    secrets
        .clear_provider_api_key("go")
        .expect("clear the provider key");
    assert!(!secrets
        .api_key_configured("go")
        .expect("read the credential state"));
}

#[test]
fn secret_values_are_rejected_and_never_echoed() {
    let secret = "sk-live-must-never-appear";
    let attempts = [
        json!({"api_key": secret}),
        json!({"embedding": {"api_key": secret}}),
        json!({"llm": {"api_key": secret}}),
        json!({
            "providers": [{"id": "go", "kind": "opencode_go", "api_key": secret}],
            "active_provider": "go"
        }),
    ];
    for payload in attempts {
        let error = RagSettings::from_value(&payload).expect_err("a secret field is rejected");
        assert!(error.details().get("unknown").is_some());
        assert!(!rendered(&error).contains(secret));
        // The error must not smuggle the value through its Debug output either.
        assert!(!format!("{error:?}").contains(secret));
    }
    let error = merge_error(&RagSettings::default(), json!({"api_key": secret}));
    assert_eq!(field(&error), "settings");
    assert!(!rendered(&error).contains(secret));

    // Rejected model/provider values are never echoed: a path-shaped model or
    // active id must not turn a validation error into a local-path disclosure.
    let private_path = r"C:\Users\Private\Models\ggml-secret.bin";
    let error = provider_error(json!({
        "id": "go", "kind": "opencode_go", "model": private_path,
        "enabled_models": ["different-model"]
    }));
    assert!(!rendered(&error).contains("Private"));
    assert!(!rendered(&error).contains("ggml-secret"));
    assert!(error.details().get("model").is_none());
    let error = llm_error(json!({
        "provider": "opencode_go", "model": private_path,
        "enabled_models": ["different-model"]
    }));
    assert!(!rendered(&error).contains("Private"));
    assert!(error.details().get("model").is_none());
    let error = decode_error(json!({
        "version": 2,
        "providers": [{"id": "go", "kind": "opencode_go"}],
        "active_provider": private_path
    }));
    assert!(!rendered(&error).contains("Private"));
    assert!(error.details().get("active_provider").is_none());
}
