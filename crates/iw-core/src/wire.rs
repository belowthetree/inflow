//! Typed snake_case wire payloads for the model use cases.
//!
//! The model facades historically built their public `serde_json::Value`
//! payloads with `json!` and the desktop layer decoded those payloads back into
//! the camelCase DTOs of [`crate::dto`]. The structs here are the single source
//! of truth for that wire shape: the public facades serialize one of them
//! ([`to_value`]), and the desktop facades convert the same value into a DTO
//! through [`From`], with no second JSON round-trip.
//!
//! Every field name is the frozen snake_case key asserted by
//! `crates/iw-core/tests/wire_contract.rs`, so no `serde` rename (or rename_all)
//! attribute may be added. The enum fields reuse the DTO enums, whose
//! `Serialize` tokens are exactly the existing wire strings; the domain
//! conversions below keep one mapping table instead of a `json!` per call site.

use serde::Serialize;
use serde_json::Value;

use iw_domain::{IwError, Result};
use iw_rag::settings::{ApiKeySource as DomainApiKeySource, ProviderKind};

use crate::dto::{
    ApiKeySource, ModelList, ModelProbe, ModelProviderKind, ModelProviderSettings, ModelSettings,
};

/// One provider entry of the model-settings payload.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelProviderWire {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) kind: ModelProviderKind,
    pub(crate) model: String,
    pub(crate) enabled_models: Vec<String>,
    pub(crate) base_url: String,
    pub(crate) api_key_env: String,
    pub(crate) api_key_configured: bool,
    pub(crate) api_key_source: ApiKeySource,
    pub(crate) available: bool,
}

/// The complete, secret-free model-settings payload.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelSettingsWire {
    pub(crate) active_provider: String,
    pub(crate) available: bool,
    pub(crate) providers: Vec<ModelProviderWire>,
}

/// The model-discovery payload (`provider` plus the advertised model names).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelListWire {
    pub(crate) provider: ModelProviderKind,
    pub(crate) models: Vec<String>,
}

/// The connection-probe payload (provider kind, model and its reply).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelProbeWire {
    pub(crate) provider: ModelProviderKind,
    pub(crate) model: String,
    pub(crate) reply: String,
}

impl From<ProviderKind> for ModelProviderKind {
    fn from(kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::OpencodeGo => Self::OpencodeGo,
            ProviderKind::OpenAiCompatible => Self::OpenAiCompatible,
            ProviderKind::Ollama => Self::Ollama,
        }
    }
}

impl From<DomainApiKeySource> for ApiKeySource {
    fn from(source: DomainApiKeySource) -> Self {
        match source {
            DomainApiKeySource::Store => Self::Store,
            DomainApiKeySource::Environment => Self::Environment,
            DomainApiKeySource::None => Self::None,
        }
    }
}

impl From<ModelProviderWire> for ModelProviderSettings {
    fn from(wire: ModelProviderWire) -> Self {
        Self {
            id: wire.id,
            label: wire.label,
            kind: wire.kind,
            model: wire.model,
            enabled_models: wire.enabled_models,
            base_url: wire.base_url,
            api_key_env: wire.api_key_env,
            api_key_configured: wire.api_key_configured,
            api_key_source: wire.api_key_source,
            available: wire.available,
        }
    }
}

impl From<ModelSettingsWire> for ModelSettings {
    fn from(wire: ModelSettingsWire) -> Self {
        Self {
            active_provider: wire.active_provider,
            available: wire.available,
            providers: wire.providers.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<ModelListWire> for ModelList {
    fn from(wire: ModelListWire) -> Self {
        Self {
            provider: wire.provider,
            models: wire.models,
        }
    }
}

impl From<ModelProbeWire> for ModelProbe {
    fn from(wire: ModelProbeWire) -> Self {
        Self {
            provider: wire.provider,
            model: wire.model,
            reply: wire.reply,
        }
    }
}

/// Serialize one typed wire payload into its public `Value` shape.
///
/// These structs only hold strings, booleans and enum tokens, so failure is a
/// programming error; the mapped error deliberately names the payload but never
/// echoes a value.
pub(crate) fn to_value<T: Serialize>(label: &str, wire: &T) -> Result<Value> {
    serde_json::to_value(wire)
        .map_err(|_| IwError::internal(format!("the {label} payload cannot be serialized")))
}
