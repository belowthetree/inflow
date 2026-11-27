"""Streaming transport and chat-adapter tests.

No test opens a socket: ``chat_stream`` tests replace ``http.post_stream`` with
an in-memory iterable/context-manager, and the transport tests replace
``urllib.request.urlopen`` with a fake raw response.
"""

from __future__ import annotations

import io
import json
import urllib.error
import urllib.request

import pytest

from infoworld.rag import http
from infoworld.rag.chat import (
    ChatCancelled,
    ChatError,
    OllamaChat,
    OpenAICompatibleChat,
)

MESSAGES = [{"role": "user", "content": "hello"}]


class FakeStreamResponse:
    """Context-managing line iterable mirroring ``http.post_stream``."""

    def __init__(self, lines, *, cancel=None, error=None) -> None:
        self.lines = list(lines)
        self._cancel = cancel
        self._error = error
        self.entered = False
        self.exited = False

    def __enter__(self) -> "FakeStreamResponse":
        self.entered = True
        return self

    def __exit__(self, *exc_info) -> bool:
        self.exited = True
        return False

    def __iter__(self):
        if self._error is not None:
            raise self._error
        for line in self.lines:
            if self._cancel is not None and self._cancel():
                raise http.HttpStreamCancelled()
            yield line


def _patch_stream(
    monkeypatch,
    lines,
    *,
    error: BaseException | None = None,
    calls: list[dict] | None = None,
) -> None:
    def fake_post_stream(
        url, payload, *, headers=None, timeout=30.0, cancel=None
    ):
        if calls is not None:
            calls.append(
                {
                    "url": url,
                    "payload": payload,
                    "headers": dict(headers or {}),
                    "timeout": timeout,
                }
            )
        if error is not None:
            raise error
        return FakeStreamResponse(lines, cancel=cancel)

    monkeypatch.setattr(http, "post_stream", fake_post_stream)


def _openai(**kwargs) -> OpenAICompatibleChat:
    kwargs.setdefault("base_url", "https://models.example/v1")
    kwargs.setdefault("model", "test-model")
    kwargs.setdefault("timeout", 5.0)
    return OpenAICompatibleChat(**kwargs)


def _ollama(**kwargs) -> OllamaChat:
    kwargs.setdefault("base_url", "http://127.0.0.1:11434")
    kwargs.setdefault("model", "test-model")
    kwargs.setdefault("timeout", 5.0)
    return OllamaChat(**kwargs)


# ----------------------------------------------------------------------
# OpenAI-compatible SSE
# ----------------------------------------------------------------------
def test_openai_stream_text_deltas_and_request_shape(monkeypatch) -> None:
    calls: list[dict] = []
    _patch_stream(
        monkeypatch,
        [
            ": keep-alive",
            "",
            'data: {"choices":[{"delta":{"role":"assistant"}}]}',
            'data: {"choices":[{"delta":{"content":"Hello"}}]}',
            "event: message",
            'data: {"choices":[{"delta":{"content":" 世界"}}]}',
            'data: {"choices":[],"usage":{"total_tokens":3}}',
            "data: [DONE]",
            'data: {"choices":[{"delta":{"content":"ignored after DONE"}}]}',
        ],
        calls=calls,
    )

    deltas: list[str] = []
    reply = _openai().chat_stream(MESSAGES, on_text=deltas.append)

    assert reply.text == "Hello 世界"
    assert reply.tool_calls == ()
    assert deltas == ["Hello", " 世界"]

    call = calls[0]
    assert call["url"] == "https://models.example/v1/chat/completions"
    assert call["payload"]["stream"] is True
    assert call["payload"]["messages"] == MESSAGES
    assert call["headers"]["Accept"] == "text/event-stream"
    assert "Authorization" not in call["headers"]


def test_openai_stream_keeps_auth_and_session_headers(monkeypatch) -> None:
    calls: list[dict] = []
    _patch_stream(monkeypatch, ["data: [DONE]"], calls=calls)
    provider = _openai(
        base_url="https://opencode.ai/inference/go/openai/v1",
        api_key="sk-secret",
    )

    provider.chat_stream(MESSAGES)

    headers = calls[0]["headers"]
    assert headers["Authorization"] == "Bearer sk-secret"
    assert headers["x-opencode-session"] == provider._session_id


def test_openai_stream_accumulates_tool_call_fragments(monkeypatch) -> None:
    _patch_stream(
        monkeypatch,
        [
            'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-a","function":{"name":"info_search","arguments":"{\\"query\\""}}]}}]}',
            'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":": \\"budget\\"}"}}]}}]}',
            'data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call-b","function":{"name":"info_get","arguments":"{\\"item_id\\": \\"i-1\\"}"}}]}}]}',
            "data: [DONE]",
        ],
    )

    reply = _openai().chat_stream(MESSAGES)

    assert reply.text is None
    assert [call.id for call in reply.tool_calls] == ["call-a", "call-b"]
    assert [call.name for call in reply.tool_calls] == [
        "info_search",
        "info_get",
    ]
    assert reply.tool_calls[0].arguments == {"query": "budget"}
    assert reply.tool_calls[1].arguments == {"item_id": "i-1"}


def test_openai_stream_malformed_tool_arguments_raise(monkeypatch) -> None:
    _patch_stream(
        monkeypatch,
        [
            'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"info_search","arguments":"{\\"query\\": "}}]}}]}',
            "data: [DONE]",
        ],
    )

    with pytest.raises(ChatError) as excinfo:
        _openai().chat_stream(MESSAGES)

    assert "invalid tool arguments" in excinfo.value.message


def test_openai_stream_malformed_json_line_raises(monkeypatch) -> None:
    _patch_stream(monkeypatch, ["data: {not json"])

    with pytest.raises(ChatError) as excinfo:
        _openai().chat_stream(MESSAGES)

    assert excinfo.value.code == "llm_provider_error"
    assert "invalid JSON stream" in excinfo.value.message


def test_openai_stream_rejects_non_text_content(monkeypatch) -> None:
    _patch_stream(
        monkeypatch, ['data: {"choices":[{"delta":{"content":5}}]}']
    )

    with pytest.raises(ChatError) as excinfo:
        _openai().chat_stream(MESSAGES)

    assert "non-text content" in excinfo.value.message


def test_openai_stream_http_error_before_body_is_scrubbed(monkeypatch) -> None:
    secret = "sk-live-secret-value"
    _patch_stream(
        monkeypatch,
        [],
        error=http.HttpTransportError(
            "model endpoint returned HTTP 401: invalid " + secret
        ),
    )

    with pytest.raises(ChatError) as excinfo:
        _openai(api_key=secret).chat_stream(MESSAGES)

    assert excinfo.value.code == "llm_provider_error"
    assert excinfo.value.details["provider"] == "openai_compatible"
    assert "HTTP 401" in excinfo.value.message
    assert secret not in excinfo.value.message
    assert "[redacted]" in excinfo.value.message


def test_openai_stream_cancel_carries_partial_text(monkeypatch) -> None:
    state = {"cancelled": False}
    deltas: list[str] = []

    def on_text(text: str) -> None:
        deltas.append(text)
        state["cancelled"] = True

    _patch_stream(
        monkeypatch,
        [
            'data: {"choices":[{"delta":{"content":"partial"}}]}',
            'data: {"choices":[{"delta":{"content":"more"}}]}',
            "data: [DONE]",
        ],
    )

    with pytest.raises(ChatCancelled) as excinfo:
        _openai().chat_stream(
            MESSAGES,
            on_text=on_text,
            cancel=lambda: state["cancelled"],
        )

    assert deltas == ["partial"]
    assert excinfo.value.partial_text == "partial"
    assert excinfo.value.code == "llm_cancelled"


def test_openai_stream_unconfigured_provider_raises(monkeypatch) -> None:
    calls: list[dict] = []
    _patch_stream(monkeypatch, ["data: [DONE]"], calls=calls)

    with pytest.raises(ChatError) as excinfo:
        _openai(base_url="", model="").chat_stream(MESSAGES)

    assert excinfo.value.code == "llm_unavailable"
    assert calls == []


# ----------------------------------------------------------------------
# Ollama NDJSON
# ----------------------------------------------------------------------
def test_ollama_stream_ndjson_text(monkeypatch) -> None:
    calls: list[dict] = []
    _patch_stream(
        monkeypatch,
        [
            '{"message":{"content":"预算"},"done":false}',
            "",
            '{"message":{"content":"是 1000"},"done":false}',
            '{"done":true}',
        ],
        calls=calls,
    )

    deltas: list[str] = []
    reply = _ollama().chat_stream(MESSAGES, on_text=deltas.append)

    assert reply.text == "预算是 1000"
    assert deltas == ["预算", "是 1000"]
    assert calls[0]["url"] == "http://127.0.0.1:11434/api/chat"
    assert calls[0]["payload"]["stream"] is True


def test_ollama_stream_accumulates_tool_calls(monkeypatch) -> None:
    _patch_stream(
        monkeypatch,
        [
            '{"message":{"content":"","tool_calls":[{"function":{"name":"info_search","arguments":{"query":"预算"}}}]},"done":true}',
        ],
    )

    reply = _ollama().chat_stream(MESSAGES)

    assert len(reply.tool_calls) == 1
    assert reply.tool_calls[0].name == "info_search"
    assert reply.tool_calls[0].arguments == {"query": "预算"}


def test_ollama_stream_malformed_json_line_raises(monkeypatch) -> None:
    _patch_stream(monkeypatch, ["{not json"])

    with pytest.raises(ChatError) as excinfo:
        _ollama().chat_stream(MESSAGES)

    assert excinfo.value.code == "llm_provider_error"
    assert "invalid JSON stream" in excinfo.value.message


def test_ollama_stream_error_line_is_scrubbed(monkeypatch) -> None:
    secret = "ollama-secret-value"
    _patch_stream(
        monkeypatch,
        [json.dumps({"error": f"model missing with key {secret}"})],
    )

    with pytest.raises(ChatError) as excinfo:
        _ollama(api_key=secret).chat_stream(MESSAGES)

    assert "model missing" in excinfo.value.message
    assert secret not in excinfo.value.message
    assert "[redacted]" in excinfo.value.message


def test_ollama_stream_cancel_carries_partial_text(monkeypatch) -> None:
    state = {"cancelled": False}
    deltas: list[str] = []

    def on_text(text: str) -> None:
        deltas.append(text)
        state["cancelled"] = True

    _patch_stream(
        monkeypatch,
        [
            '{"message":{"content":"part"},"done":false}',
            '{"message":{"content":"rest"},"done":false}',
        ],
    )

    with pytest.raises(ChatCancelled) as excinfo:
        _ollama().chat_stream(
            MESSAGES,
            on_text=on_text,
            cancel=lambda: state["cancelled"],
        )

    assert deltas == ["part"]
    assert excinfo.value.partial_text == "part"


# ----------------------------------------------------------------------
# http.post_stream transport
# ----------------------------------------------------------------------
class FakeRawResponse:
    def __init__(self, chunks: list[bytes]) -> None:
        self._chunks = list(chunks)
        self.closed = False

    def readline(self, limit: int = -1) -> bytes:
        return self._chunks.pop(0) if self._chunks else b""

    def close(self) -> None:
        self.closed = True


def test_post_stream_reads_lines_and_closes(monkeypatch) -> None:
    response = FakeRawResponse([b"data: one\n", b"data: two\r\n"])
    captured: dict = {}

    def fake_urlopen(request, timeout):
        captured["request"] = request
        captured["timeout"] = timeout
        return response

    monkeypatch.setattr(urllib.request, "urlopen", fake_urlopen)

    lines = list(
        http.post_stream(
            "https://models.example/v1/chat/completions",
            {"stream": True},
            headers={"Accept": "text/event-stream"},
            timeout=3.5,
        )
    )

    assert lines == ["data: one", "data: two"]
    assert response.closed is True
    assert captured["timeout"] == 3.5
    request = captured["request"]
    assert request.full_url == "https://models.example/v1/chat/completions"
    assert request.get_header("User-agent") == http.USER_AGENT
    assert request.get_header("Content-type") == "application/json"
    assert request.get_header("Accept") == "text/event-stream"
    assert request.data == json.dumps(
        {"stream": True}, ensure_ascii=False
    ).encode("utf-8")


def test_post_stream_cancel_flag_stops_reading(monkeypatch) -> None:
    response = FakeRawResponse([b"a\n", b"b\n"])
    monkeypatch.setattr(
        urllib.request, "urlopen", lambda *args, **kwargs: response
    )
    flags = iter([False, True])

    with pytest.raises(http.HttpStreamCancelled):
        list(
            http.post_stream(
                "https://models.example/v1/chat",
                {},
                cancel=lambda: next(flags),
            )
        )

    assert response.closed is True


def test_post_stream_byte_cap_is_enforced(monkeypatch) -> None:
    response = FakeRawResponse([b"12345\n", b"67890\n"])
    monkeypatch.setattr(
        urllib.request, "urlopen", lambda *args, **kwargs: response
    )
    monkeypatch.setattr(http, "MAX_STREAM_BYTES", 8)

    with pytest.raises(http.HttpTransportError) as excinfo:
        list(http.post_stream("https://models.example/v1/chat", {}))

    assert "too large" in excinfo.value.message
    assert response.closed is True


def test_post_stream_http_error_is_reported_with_status(monkeypatch) -> None:
    def fake_urlopen(request, timeout):
        raise urllib.error.HTTPError(
            request.full_url,
            503,
            "Unavailable",
            None,
            io.BytesIO(b"provider down"),
        )

    monkeypatch.setattr(urllib.request, "urlopen", fake_urlopen)

    with pytest.raises(http.HttpTransportError) as excinfo:
        http.post_stream("https://models.example/v1/chat", {})

    assert excinfo.value.details["status"] == 503
    assert "HTTP 503" in excinfo.value.message
    assert "provider down" in excinfo.value.message


def test_post_stream_unreachable_endpoint(monkeypatch) -> None:
    def fake_urlopen(request, timeout):
        raise urllib.error.URLError(ConnectionRefusedError("refused"))

    monkeypatch.setattr(urllib.request, "urlopen", fake_urlopen)

    with pytest.raises(http.HttpTransportError) as excinfo:
        http.post_stream("https://models.example/v1/chat", {})

    assert excinfo.value.message == "model endpoint is unreachable"


def test_post_stream_rejects_invalid_cancel_callback() -> None:
    with pytest.raises(http.HttpTransportError):
        http.post_stream(
            "https://models.example/v1/chat", {}, cancel="nope"
        )
