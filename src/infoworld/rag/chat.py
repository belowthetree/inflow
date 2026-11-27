"""Optional chat-model providers used for generated answers and tool calls.

The core never requires a model: the extractive answer mode and deterministic
agent plan work fully offline.  When a provider is configured, only
OpenAI-compatible ``/chat/completions`` and Ollama ``/api/chat`` endpoints are
supported; both are reached through the replaceable
:mod:`infoworld.rag.http` transport so unit tests never open sockets.

Responses are normalised into :class:`ChatReply` / :class:`ToolCall` values.
Tool-call arguments are parsed JSON objects; malformed arguments are rejected
rather than passed to a tool registry.
"""

from __future__ import annotations

import json
import os
from dataclasses import dataclass
from typing import Any, Mapping, Protocol, Sequence, runtime_checkable

from ..domain.errors import InfoWorldError
from . import http

__all__ = [
    "ChatError",
    "ChatProvider",
    "ChatReply",
    "OllamaChat",
    "OpenAICompatibleChat",
    "ToolCall",
    "build_chat_provider",
    "chat_status",
]

_MAX_MESSAGE_CHARS = 200_000
_MAX_REPLY_CHARS = 100_000
_MAX_TOOL_CALLS = 16


class ChatError(InfoWorldError):
    """A chat provider is unavailable or returned an unusable reply."""

    default_code = "llm_error"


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
    ) -> None:
        self.base_url = _base_url(base_url)
        self.model = _model(model)
        self.api_key_env = _env_name(api_key_env)
        self.temperature = float(temperature)
        self.max_tokens = int(max_tokens)
        self.timeout = float(timeout)

    def available(self) -> bool:
        if not self.base_url or not self.model:
            return False
        if self.api_key_env and not os.environ.get(self.api_key_env):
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
        headers: dict[str, str] = {}
        if self.api_key_env:
            headers["Authorization"] = (
                f"Bearer {os.environ.get(self.api_key_env, '')}"
            )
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
            raise ChatError(
                exc.message,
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
    ) -> None:
        self.base_url = _base_url(base_url)
        self.model = _model(model)
        self.api_key_env = _env_name(api_key_env)
        self.temperature = float(temperature)
        self.max_tokens = int(max_tokens)
        self.timeout = float(timeout)

    def available(self) -> bool:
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
        if self.api_key_env and os.environ.get(self.api_key_env):
            headers["Authorization"] = (
                f"Bearer {os.environ.get(self.api_key_env, '')}"
            )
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
            raise ChatError(
                exc.message,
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


def build_chat_provider(settings: Any) -> ChatProvider | None:
    """Build a chat provider from ``LlmSettings``; ``None`` when disabled."""

    provider = getattr(settings, "provider", "none")
    if provider == "none":
        return None
    model = getattr(settings, "model", "")
    base_url = getattr(settings, "base_url", "")
    api_key_env = getattr(settings, "api_key_env", "")
    temperature = getattr(settings, "temperature", 0.0)
    max_tokens = getattr(settings, "max_tokens", 1024)
    timeout = getattr(settings, "timeout_seconds", 60.0)
    if provider == "openai_compatible":
        return OpenAICompatibleChat(
            base_url=base_url,
            model=model,
            api_key_env=api_key_env,
            temperature=temperature,
            max_tokens=max_tokens,
            timeout=timeout,
        )
    if provider == "ollama":
        return OllamaChat(
            base_url=base_url or "http://127.0.0.1:11434",
            model=model,
            api_key_env=api_key_env,
            temperature=temperature,
            max_tokens=max_tokens,
            timeout=timeout,
        )
    raise ChatError(
        "unknown chat provider",
        code="invalid_rag_settings",
        details={"provider": str(provider)},
    )


def chat_status(settings: Any) -> dict[str, Any]:
    """Return configuration/availability metadata without any network probe."""

    provider = build_chat_provider(settings)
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
