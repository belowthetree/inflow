//! Persistence of the `rag_settings` document in `app_metadata`.

use iw_domain::{IwError, Result};
use iw_storage::db::Db;
use serde_json::Value;

use super::types::{LlmProvider, LlmSettings, RagSettings};

/// `app_metadata` key holding the serialized [`RagSettings`].
pub const RAG_SETTINGS_KEY: &str = "rag_settings";

/// Version written by [`save_rag_settings`] and accepted by [`load_rag_settings`].
pub const RAG_SETTINGS_VERSION: u32 = 2;

/// Only version-1 documents are migrated; any other version is unsupported.
const MIGRATED_SETTINGS_VERSION: u32 = 1;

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
pub(super) fn decode_providers(value: Option<&Value>) -> Result<Vec<LlmProvider>> {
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
pub(super) fn decode_active_provider(value: Option<&Value>) -> Result<String> {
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
pub(super) fn migrate_legacy_llm(llm: &LlmSettings) -> Result<Option<LlmProvider>> {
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
