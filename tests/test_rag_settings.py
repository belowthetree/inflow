"""Tests for RAG settings validation, migration, merging, and persistence."""

from __future__ import annotations

import json

import pytest

from infoworld.domain.errors import ValidationError
from infoworld.rag.settings import (
    DEFAULT_PROVIDER_LABELS,
    MAX_PROVIDERS,
    RAG_SETTINGS_KEY,
    EmbeddingSettings,
    LlmProvider,
    LlmSettings,
    RagSettings,
    load_rag_settings,
    merge_rag_settings,
    rag_settings_payload_is_legacy,
    save_rag_settings,
)
from infoworld.storage import Database


# ----------------------------------------------------------------------
# Helpers
# ----------------------------------------------------------------------
def _go_provider(**overrides) -> LlmProvider:
    data = {"id": "go", "kind": "opencode_go"}
    data.update(overrides)
    return LlmProvider(**data)


def _with_active(*providers: LlmProvider) -> RagSettings:
    return RagSettings(providers=tuple(providers), active_provider=providers[0].id)


def _insert_payload(db: Database, payload: str) -> None:
    with db.transaction() as conn:
        conn.execute(
            "INSERT INTO app_metadata(key, value) VALUES (?, ?) "
            "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            (RAG_SETTINGS_KEY, payload),
        )


# ----------------------------------------------------------------------
# Defaults and decoding
# ----------------------------------------------------------------------
def test_defaults_use_local_hashing_and_no_providers() -> None:
    settings = RagSettings()

    assert settings.embedding.provider == "local_hashing"
    assert settings.embedding.model == "hashing-v2"
    assert settings.embedding.dimensions == 384
    assert settings.embedding.base_url == ""
    assert settings.embedding.api_key_env == ""
    assert settings.embedding.timeout_seconds == 30.0

    # Offline mode: no saved provider and no derived LLM configuration.
    assert settings.providers == ()
    assert settings.active_provider == ""
    assert settings.active_llm_provider is None
    assert settings.llm.provider == "none"
    assert settings.llm.model == ""
    assert settings.llm.enabled_models == ()
    assert settings.llm.base_url == ""
    assert settings.llm.api_key_env == ""
    assert settings.llm.temperature == 0.0
    assert settings.llm.max_tokens == 1024

    assert settings.fts_candidate_limit == 60
    assert settings.vector_candidate_limit == 60
    assert settings.context_max_chars == 6000
    assert settings.rrf_k == 60
    assert settings.max_context_chunks_per_item == 2


def test_to_dict_is_json_serialisable_and_round_trips() -> None:
    payload = RagSettings().to_dict()

    # The payload must survive a JSON round trip for app_metadata storage.
    encoded = json.dumps(payload)
    assert json.loads(encoded) == payload
    assert RagSettings.from_dict(payload) == RagSettings()
    # v2 always writes the provider list and the derived legacy mirror.
    assert payload["providers"] == []
    assert payload["active_provider"] == ""
    assert payload["llm"]["provider"] == "none"


def test_provider_payload_round_trips_through_json() -> None:
    settings = _with_active(
        _go_provider(
            model="glm-5.1",
            label="Go 预设",
            enabled_models=["glm-5.1", "glm-4.6"],
            temperature=0.4,
            max_tokens=512,
            timeout_seconds=15.0,
        )
    )
    payload = json.loads(json.dumps(settings.to_dict()))

    assert RagSettings.from_dict(payload) == settings
    entry = payload["providers"][0]
    assert entry["id"] == "go"
    assert entry["enabled_models"] == ["glm-5.1", "glm-4.6"]
    assert entry["label"] == "Go 预设"
    assert entry["base_url"] == "https://opencode.ai/inference/go/openai/v1"
    assert entry["api_key_env"] == "OPENCODE_API_KEY"
    # The derived mirror mirrors the active provider, never a stored secret.
    assert payload["llm"] == settings.llm.to_dict()
    assert "api_key" not in payload


def test_embedding_settings_from_dict_is_strict() -> None:
    with pytest.raises(ValidationError) as caught:
        EmbeddingSettings.from_dict({"api_key": "sk-secret"})
    assert caught.value.field == "embedding"
    assert caught.value.details["unknown"] == ["api_key"]

    with pytest.raises(ValidationError):
        EmbeddingSettings.from_dict({"bogus": 1, "dimensions": 128})
    with pytest.raises(ValidationError):
        EmbeddingSettings.from_dict("not-an-object")  # type: ignore[arg-type]


def test_rag_settings_from_dict_rejects_unknown_and_secret_keys() -> None:
    with pytest.raises(ValidationError) as caught:
        RagSettings.from_dict({"unknown_field": 1})
    assert caught.value.field == "settings"
    assert caught.value.details["unknown"] == ["unknown_field"]

    # API keys are never accepted through settings: only env var names.
    with pytest.raises(ValidationError) as caught:
        RagSettings.from_dict({"embedding": {"api_key": "sk-secret"}})
    assert caught.value.field == "embedding"
    assert caught.value.details["unknown"] == ["api_key"]

    with pytest.raises(ValidationError) as caught:
        RagSettings.from_dict({"llm": {"api_key": "sk-secret"}})
    assert caught.value.field == "llm"
    assert caught.value.details["unknown"] == ["api_key"]

    # The provider list is strict as well: a client may never smuggle a
    # credential (or any derived read-only field) back through a save.
    for unknown_key in ("api_key", "api_key_configured", "api_key_source"):
        with pytest.raises(ValidationError) as caught:
            RagSettings.from_dict(
                {
                    "providers": [
                        {"id": "go", "kind": "opencode_go", unknown_key: "x"}
                    ],
                    "active_provider": "go",
                }
            )
        assert caught.value.field == "provider"
        assert caught.value.details["unknown"] == [unknown_key]

    with pytest.raises(ValidationError):
        RagSettings.from_dict("not-an-object")  # type: ignore[arg-type]
    with pytest.raises(ValidationError):
        RagSettings.from_dict({"providers": {"id": "go"}})
    with pytest.raises(ValidationError):
        RagSettings.from_dict({"providers": [1]})


# ----------------------------------------------------------------------
# EmbeddingSettings validation
# ----------------------------------------------------------------------
@pytest.mark.parametrize(
    ("kwargs", "field"),
    [
        ({"provider": "magic"}, "embedding.provider"),
        ({"provider": ""}, "embedding.provider"),
        ({"dimensions": 0}, "embedding.dimensions"),
        ({"dimensions": 15}, "embedding.dimensions"),
        ({"dimensions": 8193}, "embedding.dimensions"),
        ({"dimensions": True}, "embedding.dimensions"),
        ({"dimensions": "384"}, "embedding.dimensions"),
        ({"timeout_seconds": 0}, "embedding.timeout_seconds"),
        ({"timeout_seconds": 301}, "embedding.timeout_seconds"),
        ({"api_key_env": "1BAD"}, "embedding.api_key_env"),
        ({"api_key_env": "BAD-NAME"}, "embedding.api_key_env"),
        ({"api_key_env": "WITH SPACE"}, "embedding.api_key_env"),
        # local_hashing ignores base_url, so a URL is rejected instead of
        # silently being ignored.
        ({"base_url": "http://127.0.0.1:11434"}, "embedding.base_url"),
        ({"provider": "ollama", "base_url": "ftp://example.test"}, "embedding.base_url"),
        ({"provider": "openai_compatible"}, "embedding.base_url"),
        (
            {
                "provider": "openai_compatible",
                "base_url": "https://api.test/v1",
                "model": "",
            },
            "embedding.model",
        ),
        ({"provider": "ollama", "model": ""}, "embedding.model"),
    ],
)
def test_embedding_settings_rejects_invalid_values(kwargs, field) -> None:
    with pytest.raises(ValidationError) as caught:
        EmbeddingSettings(**kwargs)
    assert caught.value.field == field


def test_embedding_settings_accepts_valid_remote_configuration() -> None:
    ollama = EmbeddingSettings(provider="ollama", model="bge-m3", dimensions=1024)
    assert ollama.provider == "ollama"

    compatible = EmbeddingSettings(
        provider="openai_compatible",
        model="text-embedding-3-small",
        dimensions=1536,
        base_url="https://api.example.test/v1/",
        api_key_env="INFOWORLD_EMBED_KEY",
    )
    assert compatible.base_url == "https://api.example.test/v1"
    assert compatible.to_dict()["api_key_env"] == "INFOWORLD_EMBED_KEY"


# ----------------------------------------------------------------------
# LlmSettings validation (the derived effective configuration)
# ----------------------------------------------------------------------
def test_llm_settings_requires_endpoint_and_model_for_compatible() -> None:
    with pytest.raises(ValidationError) as caught:
        LlmSettings(provider="openai_compatible")
    assert caught.value.field == "llm.base_url"

    with pytest.raises(ValidationError) as caught:
        LlmSettings(
            provider="openai_compatible", base_url="https://api.example.test/v1"
        )
    assert caught.value.field == "llm.model"

    with pytest.raises(ValidationError) as caught:
        LlmSettings(provider="openai_compatible", model="gpt-4o-mini")
    assert caught.value.field == "llm.base_url"


def test_llm_settings_none_provider_rejects_configured_fields() -> None:
    with pytest.raises(ValidationError) as caught:
        LlmSettings(provider="none", model="gpt-4o-mini")
    assert caught.value.field == "llm.provider"

    with pytest.raises(ValidationError):
        LlmSettings(provider="none", base_url="https://api.example.test/v1")
    with pytest.raises(ValidationError):
        LlmSettings(provider="none", api_key_env="INFOWORLD_LLM_KEY")
    with pytest.raises(ValidationError) as caught:
        LlmSettings(provider="magic")
    assert caught.value.field == "llm.provider"


def test_llm_settings_opencode_go_uses_preset_and_can_be_edited() -> None:
    preset = LlmSettings(provider="opencode_go")
    assert preset.base_url == "https://opencode.ai/inference/go/openai/v1"
    assert preset.api_key_env == "OPENCODE_API_KEY"
    assert preset.model == "deepseek-v4.1-flash"

    edited = LlmSettings(provider="opencode_go", model="custom-model")
    assert edited.model == "custom-model"
    assert edited.base_url == "https://opencode.ai/inference/go/openai/v1"


def test_llm_settings_ollama_defaults_base_url() -> None:
    with pytest.raises(ValidationError) as caught:
        LlmSettings(provider="ollama")
    assert caught.value.field == "llm.model"

    ollama = LlmSettings(provider="ollama", model="qwen2.5")
    assert ollama.base_url == "http://127.0.0.1:11434"
    assert ollama.provider == "ollama"

    compatible = LlmSettings(
        provider="openai_compatible",
        model="gpt-4o-mini",
        base_url="https://api.example.test/v1",
        temperature=0.3,
        max_tokens=256,
    )
    assert compatible.max_tokens == 256
    assert compatible.temperature == pytest.approx(0.3)


def test_llm_enabled_models_are_normalised_and_consistent() -> None:
    enabled = LlmSettings(
        provider="opencode_go",
        model="glm-5.1",
        enabled_models=["glm-5.1", " glm-4.6 ", "glm-5.1"],
    )
    assert enabled.enabled_models == ("glm-5.1", "glm-4.6")
    # Persisted payloads are JSON-safe and round-trip through from_dict.
    payload = enabled.to_dict()
    assert payload["enabled_models"] == ["glm-5.1", "glm-4.6"]
    assert LlmSettings.from_dict(json.loads(json.dumps(payload))) == enabled

    with pytest.raises(ValidationError) as caught:
        LlmSettings(
            provider="opencode_go",
            model="glm-4.6",
            enabled_models=["glm-5.1"],
        )
    assert caught.value.field == "llm.model"

    with pytest.raises(ValidationError) as caught:
        LlmSettings(provider="opencode_go", enabled_models="glm-5.1")
    assert caught.value.field == "llm.enabled_models"

    with pytest.raises(ValidationError):
        LlmSettings(provider="opencode_go", enabled_models=[1])

    with pytest.raises(ValidationError):
        LlmSettings(provider="none", enabled_models=["glm-5.1"])

    too_many = [f"model-{index}" for index in range(65)]
    with pytest.raises(ValidationError) as caught:
        LlmSettings(provider="opencode_go", enabled_models=too_many, model="model-0")
    assert caught.value.field == "llm.enabled_models"


# ----------------------------------------------------------------------
# LlmProvider validation
# ----------------------------------------------------------------------
def test_provider_presets_fill_defaults_and_labels() -> None:
    go = LlmProvider(id="go", kind="opencode_go")
    assert go.label == "OpenCode Go"
    assert go.model == "deepseek-v4.1-flash"
    assert go.base_url == "https://opencode.ai/inference/go/openai/v1"
    assert go.api_key_env == "OPENCODE_API_KEY"

    ollama = LlmProvider(id="local", kind="ollama", model="qwen2.5")
    assert ollama.label == "Ollama"
    assert ollama.base_url == "http://127.0.0.1:11434"
    assert ollama.api_key_env == ""

    compatible = LlmProvider(
        id="compat",
        kind="openai_compatible",
        model="gpt-4o-mini",
        base_url="https://api.example.test/v1/",
        label="自建网关",
    )
    assert compatible.label == "自建网关"
    assert compatible.base_url == "https://api.example.test/v1"
    assert DEFAULT_PROVIDER_LABELS == {
        "opencode_go": "OpenCode Go",
        "openai_compatible": "OpenAI 兼容",
        "ollama": "Ollama",
    }


@pytest.mark.parametrize(
    ("kwargs", "field"),
    [
        ({"id": "", "kind": "opencode_go"}, "provider.id"),
        ({"id": "Upper", "kind": "opencode_go"}, "provider.id"),
        ({"id": "1leading", "kind": "opencode_go"}, "provider.id"),
        ({"id": "_leading", "kind": "opencode_go"}, "provider.id"),
        ({"id": "has space", "kind": "opencode_go"}, "provider.id"),
        ({"id": "trailing\n", "kind": "opencode_go"}, "provider.id"),
        ({"id": "a" * 65, "kind": "opencode_go"}, "provider.id"),
        ({"id": "ok", "kind": "magic"}, "provider.kind"),
        ({"id": "ok", "kind": "none"}, "provider.kind"),
        ({"id": "ok", "kind": "opencode_go", "label": "x" * 65}, "provider.label"),
        ({"id": "ok", "kind": "opencode_go", "temperature": -0.1}, "provider.temperature"),
        ({"id": "ok", "kind": "opencode_go", "temperature": 2.5}, "provider.temperature"),
        ({"id": "ok", "kind": "opencode_go", "temperature": True}, "provider.temperature"),
        ({"id": "ok", "kind": "opencode_go", "max_tokens": 15}, "provider.max_tokens"),
        ({"id": "ok", "kind": "opencode_go", "max_tokens": 9000}, "provider.max_tokens"),
        ({"id": "ok", "kind": "opencode_go", "timeout_seconds": 0}, "provider.timeout_seconds"),
        ({"id": "ok", "kind": "opencode_go", "timeout_seconds": 301}, "provider.timeout_seconds"),
        ({"id": "ok", "kind": "opencode_go", "api_key_env": "1BAD"}, "provider.api_key_env"),
        ({"id": "ok", "kind": "opencode_go", "api_key_env": "BAD-NAME"}, "provider.api_key_env"),
        (
            {"id": "ok", "kind": "openai_compatible", "model": "gpt-4o"},
            "provider.base_url",
        ),
        (
            {
                "id": "ok",
                "kind": "openai_compatible",
                "model": "gpt-4o",
                "base_url": "ftp://example.test",
            },
            "provider.base_url",
        ),
        (
            {
                "id": "ok",
                "kind": "openai_compatible",
                "base_url": "https://api.example.test/v1",
            },
            "provider.model",
        ),
        ({"id": "ok", "kind": "ollama"}, "provider.model"),
        (
            {"id": "ok", "kind": "ollama", "model": "m" * 300},
            "provider.model",
        ),
        (
            {
                "id": "ok",
                "kind": "opencode_go",
                "model": "glm-5.1",
                "enabled_models": ["glm-4.6"],
            },
            "provider.model",
        ),
        (
            {"id": "ok", "kind": "opencode_go", "enabled_models": "glm-5.1"},
            "provider.enabled_models",
        ),
        (
            {"id": "ok", "kind": "opencode_go", "enabled_models": [1]},
            "provider.enabled_models",
        ),
    ],
)
def test_provider_rejects_invalid_values(kwargs, field) -> None:
    with pytest.raises(ValidationError) as caught:
        LlmProvider(**kwargs)
    assert caught.value.field == field


def test_provider_enabled_models_are_normalised_and_bounded() -> None:
    provider = LlmProvider(
        id="go",
        kind="opencode_go",
        model="glm-5.1",
        enabled_models=["glm-5.1", " glm-4.6 ", "glm-5.1"],
    )
    assert provider.enabled_models == ("glm-5.1", "glm-4.6")

    too_many = [f"model-{index}" for index in range(65)]
    with pytest.raises(ValidationError) as caught:
        LlmProvider(
            id="go",
            kind="opencode_go",
            model="model-0",
            enabled_models=too_many,
        )
    assert caught.value.field == "provider.enabled_models"


def test_provider_from_dict_is_strict_and_to_llm_settings_matches() -> None:
    provider = _go_provider(
        model="glm-5.1",
        enabled_models=["glm-5.1"],
        temperature=0.5,
        max_tokens=256,
        timeout_seconds=20.0,
    )
    payload = provider.to_dict()
    assert LlmProvider.from_dict(json.loads(json.dumps(payload))) == provider
    assert set(payload) == {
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
    }

    with pytest.raises(ValidationError) as caught:
        LlmProvider.from_dict({"id": "go", "kind": "opencode_go", "api_key": "sk-x"})
    assert caught.value.field == "provider"
    assert caught.value.details["unknown"] == ["api_key"]

    with pytest.raises(ValidationError):
        LlmProvider.from_dict("not-an-object")  # type: ignore[arg-type]

    effective = provider.to_llm_settings()
    assert effective == LlmSettings(
        provider="opencode_go",
        model="glm-5.1",
        enabled_models=("glm-5.1",),
        base_url="https://opencode.ai/inference/go/openai/v1",
        api_key_env="OPENCODE_API_KEY",
        temperature=0.5,
        max_tokens=256,
        timeout_seconds=20.0,
    )


# ----------------------------------------------------------------------
# RagSettings provider-list invariants
# ----------------------------------------------------------------------
def test_provider_list_ids_must_be_unique() -> None:
    first = _go_provider()
    with pytest.raises(ValidationError) as caught:
        RagSettings(providers=(first, first), active_provider="go")
    assert caught.value.field == "providers"
    assert caught.value.details["duplicate"] == "go"


def test_active_provider_must_reference_a_saved_provider() -> None:
    provider = _go_provider()

    with pytest.raises(ValidationError) as caught:
        RagSettings(providers=(provider,), active_provider="")
    assert caught.value.field == "active_provider"

    with pytest.raises(ValidationError) as caught:
        RagSettings(providers=(provider,), active_provider="missing")
    assert caught.value.field == "active_provider"
    assert caught.value.details["active_provider"] == "missing"

    with pytest.raises(ValidationError) as caught:
        RagSettings(providers=(), active_provider="go")
    assert caught.value.field == "active_provider"

    with pytest.raises(ValidationError):
        RagSettings(providers=(provider,), active_provider=1)  # type: ignore[arg-type]


def test_provider_list_rejects_wrong_types_and_too_many_entries() -> None:
    with pytest.raises(ValidationError) as caught:
        RagSettings(providers=("go",), active_provider="go")  # type: ignore[arg-type]
    assert caught.value.field == "providers"

    with pytest.raises(ValidationError):
        RagSettings(providers={"go": {}}, active_provider="go")  # type: ignore[arg-type]

    many = tuple(
        LlmProvider(id=f"p{index}", kind="ollama", model="qwen2.5")
        for index in range(MAX_PROVIDERS + 1)
    )
    with pytest.raises(ValidationError) as caught:
        RagSettings(providers=many, active_provider="p0")
    assert caught.value.field == "providers"


def test_active_provider_view_and_llm_derivation() -> None:
    go = _go_provider(model="glm-5.1")
    local = LlmProvider(id="local", kind="ollama", model="qwen2.5")
    settings = RagSettings(
        providers=(go, local), active_provider="local"
    )

    assert settings.active_llm_provider == local
    assert settings.provider_by_id("go") == go
    assert settings.provider_by_id("missing") is None
    assert settings.provider_by_id("") is None
    assert settings.llm.provider == "ollama"
    assert settings.llm.model == "qwen2.5"


# ----------------------------------------------------------------------
# merge_rag_settings: legacy ``llm`` patches map onto the active provider
# ----------------------------------------------------------------------
def test_merge_provider_switch_clears_enabled_models() -> None:
    current = _with_active(
        _go_provider(
            model="glm-5.1",
            enabled_models=("glm-5.1", "glm-4.6"),
        )
    )
    merged = merge_rag_settings(
        current, {"llm": {"provider": "ollama", "model": "qwen2.5"}}
    )
    assert merged.llm.enabled_models == ()
    assert merged.llm.provider == "ollama"
    # The provider id is the credential slot, so re-pointing the active
    # provider at another kind keeps it.
    assert merged.active_provider == "go"
    assert merged.providers[0].id == "go"


def test_merge_enabled_models_patch_keeps_active_model() -> None:
    current = _with_active(_go_provider(model="glm-5.1"))
    merged = merge_rag_settings(
        current,
        {"llm": {"model": "glm-4.6", "enabled_models": ["glm-4.6", "glm-5.1"]}},
    )
    assert merged.llm.model == "glm-4.6"
    assert merged.llm.enabled_models == ("glm-4.6", "glm-5.1")
    assert merged.providers[0].model == "glm-4.6"


def test_merge_partial_top_level_update_preserves_other_fields() -> None:
    merged = merge_rag_settings(RagSettings(), {"fts_candidate_limit": 7})

    assert merged.fts_candidate_limit == 7
    assert merged.vector_candidate_limit == 60
    assert merged.context_max_chars == 6000
    assert merged.rrf_k == 60
    assert merged.max_context_chunks_per_item == 2
    assert merged.embedding == EmbeddingSettings()
    assert merged.providers == ()
    assert merged.llm == LlmSettings()


def test_merge_provider_switch_fills_embedding_defaults() -> None:
    ollama = merge_rag_settings(RagSettings(), {"embedding": {"provider": "ollama"}})
    assert ollama.embedding.provider == "ollama"
    assert ollama.embedding.model == "bge-m3"
    assert ollama.embedding.dimensions == 1024

    # Switching back restores hashing defaults and clears the unused URL.
    back = merge_rag_settings(ollama, {"embedding": {"provider": "local_hashing"}})
    assert back.embedding.provider == "local_hashing"
    assert back.embedding.model == "hashing-v2"
    assert back.embedding.dimensions == 384
    assert back.embedding.base_url == ""

    custom = merge_rag_settings(
        RagSettings(),
        {
            "embedding": {
                "provider": "ollama",
                "model": "nomic-embed-text",
                "dimensions": 768,
            }
        },
    )
    assert custom.embedding.model == "nomic-embed-text"
    assert custom.embedding.dimensions == 768


def test_merge_embedding_patch_keeps_unchanged_fields() -> None:
    current = RagSettings(
        embedding=EmbeddingSettings(
            provider="ollama", model="bge-m3", dimensions=1024, timeout_seconds=10.0
        )
    )

    merged = merge_rag_settings(current, {"embedding": {"dimensions": 512}})

    assert merged.embedding.provider == "ollama"
    assert merged.embedding.model == "bge-m3"
    assert merged.embedding.dimensions == 512
    assert merged.embedding.timeout_seconds == 10.0


def test_merge_switching_to_openai_compatible_requires_model_and_url() -> None:
    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(RagSettings(), {"embedding": {"provider": "openai_compatible"}})
    assert caught.value.field == "embedding.base_url"

    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(
            RagSettings(),
            {
                "embedding": {
                    "provider": "openai_compatible",
                    "base_url": "https://api.example.test/v1",
                }
            },
        )
    assert caught.value.field == "embedding.model"


def test_merge_llm_provider_switch_uses_defaults() -> None:
    ollama = merge_rag_settings(
        RagSettings(), {"llm": {"provider": "ollama", "model": "qwen2.5"}}
    )
    assert ollama.llm.provider == "ollama"
    assert ollama.llm.base_url == "http://127.0.0.1:11434"
    assert ollama.llm.model == "qwen2.5"
    # No active provider existed, so one was created with id = kind.
    assert ollama.active_provider == "ollama"
    assert [provider.id for provider in ollama.providers] == ["ollama"]
    assert ollama.providers[0].label == "Ollama"

    cleared = merge_rag_settings(ollama, {"llm": {"provider": "none"}})
    assert cleared.llm == LlmSettings()
    assert cleared.providers == ()
    assert cleared.active_provider == ""


def test_merge_switching_to_opencode_go_replaces_inherited_endpoint() -> None:
    current = _with_active(
        LlmProvider(
            id="api",
            kind="openai_compatible",
            model="other-model",
            base_url="https://other.example/v1",
            api_key_env="OTHER_KEY",
        )
    )
    merged = merge_rag_settings(current, {"llm": {"provider": "opencode_go"}})
    assert merged.llm.provider == "opencode_go"
    assert merged.llm.model == "deepseek-v4.1-flash"
    assert merged.llm.base_url == "https://opencode.ai/inference/go/openai/v1"
    assert merged.llm.api_key_env == "OPENCODE_API_KEY"
    assert merged.active_provider == "api"


def test_merge_offline_patch_removes_only_the_active_provider() -> None:
    go = _go_provider()
    local = LlmProvider(id="local", kind="ollama", model="qwen2.5")
    current = RagSettings(providers=(go, local), active_provider="local")

    merged = merge_rag_settings(current, {"llm": {"provider": "none"}})

    assert [provider.id for provider in merged.providers] == ["go"]
    assert merged.active_provider == "go"
    assert merged.llm.provider == "opencode_go"


def test_merge_llm_patch_keeps_custom_label_and_other_providers() -> None:
    go = _go_provider(label="我的 Go", model="glm-5.1")
    local = LlmProvider(id="local", kind="ollama", model="qwen2.5")
    current = RagSettings(providers=(go, local), active_provider="go")

    merged = merge_rag_settings(current, {"llm": {"temperature": 0.75}})

    assert merged.providers[0].label == "我的 Go"
    assert merged.providers[0].temperature == pytest.approx(0.75)
    assert merged.providers[1] == local
    assert merged.active_provider == "go"


@pytest.mark.parametrize(
    ("patch", "field"),
    [
        ({"unknown": 1}, "settings"),
        ({"api_key": "sk-secret"}, "settings"),
        ({"providers": []}, "settings"),
        ({"active_provider": "go"}, "settings"),
        ({"embedding": {"api_key": "sk-secret"}}, "embedding"),
        ({"embedding": {"bogus": 1}}, "embedding"),
        ({"llm": {"api_key": "sk-secret"}}, "llm"),
        ({"llm": {"bogus": 1}}, "llm"),
    ],
)
def test_merge_rejects_unknown_and_secret_keys(patch, field) -> None:
    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(RagSettings(), patch)
    assert caught.value.field == field


def test_merge_rejects_invalid_patch_shapes_and_values() -> None:
    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(RagSettings(), ["not", "a", "mapping"])  # type: ignore[arg-type]
    assert caught.value.field == "settings"

    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(RagSettings(), {"embedding": "ollama"})
    assert caught.value.field == "embedding"

    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(RagSettings(), {"llm": None})
    assert caught.value.field == "llm"

    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(RagSettings(), {"rrf_k": 0})
    assert caught.value.field == "rrf_k"

    with pytest.raises(ValidationError) as caught:
        merge_rag_settings(RagSettings(), {"fts_candidate_limit": True})
    assert caught.value.field == "fts_candidate_limit"


# ----------------------------------------------------------------------
# Persistence and version handling
# ----------------------------------------------------------------------
def test_load_rag_settings_returns_defaults_when_missing(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        with db.read() as conn:
            assert load_rag_settings(conn) == RagSettings()
    finally:
        db.close()


def test_save_and_load_rag_settings_round_trip(tmp_path) -> None:
    provider = LlmProvider(
        id="compat",
        kind="openai_compatible",
        model="gpt-4o-mini",
        label="自建",
        base_url="https://api.example.test/v1",
        api_key_env="INFOWORLD_LLM_KEY",
        temperature=0.3,
        max_tokens=256,
    )
    custom = RagSettings(
        embedding=EmbeddingSettings(
            provider="openai_compatible",
            model="text-embedding-3-small",
            dimensions=1536,
            base_url="https://api.example.test/v1",
            api_key_env="INFOWORLD_EMBED_KEY",
            timeout_seconds=12.5,
        ),
        providers=(provider,),
        active_provider="compat",
        fts_candidate_limit=40,
        vector_candidate_limit=80,
        context_max_chars=4000,
        rrf_k=30,
        max_context_chunks_per_item=3,
    )
    db = Database(tmp_path / "settings.db")
    try:
        with db.transaction() as conn:
            save_rag_settings(conn, custom)

        with db.read() as conn:
            loaded = load_rag_settings(conn)
        assert loaded == custom

        # Only the env var *names* are persisted; secret values never are.
        with db.read() as conn:
            raw = conn.execute(
                "SELECT value FROM app_metadata WHERE key = ?", (RAG_SETTINGS_KEY,)
            ).fetchone()[0]
        encoded = json.loads(raw)
        assert encoded["version"] == 2
        assert encoded["providers"][0]["api_key_env"] == "INFOWORLD_LLM_KEY"
        assert encoded["active_provider"] == "compat"
        assert "INFOWORLD_EMBED_KEY" in raw
        assert "sk-" not in raw
    finally:
        db.close()


def test_save_rag_settings_twice_updates_without_duplicate_key_error(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        with db.transaction() as conn:
            save_rag_settings(conn, RagSettings())

        updated = merge_rag_settings(RagSettings(), {"rrf_k": 30})
        with db.transaction() as conn:
            save_rag_settings(conn, updated)

        with db.read() as conn:
            assert load_rag_settings(conn) == updated
            count = conn.execute(
                "SELECT COUNT(*) FROM app_metadata WHERE key = ?", (RAG_SETTINGS_KEY,)
            ).fetchone()[0]
        assert count == 1
    finally:
        db.close()


def test_save_rag_settings_rejects_wrong_type(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        with pytest.raises(TypeError):
            with db.transaction() as conn:
                save_rag_settings(conn, {"embedding": {}})  # type: ignore[arg-type]
        # The failed call must not leave a partial row behind.
        with db.read() as conn:
            assert load_rag_settings(conn) == RagSettings()
    finally:
        db.close()


@pytest.mark.parametrize(
    "payload",
    [
        "not json",
        "[]",
        "null",
        json.dumps({"version": 99}),
        json.dumps({"version": 99, "embedding": {"provider": "magic"}}),
        json.dumps({"version": 1, "unknown": 1}),
        json.dumps({"version": 1, "embedding": {"api_key": "sk-secret"}}),
        json.dumps({"version": 1, "embedding": {"dimensions": 3}}),
        json.dumps({"version": True}),
        json.dumps({"version": "2"}),
        json.dumps({"version": 2, "providers": "nope"}),
        json.dumps(
            {
                "version": 2,
                "providers": [{"id": "Bad Id", "kind": "opencode_go"}],
                "active_provider": "Bad Id",
            }
        ),
        json.dumps(
            {
                "version": 2,
                "providers": [{"id": "go", "kind": "opencode_go"}],
                "active_provider": "missing",
            }
        ),
    ],
)
def test_corrupt_or_unsupported_settings_fall_back_to_defaults(tmp_path, payload) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        _insert_payload(db, payload)
        with db.read() as conn:
            assert load_rag_settings(conn) == RagSettings()
    finally:
        db.close()


def test_v1_settings_migrate_to_a_single_active_provider(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        _insert_payload(
            db,
            json.dumps(
                {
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
                        "timeout_seconds": 12.0,
                    },
                }
            ),
        )
        with db.read() as conn:
            loaded = load_rag_settings(conn)
    finally:
        db.close()

    assert loaded.active_provider == "openai_compatible"
    assert [provider.id for provider in loaded.providers] == ["openai_compatible"]
    provider = loaded.providers[0]
    assert provider.kind == "openai_compatible"
    assert provider.model == "gpt-4o-mini"
    assert provider.enabled_models == ("gpt-4o-mini",)
    assert provider.base_url == "https://api.example.test/v1"
    assert provider.api_key_env == "INFOWORLD_LLM_KEY"
    assert provider.label == "OpenAI 兼容"
    assert provider.temperature == pytest.approx(0.25)
    assert provider.max_tokens == 512
    assert provider.timeout_seconds == pytest.approx(12.0)
    # The derived view matches the migrated provider exactly.
    assert loaded.llm.provider == "openai_compatible"
    assert loaded.llm.model == "gpt-4o-mini"


def test_v1_opencode_go_preset_migrates_with_preset_values(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        _insert_payload(
            db,
            json.dumps(
                {
                    "version": 1,
                    "llm": {"provider": "opencode_go", "model": "custom-go"},
                }
            ),
        )
        with db.read() as conn:
            loaded = load_rag_settings(conn)
    finally:
        db.close()

    assert loaded.active_provider == "opencode_go"
    provider = loaded.providers[0]
    assert provider.model == "custom-go"
    assert provider.base_url == "https://opencode.ai/inference/go/openai/v1"
    assert provider.api_key_env == "OPENCODE_API_KEY"


def test_v1_offline_settings_migrate_to_no_providers(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        _insert_payload(
            db,
            json.dumps(
                {
                    "version": 1,
                    "llm": {"provider": "none"},
                }
            ),
        )
        with db.read() as conn:
            loaded = load_rag_settings(conn)
    finally:
        db.close()

    assert loaded.providers == ()
    assert loaded.active_provider == ""
    assert loaded.llm == LlmSettings()


def test_v2_payload_ignores_the_derived_llm_mirror(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        _insert_payload(
            db,
            json.dumps(
                {
                    "version": 2,
                    "providers": [
                        {"id": "local", "kind": "ollama", "model": "qwen2.5"}
                    ],
                    "active_provider": "local",
                    # A stale/forged mirror must never win over ``providers``.
                    "llm": {
                        "provider": "opencode_go",
                        "model": "deepseek-v4.1-flash",
                        "base_url": "https://opencode.ai/inference/go/openai/v1",
                        "api_key_env": "OPENCODE_API_KEY",
                    },
                }
            ),
        )
        with db.read() as conn:
            loaded = load_rag_settings(conn)
    finally:
        db.close()

    assert loaded.active_provider == "local"
    assert loaded.llm.provider == "ollama"
    assert loaded.llm.model == "qwen2.5"


def test_v2_payload_without_model_fields_decodes_empty(tmp_path) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        _insert_payload(db, json.dumps({"version": 2}))
        with db.read() as conn:
            loaded = load_rag_settings(conn)
            # A v2 payload with no legacy ``llm`` object was not migrated.
            assert rag_settings_payload_is_legacy(conn) is False
    finally:
        db.close()

    assert loaded == RagSettings()


@pytest.mark.parametrize(
    ("payload", "legacy"),
    [
        (None, False),
        ("not json", False),
        ("[]", False),
        (
            json.dumps(
                {
                    "version": 1,
                    "llm": {"provider": "opencode_go"},
                }
            ),
            True,
        ),
        # A v2 payload deliberately written without ``providers`` is still the
        # legacy single-``llm`` shape and is migrated (and may inherit the key).
        (json.dumps({"version": 2, "llm": {"provider": "none"}}), True),
        (
            json.dumps(
                {
                    "version": 2,
                    "providers": [],
                    "active_provider": "",
                }
            ),
            False,
        ),
    ],
)
def test_legacy_payload_detection(tmp_path, payload, legacy) -> None:
    db = Database(tmp_path / "settings.db")
    try:
        if payload is not None:
            _insert_payload(db, payload)
        with db.read() as conn:
            assert rag_settings_payload_is_legacy(conn) is legacy
    finally:
        db.close()
