"""Optional chat-model providers used for generated answers and tool calls.

The core never requires a model: the extractive answer mode and deterministic
agent plan work fully offline.  When a provider is configured, only
OpenAI-compatible ``/chat/completions`` and Ollama ``/api/chat`` endpoints are
supported; both are reached through the replaceable
:mod:`infoworld.rag.http` transport so unit tests never open sockets.

Responses are normalised into :class:`ChatReply` / :class:`ToolCall` values.
Tool-call arguments are parsed JSON objects; malformed arguments are rejected
rather than passed to a tool registry.

Model discovery (:func:`discover_models`) is a read-only extension of the same
adapters: OpenAI-compatible providers expose ``GET {base_url}/models`` and
Ollama exposes ``GET {base_url}/api/tags``.  Discovery never changes settings
and never returns a credential; transport failures are scrubbed exactly like
chat failures.
"""

from __future__ import annotations

import json
import os
import uuid
from dataclasses import dataclass
from typing import Any, Callable, Iterable, Mapping, Protocol, Sequence, runtime_checkable
from urllib.parse import urlsplit

from ..domain.errors import InfoWorldError
from . import http

__all__ = [
    "ChatCancelled",
    "ChatError",
    "ChatProvider",
    "ChatReply",
    "OllamaChat",
    "OpenAICompatibleChat",
    "ToolCall",
    "build_chat_provider",
    "chat_status",
    "discover_models",
    "probe_chat",
]

_MAX_MESSAGE_CHARS = 200_000
_MAX_REPLY_CHARS = 100_000
_MAX_TOOL_CALLS = 16
_MAX_STREAM_ERROR_CHARS = 300
_MAX_DISCOVERED_MODELS = 500
_MODEL_DISCOVERY_TIMEOUT = 20.0
_PROBE_TIMEOUT = 30.0
_PROBE_MAX_TOKENS = 16
_PROBE_REPLY_CHARS = 200


class ChatError(InfoWorldError):
    """A chat provider is unavailable or returned an unusable reply."""

    default_code = "llm_error"


class ChatCancelled(ChatError):
    """A streaming reply was stopped by the caller before it finished.

    ``partial_text`` carries everything the model already produced, so the
    engine can report the interrupted text as the run's cancelled answer.
    """

    default_code = "llm_cancelled"

    def __init__(self, partial_text: str = "") -> None:
        super().__init__("chat reply was cancelled")
        self.partial_text = partial_text if isinstance(partial_text, str) else ""


@dataclass(frozen=True, slots=True)
class ToolCall:
    """One model-requested tool invocation."""

    id: str
    name: str
    arguments: dict[str, Any]

    def __post_init__(self) -> None:
        if not isinstance(self.id, str) or not self.id.strip():
            object.__setattr__(self, "id", f"call_{abs(hash(self.name)):x}")
        if not isinstance(self.name, str) or not self.name.strip():
            raise ChatError("tool call has no name")
        if not isinstance(self.arguments, Mapping):
            raise ChatError("tool call arguments must be an object")
        object.__setattr__(self, "arguments", dict(self.arguments))


@dataclass(frozen=True, slots=True)
class ChatReply:
    """One model turn: final text and/or requested tool calls."""

    text: str | None = None
    tool_calls: tuple[ToolCall, ...] = ()

    def __post_init__(self) -> None:
        if self.text is not None and not isinstance(self.text, str):
            raise ChatError("chat reply text must be text")
        object.__setattr__(
            self, "tool_calls", tuple(self.tool_calls)
        )
        if len(self.tool_calls) > _MAX_TOOL_CALLS:
            raise ChatError("chat reply requested too many tool calls")


@runtime_checkable
class ChatProvider(Protocol):
    """Minimal chat-model contract used by the answer service and agent."""

    provider_id: str
    model: str
    supports_tools: bool

    def available(self) -> bool:
        """Return whether the provider is *configured* (no network probe)."""

    def chat(
        self,
        messages: Sequence[Mapping[str, Any]],
        *,
        tools: Sequence[Mapping[str, Any]] | None = None,
    ) -> ChatReply:
        """Return one model turn."""


class OpenAICompatibleChat:
    """``POST {base_url}/chat/completions`` on an OpenAI-compatible endpoint."""

    provider_id = "openai_compatible"
    supports_tools = True

    def __init__(
        self,
        *,
        base_url: str,
        model: str,
        api_key_env: str = "",
        temperature: float = 0.0,
        max_tokens: int = 1024,
        timeout: float = 60.0,
        api_key: str | None = None,
        provider_id: str = "openai_compatible",
    ) -> None:
        self.base_url = _base_url(base_url)
        self.model = _model(model)
        self.api_key_env = _env_name(api_key_env)
        self.temperature = float(temperature)
        self.max_tokens = int(max_tokens)
        self.timeout = float(timeout)
        # This private attribute is never part of a DTO or diagnostic payload.
        # ``None`` means compatibility fallback to the named environment var.
        self._api_key = api_key or None
        self.provider_id = provider_id
        # OpenCode uses a stable session ID for routing and prompt caching; Go
        # rejects chat requests without it.
        self._session_id = f"ses_{uuid.uuid4().hex}"
        self._uses_session = provider_id == "opencode_go" or _is_opencode_endpoint(
            self.base_url
        )

    def _session_headers(self) -> dict[str, str]:
        if not self._uses_session:
            return {}
        return {"x-opencode-session": self._session_id}

    def _credential(self) -> str:
        if self._api_key is not None:
            return self._api_key
        if self.api_key_env:
            return os.environ.get(self.api_key_env, "")
        return ""

    def available(self) -> bool:
        if not self.base_url or not self.model:
            return False
        if self.api_key_env and not self._credential():
            return False
        return True

    def chat(
        self,
        messages: Sequence[Mapping[str, Any]],
        *,
        tools: Sequence[Mapping[str, Any]] | None = None,
    ) -> ChatReply:
        if not self.available():
            raise ChatError(
                "chat provider is not configured",
                code="llm_unavailable",
                details={"provider": self.provider_id},
            )
        headers: dict[str, str] = self._session_headers()
        if self.api_key_env or self._api_key is not None:
            headers["Authorization"] = f"Bearer {self._credential()}"
        payload: dict[str, Any] = {
            "model": self.model,
            "messages": [_message_payload(message) for message in messages],
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
        }
        if tools:
            payload["tools"] = list(tools)
            payload["tool_choice"] = "auto"
        try:
            response = http.post_json(
                f"{self.base_url}/chat/completions",
                payload,
                headers=headers,
                timeout=self.timeout,
            )
        except InfoWorldError as exc:
            message = exc.message
            credential = self._credential()
            if credential:
                # An HTTP error body is untrusted and might echo a credential.
                message = message.replace(credential, "[redacted]")
            raise ChatError(
                message,
                code="llm_provider_error",
                details={"provider": self.provider_id},
            ) from None
        choices = response.get("choices")
        if not isinstance(choices, list) or not choices:
            raise ChatError(
                "chat endpoint returned no choices",
                code="llm_provider_error",
            )
        message = choices[0].get("message") if isinstance(choices[0], dict) else None
        if not isinstance(message, dict):
            raise ChatError(
                "chat endpoint returned an invalid message",
                code="llm_provider_error",
            )
        text = message.get("content")
        if text is not None and not isinstance(text, str):
            raise ChatError(
                "chat endpoint returned non-text content",
                code="llm_provider_error",
            )
        if isinstance(text, str) and len(text) > _MAX_REPLY_CHARS:
            text = text[:_MAX_REPLY_CHARS]
        return ChatReply(
            text=text.strip() if isinstance(text, str) else None,
            tool_calls=_tool_calls(message.get("tool_calls")),
        )

    def chat_stream(
        self,
        messages: Sequence[Mapping[str, Any]],
        *,
        tools: Sequence[Mapping[str, Any]] | None = None,
        on_text: Callable[[str], None] | None = None,
        cancel: Callable[[], bool] | None = None,
    ) -> ChatReply:
        """Stream one model turn from ``/chat/completions`` (SSE).

        ``on_text`` receives every content delta in order.  Tool-call
        fragments are accumulated by ``index`` and assembled into
        :class:`ToolCall` values exactly like the non-streaming path: partial
        or malformed JSON arguments raise :class:`ChatError` instead of ever
        reaching a tool registry.  A cancelled stream raises
        :class:`ChatCancelled` carrying the text received so far.
        """

        if not self.available():
            raise ChatError(
                "chat provider is not configured",
                code="llm_unavailable",
                details={"provider": self.provider_id},
            )
        _validate_stream_callbacks(on_text=on_text, cancel=cancel)
        headers: dict[str, str] = self._session_headers()
        if self.api_key_env or self._api_key is not None:
            headers["Authorization"] = f"Bearer {self._credential()}"
        headers["Accept"] = "text/event-stream"
        payload: dict[str, Any] = {
            "model": self.model,
            "messages": [_message_payload(message) for message in messages],
            "temperature": self.temperature,
            "max_tokens": self.max_tokens,
            "stream": True,
        }
        if tools:
            payload["tools"] = list(tools)
            payload["tool_choice"] = "auto"
        text = _StreamText(on_text)
        calls = _ToolCallAccumulator()
        try:
            with http.post_stream(
                f"{self.base_url}/chat/completions",
                payload,
                headers=headers,
                timeout=self.timeout,
                cancel=cancel,
            ) as lines:
                for line in lines:
                    if _consume_sse_line(line, text, calls):
                        break
        except http.HttpStreamCancelled:
            raise ChatCancelled(text.raw()) from None
        except ChatError:
            raise
        except InfoWorldError as exc:
            raise _stream_provider_error(
                exc,
                provider_id=self.provider_id,
                credential=self._credential(),
            ) from None
        return _stream_reply(text, calls)

    def list_models(self) -> tuple[str, ...]:
        """Return model IDs advertised by the endpoint's ``/models`` route."""

        if not self.base_url:
            raise ChatError(
                "base_url is not configured for model discovery",
                code="llm_unavailable",
                details={"provider": self.provider_id},
            )
        headers: dict[str, str] = self._session_headers()
        credential = self._credential()
        if credential:
            headers["Authorization"] = f"Bearer {credential}"
        return _discover_models(
            f"{self.base_url}/models",
            headers=headers,
            timeout=self.timeout,
            provider_id=self.provider_id,
            parse=_openai_model_ids,
        )


class OllamaChat:
    """``POST {base_url}/api/chat`` on a local Ollama server."""

    provider_id = "ollama"
    supports_tools = True

    def __init__(
        self,
        *,
        base_url: str = "http://127.0.0.1:11434",
        model: str,
        api_key_env: str = "",
        temperature: float = 0.0,
        max_tokens: int = 1024,
        timeout: float = 60.0,
        api_key: str | None = None,
    ) -> None:
        self.base_url = _base_url(base_url)
        self.model = _model(model)
        self.api_key_env = _env_name(api_key_env)
        self.temperature = float(temperature)
        self.max_tokens = int(max_tokens)
        self.timeout = float(timeout)
        self._api_key = api_key or None

    def _credential(self) -> str:
        if self._api_key is not None:
            return self._api_key
        if self.api_key_env:
            return os.environ.get(self.api_key_env, "")
        return ""

    def available(self) -> bool:
        # Ollama remains usable without authentication for a local server.
        return bool(self.base_url and self.model)

    def chat(
        self,
        messages: Sequence[Mapping[str, Any]],
        *,
        tools: Sequence[Mapping[str, Any]] | None = None,
    ) -> ChatReply:
        if not self.available():
            raise ChatError(
                "chat provider is not configured",
                code="llm_unavailable",
                details={"provider": self.provider_id},
            )
        headers: dict[str, str] = {}
        credential = self._credential()
        if credential:
            headers["Authorization"] = f"Bearer {credential}"
        payload: dict[str, Any] = {
            "model": self.model,
            "messages": [_message_payload(message) for message in messages],
            "stream": False,
            "options": {
                "temperature": self.temperature,
                "num_predict": self.max_tokens,
            },
        }
        if tools:
            payload["tools"] = list(tools)
        try:
            response = http.post_json(
                f"{self.base_url}/api/chat",
                payload,
                headers=headers,
                timeout=self.timeout,
            )
        except InfoWorldError as exc:
            message = exc.message
            credential = self._credential()
            if credential:
                message = message.replace(credential, "[redacted]")
            raise ChatError(
                message,
                code="llm_provider_error",
                details={"provider": self.provider_id},
            ) from None
        message = response.get("message")
        if not isinstance(message, dict):
            raise ChatError(
                "Ollama chat returned an invalid message",
                code="llm_provider_error",
            )
        text = message.get("content")
        if text is not None and not isinstance(text, str):
            raise ChatError(
                "Ollama chat returned non-text content",
                code="llm_provider_error",
            )
        if isinstance(text, str) and len(text) > _MAX_REPLY_CHARS:
            text = text[:_MAX_REPLY_CHARS]
        return ChatReply(
            text=text.strip() if isinstance(text, str) else None,
            tool_calls=_tool_calls(message.get("tool_calls")),
        )

    def chat_stream(
        self,
        messages: Sequence[Mapping[str, Any]],
        *,
        tools: Sequence[Mapping[str, Any]] | None = None,
        on_text: Callable[[str], None] | None = None,
        cancel: Callable[[], bool] | None = None,
    ) -> ChatReply:
        """Stream one model turn from ``/api/chat`` (NDJSON).

        Every ``message.content`` fragment is forwarded to ``on_text``;
        ``message.tool_calls`` objects are accumulated and parsed with the same
        validation as the non-streaming path.  Cancellation raises
        :class:`ChatCancelled` with the partial text.
        """

        if not self.available():
            raise ChatError(
                "chat provider is not configured",
                code="llm_unavailable",
                details={"provider": self.provider_id},
            )
        _validate_stream_callbacks(on_text=on_text, cancel=cancel)
        headers: dict[str, str] = {}
        credential = self._credential()
        if credential:
            headers["Authorization"] = f"Bearer {credential}"
        payload: dict[str, Any] = {
            "model": self.model,
            "messages": [_message_payload(message) for message in messages],
            "stream": True,
            "options": {
                "temperature": self.temperature,
                "num_predict": self.max_tokens,
            },
        }
        if tools:
            payload["tools"] = list(tools)
        text = _StreamText(on_text)
        calls = _ToolCallAccumulator()
        try:
            with http.post_stream(
                f"{self.base_url}/api/chat",
                payload,
                headers=headers,
                timeout=self.timeout,
                cancel=cancel,
            ) as lines:
                for line in lines:
                    if _consume_ndjson_line(
                        line, text, calls, credential=credential
                    ):
                        break
        except http.HttpStreamCancelled:
            raise ChatCancelled(text.raw()) from None
        except ChatError:
            raise
        except InfoWorldError as exc:
            raise _stream_provider_error(
                exc, provider_id=self.provider_id, credential=credential
            ) from None
        return _stream_reply(text, calls)

    def list_models(self) -> tuple[str, ...]:
        """Return locally installed model names from Ollama's ``/api/tags``."""

        headers: dict[str, str] = {}
        credential = self._credential()
        if credential:
            headers["Authorization"] = f"Bearer {credential}"
        return _discover_models(
            f"{self.base_url}/api/tags",
            headers=headers,
            timeout=self.timeout,
            provider_id=self.provider_id,
            parse=_ollama_model_ids,
        )


def discover_models(
    *,
    provider: str,
    base_url: str = "",
    api_key_env: str = "",
    api_key: str | None = None,
    timeout: float = _MODEL_DISCOVERY_TIMEOUT,
) -> tuple[str, ...]:
    """Ask a provider which models it serves, without persisting anything.

    The caller supplies the *draft* endpoint (possibly unsaved) and an optional
    write-only credential.  ``provider="none"`` is an intentional error: offline
    mode has no remote model list, and the UI keeps the action disabled.
    """

    if not isinstance(provider, str):
        raise ChatError("provider must be text", code="invalid_rag_settings")
    cleaned = provider.strip().lower()
    if cleaned in {"opencode_go", "openai_compatible"}:
        return OpenAICompatibleChat(
            base_url=base_url,
            model="",
            api_key_env=api_key_env,
            timeout=timeout,
            api_key=api_key,
            provider_id=cleaned,
        ).list_models()
    if cleaned == "ollama":
        return OllamaChat(
            base_url=base_url or "http://127.0.0.1:11434",
            model="",
            api_key_env=api_key_env,
            timeout=timeout,
            api_key=api_key,
        ).list_models()
    if cleaned == "none":
        raise ChatError(
            "offline mode has no model provider",
            code="llm_unavailable",
        )
    raise ChatError(
        "unknown chat provider",
        code="invalid_rag_settings",
        details={"provider": cleaned},
    )


def probe_chat(
    *,
    provider: str,
    model: str,
    base_url: str = "",
    api_key_env: str = "",
    api_key: str | None = None,
    timeout: float = _PROBE_TIMEOUT,
) -> str:
    """Send one tiny chat request and return the reply text (may be empty).

    This is the settings-page connection test: it exercises the same chat path
    the Agent uses (authentication, plan entitlement, model routing) without
    changing persisted settings.  Provider failures raise a scrubbed
    :class:`ChatError` so the caller can show the real reason.
    """

    if not isinstance(provider, str):
        raise ChatError("provider must be text", code="invalid_rag_settings")
    cleaned = provider.strip().lower()
    if not isinstance(model, str) or not model.strip():
        raise ChatError(
            "model is required for a connection test",
            code="invalid_rag_settings",
        )
    messages = [{"role": "user", "content": "ping"}]
    if cleaned in {"opencode_go", "openai_compatible"}:
        reply = OpenAICompatibleChat(
            base_url=base_url,
            model=model,
            api_key_env=api_key_env,
            temperature=0.0,
            max_tokens=_PROBE_MAX_TOKENS,
            timeout=timeout,
            api_key=api_key,
            provider_id=cleaned,
        ).chat(messages)
    elif cleaned == "ollama":
        reply = OllamaChat(
            base_url=base_url or "http://127.0.0.1:11434",
            model=model,
            api_key_env=api_key_env,
            temperature=0.0,
            max_tokens=_PROBE_MAX_TOKENS,
            timeout=timeout,
            api_key=api_key,
        ).chat(messages)
    elif cleaned == "none":
        raise ChatError(
            "offline mode has no model provider",
            code="llm_unavailable",
        )
    else:
        raise ChatError(
            "unknown chat provider",
            code="invalid_rag_settings",
            details={"provider": cleaned},
        )
    return (reply.text or "")[:_PROBE_REPLY_CHARS]


def build_chat_provider(
    settings: Any, *, api_key: str | None = None
) -> ChatProvider | None:
    """Build from non-secret settings plus an optional in-process credential."""

    provider = getattr(settings, "provider", "none")
    if provider == "none":
        return None
    model = getattr(settings, "model", "")
    base_url = getattr(settings, "base_url", "")
    api_key_env = getattr(settings, "api_key_env", "")
    temperature = getattr(settings, "temperature", 0.0)
    max_tokens = getattr(settings, "max_tokens", 1024)
    timeout = getattr(settings, "timeout_seconds", 60.0)
    if provider in {"opencode_go", "openai_compatible"}:
        return OpenAICompatibleChat(
            base_url=base_url,
            model=model,
            api_key_env=api_key_env,
            temperature=temperature,
            max_tokens=max_tokens,
            timeout=timeout,
            api_key=api_key,
            provider_id=provider,
        )
    if provider == "ollama":
        return OllamaChat(
            base_url=base_url or "http://127.0.0.1:11434",
            model=model,
            api_key_env=api_key_env,
            temperature=temperature,
            max_tokens=max_tokens,
            timeout=timeout,
            api_key=api_key,
        )
    raise ChatError(
        "unknown chat provider",
        code="invalid_rag_settings",
        details={"provider": str(provider)},
    )


def chat_status(settings: Any, *, api_key: str | None = None) -> dict[str, Any]:
    """Return configuration/availability metadata without any network probe."""

    provider = build_chat_provider(settings, api_key=api_key)
    if provider is None:
        return {
            "provider": "none",
            "model": None,
            "available": False,
            "tools": False,
        }
    return {
        "provider": provider.provider_id,
        "model": provider.model,
        "available": bool(provider.available()),
        "tools": bool(provider.supports_tools),
    }


# ----------------------------------------------------------------------
# Helpers
# ----------------------------------------------------------------------
def _discover_models(
    url: str,
    *,
    headers: Mapping[str, str],
    timeout: float,
    provider_id: str,
    parse: Callable[[Mapping[str, Any]], Iterable[Any]],
) -> tuple[str, ...]:
    """GET a model list, mapping transport failures to a scrubbed ChatError."""

    try:
        response = http.get_json(url, headers=headers, timeout=timeout)
    except InfoWorldError as exc:
        message = exc.message
        credential = _bearer_credential(headers)
        if credential:
            # Error bodies are untrusted and might echo the credential.
            message = message.replace(credential, "[redacted]")
        raise ChatError(
            message,
            code="llm_provider_error",
            details={"provider": provider_id},
        ) from None
    return _clean_model_ids(parse(response))


def _bearer_credential(headers: Mapping[str, str]) -> str:
    prefix = "Bearer "
    value = headers.get("Authorization", "")
    return value[len(prefix):] if value.startswith(prefix) else ""


def _is_opencode_endpoint(base_url: str) -> bool:
    """Return whether ``base_url`` points at OpenCode's Console gateway."""

    try:
        host = (urlsplit(base_url).hostname or "").lower()
    except ValueError:
        return False
    return host == "opencode.ai" or host.endswith(".opencode.ai")


def _openai_model_ids(response: Mapping[str, Any]) -> Iterable[Any]:
    data = response.get("data")
    if not isinstance(data, list):
        raise ChatError(
            "model endpoint returned an invalid model list",
            code="llm_provider_error",
        )
    return [item.get("id") for item in data if isinstance(item, Mapping)]


def _ollama_model_ids(response: Mapping[str, Any]) -> Iterable[Any]:
    data = response.get("models")
    if not isinstance(data, list):
        raise ChatError(
            "Ollama returned an invalid model list",
            code="llm_provider_error",
        )
    names: list[Any] = []
    for item in data:
        if isinstance(item, Mapping):
            names.append(item.get("name") or item.get("model"))
    return names


def _clean_model_ids(values: Iterable[Any]) -> tuple[str, ...]:
    models: list[str] = []
    for value in values:
        if not isinstance(value, str):
            continue
        cleaned = value.strip()
        if not cleaned or cleaned in models:
            continue
        models.append(cleaned)
        if len(models) >= _MAX_DISCOVERED_MODELS:
            break
    return tuple(models)


def _message_payload(message: Mapping[str, Any]) -> dict[str, Any]:
    if not isinstance(message, Mapping):
        raise ChatError("chat message must be an object")
    role = message.get("role")
    if role not in {"system", "user", "assistant", "tool"}:
        raise ChatError("chat message has an invalid role")
    content = message.get("content")
    if content is not None and not isinstance(content, str):
        content = json.dumps(content, ensure_ascii=False)
    if isinstance(content, str) and len(content) > _MAX_MESSAGE_CHARS:
        raise ChatError("chat message is too long")
    payload: dict[str, Any] = {"role": role}
    if content is not None:
        payload["content"] = content
    for key in ("name", "tool_call_id", "tool_calls"):
        if key in message and message[key] is not None:
            if key == "tool_calls":
                payload[key] = list(message[key])
            else:
                payload[key] = message[key]
    return payload


def _tool_calls(raw: Any) -> tuple[ToolCall, ...]:
    if raw is None:
        return ()
    if not isinstance(raw, list):
        raise ChatError("chat endpoint returned malformed tool calls")
    calls: list[ToolCall] = []
    for index, item in enumerate(raw):
        if not isinstance(item, dict):
            raise ChatError("chat endpoint returned a malformed tool call")
        function = item.get("function")
        if not isinstance(function, dict):
            raise ChatError("chat endpoint returned a malformed tool call")
        name = function.get("name")
        arguments = function.get("arguments")
        if isinstance(arguments, str):
            try:
                arguments = json.loads(arguments) if arguments.strip() else {}
            except json.JSONDecodeError:
                raise ChatError(
                    "chat endpoint returned invalid tool arguments"
                ) from None
        if arguments is None:
            arguments = {}
        if not isinstance(arguments, dict):
            raise ChatError("tool arguments must be an object")
        if not isinstance(name, str) or not name.strip():
            raise ChatError("tool call has no name")
        call_id = item.get("id")
        if not isinstance(call_id, str) or not call_id.strip():
            call_id = f"call_{index}"
        calls.append(ToolCall(id=call_id, name=name.strip(), arguments=arguments))
    if len(calls) > _MAX_TOOL_CALLS:
        raise ChatError("chat endpoint requested too many tool calls")
    return tuple(calls)


def _base_url(value: str) -> str:
    if not isinstance(value, str):
        raise ChatError("base_url must be text", code="invalid_rag_settings")
    cleaned = value.strip().rstrip("/")
    if cleaned and not cleaned.lower().startswith(("http://", "https://")):
        raise ChatError(
            "base_url must start with http:// or https://",
            code="invalid_rag_settings",
        )
    return cleaned


def _model(value: str) -> str:
    if not isinstance(value, str):
        raise ChatError("model must be text", code="invalid_rag_settings")
    return value.strip()


def _env_name(value: str) -> str:
    if not isinstance(value, str):
        raise ChatError("api_key_env must be text", code="invalid_rag_settings")
    cleaned = value.strip()
    if cleaned and (
        not cleaned.replace("_", "").isalnum() or cleaned[0].isdigit()
    ):
        raise ChatError(
            "api_key_env must be an environment variable name",
            code="invalid_rag_settings",
        )
    return cleaned


# ----------------------------------------------------------------------
# Streaming helpers
# ----------------------------------------------------------------------
class _StreamText:
    """Incremental reply text with a hard character cap.

    The cap mirrors :data:`_MAX_REPLY_CHARS` so a runaway stream cannot grow
    the reply (or the event log built from it) without bound.
    """

    def __init__(self, on_text: Callable[[str], None] | None = None) -> None:
        self._on_text = on_text
        self._parts: list[str] = []
        self._chars = 0

    def add(self, text: Any) -> None:
        if not isinstance(text, str) or not text:
            return
        remaining = _MAX_REPLY_CHARS - self._chars
        if remaining <= 0:
            return
        piece = text[:remaining]
        self._parts.append(piece)
        self._chars += len(piece)
        if self._on_text is not None:
            self._on_text(piece)

    def raw(self) -> str:
        return "".join(self._parts)


class _ToolCallAccumulator:
    """Collects incremental tool-call fragments keyed by ``index``."""

    def __init__(self) -> None:
        self._calls: dict[int, dict[str, str]] = {}

    def add(self, raw: Any) -> None:
        if raw is None:
            return
        if not isinstance(raw, list):
            raise ChatError(
                "chat endpoint returned malformed tool calls",
                code="llm_provider_error",
            )
        for position, item in enumerate(raw):
            if not isinstance(item, dict):
                raise ChatError(
                    "chat endpoint returned a malformed tool call",
                    code="llm_provider_error",
                )
            index = item.get("index", position)
            if (
                isinstance(index, bool)
                or not isinstance(index, int)
                or index < 0
            ):
                raise ChatError(
                    "chat endpoint returned a malformed tool call",
                    code="llm_provider_error",
                )
            if index >= _MAX_TOOL_CALLS:
                raise ChatError(
                    "chat endpoint requested too many tool calls",
                    code="llm_provider_error",
                )
            entry = self._calls.setdefault(
                index, {"id": "", "name": "", "arguments": ""}
            )
            call_id = item.get("id")
            if isinstance(call_id, str):
                entry["id"] += call_id
            function = item.get("function")
            if function is None:
                continue
            if not isinstance(function, dict):
                raise ChatError(
                    "chat endpoint returned a malformed tool call",
                    code="llm_provider_error",
                )
            name = function.get("name")
            if isinstance(name, str):
                entry["name"] += name
            arguments = function.get("arguments")
            if isinstance(arguments, str):
                entry["arguments"] += arguments
            elif isinstance(arguments, (dict, list)):
                try:
                    entry["arguments"] = json.dumps(
                        arguments, ensure_ascii=False
                    )
                except (TypeError, ValueError):
                    raise ChatError(
                        "chat endpoint returned invalid tool arguments",
                        code="llm_provider_error",
                    ) from None

    def build(self) -> tuple[ToolCall, ...]:
        if not self._calls:
            return ()
        raw: list[dict[str, Any]] = []
        for index in sorted(self._calls):
            entry = self._calls[index]
            raw.append(
                {
                    "id": entry["id"] or f"call_{index}",
                    "function": {
                        "name": entry["name"],
                        "arguments": entry["arguments"],
                    },
                }
            )
        # Reuse the non-streaming parser so malformed/missing arguments are
        # rejected with the exact same ChatError semantics.
        return _tool_calls(raw)


def _validate_stream_callbacks(
    *,
    on_text: Callable[[str], None] | None,
    cancel: Callable[[], bool] | None,
) -> None:
    if on_text is not None and not callable(on_text):
        raise ChatError("on_text must be callable")
    if cancel is not None and not callable(cancel):
        raise ChatError("cancel must be callable")


def _consume_sse_line(
    line: str, text: _StreamText, calls: _ToolCallAccumulator
) -> bool:
    """Consume one SSE line; return ``True`` after the ``[DONE]`` marker."""

    stripped = line.strip()
    if not stripped or stripped.startswith(":"):
        # Blank separators and comments (keep-alives) carry no payload.
        return False
    if not stripped.startswith("data:"):
        return False
    data = stripped[len("data:"):].strip()
    if not data:
        return False
    if data == "[DONE]":
        return True
    try:
        chunk = json.loads(data)
    except json.JSONDecodeError:
        raise ChatError(
            "chat endpoint returned invalid JSON stream",
            code="llm_provider_error",
        ) from None
    if not isinstance(chunk, dict):
        raise ChatError(
            "chat endpoint returned unexpected stream data",
            code="llm_provider_error",
        )
    choices = chunk.get("choices")
    if not isinstance(choices, list) or not choices:
        return False
    first = choices[0]
    if not isinstance(first, dict):
        return False
    delta = first.get("delta")
    if not isinstance(delta, dict):
        return False
    content = delta.get("content")
    if content is not None and not isinstance(content, str):
        raise ChatError(
            "chat endpoint returned non-text content",
            code="llm_provider_error",
        )
    text.add(content)
    calls.add(delta.get("tool_calls"))
    return False


def _consume_ndjson_line(
    line: str,
    text: _StreamText,
    calls: _ToolCallAccumulator,
    *,
    credential: str,
) -> bool:
    """Consume one Ollama NDJSON line; return ``True`` once ``done`` is set."""

    stripped = line.strip()
    if not stripped:
        return False
    try:
        chunk = json.loads(stripped)
    except json.JSONDecodeError:
        raise ChatError(
            "Ollama chat returned invalid JSON stream",
            code="llm_provider_error",
        ) from None
    if not isinstance(chunk, dict):
        raise ChatError(
            "Ollama chat returned unexpected stream data",
            code="llm_provider_error",
        )
    error = chunk.get("error")
    if isinstance(error, str) and error.strip():
        message = error.strip()[:_MAX_STREAM_ERROR_CHARS]
        if credential:
            message = message.replace(credential, "[redacted]")
        raise ChatError(
            "Ollama chat stream reported an error: " + message,
            code="llm_provider_error",
            details={"provider": "ollama"},
        )
    message = chunk.get("message")
    if isinstance(message, dict):
        content = message.get("content")
        if content is not None and not isinstance(content, str):
            raise ChatError(
                "Ollama chat returned non-text content",
                code="llm_provider_error",
            )
        text.add(content)
        calls.add(message.get("tool_calls"))
    return chunk.get("done") is True


def _stream_reply(
    text: _StreamText, calls: _ToolCallAccumulator
) -> ChatReply:
    raw = text.raw()
    return ChatReply(
        text=raw.strip() if raw else None,
        tool_calls=calls.build(),
    )


def _stream_provider_error(
    exc: InfoWorldError, *, provider_id: str, credential: str
) -> ChatError:
    """Map a transport failure to the same scrubbed error as ``chat()``."""

    message = exc.message
    if credential:
        message = message.replace(credential, "[redacted]")
    return ChatError(
        message,
        code="llm_provider_error",
        details={"provider": provider_id},
    )
