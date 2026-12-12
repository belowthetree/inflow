//! Field whitelists, value decoding, merge and range validation.

use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::{json, Value};

use super::catalog::{
    default_embedding_dimensions, default_embedding_model, default_provider_label,
    MAX_ENABLED_MODELS, MAX_ENVIRONMENT_NAME_CHARS, OLLAMA_BASE_URL, OPENCODE_GO_API_KEY_ENV,
    OPENCODE_GO_BASE_URL, OPENCODE_GO_MODEL,
};
use super::types::{
    EmbeddingDevice, EmbeddingProviderKind, EmbeddingSettings, LlmProvider, LlmSettings,
    ProviderKind, RagSettings, ReasoningEffort,
};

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

/// Lowest accepted non-zero `recency_half_life_days` (`0` turns the decay off).
pub const MIN_RECENCY_HALF_LIFE_DAYS: f64 = 1.0;

/// Highest accepted `recency_half_life_days`.
pub const MAX_RECENCY_HALF_LIFE_DAYS: f64 = 3650.0;

/// Highest accepted `label_boost`.
pub const MAX_LABEL_BOOST: f64 = 2.0;

/// Highest accepted `vector_min_similarity`.
pub const MAX_VECTOR_MIN_SIMILARITY: f64 = 1.0;

/// Highest accepted `memory_demand_boost` (`0` turns the boost off).
pub const MAX_MEMORY_DEMAND_BOOST: f64 = 1.0;

/// Lowest accepted `memory_demand_limit` (one demand is still useful).
pub const MIN_MEMORY_DEMAND_LIMIT: u32 = 1;

/// Highest accepted `memory_demand_limit`: a page of five is the default and
/// twenty keeps the post-fusion walk bounded.
pub const MAX_MEMORY_DEMAND_LIMIT: u32 = 20;

/// Wire names of the three saved provider kinds.
const PROVIDER_KIND_NAMES: [&str; 3] = ["opencode_go", "openai_compatible", "ollama"];

/// Wire names accepted by the derived `llm` object (`none` means offline).
const LLM_PROVIDER_NAMES: [&str; 4] = ["none", "opencode_go", "openai_compatible", "ollama"];

/// Wire names of the four embedding provider kinds.
const EMBEDDING_PROVIDER_NAMES: [&str; 4] = [
    "local_hashing",
    "builtin_onnx",
    "openai_compatible",
    "ollama",
];

/// Fields of the `embedding` object (also the merge whitelist).
pub(super) const EMBEDDING_FIELDS: [&str; 7] = [
    "provider",
    "model",
    "dimensions",
    "base_url",
    "api_key_env",
    "timeout_seconds",
    "device",
];

/// Fields of the derived `llm` object (also the merge whitelist).
pub(super) const LLM_FIELDS: [&str; 10] = [
    "provider",
    "model",
    "enabled_models",
    "base_url",
    "api_key_env",
    "temperature",
    "max_tokens",
    "timeout_seconds",
    "reasoning_effort",
    "vision_enabled",
];

/// Fields of one saved provider (the frozen cross-layer DTO).
pub(super) const PROVIDER_FIELDS: [&str; 12] = [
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
];

/// Fields accepted by [`RagSettings::from_dict`] (`version` and `llm` are
/// tolerated for stored/legacy payloads only).
pub(super) const RAG_SETTINGS_FIELDS: [&str; 15] = [
    "embedding",
    "providers",
    "active_provider",
    "fts_candidate_limit",
    "vector_candidate_limit",
    "context_max_chars",
    "rrf_k",
    "max_context_chunks_per_item",
    "recency_half_life_days",
    "label_boost",
    "vector_min_similarity",
    "memory_demand_boost",
    "memory_demand_limit",
    "version",
    "llm",
];

/// Fields accepted by [`merge_rag_settings`]; notably **no** `providers`,
/// `active_provider` or `api_key`.
const MERGE_FIELDS: [&str; 12] = [
    "embedding",
    "llm",
    "fts_candidate_limit",
    "vector_candidate_limit",
    "context_max_chars",
    "rrf_k",
    "max_context_chunks_per_item",
    "recency_half_life_days",
    "label_boost",
    "vector_min_similarity",
    "memory_demand_boost",
    "memory_demand_limit",
];

/// Validate and merge a partial settings update.
///
/// Only `embedding`, `llm` and the eight retrieval-budget / rerank keys are
/// accepted. `providers`, `active_provider` and any secret field (notably
/// `api_key`) are rejected with `details["field"] = "settings"` instead of being
/// ignored, so a caller can never believe a credential was stored.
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
    if let Some(value) = decode_number(
        patch,
        "recency_half_life_days",
        "recency_half_life_days",
        0.0,
        MAX_RECENCY_HALF_LIFE_DAYS,
    )? {
        merged.recency_half_life_days = value;
    }
    if let Some(value) = decode_number(patch, "label_boost", "label_boost", 0.0, MAX_LABEL_BOOST)? {
        merged.label_boost = value;
    }
    if let Some(value) = decode_number(
        patch,
        "vector_min_similarity",
        "vector_min_similarity",
        0.0,
        MAX_VECTOR_MIN_SIMILARITY,
    )? {
        merged.vector_min_similarity = value;
    }
    if let Some(value) = decode_number(
        patch,
        "memory_demand_boost",
        "memory_demand_boost",
        0.0,
        MAX_MEMORY_DEMAND_BOOST,
    )? {
        merged.memory_demand_boost = value;
    }
    if let Some(value) = decode_u32(
        patch,
        "memory_demand_limit",
        "memory_demand_limit",
        MIN_MEMORY_DEMAND_LIMIT,
        MAX_MEMORY_DEMAND_LIMIT,
    )? {
        merged.memory_demand_limit = value;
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
        if provider == "builtin_onnx" {
            data.insert("base_url".to_owned(), Value::String(String::new()));
            data.insert("api_key_env".to_owned(), Value::String(String::new()));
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
        reasoning_effort: merged_llm.reasoning_effort,
        vision_enabled: merged_llm.vision_enabled,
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

/// Reject an object member outside `allowed`, naming the unknown keys only.
pub(super) fn reject_unknown_fields(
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
pub(super) fn validate_provider_id(value: &str) -> Result<()> {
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
pub(super) fn cleaned_text(raw: &str, field: &str, maximum: usize) -> Result<String> {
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
pub(super) fn cleaned_url(raw: &str, field: &str, maximum: usize) -> Result<String> {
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
pub(super) fn cleaned_environment_name(raw: &str, field: &str) -> Result<String> {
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
pub(super) fn normalized_model_names(names: &[String], field: &str) -> Result<Vec<String>> {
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
pub(super) fn model_names_from_json(value: Option<&Value>, field: &str) -> Result<Vec<String>> {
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
pub(super) fn optional_text(
    map: &JsonMap,
    key: &str,
    field: &str,
    maximum: usize,
) -> Result<Option<String>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => cleaned_text(raw, field, maximum).map(Some),
        Some(_) => Err(IwError::validation(field, format!("{field} must be text"))),
    }
}

/// Decode an optional boolean member.
pub(super) fn decode_bool(map: &JsonMap, key: &str, field: &str) -> Result<Option<bool>> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(IwError::validation(
            field,
            format!("{field} must be boolean"),
        )),
    }
}

/// Decode an optional non-negative integer member inside `minimum..=maximum`.
pub(super) fn decode_u32(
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
pub(super) fn decode_usize(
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
pub(super) fn decode_number(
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
pub(super) fn decode_llm_provider(map: &JsonMap) -> Result<Option<ProviderKind>> {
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
pub(super) fn decode_provider_kind(map: &JsonMap) -> Result<ProviderKind> {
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
pub(super) fn decode_embedding_provider(map: &JsonMap) -> Result<EmbeddingProviderKind> {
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

/// Decode the built-in ONNX device choice (default: automatic).
pub(super) fn decode_embedding_device(map: &JsonMap) -> Result<EmbeddingDevice> {
    const ALLOWED: [&str; 2] = ["auto", "cpu"];
    match map.get("device") {
        None => Ok(EmbeddingDevice::Auto),
        Some(Value::String(raw)) => EmbeddingDevice::from_wire(raw)
            .ok_or_else(|| invalid_choice("embedding.device", &ALLOWED)),
        Some(_) => Err(IwError::validation(
            "embedding.device",
            "embedding.device must be text",
        )),
    }
}

/// Decode an optional reasoning effort (missing reads as `auto`, the default).
///
/// An unknown value is the documented field-level `validation_error`; the
/// rejected text is never echoed.
pub(super) fn decode_reasoning_effort(
    map: &JsonMap,
    field: &str,
) -> Result<Option<ReasoningEffort>> {
    match map.get("reasoning_effort") {
        None => Ok(None),
        Some(Value::String(raw)) => parse_reasoning_effort(raw, field).map(Some),
        Some(_) => Err(IwError::validation(field, format!("{field} must be text"))),
    }
}

/// Resolve one reasoning-effort value, reporting the accepted levels.
///
/// Shared with `inflow-core` so a draft connection test rejects an unknown level
/// with exactly the same field-scoped error as a saved payload.
///
/// # Errors
///
/// `validation_error` with `details["allowed"]` when the value is not one of
/// [`ReasoningEffort::WIRE_NAMES`]; the rejected text is never echoed.
pub fn parse_reasoning_effort(value: &str, field: &str) -> Result<ReasoningEffort> {
    ReasoningEffort::from_wire(value)
        .ok_or_else(|| invalid_choice(field, &ReasoningEffort::WIRE_NAMES))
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
pub(super) fn u32_in_range(value: u32, field: &str, minimum: u32, maximum: u32) -> Result<u32> {
    if (minimum..=maximum).contains(&value) {
        Ok(value)
    } else {
        Err(range_error(field, minimum, maximum))
    }
}

/// Bounds-check one `usize` value.
pub(super) fn usize_in_range(
    value: usize,
    field: &str,
    minimum: usize,
    maximum: usize,
) -> Result<usize> {
    if (minimum..=maximum).contains(&value) {
        Ok(value)
    } else {
        Err(range_error_usize(field, minimum, maximum))
    }
}

/// Bounds-check one float value (NaN and infinities are out of range).
pub(super) fn number_in_range(value: f64, field: &str, minimum: f64, maximum: f64) -> Result<f64> {
    if (minimum..=maximum).contains(&value) {
        Ok(value)
    } else {
        Err(IwError::validation(
            field,
            format!("{field} must be between {minimum} and {maximum}"),
        ))
    }
}

/// Bounds-check `recency_half_life_days`: `0` (decay off) or one day and up.
///
/// The accepted set is deliberately non-contiguous, so `0.5` days is rejected
/// instead of silently behaving like "almost off".
pub(super) fn recency_half_life_in_range(value: f64, field: &str) -> Result<f64> {
    if value == 0.0 {
        return Ok(0.0);
    }
    number_in_range(
        value,
        field,
        MIN_RECENCY_HALF_LIFE_DAYS,
        MAX_RECENCY_HALF_LIFE_DAYS,
    )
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
