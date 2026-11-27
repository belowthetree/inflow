"""Persisted retrieval / model settings.

Settings live in ``app_metadata`` (no schema migration needed) and are
data-only: loading never performs network access and never executes anything.
API keys are **never persisted here**; the settings store only the *name* of an
environment variable that may hold a key.  Actual credentials live in the
separate permission-protected ``secrets.json`` store, never in the main DB.
"""

from __future__ import annotations

import json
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
    "OPENCODE_GO_API_KEY_ENV",
    "OPENCODE_GO_BASE_URL",
    "OPENCODE_GO_MODEL",
    "RAG_SETTINGS_KEY",
    "EmbeddingSettings",
    "LlmSettings",
    "RagSettings",
    "load_rag_settings",
    "merge_rag_settings",
    "save_rag_settings",
]

RAG_SETTINGS_KEY = "rag_settings"
_SETTINGS_VERSION = 1
_MAX_URL_LENGTH = 2048
_MAX_MODEL_LENGTH = 260
_MAX_ENABLED_MODELS = 64

_LLM_PROVIDERS = ("none", "opencode_go", "openai_compatible", "ollama")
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
    """Optional chat model used for generated answers and agent tool calls."""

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
        max_tokens = self.max_tokens
        if (
            isinstance(max_tokens, bool)
            or not isinstance(max_tokens, int)
            or not _LLM_MAX_TOKENS_RANGE[0] <= max_tokens <= _LLM_MAX_TOKENS_RANGE[1]
        ):
            raise ValidationError(
                "llm.max_tokens must be an integer between "
                f"{_LLM_MAX_TOKENS_RANGE[0]} and {_LLM_MAX_TOKENS_RANGE[1]}",
                field="llm.max_tokens",
            )
        object.__setattr__(self, "max_tokens", max_tokens)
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
class RagSettings:
    """Retrieval budgets, fusion knobs and the two optional model providers."""

    embedding: EmbeddingSettings = field(default_factory=EmbeddingSettings)
    llm: LlmSettings = field(default_factory=LlmSettings)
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
        if not isinstance(self.llm, LlmSettings):
            raise ValidationError("llm settings are invalid", field="llm")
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

    def to_dict(self) -> dict[str, Any]:
        return {
            "embedding": self.embedding.to_dict(),
            "llm": self.llm.to_dict(),
            "fts_candidate_limit": self.fts_candidate_limit,
            "vector_candidate_limit": self.vector_candidate_limit,
            "context_max_chars": self.context_max_chars,
            "rrf_k": self.rrf_k,
            "max_context_chunks_per_item": self.max_context_chunks_per_item,
        }

    @classmethod
    def from_dict(cls, value: Mapping[str, Any]) -> "RagSettings":
        """Strictly decode a full persisted payload."""

        if not isinstance(value, Mapping):
            raise ValidationError("rag settings must be an object", field="settings")
        allowed = set(cls.__dataclass_fields__)
        unknown = set(value) - allowed
        if unknown:
            raise ValidationError(
                "unknown rag setting",
                field="settings",
                details={"unknown": sorted(unknown)},
            )
        kwargs = dict(value)
        if isinstance(kwargs.get("embedding"), Mapping):
            kwargs["embedding"] = EmbeddingSettings.from_dict(kwargs["embedding"])
        if isinstance(kwargs.get("llm"), Mapping):
            kwargs["llm"] = LlmSettings.from_dict(kwargs["llm"])
        kwargs.pop("version", None)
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
        if version != _SETTINGS_VERSION:
            return RagSettings()
        return RagSettings.from_dict(decoded)
    except (json.JSONDecodeError, ValidationError, TypeError, ValueError):
        return RagSettings()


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

    Unknown keys (notably ``api_key``) are rejected instead of being ignored so
    a caller can never believe a secret was stored when it was not.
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
    merged_llm = current.llm
    if "llm" in patch:
        merged_llm = _merge_llm(current.llm, patch["llm"])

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
        embedding=merged_embedding, llm=merged_llm, **top_level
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
