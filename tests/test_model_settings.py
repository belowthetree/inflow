"""Desktop model settings, OpenCode Go, and credential-boundary tests."""

from __future__ import annotations

import json
import sqlite3

import pytest

from infoworld.api import ApplicationAPI
from infoworld.domain.errors import InfoWorldError, ValidationError
from infoworld.ipc.protocol import CoreDispatcher
from infoworld.rag import http
from infoworld.rag.chat import ChatError, build_chat_provider
from infoworld.rag.settings import LlmSettings
from infoworld.storage.secrets import MAX_API_KEY_CHARS


def _mapping_keys(value) -> set[str]:
    if isinstance(value, dict):
        return set(value) | {
            child for item in value.values() for child in _mapping_keys(item)
        }
    if isinstance(value, (list, tuple)):
        return {child for item in value for child in _mapping_keys(item)}
    return set()


def test_default_model_is_offline_even_with_opencode_environment_key(
    tmp_path, monkeypatch
) -> None:
    monkeypatch.setenv("OPENCODE_API_KEY", "environment-must-not-enable-cloud")
    with ApplicationAPI(tmp_path / "data") as api:
        payload = api.get_model_settings()

    assert payload == {
        "provider": "none",
        "model": "",
        "enabled_models": [],
        "base_url": "",
        "api_key_env": "",
        "api_key_configured": False,
        "api_key_source": "none",
        "available": False,
    }


def test_model_key_lifecycle_store_priority_and_secret_hygiene(
    tmp_path, monkeypatch
) -> None:
    data_dir = tmp_path / "data"
    environment_key = "environment-key-not-in-dto"
    stored_key = "stored-key-not-in-dto"
    monkeypatch.setenv("OPENCODE_API_KEY", environment_key)

    with ApplicationAPI(data_dir) as api:
        enabled = api.update_model_settings({"provider": "opencode_go"})
        assert enabled["provider"] == "opencode_go"
        assert enabled["model"] == "deepseek-v4.1-flash"
        assert enabled["base_url"] == "https://opencode.ai/inference/go/openai/v1"
        assert enabled["api_key_env"] == "OPENCODE_API_KEY"
        assert enabled["api_key_source"] == "environment"
        assert enabled["available"] is True

        stored = api.update_model_settings({"api_key": stored_key})
        assert stored["api_key_configured"] is True
        assert stored["api_key_source"] == "store"
        assert stored["available"] is True
        assert "api_key" not in stored
        assert stored_key not in json.dumps(stored)
        assert environment_key not in json.dumps(stored)

        # Empty means no change, not deletion.
        assert api.update_model_settings({"api_key": ""})["api_key_source"] == "store"

        # Disabling a provider does not implicitly delete its credential.
        disabled = api.update_model_settings({"provider": "none"})
        assert disabled["provider"] == "none"
        assert disabled["available"] is False
        assert disabled["api_key_source"] == "store"
        assert api.update_model_settings({"provider": "opencode_go"})[
            "api_key_source"
        ] == "store"

        raw_secret_file = (data_dir / "secrets.json").read_text(encoding="utf-8")
        assert stored_key not in raw_secret_file
        assert environment_key not in raw_secret_file
        assert json.loads(raw_secret_file)["secrets"]["llm_api_key"][
            "protection"
        ] in {"dpapi_current_user", "none"}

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

        # Explicit clear removes the store entry and exposes the env fallback.
        cleared = api.update_model_settings({"clear_api_key": True})
        assert cleared["api_key_source"] == "environment"
        assert cleared["available"] is True
        entries = json.loads((data_dir / "secrets.json").read_text(encoding="utf-8"))
        assert "llm_api_key" not in entries["secrets"]

        monkeypatch.delenv("OPENCODE_API_KEY")
        unavailable = api.get_model_settings()
        assert unavailable["api_key_configured"] is False
        assert unavailable["api_key_source"] == "none"
        assert unavailable["available"] is False


def test_model_update_validation_never_echoes_secret(tmp_path) -> None:
    secret = "unique-validation-secret-" + "x" * MAX_API_KEY_CHARS
    with ApplicationAPI(tmp_path / "data") as api:
        with pytest.raises(ValidationError) as caught:
            api.update_model_settings({"api_key": secret})
        rendered = str(caught.value) + json.dumps(caught.value.details)
        assert secret not in rendered
        assert "unique-validation-secret" not in rendered

        with pytest.raises(ValidationError):
            api.update_model_settings(
                {"provider": "opencode_go", "api_key": "new", "clear_api_key": True}
            )
        with pytest.raises(ValidationError):
            api.update_model_settings({"api_key": 123})
        with pytest.raises(ValidationError):
            api.update_model_settings({"clear_api_key": 1})
        with pytest.raises(ValidationError):
            api.update_model_settings({"unknown": "value"})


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


def test_ollama_model_update_wires_store_key_into_live_provider(
    tmp_path, monkeypatch
) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        result = api.update_model_settings(
            {
                "provider": "ollama",
                "model": "qwen2.5",
                "api_key_env": "OLLAMA_TEST_KEY",
                "api_key": "ollama-live-store-key",
            }
        )
        assert result["api_key_source"] == "store"
        provider = api._service._chat_provider
        calls: list[dict] = []

        def fake_post(url, payload, *, headers=None, timeout=30.0):
            calls.append({"headers": headers})
            return {"message": {"content": "ok"}}

        monkeypatch.setattr(http, "post_json", fake_post)
        provider.chat([{"role": "user", "content": "hello"}])
        assert calls[0]["headers"]["Authorization"] == (
            "Bearer ollama-live-store-key"
        )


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


def test_model_rpcs_are_whitelisted_and_never_return_key(tmp_path) -> None:
    secret = "rpc-secret-that-must-not-appear"
    with ApplicationAPI(tmp_path / "data") as api:
        direct = api.invoke(
            "update_model_settings",
            settings={"provider": "opencode_go", "api_key": secret},
        )
        assert direct["ok"] is True
        assert secret not in json.dumps(direct)
        assert api.invoke("get_model_settings")["data"]["api_key_source"] == "store"

        dispatcher = CoreDispatcher(api, "t" * 48)
        request = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "get_model_settings",
            "params": {},
            "infoworld_token": "t" * 48,
        }
        outcome = dispatcher.handle_frame(json.dumps(request).encode("utf-8"))
        assert outcome.response["result"]["provider"] == "opencode_go"
        assert secret not in json.dumps(outcome.response)


def test_list_models_uses_draft_endpoint_and_never_persists(
    tmp_path, monkeypatch
) -> None:
    calls: list[dict] = []

    def fake_get(url, *, headers=None, timeout=30.0):
        calls.append({"url": url, "headers": headers, "timeout": timeout})
        return {"data": [{"id": "glm-5.1"}, {"id": "glm-4.6"}, {"id": "glm-5.1"}]}

    monkeypatch.setattr(http, "get_json", fake_get)
    with ApplicationAPI(tmp_path / "data") as api:
        api.update_model_settings({"provider": "opencode_go"})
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

        # Discovery is read-only: the saved provider must be unchanged.
        current = api.get_model_settings()
        assert current["provider"] == "opencode_go"
        assert current["model"] == "deepseek-v4.1-flash"
        assert current["base_url"] == "https://opencode.ai/inference/go/openai/v1"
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
        api.update_model_settings({"provider": "ollama", "model": "qwen2.5:7b"})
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
        api.update_model_settings({"provider": "opencode_go"})
        api.list_models({})
    assert calls[0]["headers"]["Authorization"] == (
        "Bearer environment-discovery-key"
    )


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
        api.update_model_settings({"provider": "opencode_go"})
        with pytest.raises(ChatError) as caught:
            api.list_models({"api_key": secret})

    assert secret not in str(caught.value)
    assert secret not in json.dumps(caught.value.details)
    assert "[redacted]" in str(caught.value)


def test_http_json_requests_identify_infoworld(monkeypatch) -> None:
    requests = []

    class _Response:
        def __enter__(self):
            return self

        def __exit__(self, *args):
            return False

        def read(self, limit=-1):
            return b'{"ok": true}'

    def fake_urlopen(request, timeout=None):
        requests.append(request)
        return _Response()

    monkeypatch.setattr(http.urllib.request, "urlopen", fake_urlopen)

    assert http.post_json("https://example.test/v1/chat/completions", {"x": 1}) == {
        "ok": True
    }
    assert http.get_json("https://example.test/v1/models") == {"ok": True}
    for request in requests:
        assert request.get_header("User-agent") == http.USER_AGENT
        assert "InfoWorld" in http.USER_AGENT

    # An explicit caller header wins over the client default.
    http.get_json(
        "https://example.test/v1/models",
        headers={"User-Agent": "custom-client/1.0"},
    )
    assert requests[-1].get_header("User-agent") == "custom-client/1.0"


def test_opencode_requests_send_a_stable_session_header(monkeypatch) -> None:
    posts: list[dict] = []
    gets: list[dict] = []

    def fake_post(url, payload, *, headers=None, timeout=30.0):
        posts.append({"url": url, "headers": dict(headers or {})})
        return {"choices": [{"message": {"content": "ok"}}]}

    def fake_get(url, *, headers=None, timeout=30.0):
        gets.append({"url": url, "headers": dict(headers or {})})
        return {"data": [{"id": "deepseek-v4.1-flash"}]}

    monkeypatch.setattr(http, "post_json", fake_post)
    monkeypatch.setattr(http, "get_json", fake_get)

    provider = build_chat_provider(
        LlmSettings(provider="opencode_go"), api_key="stored-key"
    )
    provider.chat([{"role": "user", "content": "one"}])
    provider.chat([{"role": "user", "content": "two"}])
    session = posts[0]["headers"]["x-opencode-session"]
    assert session.startswith("ses_")
    # The session is stable for the provider instance so routing/caching work.
    assert posts[1]["headers"]["x-opencode-session"] == session
    provider.list_models()
    assert gets[-1]["headers"]["x-opencode-session"] == session

    generic = build_chat_provider(
        LlmSettings(
            provider="openai_compatible",
            model="gpt-4o",
            base_url="https://api.example.test/v1",
        ),
        api_key="stored-key",
    )
    generic.chat([{"role": "user", "content": "three"}])
    assert "x-opencode-session" not in posts[-1]["headers"]

    # A custom OpenAI-compatible configuration pointed at OpenCode also gets
    # the session header that the Console gateway expects.
    console = build_chat_provider(
        LlmSettings(
            provider="openai_compatible",
            model="deepseek-v4.1-flash",
            base_url="https://opencode.ai/inference/openai/v1",
        ),
        api_key="stored-key",
    )
    console.chat([{"role": "user", "content": "four"}])
    assert posts[-1]["headers"]["x-opencode-session"].startswith("ses_")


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
        api.update_model_settings({"provider": "opencode_go"})
        result = api.test_model(
            {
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


def test_test_model_rpc_is_whitelisted_and_hides_draft_key(
    tmp_path, monkeypatch
) -> None:
    secret = "rpc-probe-secret-that-must-not-appear"
    monkeypatch.setattr(
        http,
        "post_json",
        lambda *args, **kwargs: {"choices": [{"message": {"content": "pong"}}]},
    )
    with ApplicationAPI(tmp_path / "data") as api:
        dispatcher = CoreDispatcher(api, "t" * 48)
        request = {
            "jsonrpc": "2.0",
            "id": 3,
            "method": "test_model",
            "params": {
                "settings": {
                    "provider": "opencode_go",
                    "model": "deepseek-v4.1-flash",
                    "base_url": "https://opencode.ai/inference/go/openai/v1",
                    "api_key": secret,
                }
            },
            "infoworld_token": "t" * 48,
        }
        outcome = dispatcher.handle_frame(json.dumps(request).encode("utf-8"))

    assert outcome.response["result"] == {
        "provider": "opencode_go",
        "model": "deepseek-v4.1-flash",
        "reply": "pong",
    }
    assert secret not in json.dumps(outcome.response)


def test_enabled_models_persist_and_stay_consistent(tmp_path) -> None:
    with ApplicationAPI(tmp_path / "data") as api:
        api.update_model_settings({"provider": "opencode_go"})
        saved = api.update_model_settings(
            {"model": "glm-4.6", "enabled_models": ["glm-5.1", "glm-4.6"]}
        )
        assert saved["enabled_models"] == ["glm-5.1", "glm-4.6"]
        assert api.get_model_settings()["enabled_models"] == [
            "glm-5.1",
            "glm-4.6",
        ]

        # The active model must belong to the enabled pool.
        with pytest.raises(ValidationError) as caught:
            api.update_model_settings({"enabled_models": ["glm-5.1"]})
        assert caught.value.field == "llm.model"

        # Switching providers drops a pool that belongs to the old provider.
        switched = api.update_model_settings(
            {"provider": "ollama", "model": "qwen2.5"}
        )
        assert switched["enabled_models"] == []

        reopened = api.update_model_settings(
            {"model": "qwen2.5", "enabled_models": ["qwen2.5"]}
        )
        assert reopened["enabled_models"] == ["qwen2.5"]

        offline = api.update_model_settings({"provider": "none"})
        assert offline["enabled_models"] == []

        with pytest.raises(ValidationError):
            api.update_model_settings(
                {"provider": "opencode_go", "enabled_models": "glm-5.1"}
            )
        with pytest.raises(ValidationError):
            api.update_model_settings(
                {
                    "provider": "opencode_go",
                    "enabled_models": ["m" * 300],
                }
            )


def test_list_models_rpc_is_whitelisted_and_hides_draft_key(
    tmp_path, monkeypatch
) -> None:
    secret = "rpc-draft-secret-that-must-not-appear"
    monkeypatch.setattr(
        http, "get_json", lambda *args, **kwargs: {"data": [{"id": "model-a"}]}
    )
    with ApplicationAPI(tmp_path / "data") as api:
        dispatcher = CoreDispatcher(api, "t" * 48)
        request = {
            "jsonrpc": "2.0",
            "id": 2,
            "method": "list_models",
            "params": {
                "settings": {
                    "provider": "openai_compatible",
                    "base_url": "https://api.example.test/v1",
                    "api_key": secret,
                }
            },
            "infoworld_token": "t" * 48,
        }
        outcome = dispatcher.handle_frame(json.dumps(request).encode("utf-8"))

    assert outcome.response["result"] == {
        "provider": "openai_compatible",
        "models": ["model-a"],
    }
    assert secret not in json.dumps(outcome.response)

