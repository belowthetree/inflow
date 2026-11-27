"""Persisted retrieval / model settings.

Settings live in ``app_metadata`` (no schema migration needed) and are
data-only: loading never performs network access and never executes anything.
API keys are **never persisted here**; the settings store only the *name* of an
environment variable that may hold a key.  Actual credentials live in the
separate permission-protected ``secrets.json`` store, never in the main DB.

Version 2 stores a list of :class:`LlmProvider` entries plus the id of the one
active provider.  :attr:`RagSettings.llm` remains a derived, read-only view of
the active provider so existing Agent/answer/CLI code keeps working.  A
version-1 payload (a single ``llm`` object) is migrated on load; the legacy
``llm`` key is still ignored when a v2 ``providers`` list is present.
"""

from __future__ import annotations

import json
import re
import sqlite3
from dataclasses import asdict, dataclass, field
from typing import Any, Mapping, Sequence

from ..domain.errors import ValidationError
from .embeddings import (
    EMBEDDING_PROVIDERS,
    LOCAL_HASHING_DIMENSIONS,
    LOCAL_HASHING_MODEL,
)

__all__ = [
    "DEFAULT_PROVIDER_LABELS",
    "MAX_PROVIDERS",
    "OPENCODE_GO_API_KEY_ENV",
    "OPENCODE_GO_BASE_URL",
    "OPENCODE_GO_MODEL",
    "PROVIDER_ID_PATTERN",
    "PROVIDER_KINDS",
    "RAG_SETTINGS_KEY",
    "EmbeddingSettings",
    "LlmProvider",
    "LlmSettings",
    "RagSettings",
    "load_rag_settings",
    "merge_rag_settings",
    "rag_settings_payload_is_legacy",
    "save_rag_settings",
]

RAG_SETTINGS_KEY = "rag_settings"
_SETTINGS_VERSION = 2
#: Version 1 payloads stored one ``llm`` object; they are migrated on load.
_MIGRATED_VERSIONS = (1,)
_MAX_URL_LENGTH = 2048
_MAX_MODEL_LENGTH = 260
_MAX_ENABLED_MODELS = 64
MAX_PROVIDERS = 32
_MAX_LABEL_LENGTH = 64

#: Provider ids are also used as secret-store key suffixes, so they are
#: restricted to a small, case-sensitive character set.  Use ``fullmatch``.
PROVIDER_ID_PATTERN = re.compile(r"^[a-z][a-z0-9_-]{0,63}$")
#: Kinds a saved provider can have (``none`` is not a provider, it is the
#: absence of any provider).
PROVIDER_KINDS = ("opencode_go", "openai_compatible", "ollama")
_LLM_PROVIDERS = ("none",) + PROVIDER_KINDS
# OpenCode Go is served from the /inference/go gateway; the pay-as-you-go
# gateway (/inference) uses separate credits and returns 402 for Go-only keys.
OPENCODE_GO_BASE_URL = "https://opencode.ai/inference/go/openai/v1"
OPENCODE_GO_API_KEY_ENV = "OPENCODE_API_KEY"
OPENCODE_GO_MODEL = "deepseek-v4.1-flash"
_LLM_TEMPERATURE_RANGE = (0.0, 2.0)
_LLM_MAX_TOKENS_RANGE = (16, 8192)
_MAX_CONTEXT_CHARS = 32_000
_MAX_CANDIDATES = 200
_MAX_RRF_K = 200

_DEFAULT_EMBEDDING_DIMENSIONS = {
    "local_hashing": LOCAL_HASHING_DIMENSIONS,
    "openai_compatible": 1536,
    "ollama": 1024,
}
_DEFAULT_EMBEDDING_MODELS = {
    "local_hashing": LOCAL_HASHING_MODEL,
    "ollama": "bge-m3",
}
_DEFAULT_LLM_BASE_URLS = {
    "opencode_go": OPENCODE_GO_BASE_URL,
    "ollama": "http://127.0.0.1:11434",
}
_DEFAULT_LLM_MODELS = {"opencode_go": OPENCODE_GO_MODEL}
_DEFAULT_LLM_API_KEY_ENVS = {"opencode_go": OPENCODE_GO_API_KEY_ENV}
#: Display names used when a provider is saved without an explicit label.
DEFAULT_PROVIDER_LABELS = {
    "opencode_go": "OpenCode Go",
    "openai_compatible": "OpenAI 兼容",
    "ollama": "Ollama",
}


@dataclass(frozen=True, slots=True)
class EmbeddingSettings:
    """Which embedding provider to use and how to reach it."""

    provider: str = "local_hashing"
    model: str = LOCAL_HASHING_MODEL
    dimensions: int = LOCAL_HASHING_DIMENSIONS
    base_url: str = ""
    api_key_env: str = ""
    timeout_seconds: float = 30.0

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "provider", _choice(self.provider, EMBEDDING_PROVIDERS, "embedding.provider")
        )
        object.__setattr__(
            self, "model", _text(self.model, "embedding.model", _MAX_MODEL_LENGTH)
        )
        dimensions = self.dimensions
        if (
            isinstance(dimensions, bool)
            or not isinstance(dimensions, int)
            or not 16 <= dimensions <= 8192
        ):
            raise ValidationError(
                "embedding.dimensions must be an integer between 16 and 8192",
                field="embedding.dimensions",
            )
        object.__setattr__(self, "dimensions", dimensions)
        object.__setattr__(
            self, "base_url", _url(self.base_url, "embedding.base_url")
        )
        object.__setattr__(
            self,
            "api_key_env",
            _env_name(self.api_key_env, "embedding.api_key_env"),
        )
        object.__setattr__(
            self,
            "timeout_seconds",
            _number(
                self.timeout_seconds,
                "embedding.timeout_seconds",
                minimum=1.0,
                maximum=300.0,
            ),
        )
        if self.provider == "local_hashing":
            # The local hashing provider's model identity is an internal build
            # version; storing an arbitrary user-supplied name would make the
            # persisted settings disagree with the effective vector generation.
            object.__setattr__(self, "model", LOCAL_HASHING_MODEL)
            if self.base_url:
                raise ValidationError(
                    "embedding.base_url is not used by the local hashing provider",
                    field="embedding.base_url",
                )
        elif self.provider == "openai_compatible":
            if not self.base_url:
                raise ValidationError(
                    "embedding.base_url is required for the openai_compatible provider",
                    field="embedding.base_url",
                )
            if not self.model:
                raise ValidationError(
                    "embedding.model is required for the openai_compatible provider",
                    field="embedding.model",
                )
        elif self.provider == "ollama":
            if not self.model:
                raise ValidationError(
                    "embedding.model is required for the ollama provider",
                    field="embedding.model",
                )

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "EmbeddingSettings":
        return cls(**_strict_mapping(value, cls, "embedding"))


@dataclass(frozen=True, slots=True)
class LlmSettings:
    """Optional chat model used for generated answers and agent tool calls.

    This is the *effective* configuration of one provider.  It is derived from
    the active :class:`LlmProvider` and never persisted directly in version 2;
    it is kept as the small value object the Agent/answer/CLI code consumes.
    """

    provider: str = "none"
    model: str = ""
    enabled_models: tuple[str, ...] = ()
    base_url: str = ""
    api_key_env: str = ""
    temperature: float = 0.0
    max_tokens: int = 1024
    timeout_seconds: float = 60.0

    def __post_init__(self) -> None:
        object.__setattr__(
            self, "provider", _choice(self.provider, _LLM_PROVIDERS, "llm.provider")
        )
        object.__setattr__(
            self, "model", _text(self.model, "llm.model", _MAX_MODEL_LENGTH)
        )
        object.__setattr__(
            self,
            "enabled_models",
            _model_names(self.enabled_models, "llm.enabled_models"),
        )
        object.__setattr__(self, "base_url", _url(self.base_url, "llm.base_url"))
        object.__setattr__(
            self, "api_key_env", _env_name(self.api_key_env, "llm.api_key_env")
        )
        object.__setattr__(
            self,
            "temperature",
            _number(
                self.temperature,
                "llm.temperature",
                minimum=_LLM_TEMPERATURE_RANGE[0],
                maximum=_LLM_TEMPERATURE_RANGE[1],
            ),
        )
        object.__setattr__(
            self,
            "max_tokens",
            _int_in_range(
                self.max_tokens, "llm.max_tokens", *_LLM_MAX_TOKENS_RANGE
            ),
        )
        object.__setattr__(
            self,
            "timeout_seconds",
            _number(
                self.timeout_seconds,
                "llm.timeout_seconds",
                minimum=1.0,
                maximum=300.0,
            ),
        )
        if self.provider == "none":
            if self.model or self.base_url or self.api_key_env:
                raise ValidationError(
                    "llm provider is none but model/base_url are set",
                    field="llm.provider",
                )
        elif self.provider == "opencode_go":
            object.__setattr__(
                self, "base_url", self.base_url or OPENCODE_GO_BASE_URL
            )
            object.__setattr__(self, "model", self.model or OPENCODE_GO_MODEL)
            object.__setattr__(
                self, "api_key_env", self.api_key_env or OPENCODE_GO_API_KEY_ENV
            )
        elif self.provider == "openai_compatible":
            if not self.base_url:
                raise ValidationError(
                    "llm.base_url is required for the openai_compatible provider",
                    field="llm.base_url",
                )
            if not self.model:
                raise ValidationError(
                    "llm.model is required for the openai_compatible provider",
                    field="llm.model",
                )
        elif self.provider == "ollama":
            object.__setattr__(
                self,
                "base_url",
                self.base_url or _DEFAULT_LLM_BASE_URLS["ollama"],
            )
            if not self.model:
                raise ValidationError(
                    "llm.model is required for the ollama provider",
                    field="llm.model",
                )
        if self.enabled_models:
            if self.provider == "none":
                raise ValidationError(
                    "llm provider is none but enabled_models are set",
                    field="llm.enabled_models",
                )
            if self.model and self.model not in self.enabled_models:
                # Keeping the active model outside the enabled pool would make
                # the persisted settings disagree with the settings UI.
                raise ValidationError(
                    "llm.model must be one of llm.enabled_models",
                    field="llm.model",
                    details={"model": self.model},
                )

    def to_dict(self) -> dict[str, Any]:
        data = asdict(self)
        # JSON has no tuples; keep the persisted payload round-trippable.
        data["enabled_models"] = list(self.enabled_models)
        return data

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "LlmSettings":
        return cls(**_strict_mapping(value, cls, "llm"))


@dataclass(frozen=True, slots=True)
class LlmProvider:
    """One saved chat-model provider (all fields are non-secret).

    ``id`` is generated by the UI (or, for a v1 migration, is the provider
    kind) and is stable for the lifetime of the provider: the per-provider API
    key is stored under ``llm_api_key:<id>``.  ``kind`` selects the transport
    and the preset defaults.  ``label`` is the user-visible display name.
    """

    id: str
    kind: str
    model: str = ""
    label: str = ""
    enabled_models: tuple[str, ...] = ()
    base_url: str = ""
    api_key_env: str = ""
    temperature: float = 0.0
    max_tokens: int = 1024
    timeout_seconds: float = 60.0

    def __post_init__(self) -> None:
        object.__setattr__(self, "id", _provider_id(self.id))
        object.__setattr__(
            self, "kind", _choice(self.kind, PROVIDER_KINDS, "provider.kind")
        )
        object.__setattr__(
            self,
            "label",
            _text(self.label, "provider.label", _MAX_LABEL_LENGTH)
            or DEFAULT_PROVIDER_LABELS[self.kind],
        )
        model = _text(self.model, "provider.model", _MAX_MODEL_LENGTH)
        base_url = _url(self.base_url, "provider.base_url")
        api_key_env = _env_name(self.api_key_env, "provider.api_key_env")
        if self.kind == "opencode_go":
            # Selecting the built-in preset fills its endpoint/model/env names
            # unless the caller explicitly edited that field.
            model = model or OPENCODE_GO_MODEL
            base_url = base_url or OPENCODE_GO_BASE_URL
            api_key_env = api_key_env or OPENCODE_GO_API_KEY_ENV
        elif self.kind == "ollama":
            base_url = base_url or _DEFAULT_LLM_BASE_URLS["ollama"]
        elif not base_url:
            raise ValidationError(
                "provider.base_url is required for the openai_compatible provider",
                field="provider.base_url",
            )
        if not model:
            raise ValidationError(
                "provider.model is required", field="provider.model"
            )
        object.__setattr__(self, "model", model)
        object.__setattr__(self, "base_url", base_url)
        object.__setattr__(self, "api_key_env", api_key_env)
        object.__setattr__(
            self,
            "enabled_models",
            _model_names(self.enabled_models, "provider.enabled_models"),
        )
        if self.enabled_models and self.model not in self.enabled_models:
            raise ValidationError(
                "provider.model must be one of provider.enabled_models",
                field="provider.model",
                details={"model": self.model},
            )
        object.__setattr__(
            self,
            "temperature",
            _number(
                self.temperature,
                "provider.temperature",
                minimum=_LLM_TEMPERATURE_RANGE[0],
                maximum=_LLM_TEMPERATURE_RANGE[1],
            ),
        )
        object.__setattr__(
            self,
            "max_tokens",
            _int_in_range(
                self.max_tokens, "provider.max_tokens", *_LLM_MAX_TOKENS_RANGE
            ),
        )
        object.__setattr__(
            self,
            "timeout_seconds",
            _number(
                self.timeout_seconds,
                "provider.timeout_seconds",
                minimum=1.0,
                maximum=300.0,
            ),
        )

    def to_llm_settings(self) -> LlmSettings:
        """Return the effective chat configuration this provider describes."""

        return LlmSettings(
            provider=self.kind,
            model=self.model,
            enabled_models=self.enabled_models,
            base_url=self.base_url,
            api_key_env=self.api_key_env,
            temperature=self.temperature,
            max_tokens=self.max_tokens,
            timeout_seconds=self.timeout_seconds,
        )

    def to_dict(self) -> dict[str, Any]:
        # Explicit key order matches the frozen cross-layer DTO example.
        return {
            "id": self.id,
            "label": self.label,
            "kind": self.kind,
            "model": self.model,
            "enabled_models": list(self.enabled_models),
            "base_url": self.base_url,
            "api_key_env": self.api_key_env,
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "timeout_seconds": self.timeout_seconds,
        }

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "LlmProvider":
        return cls(**_strict_mapping(value, cls, "provider"))


@dataclass(frozen=True, slots=True)
class RagSettings:
    """Retrieval budgets, fusion knobs, and the saved model providers."""

    embedding: EmbeddingSettings = field(default_factory=EmbeddingSettings)
    providers: tuple[LlmProvider, ...] = ()
    active_provider: str = ""
    fts_candidate_limit: int = 60
    vector_candidate_limit: int = 60
    context_max_chars: int = 6000
    rrf_k: int = 60
    max_context_chunks_per_item: int = 2

    def __post_init__(self) -> None:
        if not isinstance(self.embedding, EmbeddingSettings):
            raise ValidationError(
                "embedding settings are invalid", field="embedding"
            )
        object.__setattr__(self, "providers", _provider_list(self.providers))
        active = self.active_provider
        if not isinstance(active, str):
            raise ValidationError(
                "active_provider must be text", field="active_provider"
            )
        if self.providers:
            if not active:
                raise ValidationError(
                    "active_provider is required when providers are configured",
                    field="active_provider",
                )
            if active not in {provider.id for provider in self.providers}:
                # "Some providers but none active" is not a state the UI or the
                # Agent can interpret, so it is rejected instead of repaired.
                raise ValidationError(
                    "active_provider must reference a configured provider",
                    field="active_provider",
                    details={"active_provider": active},
                )
        elif active:
            raise ValidationError(
                "active_provider requires at least one provider",
                field="active_provider",
            )
        object.__setattr__(
            self,
            "fts_candidate_limit",
            _int_range(
                self.fts_candidate_limit,
                "fts_candidate_limit",
                1,
                _MAX_CANDIDATES,
            ),
        )
        object.__setattr__(
            self,
            "vector_candidate_limit",
            _int_range(
                self.vector_candidate_limit,
                "vector_candidate_limit",
                1,
                _MAX_CANDIDATES,
            ),
        )
        object.__setattr__(
            self,
            "context_max_chars",
            _int_range(
                self.context_max_chars,
                "context_max_chars",
                256,
                _MAX_CONTEXT_CHARS,
            ),
        )
        object.__setattr__(
            self, "rrf_k", _int_range(self.rrf_k, "rrf_k", 1, _MAX_RRF_K)
        )
        object.__setattr__(
            self,
            "max_context_chunks_per_item",
            _int_range(
                self.max_context_chunks_per_item,
                "max_context_chunks_per_item",
                1,
                20,
            ),
        )

    # ------------------------------------------------------------------
    # Derived views
    # ------------------------------------------------------------------
    @property
    def llm(self) -> LlmSettings:
        """The active provider as effective settings (``none`` when offline)."""

        provider = self.active_llm_provider
        if provider is None:
            return LlmSettings()
        return provider.to_llm_settings()

    @property
    def active_llm_provider(self) -> LlmProvider | None:
        """Return the active provider, or ``None`` in offline mode."""

        return self.provider_by_id(self.active_provider)

    def provider_by_id(self, provider_id: str) -> LlmProvider | None:
        """Return the saved provider with ``provider_id``, if any."""

        if not isinstance(provider_id, str) or not provider_id:
            return None
        for provider in self.providers:
            if provider.id == provider_id:
                return provider
        return None

    def to_dict(self) -> dict[str, Any]:
        return {
            "embedding": self.embedding.to_dict(),
            "providers": [provider.to_dict() for provider in self.providers],
            "active_provider": self.active_provider,
            # Derived mirror for legacy readers and ``rag settings`` output.
            "llm": self.llm.to_dict(),
            "fts_candidate_limit": self.fts_candidate_limit,
            "vector_candidate_limit": self.vector_candidate_limit,
            "context_max_chars": self.context_max_chars,
            "rrf_k": self.rrf_k,
            "max_context_chunks_per_item": self.max_context_chunks_per_item,
        }

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "RagSettings":
        """Strictly decode a full persisted payload.

        ``llm`` is accepted only as a version-1 migration source: when a
        ``providers`` list is present this key is ignored (it is a derived
        mirror written by :meth:`to_dict`, never read back).
        """

        if not isinstance(value, Mapping):
            raise ValidationError("rag settings must be an object", field="settings")
        allowed = set(cls.__dataclass_fields__) | {"version", "llm"}
        unknown = set(value) - allowed
        if unknown:
            raise ValidationError(
                "unknown rag setting",
                field="settings",
                details={"unknown": sorted(unknown)},
            )
        kwargs = dict(value)
        kwargs.pop("version", None)
        providers_given = "providers" in kwargs
        llm_given = "llm" in kwargs
        kwargs.pop("llm", None)
        if isinstance(kwargs.get("embedding"), Mapping):
            kwargs["embedding"] = EmbeddingSettings.from_dict(kwargs["embedding"])
        if providers_given:
            kwargs["providers"] = _decode_providers(kwargs["providers"])
        elif llm_given:
            llm_value = value["llm"]
            if not isinstance(llm_value, Mapping):
                raise ValidationError("llm settings must be an object", field="llm")
            migrated = _provider_from_llm(LlmSettings.from_dict(llm_value))
            kwargs["providers"] = () if migrated is None else (migrated,)
            kwargs["active_provider"] = migrated.id if migrated is not None else ""
        return cls(**kwargs)


def load_rag_settings(conn: sqlite3.Connection) -> RagSettings:
    """Load settings; missing or corrupt values fall back to safe defaults."""

    row = conn.execute(
        "SELECT value FROM app_metadata WHERE key = ?", (RAG_SETTINGS_KEY,)
    ).fetchone()
    if row is None:
        return RagSettings()
    try:
        decoded = json.loads(str(row["value"]))
        if not isinstance(decoded, dict):
            return RagSettings()
        version = decoded.pop("version", _SETTINGS_VERSION)
        if isinstance(version, bool) or not isinstance(version, int):
            return RagSettings()
        if version != _SETTINGS_VERSION and version not in _MIGRATED_VERSIONS:
            return RagSettings()
        # v1 payloads only carry ``llm``; ``from_dict`` migrates it into one
        # provider (id = kind) and ignores ``llm`` when ``providers`` exists.
        return RagSettings.from_dict(decoded)
    except (json.JSONDecodeError, ValidationError, TypeError, ValueError):
        return RagSettings()


def rag_settings_payload_is_legacy(conn: sqlite3.Connection) -> bool:
    """Return whether the stored payload predates the provider list.

    A legacy payload has a single ``llm`` object and no ``providers`` key, so
    :func:`load_rag_settings` migrated it into one provider.  Only those migrated
    providers may inherit the legacy single-provider credential; a provider
    added later must never pick up a credential it was not given.
    """

    row = conn.execute(
        "SELECT value FROM app_metadata WHERE key = ?", (RAG_SETTINGS_KEY,)
    ).fetchone()
    if row is None:
        return False
    try:
        decoded = json.loads(str(row["value"]))
    except (json.JSONDecodeError, TypeError, ValueError):
        return False
    return (
        isinstance(decoded, dict)
        and "providers" not in decoded
        and "llm" in decoded
    )


def save_rag_settings(conn: sqlite3.Connection, settings: RagSettings) -> None:
    if not isinstance(settings, RagSettings):
        raise TypeError("settings must be RagSettings")
    payload = settings.to_dict()
    payload["version"] = _SETTINGS_VERSION
    encoded = json.dumps(
        payload, ensure_ascii=False, sort_keys=True, separators=(",", ":")
    )
    conn.execute(
        "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
        "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        (RAG_SETTINGS_KEY, encoded),
    )


def merge_rag_settings(
    current: RagSettings, patch: Mapping[str, Any]
) -> RagSettings:
    """Validate and merge a partial settings update.

    ``llm`` patches keep working for the CLI and older callers: they modify the
    *active* provider (creating one with ``id = kind`` when none is active, and
    removing the active provider when the patch selects ``none``).  Unknown
    keys (notably ``api_key``) are rejected instead of being ignored so a
    caller can never believe a secret was stored when it was not.
    """

    if not isinstance(patch, Mapping):
        raise ValidationError(
            "settings patch must be an object", field="settings"
        )
    allowed = {"embedding", "llm", "fts_candidate_limit", "vector_candidate_limit",
               "context_max_chars", "rrf_k", "max_context_chunks_per_item"}
    unknown = set(patch) - allowed
    if unknown:
        raise ValidationError(
            "unknown rag setting",
            field="settings",
            details={"unknown": sorted(str(key) for key in unknown)},
        )
    if "embedding" in patch:
        patch_embedding = patch["embedding"]
        if not isinstance(patch_embedding, Mapping):
            raise ValidationError(
                "embedding settings must be an object", field="embedding"
            )
        embedding_allowed = set(EmbeddingSettings.__dataclass_fields__)
        unknown_embedding = set(patch_embedding) - embedding_allowed
        if unknown_embedding:
            raise ValidationError(
                "unknown embedding setting",
                field="embedding",
                details={"unknown": sorted(str(key) for key in unknown_embedding)},
            )
    if "llm" in patch:
        patch_llm = patch["llm"]
        if not isinstance(patch_llm, Mapping):
            raise ValidationError("llm settings must be an object", field="llm")
        llm_allowed = set(LlmSettings.__dataclass_fields__)
        unknown_llm = set(patch_llm) - llm_allowed
        if unknown_llm:
            raise ValidationError(
                "unknown llm setting",
                field="llm",
                details={"unknown": sorted(str(key) for key in unknown_llm)},
            )

    merged_embedding = current.embedding
    if "embedding" in patch:
        merged_embedding = _merge_embedding(current.embedding, patch["embedding"])
    merged_providers = current.providers
    merged_active = current.active_provider
    if "llm" in patch:
        merged_providers, merged_active = _merge_llm_patch(
            current, patch["llm"]
        )

    top_level = {
        key: patch[key]
        for key in (
            "fts_candidate_limit",
            "vector_candidate_limit",
            "context_max_chars",
            "rrf_k",
            "max_context_chunks_per_item",
        )
        if key in patch
    }
    return RagSettings(
        embedding=merged_embedding,
        providers=merged_providers,
        active_provider=merged_active,
        **top_level,
    )


def _merge_llm_patch(
    current: RagSettings, patch: Mapping[str, Any]
) -> tuple[tuple[LlmProvider, ...], str]:
    """Map a legacy ``llm`` patch onto the active provider.

    The provider ``id`` never changes here: it names the credential store slot,
    so re-pointing the same provider at another kind keeps its saved key.
    """

    merged_llm = _merge_llm(current.llm, patch)
    active = current.active_llm_provider
    if merged_llm.provider == "none":
        # The equivalent of "no LLM" in v2 is having no active provider.
        remaining = tuple(
            provider
            for provider in current.providers
            if active is None or provider.id != active.id
        )
        return remaining, remaining[0].id if remaining else ""
    label = ""
    if active is not None:
        label = active.label
        if label == DEFAULT_PROVIDER_LABELS[active.kind] and (
            active.kind != merged_llm.provider
        ):
            # Still the auto-generated label: follow the new kind instead of
            # showing an unrelated preset name in the provider card.
            label = DEFAULT_PROVIDER_LABELS[merged_llm.provider]
    updated = LlmProvider(
        id=active.id if active is not None else merged_llm.provider,
        kind=merged_llm.provider,
        model=merged_llm.model,
        label=label,
        enabled_models=merged_llm.enabled_models,
        base_url=merged_llm.base_url,
        api_key_env=merged_llm.api_key_env,
        temperature=merged_llm.temperature,
        max_tokens=merged_llm.max_tokens,
        timeout_seconds=merged_llm.timeout_seconds,
    )
    if active is None:
        return current.providers + (updated,), updated.id
    return (
        tuple(
            updated if provider.id == updated.id else provider
            for provider in current.providers
        ),
        updated.id,
    )


def _merge_embedding(
    current: EmbeddingSettings, patch: Mapping[str, Any]
) -> EmbeddingSettings:
    data = current.to_dict()
    provider_changed = (
        "provider" in patch and patch["provider"] != current.provider
    )
    data.update(dict(patch))
    if provider_changed:
        provider = str(patch["provider"]).strip().lower()
        if "model" not in patch:
            data["model"] = _DEFAULT_EMBEDDING_MODELS.get(provider, "")
        if "dimensions" not in patch:
            data["dimensions"] = _DEFAULT_EMBEDDING_DIMENSIONS.get(provider, 384)
        if provider == "local_hashing" and "base_url" not in patch:
            data["base_url"] = ""
    return EmbeddingSettings(**data)


def _merge_llm(current: LlmSettings, patch: Mapping[str, Any]) -> LlmSettings:
    data = current.to_dict()
    provider_changed = "provider" in patch and patch["provider"] != current.provider
    data.update(dict(patch))
    if provider_changed:
        provider = str(patch["provider"]).strip().lower()
        if provider == "none":
            data.update(
                {
                    "model": "",
                    "base_url": "",
                    "api_key_env": "",
                }
            )
        elif provider == "opencode_go":
            # Selecting the built-in preset replaces values inherited from a
            # previously selected provider unless the caller explicitly edits
            # that field in the same patch.
            if "model" not in patch:
                data["model"] = _DEFAULT_LLM_MODELS[provider]
            if "base_url" not in patch:
                data["base_url"] = _DEFAULT_LLM_BASE_URLS[provider]
            if "api_key_env" not in patch:
                data["api_key_env"] = _DEFAULT_LLM_API_KEY_ENVS[provider]
        elif provider == "ollama" and not data.get("base_url"):
            data["base_url"] = _DEFAULT_LLM_BASE_URLS["ollama"]
        if "enabled_models" not in patch:
            # A model list belongs to the provider it was fetched from.
            data["enabled_models"] = ()
    return LlmSettings(**data)


def _provider_from_llm(llm: LlmSettings) -> LlmProvider | None:
    """Migrate one v1 ``LlmSettings`` into a saved provider (id = kind)."""

    if llm.provider == "none":
        return None
    return LlmProvider(
        id=llm.provider,
        kind=llm.provider,
        model=llm.model,
        enabled_models=llm.enabled_models,
        base_url=llm.base_url,
        api_key_env=llm.api_key_env,
        temperature=llm.temperature,
        max_tokens=llm.max_tokens,
        timeout_seconds=llm.timeout_seconds,
    )


def _decode_providers(value: Any) -> tuple[LlmProvider, ...]:
    if value is None:
        return ()
    if isinstance(value, (str, bytes)) or not isinstance(value, (list, tuple)):
        raise ValidationError(
            "providers must be a list of providers", field="providers"
        )
    return tuple(LlmProvider.from_dict(item) for item in value)


def _provider_list(value: Any) -> tuple[LlmProvider, ...]:
    """Normalise the provider list: typed, unique, bounded."""

    if value is None:
        return ()
    if isinstance(value, (str, bytes)) or not isinstance(value, (list, tuple)):
        raise ValidationError(
            "providers must be a list of providers", field="providers"
        )
    providers: list[LlmProvider] = []
    seen: set[str] = set()
    for item in value:
        if not isinstance(item, LlmProvider):
            raise ValidationError(
                "providers must contain LlmProvider values", field="providers"
            )
        if item.id in seen:
            raise ValidationError(
                "provider ids must be unique",
                field="providers",
                details={"duplicate": item.id},
            )
        seen.add(item.id)
        providers.append(item)
    if len(providers) > MAX_PROVIDERS:
        raise ValidationError(
            f"at most {MAX_PROVIDERS} providers can be saved", field="providers"
        )
    return tuple(providers)


# ----------------------------------------------------------------------
# Validation helpers
# ----------------------------------------------------------------------
def _strict_mapping(
    value: Mapping[str, Any], cls: type, field_name: str
) -> dict[str, Any]:
    if not isinstance(value, Mapping):
        raise ValidationError(
            f"{field_name} settings must be an object", field=field_name
        )
    allowed = set(cls.__dataclass_fields__)
    unknown = set(value) - allowed
    if unknown:
        raise ValidationError(
            f"unknown {field_name} setting",
            field=field_name,
            details={"unknown": sorted(str(key) for key in unknown)},
        )
    return dict(value)


def _choice(value: str, allowed: Sequence[str], field: str) -> str:
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip().lower()
    if cleaned not in allowed:
        raise ValidationError(
            f"{field} must be one of: {', '.join(allowed)}",
            field=field,
            details={"allowed": list(allowed)},
        )
    return cleaned


def _provider_id(value: Any) -> str:
    if not isinstance(value, str) or not value:
        raise ValidationError("provider.id is required", field="provider.id")
    if not PROVIDER_ID_PATTERN.fullmatch(value):
        # The rejected value is not echoed: ids come from untrusted frames.
        raise ValidationError(
            "provider.id must match ^[a-z][a-z0-9_-]{0,63}$",
            field="provider.id",
        )
    return value


def _text(value: str, field: str, maximum: int) -> str:
    if value is None:
        return ""
    if not isinstance(value, str):
        raise ValidationError(f"{field} must be text", field=field)
    cleaned = value.strip()
    if len(cleaned) > maximum:
        raise ValidationError(
            f"{field} must be at most {maximum} characters", field=field
        )
    if "\x00" in cleaned:
        raise ValidationError(f"{field} contains a NUL byte", field=field)
    return cleaned


def _model_names(value: Any, field: str) -> tuple[str, ...]:
    """Normalise the enabled-model pool: ordered, unique, bounded."""

    if value is None:
        return ()
    if isinstance(value, (str, bytes)) or not isinstance(value, (list, tuple)):
        raise ValidationError(
            f"{field} must be a list of model names", field=field
        )
    names: list[str] = []
    for item in value:
        name = _text(item, field, _MAX_MODEL_LENGTH)
        if name and name not in names:
            names.append(name)
    if len(names) > _MAX_ENABLED_MODELS:
        raise ValidationError(
            f"{field} must contain at most {_MAX_ENABLED_MODELS} entries",
            field=field,
        )
    return tuple(names)


def _url(value: str, field: str) -> str:
    cleaned = _text(value, field, _MAX_URL_LENGTH).rstrip("/")
    if cleaned and not cleaned.lower().startswith(("http://", "https://")):
        raise ValidationError(
            f"{field} must start with http:// or https://", field=field
        )
    return cleaned


def _env_name(value: str, field: str) -> str:
    cleaned = _text(value, field, 128)
    if cleaned and not all(
        char.isalnum() or char == "_" for char in cleaned
    ):
        raise ValidationError(
            f"{field} must be an environment variable name", field=field
        )
    if cleaned and cleaned[0].isdigit():
        raise ValidationError(
            f"{field} must be an environment variable name", field=field
        )
    return cleaned


def _number(
    value: Any, field: str, *, minimum: float, maximum: float
) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValidationError(f"{field} must be a number", field=field)
    converted = float(value)
    if not minimum <= converted <= maximum:
        raise ValidationError(
            f"{field} must be between {minimum} and {maximum}", field=field
        )
    return converted


def _int_range(value: Any, field: str, minimum: int, maximum: int) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValidationError(f"{field} must be an integer", field=field)
    if not minimum <= value <= maximum:
        raise ValidationError(
            f"{field} must be between {minimum} and {maximum}", field=field
        )
    return value


def _int_in_range(value: Any, field: str, minimum: int, maximum: int) -> int:
    if (
        isinstance(value, bool)
        or not isinstance(value, int)
        or not minimum <= value <= maximum
    ):
        raise ValidationError(
            f"{field} must be an integer between {minimum} and {maximum}",
            field=field,
        )
    return value
