"""Desktop model settings, multi-provider wiring, and credential boundaries."""

from __future__ import annotations

import json
import sqlite3

import pytest

from infoworld.api import ApplicationAPI
from infoworld.domain.errors import InfoWorldError, ValidationError
from infoworld.ipc.protocol import CoreDispatcher
from infoworld.rag import http
from infoworld.rag.chat import ChatError, build_chat_provider
from infoworld.rag.settings import RAG_SETTINGS_KEY, LlmProvider, LlmSettings
from infoworld.storage import Database
from infoworld.storage.secrets import MAX_API_KEY_CHARS, SecretStore


def _mapping_keys(value) -> set[str]:
    if isinstance(value, dict):
        return set(value) | {
            child for item in value.values() for child in _mapping_keys(item)
        }
    if isinstance(value, (list, tuple)):
        return {child for item in value for child in _mapping_keys(item)}
    return set()


def _go(**overrides) -> dict:
    entry = LlmProvider(id="go", kind="opencode_go").to_dict()
    entry.update(overrides)
    return entry


def _ollama(**overrides) -> dict:
    entry = LlmProvider(id="local", kind="ollama", model="qwen2.5").to_dict()
    entry.update(overrides)
    return entry


def _compat(**overrides) -> dict:
    entry = LlmProvider(
        id="alt",
        kind="openai_compatible",
        model="alt-model",
        base_url="https://alt.example/v1",
        api_key_env="",
    ).to_dict()
    entry.update(overrides)
    return entry


def _save(api, providers, active):
    return api.save_model_providers(
        {"providers": list(providers), "active_provider": active}
    )


def _ui_payload(provider: LlmProvider, **overrides) -> dict:
    """Provider input as the desktop sends it (no sampling knobs)."""

    entry = provider.to_dict()
    for key in ("temperature", "max_tokens", "timeout_seconds"):
        entry.pop(key)
    entry.update(overrides)
    return entry


def _entry(payload: dict, provider_id: str) -> dict:
    return next(
        entry for entry in payload["providers"] if entry["id"] == provider_id
    )


# ----------------------------------------------------------------------
# Defaults and the nested DTO
# ----------------------------------------------------------------------
def test_default_model_is_offline_even_with_opencode_environment_key(
    tmp_path, monkeypatch
) -> None:
    monkeypatch.setenv("OPENCODE_API_KEY", "environment-must-not-enable-cloud")
    with ApplicationAPI(tmp_path / "data") as api:
        payload = api.get_model_settings()

    assert payload == {"active_provider": "", "available": False, "providers": []}


def test_model_settings_reports_per_provider_key_state_and_availability(
    tmp_path, monkeypatch
) -> None:
    monkeypatch.delenv("IW_COMPAT_KEY", raising=False)
    with ApplicationAPI(tmp_path / "data") as api:
        _save(
            api,
            [
                _go(),
                _ollama(),
                _compat(api_key_env="IW_COMPAT_KEY"),
            ],
            "local",
        )
        payload = api.get_model_settings()

        assert payload["active_provider"] == "local"
        # Ollama is usable anonymously; the Go preset needs a key.
        assert _entry(payload, "local")["api_key_source"] == "none"
        assert _entry(payload, "local")["available"] is True
        assert _entry(payload, "go")["api_key_source"] == "none"
        assert _entry(payload, "go")["available"] is False
        assert _entry(payload, "alt")["api_key_source"] == "none"
        assert _entry(payload, "alt")["available"] is False
        assert payload["available"] is True

        # An environment variable alone is enough for the OpenAI-compatible
        # provider, but the DTO only reports the source, never the value.
        monkeypatch.setenv("IW_COMPAT_KEY", "environment-compat-key")
        payload = api.get_model_settings()
        assert _entry(payload, "alt")["api_key_source"] == "environment"
        assert _entry(payload, "alt")["api_key_configured"] is True
        assert _entry(payload, "alt")["available"] is True
        assert "environment-compat-key" not in json.dumps(payload)
        assert "api_key" not in _mapping_keys(payload)

        # Making the unconfigured provider active makes the core unavailable.
        assert _save(api, [{"id": "go", "kind": "opencode_go"}], "go")[
            "available"
        ] is False


# ----------------------------------------------------------------------
# Per-provider credential lifecycle and secret hygiene
# ----------------------------------------------------------------------
def test_provider_key_lifecycle_store_priority_and_secret_hygiene(
    tmp_path, monkeypatch
) -> None:
    data_dir = tmp_path / "data"
    environment_key = "environment-key-not-in-dto"
    stored_key = "stored-key-not-in-dto"
    monkeypatch.setenv("OPENCODE_API_KEY", environment_key)

    with ApplicationAPI(data_dir) as api:
        enabled = _save(api, [_go(), _ollama()], "go")
        go_entry = _entry(enabled, "go")
        assert go_entry["api_key_env"] == "OPENCODE_API_KEY"
        assert go_entry["api_key_source"] == "environment"
        assert go_entry["api_key_configured"] is True
        assert go_entry["available"] is True

        stored = api.update_model_provider_key(
            {"provider_id": "go", "api_key": stored_key}
        )
        assert _entry(stored, "go")["api_key_source"] == "store"
        assert _entry(stored, "go")["available"] is True
        assert "api_key" not in _entry(stored, "go")
        assert stored_key not in json.dumps(stored)
        assert environment_key not in json.dumps(stored)

        # Empty means "no change", not deletion.
        assert (
            api.update_model_provider_key({"provider_id": "go", "api_key": ""})[
                "providers"
            ][0]["api_key_source"]
            == "store"
        )

        raw_secret_file = (data_dir / "secrets.json").read_text(encoding="utf-8")
        assert stored_key not in raw_secret_file
        assert environment_key not in raw_secret_file
        entries = json.loads(raw_secret_file)["secrets"]
        assert entries["llm_api_key:go"]["protection"] in {
            "dpapi_current_user",
            "none",
        }

        rag_payload = api.get_rag_settings()
        assert "api_key" not in _mapping_keys(rag_payload)
        assert stored_key not in json.dumps(rag_payload)
        assert environment_key not in json.dumps(rag_payload)

        # Inspect every metadata value: no credential may leak into the main DB.
        connection = sqlite3.connect(data_dir / "infoworld.db")
        try:
            metadata = "\n".join(
                row[0]
                for row in connection.execute("SELECT value FROM app_metadata")
            )
        finally:
            connection.close()
        assert stored_key not in metadata
        assert environment_key not in metadata

        # Explicit clear removes only this provider's entry; provider writes
        # never create the legacy single-provider slot.
        assert "llm_api_key" not in entries
        cleared = api.update_model_provider_key(
            {"provider_id": "go", "clear_api_key": True}
        )
        assert _entry(cleared, "go")["api_key_source"] == "environment"
        entries = json.loads(
            (data_dir / "secrets.json").read_text(encoding="utf-8")
        )["secrets"]
        assert "llm_api_key:go" not in entries

        # Deleting a provider clears its independent key too.
        api.update_model_provider_key(
            {"provider_id": "local", "api_key": "local-key"}
        )
        deleted = _save(api, [_go()], "go")
        assert [entry["id"] for entry in deleted["providers"]] == ["go"]
        entries = json.loads(
            (data_dir / "secrets.json").read_text(encoding="utf-8")
        )["secrets"]
        assert "llm_api_key:local" not in entries

        monkeypatch.delenv("OPENCODE_API_KEY")
        unavailable = api.get_model_settings()
        assert _entry(unavailable, "go")["api_key_configured"] is False
        assert _entry(unavailable, "go")["api_key_source"] == "none"
        assert _entry(unavailable, "go")["available"] is False
        assert unavailable["available"] is False


def test_model_key_validation_never_echoes_secret(tmp_path) -> None:
    secret = "unique-validation-secret-" + "x" * MAX_API_KEY_CHARS
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go()], "go")

        with pytest.raises(ValidationError) as caught:
            api.update_model_provider_key(
                {"provider_id": "go", "api_key": secret}
            )
        rendered = str(caught.value) + json.dumps(caught.value.details)
        assert secret not in rendered
        assert "unique-validation-secret" not in rendered

        with pytest.raises(ValidationError):
            api.update_model_provider_key(
                {"provider_id": "go", "api_key": "new", "clear_api_key": True}
            )
        with pytest.raises(ValidationError):
            api.update_model_provider_key({"provider_id": "go", "api_key": 123})
        with pytest.raises(ValidationError):
            api.update_model_provider_key(
                {"provider_id": "go", "clear_api_key": 1}
            )
        with pytest.raises(ValidationError):
            api.update_model_provider_key(
                {"provider_id": "go", "unknown": "value"}
            )
        with pytest.raises(ValidationError) as caught:
            api.update_model_provider_key({"provider_id": "missing", "api_key": "x"})
        assert caught.value.field == "provider_id"
        with pytest.raises(ValidationError):
            api.update_model_provider_key({"api_key": "x"})
        with pytest.raises(ValidationError):
            api.update_model_provider_key({"provider_id": 1, "api_key": "x"})

        # A credential smuggled into the provider list is rejected before any
        # write and never echoed back.
        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(api_key="smuggled-secret")], "go")
        assert caught.value.field == "provider"
        assert "smuggled-secret" not in str(caught.value)
        assert "smuggled-secret" not in json.dumps(caught.value.details)


# ----------------------------------------------------------------------
# chat provider wiring (active provider + its own stored key)
# ----------------------------------------------------------------------
def test_opencode_go_uses_openai_channel_and_store_key_first(monkeypatch) -> None:
    monkeypatch.setenv("OPENCODE_API_KEY", "environment-key")
    settings = LlmSettings(provider="opencode_go")
    provider = build_chat_provider(settings, api_key="stored-key")
    assert provider is not None
    assert provider.provider_id == "opencode_go"
    assert provider.available() is True

    calls: list[dict] = []

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        calls.append(
            {"url": url, "payload": payload, "headers": headers, "timeout": timeout}
        )
        return {"choices": [{"message": {"content": "ok"}}]}

    monkeypatch.setattr(http, "post_json", fake_post)
    reply = provider.chat([{"role": "user", "content": "hello"}])
    assert reply.text == "ok"
    assert calls[0]["url"] == "https://opencode.ai/inference/go/openai/v1/chat/completions"
    assert calls[0]["payload"]["model"] == "deepseek-v4.1-flash"
    assert calls[0]["headers"]["Authorization"] == "Bearer stored-key"

    # Without a store value the historical environment-variable path remains.
    fallback = build_chat_provider(settings)
    assert fallback is not None
    fallback.chat([{"role": "user", "content": "hello"}])
    assert calls[-1]["headers"]["Authorization"] == "Bearer environment-key"


def test_ollama_uses_injected_key_and_still_allows_anonymous_local(
    monkeypatch,
) -> None:
    monkeypatch.setenv("OLLAMA_TEST_KEY", "environment-ollama")
    settings = LlmSettings(
        provider="ollama", model="qwen2.5", api_key_env="OLLAMA_TEST_KEY"
    )
    provider = build_chat_provider(settings, api_key="stored-ollama")
    assert provider is not None and provider.available() is True
    calls: list[dict] = []

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": headers})
        return {"message": {"content": "local ok"}}

    monkeypatch.setattr(http, "post_json", fake_post)
    provider.chat([{"role": "user", "content": "hello"}])
    assert calls[-1]["url"] == "http://127.0.0.1:11434/api/chat"
    assert calls[-1]["headers"]["Authorization"] == "Bearer stored-ollama"

    fallback = build_chat_provider(settings)
    assert fallback is not None
    fallback.chat([{"role": "user", "content": "hello"}])
    assert calls[-1]["headers"]["Authorization"] == "Bearer environment-ollama"

    monkeypatch.delenv("OLLAMA_TEST_KEY")
    anonymous = build_chat_provider(settings)
    assert anonymous is not None and anonymous.available() is True
    anonymous.chat([{"role": "user", "content": "hello"}])
    assert "Authorization" not in calls[-1]["headers"]


def test_live_chat_provider_follows_active_provider_and_its_key(
    tmp_path, monkeypatch
) -> None:
    calls: list[dict] = []

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": dict(headers or {})})
        return {
            "choices": [{"message": {"content": "ok"}}],
            "message": {"content": "ok"},
        }

    monkeypatch.setattr(http, "post_json", fake_post)
    monkeypatch.delenv("OPENCODE_API_KEY", raising=False)

    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go(), _ollama()], "go")
        api.update_model_provider_key(
            {"provider_id": "go", "api_key": "go-live-store-key"}
        )
        api.update_model_provider_key(
            {"provider_id": "local", "api_key": "local-live-store-key"}
        )

        provider = api._service._chat_provider
        assert provider is not None and provider.provider_id == "opencode_go"
        provider.chat([{"role": "user", "content": "hello"}])
        assert calls[-1]["headers"]["Authorization"] == "Bearer go-live-store-key"

        # Editing a non-active provider's key must not reset the live session.
        live = api._service._chat_provider
        api.update_model_provider_key(
            {"provider_id": "local", "api_key": "local-replacement"}
        )
        assert api._service._chat_provider is live

        switched = _save(api, [_go(), _ollama()], "local")
        assert switched["active_provider"] == "local"
        assert api._service._chat_provider.provider_id == "ollama"
        api._service._chat_provider.chat([{"role": "user", "content": "hello"}])
        assert calls[-1]["url"] == "http://127.0.0.1:11434/api/chat"
        assert calls[-1]["headers"]["Authorization"] == "Bearer local-replacement"

        # Removing every provider returns the core to offline mode.
        empty = _save(api, [], "")
        assert empty == {"active_provider": "", "available": False, "providers": []}
        assert api._service._chat_provider is None


def test_provider_changes_invalidate_the_agent_cache(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go(), _ollama()], "go")
        first = api._service._agent_service()
        assert api._service._agent_service_cache is first

        _save(api, [_go(), _ollama(model="llama3.2")], "go")
        assert api._service._agent_service_cache is None

        cached = api._service._agent_service()
        api.update_model_provider_key({"provider_id": "go", "api_key": "key"})
        assert api._service._agent_service_cache is None

        # A non-active key edit leaves the cached agent untouched.
        cached = api._service._agent_service()
        api.update_model_provider_key({"provider_id": "local", "api_key": "key"})
        assert api._service._agent_service_cache is cached


@pytest.mark.parametrize("provider_name", ["opencode_go", "ollama"])
def test_chat_transport_error_redacts_credential(monkeypatch, provider_name) -> None:
    secret = f"{provider_name}-secret-that-must-not-leak"
    if provider_name == "opencode_go":
        settings = LlmSettings(provider="opencode_go")
    else:
        settings = LlmSettings(provider="ollama", model="qwen2.5")
    provider = build_chat_provider(settings, api_key=secret)

    def fake_post(*args, **kwargs):
        raise InfoWorldError(f"untrusted endpoint echoed {secret}")

    monkeypatch.setattr(http, "post_json", fake_post)
    assert provider is not None
    with pytest.raises(ChatError) as caught:
        provider.chat([{"role": "user", "content": "hello"}])
    assert secret not in str(caught.value)
    assert secret not in json.dumps(caught.value.details)
    assert "[redacted]" in str(caught.value)


# ----------------------------------------------------------------------
# save_model_providers CRUD / validation
# ----------------------------------------------------------------------
def test_save_model_providers_round_trips_multiple_providers(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        saved = _save(api, [_go(), _ollama(), _compat()], "go")
        assert saved["active_provider"] == "go"
        assert [entry["id"] for entry in saved["providers"]] == [
            "go",
            "local",
            "alt",
        ]
        assert _entry(saved, "alt")["base_url"] == "https://alt.example/v1"
        assert _entry(saved, "alt")["api_key_env"] == ""

        # Re-saving with a different active provider is a full round trip.
        switched = _save(
            api, [dict(_go(label="我的 Go")), _ollama(), _compat()], "alt"
        )
        assert switched["active_provider"] == "alt"
        assert _entry(switched, "go")["label"] == "我的 Go"
        assert api.get_model_settings() == switched

        # Deleting one provider keeps the rest and re-activates correctly.
        deleted = _save(api, [dict(_go(label="我的 Go")), _ollama()], "go")
        assert deleted == api.get_model_settings()
        assert [entry["id"] for entry in deleted["providers"]] == ["go", "local"]

        # JSON-safe and secret-free.
        encoded = json.dumps(deleted)
        assert "api_key" not in _mapping_keys(deleted)
        assert '"api_key":' not in encoded


def test_save_model_providers_rejects_invalid_tables_atomically(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go(), _ollama()], "go")
        api.update_model_provider_key({"provider_id": "go", "api_key": "keep-me"})
        original = api.get_model_settings()

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(), _go(model="dup")], "go")
        assert caught.value.field == "providers"
        assert caught.value.details["duplicate"] == "go"

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go()], "missing")
        assert caught.value.field == "active_provider"

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(id="Bad Id")], "Bad Id")
        assert caught.value.field == "provider.id"

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go()], "")
        assert caught.value.field == "active_provider"

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(unknown="x")], "go")
        assert caught.value.field == "provider"

        with pytest.raises(ValidationError) as caught:
            api.save_model_providers({"active_provider": "go"})
        assert caught.value.field == "providers"

        with pytest.raises(ValidationError) as caught:
            api.save_model_providers(
                {"providers": "not-a-list", "active_provider": "go"}
            )
        assert caught.value.field == "providers"

        with pytest.raises(ValidationError) as caught:
            api.save_model_providers(
                {"providers": [], "active_provider": "", "unknown": 1}
            )
        assert caught.value.field == "settings"

        with pytest.raises(ValidationError) as caught:
            _save(api, ["go"], "go")
        assert caught.value.field == "provider"

        with pytest.raises(ValidationError):
            api.save_model_providers("not-a-mapping")  # type: ignore[arg-type]

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(base_url="ftp://example.test")], "go")
        assert caught.value.field == "provider.base_url"

        # Every failure above left the saved table and its credential intact.
        assert api.get_model_settings() == original
        assert (
            json.loads((api.data_directory / "secrets.json").read_text("utf-8"))[
                "secrets"
            ].get("llm_api_key:go")
            is not None
        )


def test_save_model_providers_preserves_sampling_knobs(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_ollama()], "local")
        # The CLI/legacy path can tune sampling knobs the UI never sends.
        api.update_rag_settings(
            {
                "llm": {
                    "temperature": 0.5,
                    "max_tokens": 256,
                    "timeout_seconds": 30.0,
                }
            }
        )
        assert api.get_rag_settings()["providers"][0]["temperature"] == 0.5
        # The legacy update persists the v2 shape (providers + active id).
        connection = sqlite3.connect(api.data_directory / "infoworld.db")
        try:
            raw = connection.execute(
                "SELECT value FROM app_metadata WHERE key = ?",
                (RAG_SETTINGS_KEY,),
            ).fetchone()[0]
        finally:
            connection.close()
        stored = json.loads(raw)
        assert stored["version"] == 2
        assert stored["providers"][0]["id"] == "local"
        assert stored["active_provider"] == "local"

        # A UI save (no sampling fields) keeps the tuned values.
        _save(
            api,
            [_ui_payload(LlmProvider(id="local", kind="ollama", model="qwen2.5:7b"))],
            "local",
        )
        settings = api._service._rag_settings
        assert settings.providers[0].model == "qwen2.5:7b"
        assert settings.providers[0].temperature == pytest.approx(0.5)
        assert settings.providers[0].max_tokens == 256
        assert settings.providers[0].timeout_seconds == pytest.approx(30.0)
        assert api._service._chat_provider.model == "qwen2.5:7b"


def test_enabled_models_are_per_provider_and_consistent(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        saved = _save(
            api,
            [
                _go(
                    model="glm-4.6",
                    enabled_models=["glm-5.1", "glm-4.6"],
                ),
                _ollama(enabled_models=["qwen2.5"], model="qwen2.5"),
            ],
            "go",
        )
        assert _entry(saved, "go")["enabled_models"] == ["glm-5.1", "glm-4.6"]
        assert _entry(saved, "local")["enabled_models"] == ["qwen2.5"]

        # Switching the active provider keeps each provider's own pool.
        switched = _save(
            api,
            [
                _go(model="glm-4.6", enabled_models=["glm-5.1", "glm-4.6"]),
                _ollama(enabled_models=["qwen2.5"], model="qwen2.5"),
            ],
            "local",
        )
        assert _entry(switched, "go")["enabled_models"] == ["glm-5.1", "glm-4.6"]

        # The active model must belong to the provider's enabled pool.
        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(model="glm-4.6", enabled_models=["glm-5.1"])], "go")
        assert caught.value.field == "provider.model"

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(enabled_models="glm-5.1")], "go")
        assert caught.value.field == "provider.enabled_models"

        with pytest.raises(ValidationError) as caught:
            _save(api, [_go(model="m" * 300)], "go")
        assert caught.value.field == "provider.model"
        assert api.get_model_settings()["active_provider"] == "local"


# ----------------------------------------------------------------------
# list_models / test_model with an optional provider_id
# ----------------------------------------------------------------------
def test_list_models_uses_draft_endpoint_and_never_persists(
    tmp_path, monkeypatch
) -> None:
    calls: list[dict] = []

    def fake_get(url, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": headers, "timeout": timeout})
        return {"data": [{"id": "glm-5.1"}, {"id": "glm-4.6"}, {"id": "glm-5.1"}]}

    monkeypatch.setattr(http, "get_json", fake_get)
    with ApplicationAPI(tmp_path / "data") as api:
        before = _save(api, [_go()], "go")
        result = api.list_models(
            {
                "provider": "openai_compatible",
                "base_url": "https://draft.example/v1/",
                "api_key_env": "DRAFT_KEY",
                "api_key": "draft-key",
            }
        )

        assert result == {
            "provider": "openai_compatible",
            "models": ["glm-5.1", "glm-4.6"],
        }
        assert calls[0]["url"] == "https://draft.example/v1/models"
        assert calls[0]["headers"]["Authorization"] == "Bearer draft-key"
        assert calls[0]["timeout"] > 0

        # Discovery is read-only: the saved providers must be unchanged.
        current = api.get_model_settings()
        assert current == before
        assert "draft-key" not in json.dumps(result)


def test_list_models_ollama_tags_and_environment_key_fallback(
    tmp_path, monkeypatch
) -> None:
    calls: list[dict] = []

    def fake_get(url, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": headers})
        return {
            "models": [
                {"name": "qwen2.5:7b", "model": "qwen2.5:7b"},
                {"name": "llama3.2:3b"},
                {"name": ""},
            ]
        }

    monkeypatch.setattr(http, "get_json", fake_get)
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_ollama(model="qwen2.5:7b")], "local")
        result = api.list_models({})
        assert result == {
            "provider": "ollama",
            "models": ["qwen2.5:7b", "llama3.2:3b"],
        }
        assert calls[0]["url"] == "http://127.0.0.1:11434/api/tags"
        assert "Authorization" not in calls[0]["headers"]

    # A provider preset with an environment key sends that key as a header.
    calls.clear()
    monkeypatch.setenv("OPENCODE_API_KEY", "environment-discovery-key")

    def fake_openai_get(url, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": headers})
        return {"data": [{"id": "glm-5.1"}]}

    monkeypatch.setattr(http, "get_json", fake_openai_get)
    with ApplicationAPI(tmp_path / "environment") as api:
        _save(api, [_go()], "go")
        api.list_models({})
    assert calls[0]["url"] == "https://opencode.ai/inference/go/openai/v1/models"
    assert calls[0]["headers"]["Authorization"] == (
        "Bearer environment-discovery-key"
    )


def test_list_models_uses_the_provider_specific_stored_key(
    tmp_path, monkeypatch
) -> None:
    calls: list[dict] = []

    def fake_get(url, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": dict(headers or {})})
        return {"data": [{"id": "alt-model"}]}

    monkeypatch.setattr(http, "get_json", fake_get)
    monkeypatch.delenv("OPENCODE_API_KEY", raising=False)
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go(), _compat()], "go")
        api.update_model_provider_key(
            {"provider_id": "go", "api_key": "go-stored-key"}
        )
        api.update_model_provider_key(
            {"provider_id": "alt", "api_key": "alt-stored-key"}
        )

        # The drafted provider id selects its endpoint *and* its own key, not
        # the active provider's one.
        result = api.list_models({"provider_id": "alt"})
        assert result == {"provider": "openai_compatible", "models": ["alt-model"]}
        assert calls[-1]["url"] == "https://alt.example/v1/models"
        assert calls[-1]["headers"]["Authorization"] == "Bearer alt-stored-key"

        # An explicit draft key still wins.
        api.list_models({"provider_id": "alt", "api_key": "explicit-draft-key"})
        assert calls[-1]["headers"]["Authorization"] == "Bearer explicit-draft-key"

        # An unsaved provider id is ignored: no key is borrowed from the store.
        api.list_models(
            {
                "provider_id": "not-saved",
                "provider": "openai_compatible",
                "base_url": "https://draft.example/v1",
                "api_key_env": "",
            }
        )
        assert calls[-1]["url"] == "https://draft.example/v1/models"
        assert "Authorization" not in calls[-1]["headers"]


def test_list_models_rejects_offline_and_malformed_requests(
    tmp_path, monkeypatch
) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        with pytest.raises(ValidationError) as caught:
            api.list_models({})
        assert caught.value.code == "llm_unavailable"

        with pytest.raises(ValidationError):
            api.list_models({"provider": "openai_compatible"})

        with pytest.raises(ValidationError):
            api.list_models({"unknown": "value"})

        with pytest.raises(ValidationError):
            api.list_models(
                {
                    "provider": "openai_compatible",
                    "base_url": "ftp://example.test",
                }
            )

        with pytest.raises(ValidationError):
            api.list_models(
                {
                    "provider": "openai_compatible",
                    "base_url": "https://api.example.test/v1",
                    "api_key": 123,
                }
            )

        with pytest.raises(ValidationError):
            api.list_models({"provider_id": 123})

        monkeypatch.setattr(http, "get_json", lambda *args, **kwargs: {"nope": []})
        with pytest.raises(ChatError):
            api.list_models(
                {
                    "provider": "openai_compatible",
                    "base_url": "https://api.example.test/v1",
                }
            )


def test_list_models_redacts_credential_from_transport_errors(
    tmp_path, monkeypatch
) -> None:
    secret = "discovery-secret-that-must-not-leak"

    def fake_get(url, *, headers=None, timeout=30.0):
        raise InfoWorldError(f"untrusted endpoint echoed {headers['Authorization']}")

    monkeypatch.setattr(http, "get_json", fake_get)
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go()], "go")
        with pytest.raises(ChatError) as caught:
            api.list_models({"api_key": secret})

    assert secret not in str(caught.value)
    assert secret not in json.dumps(caught.value.details)
    assert "[redacted]" in str(caught.value)


def test_test_model_probes_draft_settings_and_redacts_errors(
    tmp_path, monkeypatch
) -> None:
    calls: list[dict] = []

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        calls.append(
            {
                "url": url,
                "payload": payload,
                "headers": dict(headers or {}),
            }
        )
        return {"choices": [{"message": {"content": "pong"}}]}

    monkeypatch.setattr(http, "post_json", fake_post)
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go()], "go")
        result = api.test_model(
            {
                "provider_id": "go",
                "provider": "opencode_go",
                "model": "deepseek-v4.1-flash",
                "base_url": "https://opencode.ai/inference/go/openai/v1",
                "api_key_env": "OPENCODE_API_KEY",
                "api_key": "probe-key",
            }
        )

        assert result == {
            "provider": "opencode_go",
            "model": "deepseek-v4.1-flash",
            "reply": "pong",
        }
        assert calls[0]["url"].endswith("/chat/completions")
        assert calls[0]["payload"]["model"] == "deepseek-v4.1-flash"
        assert calls[0]["payload"]["max_tokens"] <= 16
        assert calls[0]["headers"]["Authorization"] == "Bearer probe-key"
        assert calls[0]["headers"]["x-opencode-session"].startswith("ses_")
        assert "probe-key" not in json.dumps(result)

    secret = "probe-secret-that-must-not-leak"

    def fake_fail(url, payload, *, headers=None, timeout=30.0):
        raise InfoWorldError(
            f"untrusted endpoint echoed {headers['Authorization']}"
        )

    monkeypatch.setattr(http, "post_json", fake_fail)
    with ApplicationAPI(tmp_path / "failure") as api:
        with pytest.raises(ChatError) as caught:
            api.test_model(
                {
                    "provider": "opencode_go",
                    "model": "deepseek-v4.1-flash",
                    "base_url": "https://opencode.ai/inference/go/openai/v1",
                    "api_key": secret,
                }
            )
    assert secret not in str(caught.value)
    assert "[redacted]" in str(caught.value)


def test_test_model_uses_the_stored_key_for_provider_id(
    tmp_path, monkeypatch
) -> None:
    calls: list[dict] = []

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": dict(headers or {})})
        return {"choices": [{"message": {"content": "pong"}}]}

    monkeypatch.setattr(http, "post_json", fake_post)
    monkeypatch.delenv("OPENCODE_API_KEY", raising=False)
    with ApplicationAPI(tmp_path / "data") as api:
        _save(api, [_go(), _compat()], "go")
        api.update_model_provider_key(
            {"provider_id": "alt", "api_key": "alt-probe-key"}
        )

        result = api.test_model({"provider_id": "alt"})
        assert result == {
            "provider": "openai_compatible",
            "model": "alt-model",
            "reply": "pong",
        }
        assert calls[-1]["url"] == "https://alt.example/v1/chat/completions"
        assert calls[-1]["headers"]["Authorization"] == "Bearer alt-probe-key"

        api.update_model_provider_key(
            {"provider_id": "alt", "clear_api_key": True}
        )
        api.test_model({"provider_id": "alt"})
        assert "Authorization" not in calls[-1]["headers"]


def test_test_model_validates_draft_without_network(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        with pytest.raises(ValidationError) as caught:
            api.test_model({})
        assert caught.value.code == "llm_unavailable"

        with pytest.raises(ValidationError):
            api.test_model(
                {
                    "provider": "openai_compatible",
                    "base_url": "https://api.example.test/v1",
                }
            )
        with pytest.raises(ValidationError):
            api.test_model({"provider": "openai_compatible", "model": "gpt-4o"})
        with pytest.raises(ValidationError):
            api.test_model({"unknown": "value"})


# ----------------------------------------------------------------------
# ApplicationAPI / IPC surface
# ----------------------------------------------------------------------
def test_model_rpcs_are_whitelisted_and_never_return_key(tmp_path) -> None:
    secret = "rpc-secret-that-must-not-appear"
    with ApplicationAPI(tmp_path / "data") as api:
        direct = api.invoke(
            "save_model_providers",
            settings={"providers": [_go()], "active_provider": "go"},
        )
        assert direct["ok"] is True
        keyed = api.invoke(
            "update_model_provider_key",
            settings={"provider_id": "go", "api_key": secret},
        )
        assert keyed["ok"] is True
        assert secret not in json.dumps(direct)
        assert secret not in json.dumps(keyed)
        assert (
            api.invoke("get_model_settings")["data"]["providers"][0][
                "api_key_source"
            ]
            == "store"
        )

        dispatcher = CoreDispatcher(api, "t" * 48)
        request = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "get_model_settings",
            "params": {},
            "infoworld_token": "t" * 48,
        }
        outcome = dispatcher.handle_frame(json.dumps(request).encode("utf-8"))
        assert outcome.response["result"]["active_provider"] == "go"
        assert secret not in json.dumps(outcome.response)

        save_request = {
            "jsonrpc": "2.0",
            "id": 2,
            "method": "save_model_providers",
            "params": {
                "settings": {
                    "providers": [_go(label="RPC"), _ollama()],
                    "active_provider": "local",
                }
            },
            "infoworld_token": "t" * 48,
        }
        saved = dispatcher.handle_frame(json.dumps(save_request).encode("utf-8"))
        assert saved.response["result"]["active_provider"] == "local"

        key_request = {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "update_model_provider_key",
            "params": {"settings": {"provider_id": "local", "api_key": secret}},
            "infoworld_token": "t" * 48,
        }
        keyed = dispatcher.handle_frame(json.dumps(key_request).encode("utf-8"))
        assert secret not in json.dumps(keyed.response)
        assert (
            keyed.response["result"]["providers"][1]["api_key_source"] == "store"
        )

        # Both new methods require the settings envelope.
        missing = dispatcher.handle_frame(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "save_model_providers",
                    "params": {},
                    "infoworld_token": "t" * 48,
                }
            ).encode("utf-8")
        )
        assert missing.response["error"]["data"]["code"] == "invalid_params"

        # The superseded single-provider RPC is no longer exposed.
        with pytest.raises(ValueError):
            api.invoke("update_model_settings", settings={})
        legacy = dispatcher.handle_frame(
            json.dumps(
                {
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "update_model_settings",
                    "params": {"settings": {}},
                    "infoworld_token": "t" * 48,
                }
            ).encode("utf-8")
        )
        assert legacy.response["error"]["data"]["code"] == "method_not_found"


# ----------------------------------------------------------------------
# Legacy v1 migration end to end
# ----------------------------------------------------------------------
def test_v1_settings_and_legacy_key_migrate_on_startup(
    tmp_path, monkeypatch
) -> None:
    data_dir = tmp_path / "data"
    monkeypatch.delenv("OPENCODE_API_KEY", raising=False)
    db = Database(data_dir / "infoworld.db")
    try:
        with db.transaction() as conn:
            conn.execute(
                "INSERT INTO app_metadata(key, value) VALUES (?, ?)",
                (
                    RAG_SETTINGS_KEY,
                    json.dumps(
                        {
                            "version": 1,
                            "llm": {
                                "provider": "opencode_go",
                                "model": "deepseek-v4.1-flash",
                            },
                        }
                    ),
                ),
            )
    finally:
        db.close()
    SecretStore(data_dir).write_api_key("legacy-key-go")

    calls: list[dict] = []

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": dict(headers or {})})
        return {"choices": [{"message": {"content": "ok"}}]}

    monkeypatch.setattr(http, "post_json", fake_post)
    with ApplicationAPI(data_dir) as api:
        settings = api.get_model_settings()
        assert settings["active_provider"] == "opencode_go"
        assert [entry["id"] for entry in settings["providers"]] == [
            "opencode_go"
        ]
        assert settings["providers"][0]["api_key_source"] == "store"
        assert settings["providers"][0]["api_key_configured"] is True
        assert settings["available"] is True

        api._service._chat_provider.chat([{"role": "user", "content": "hello"}])
        assert calls[-1]["headers"]["Authorization"] == "Bearer legacy-key-go"

    entries = json.loads(
        (data_dir / "secrets.json").read_text(encoding="utf-8")
    )["secrets"]
    # The legacy entry is copied, never moved.
    assert {"llm_api_key", "llm_api_key:opencode_go"} <= set(entries)
    assert "legacy-key-go" not in json.dumps(entries)


def test_provider_added_after_migration_never_inherits_the_legacy_key(
    tmp_path, monkeypatch
) -> None:
    data_dir = tmp_path / "data"
    monkeypatch.delenv("OPENCODE_API_KEY", raising=False)
    db = Database(data_dir / "infoworld.db")
    try:
        with db.transaction() as conn:
            conn.execute(
                "INSERT INTO app_metadata(key, value) VALUES (?, ?)",
                (
                    RAG_SETTINGS_KEY,
                    json.dumps(
                        {"version": 1, "llm": {"provider": "opencode_go"}}
                    ),
                ),
            )
    finally:
        db.close()
    SecretStore(data_dir).write_api_key("legacy-single-provider-key")

    with ApplicationAPI(data_dir) as api:
        # The migrated provider owns a copy of the legacy key.
        assert _entry(api.get_model_settings(), "opencode_go")[
            "api_key_source"
        ] == "store"
        # Saving the provider list persists the v2 shape, so a later provider
        # is not treated as migrated even though the legacy entry remains.
        _save(
            api,
            [
                _go(id="opencode_go", model="deepseek-v4.1-flash"),
                _ollama(),
            ],
            "local",
        )

    with ApplicationAPI(data_dir) as api:
        settings = api.get_model_settings()
        assert _entry(settings, "opencode_go")["api_key_source"] == "store"
        assert _entry(settings, "local")["api_key_source"] == "none"
        assert _entry(settings, "local")["api_key_configured"] is False

    entries = json.loads(
        (data_dir / "secrets.json").read_text(encoding="utf-8")
    )["secrets"]
    assert "llm_api_key" in entries
    assert "llm_api_key:opencode_go" in entries
    assert "llm_api_key:local" not in entries
