//! Secret-free provider credential state (presence only, never values).

use super::types::{ApiKeySource, LlmProvider, ProviderAuthStatus, ProviderKind};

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
