"""Tests for deterministic embeddings, vector helpers, and remote providers.

Everything here runs offline: remote providers are exercised by monkeypatching
``infoworld.rag.http.post_json`` so no socket is ever opened.
"""

from __future__ import annotations

import math
from types import SimpleNamespace

import pytest

from infoworld.rag import http
from infoworld.rag.embeddings import (
    LOCAL_HASHING_DIMENSIONS,
    LOCAL_HASHING_MODEL,
    MAX_EMBED_TEXT_CHARS,
    EmbeddingError,
    EmbeddingProvider,
    HashingEmbedding,
    OllamaEmbedding,
    OpenAICompatibleEmbedding,
    blob_to_vector,
    build_embedding_provider,
    cosine_similarity,
    normalize_vector,
    vector_to_blob,
)
from infoworld.rag.settings import EmbeddingSettings

TEST_API_KEY_ENV = "INFOWORLD_TEST_EMBEDDING_KEY"


def _unit_vector(length: int, position: int) -> list[float]:
    vector = [0.0] * length
    vector[position % length] = 1.0
    return vector


def _fake_openai_post(calls: list[dict], *, dimensions: int = 16):
    """Return a fake ``post_json`` that mimics the OpenAI embeddings API."""

    def fake(
        url: str,
        payload: dict,
        *,
        headers: dict | None = None,
        timeout: float = 30.0,
    ) -> dict:
        calls.append(
            {
                "url": url,
                "payload": payload,
                "headers": dict(headers or {}),
                "timeout": timeout,
            }
        )
        # Deliberately return the data list in reverse index order: providers
        # must restore the caller's ordering via the ``index`` field.
        data = [
            {"index": index, "embedding": _unit_vector(dimensions, index)}
            for index in range(len(payload["input"]))
        ]
        return {"data": list(reversed(data))}

    return fake


def _fake_ollama_post(calls: list[dict], *, dimensions: int = 16):
    def fake(
        url: str,
        payload: dict,
        *,
        headers: dict | None = None,
        timeout: float = 30.0,
    ) -> dict:
        calls.append({"url": url, "payload": payload, "headers": dict(headers or {})})
        return {
            "embeddings": [
                _unit_vector(dimensions, position)
                for position in range(len(payload["input"]))
            ]
        }

    return fake


# ----------------------------------------------------------------------
# Local hashing embedder
# ----------------------------------------------------------------------
def test_hashing_embedding_is_deterministic_normalised_and_sized() -> None:
    embedder = HashingEmbedding()
    text = "向量召回方案 vector retrieval 2026"

    first = embedder.embed_query(text)
    second = embedder.embed_query(text)

    assert first == second
    assert embedder.available() is True
    assert embedder.provider_id == "local_hashing"
    assert embedder.dimensions == LOCAL_HASHING_DIMENSIONS == 384
    assert len(first) == embedder.dimensions
    # Already L2-normalised vectors can be compared with a plain dot product.
    assert math.isclose(
        sum(component * component for component in first),
        1.0,
        rel_tol=1e-9,
        abs_tol=1e-9,
    )
    assert embedder.embed_documents([text])[0] == first

    small = HashingEmbedding(dimensions=64)
    assert small.dimensions == 64
    assert len(small.embed_query(text)) == 64
    assert small.model == "hashing-v2-64"


def test_hashing_embedding_different_text_differs_and_chinese_similarity() -> None:
    embedder = HashingEmbedding()

    assert embedder.embed_query("向量召回方案") != embedder.embed_query(
        "今天天气很好"
    )

    related = cosine_similarity(
        embedder.embed_query("向量召回方案"),
        embedder.embed_query("向量召回策略"),
    )
    unrelated = cosine_similarity(
        embedder.embed_query("向量召回方案"),
        embedder.embed_query("今天天气很好"),
    )
    assert related > unrelated
    assert related > 0.5


def test_hashing_embed_documents_preserves_order_and_count() -> None:
    embedder = HashingEmbedding(dimensions=128)
    texts = ["alpha beta", "向量召回方案", "gamma delta epsilon"]

    vectors = embedder.embed_documents(texts)

    assert len(vectors) == len(texts)
    assert all(len(vector) == 128 for vector in vectors)
    assert vectors == [embedder.embed_query(text) for text in texts]


def test_hashing_embed_rejects_empty_and_non_string_input() -> None:
    embedder = HashingEmbedding()

    with pytest.raises(EmbeddingError):
        embedder.embed_documents([])
    with pytest.raises(EmbeddingError):
        embedder.embed_documents([123])  # type: ignore[list-item]
    with pytest.raises(EmbeddingError):
        embedder.embed_documents("not-a-sequence-of-texts")  # type: ignore[arg-type]
    with pytest.raises(EmbeddingError):
        embedder.embed_query(None)  # type: ignore[arg-type]


def test_hashing_embed_rejects_oversized_text() -> None:
    embedder = HashingEmbedding()
    oversized = "x" * (MAX_EMBED_TEXT_CHARS + 1)

    with pytest.raises(EmbeddingError) as caught:
        embedder.embed_documents([oversized])
    assert caught.value.details["maximum"] == MAX_EMBED_TEXT_CHARS
    with pytest.raises(EmbeddingError):
        embedder.embed_query(oversized)


@pytest.mark.parametrize("dimensions", [0, -1, 15, 8193, True, 3.5])
def test_hashing_embedding_rejects_invalid_dimensions(dimensions) -> None:
    with pytest.raises(EmbeddingError) as caught:
        HashingEmbedding(dimensions=dimensions)  # type: ignore[arg-type]
    assert caught.value.code == "invalid_embedding_dimensions"


def test_build_embedding_provider_defaults_to_hashing() -> None:
    provider = build_embedding_provider(EmbeddingSettings())

    assert isinstance(provider, HashingEmbedding)
    assert isinstance(provider, EmbeddingProvider)
    assert provider.provider_id == "local_hashing"
    assert provider.model == f"{LOCAL_HASHING_MODEL}-{LOCAL_HASHING_DIMENSIONS}"
    assert provider.dimensions == LOCAL_HASHING_DIMENSIONS
    assert provider.available() is True


def test_build_embedding_provider_rejects_unknown_provider() -> None:
    with pytest.raises(EmbeddingError) as caught:
        build_embedding_provider(SimpleNamespace(provider="nope"))

    assert caught.value.code == "invalid_rag_settings"
    assert caught.value.details["provider"] == "nope"


# ----------------------------------------------------------------------
# Vector helpers
# ----------------------------------------------------------------------
def test_normalize_vector_zero_stays_zero_and_rejects_non_finite() -> None:
    assert normalize_vector([0.0, 0.0, 0.0]) == (0.0, 0.0, 0.0)

    normalized = normalize_vector([3.0, 4.0])
    assert normalized == pytest.approx((0.6, 0.8))

    for bad in ([math.nan], [math.inf], [-math.inf, 1.0]):
        with pytest.raises(EmbeddingError):
            normalize_vector(bad)

    with pytest.raises(EmbeddingError):
        normalize_vector([])
    with pytest.raises(EmbeddingError):
        normalize_vector(["not-a-number"])  # type: ignore[list-item]


def test_cosine_similarity_requires_matching_dimensions() -> None:
    assert cosine_similarity([1.0, 0.0], [1.0, 0.0]) == pytest.approx(1.0)
    assert cosine_similarity([1.0, 0.0], [0.0, 1.0]) == pytest.approx(0.0)
    with pytest.raises(EmbeddingError):
        cosine_similarity([1.0, 0.0], [1.0, 0.0, 0.0])


def test_vector_blob_round_trip_uses_float32() -> None:
    vector = normalize_vector(
        [0.1, -0.25, 0.75, 0.5, 0.0, 1.0, -1.0, 0.333]
    )

    blob = vector_to_blob(vector)

    assert isinstance(blob, bytes)
    assert len(blob) == 4 * len(vector)
    restored = blob_to_vector(blob)
    assert len(restored) == len(vector)
    for expected, actual in zip(vector, restored):
        # float32 storage loses precision, so compare approximately.
        assert actual == pytest.approx(expected, abs=1e-6)
    assert blob_to_vector(memoryview(blob)) == restored


@pytest.mark.parametrize(
    "blob",
    [b"", b"\x00", b"\x00\x00\x00", b"\x00" * 3, "not-bytes", None],
)
def test_blob_to_vector_rejects_corrupt_blobs(blob) -> None:
    with pytest.raises(EmbeddingError):
        blob_to_vector(blob)


# ----------------------------------------------------------------------
# OpenAI-compatible provider (offline via fake post_json)
# ----------------------------------------------------------------------
def test_openai_available_requires_configuration(monkeypatch) -> None:
    monkeypatch.delenv(TEST_API_KEY_ENV, raising=False)

    missing_model = OpenAICompatibleEmbedding(
        base_url="https://api.test/v1", model="", dimensions=16
    )
    missing_url = OpenAICompatibleEmbedding(
        base_url="", model="text-embedding-3-small", dimensions=16
    )
    keyed = OpenAICompatibleEmbedding(
        base_url="https://api.test/v1",
        model="text-embedding-3-small",
        dimensions=16,
        api_key_env=TEST_API_KEY_ENV,
    )

    assert missing_model.available() is False
    assert missing_url.available() is False
    # api_key_env is configured but the environment has no such variable.
    assert keyed.available() is False
    with pytest.raises(EmbeddingError) as caught:
        keyed.embed_documents(["hello"])
    assert caught.value.code == "embedding_unavailable"

    monkeypatch.setenv(TEST_API_KEY_ENV, "sekrit")
    assert keyed.available() is True


def test_openai_embeds_batches_with_authorization_header(monkeypatch) -> None:
    monkeypatch.setenv(TEST_API_KEY_ENV, "sekrit")
    calls: list[dict] = []
    monkeypatch.setattr(http, "post_json", _fake_openai_post(calls, dimensions=16))

    provider = OpenAICompatibleEmbedding(
        base_url="https://api.test/v1/",
        model="text-embedding-3-small",
        dimensions=16,
        api_key_env=TEST_API_KEY_ENV,
        batch_size=2,
        timeout=12.5,
    )
    vectors = provider.embed_documents(["one", "two", "three"])

    assert len(vectors) == 3
    assert all(len(vector) == 16 for vector in vectors)
    for vector in vectors:
        assert math.isclose(sum(component * component for component in vector), 1.0)

    # Two requests for three texts with batch_size=2, order restored by index.
    assert len(calls) == 2
    assert calls[0]["url"] == "https://api.test/v1/embeddings"
    assert calls[0]["payload"]["model"] == "text-embedding-3-small"
    assert calls[0]["payload"]["input"] == ["one", "two"]
    assert calls[1]["payload"]["input"] == ["three"]
    assert calls[0]["headers"]["Authorization"] == "Bearer sekrit"
    assert calls[0]["timeout"] == 12.5
    # Reversed response data is restored to the caller's order; the second
    # batch contains only "three", so its vector is index 0 of that batch.
    assert vectors[0][0] == pytest.approx(1.0)
    assert vectors[1][1] == pytest.approx(1.0)
    assert vectors[2][0] == pytest.approx(1.0)


def test_openai_single_query_embedding(monkeypatch) -> None:
    calls: list[dict] = []
    monkeypatch.setattr(http, "post_json", _fake_openai_post(calls, dimensions=16))
    provider = OpenAICompatibleEmbedding(
        base_url="https://api.test/v1", model="embed", dimensions=16
    )

    vector = provider.embed_query("查询文本")

    assert len(vector) == 16
    assert calls[0]["payload"]["input"] == ["查询文本"]
    # No api_key_env means no Authorization header.
    assert "Authorization" not in calls[0]["headers"]


def test_openai_raises_on_dimension_mismatch(monkeypatch) -> None:
    def wrong_dimensions(url, payload, *, headers=None, timeout=30.0):
        return {"data": [{"index": 0, "embedding": [1.0, 0.0, 0.0]}]}

    monkeypatch.setattr(http, "post_json", wrong_dimensions)
    provider = OpenAICompatibleEmbedding(
        base_url="https://api.test/v1", model="embed", dimensions=16
    )

    with pytest.raises(EmbeddingError) as caught:
        provider.embed_documents(["text"])

    assert caught.value.code == "embedding_dimension_mismatch"
    assert caught.value.details["expected"] == 16
    assert caught.value.details["actual"] == 3


@pytest.mark.parametrize(
    "payload",
    [
        {},
        {"data": []},
        {"data": [{"index": 0}]},
        {"data": "nope"},
    ],
)
def test_openai_raises_on_malformed_payload(monkeypatch, payload) -> None:
    monkeypatch.setattr(
        http, "post_json", lambda *args, **kwargs: payload
    )
    provider = OpenAICompatibleEmbedding(
        base_url="https://api.test/v1", model="embed", dimensions=16
    )

    with pytest.raises(EmbeddingError) as caught:
        provider.embed_documents(["text"])

    assert caught.value.code == "embedding_provider_error"


def test_openai_transport_errors_become_provider_errors(monkeypatch) -> None:
    def boom(url, payload, *, headers=None, timeout=30.0):
        raise http.HttpTransportError("model endpoint is unreachable")

    monkeypatch.setattr(http, "post_json", boom)
    provider = OpenAICompatibleEmbedding(
        base_url="https://api.test/v1", model="embed", dimensions=16
    )

    with pytest.raises(EmbeddingError) as caught:
        provider.embed_documents(["text"])

    assert caught.value.code == "embedding_provider_error"
    assert caught.value.details["provider"] == "openai_compatible"


# ----------------------------------------------------------------------
# Ollama provider (offline via fake post_json)
# ----------------------------------------------------------------------
def test_ollama_embeds_documents(monkeypatch) -> None:
    calls: list[dict] = []
    monkeypatch.setattr(http, "post_json", _fake_ollama_post(calls, dimensions=16))
    provider = OllamaEmbedding(dimensions=16)

    vectors = provider.embed_documents(["alpha", "beta"])

    assert provider.provider_id == "ollama"
    assert provider.available() is True
    assert len(vectors) == 2
    assert all(len(vector) == 16 for vector in vectors)
    assert calls[0]["url"] == "http://127.0.0.1:11434/api/embed"
    assert calls[0]["payload"]["model"] == "bge-m3"
    assert calls[0]["payload"]["input"] == ["alpha", "beta"]


@pytest.mark.parametrize(
    "payload",
    [
        {},
        {"embeddings": []},
        {"embeddings": "nope"},
    ],
)
def test_ollama_raises_on_malformed_payload(monkeypatch, payload) -> None:
    monkeypatch.setattr(http, "post_json", lambda *args, **kwargs: payload)
    provider = OllamaEmbedding(dimensions=16)

    with pytest.raises(EmbeddingError) as caught:
        provider.embed_documents(["text"])

    assert caught.value.code == "embedding_provider_error"


def test_ollama_raises_on_dimension_mismatch(monkeypatch) -> None:
    monkeypatch.setattr(
        http, "post_json", lambda *args, **kwargs: {"embeddings": [[1.0, 0.0]]}
    )
    provider = OllamaEmbedding(dimensions=16)

    with pytest.raises(EmbeddingError) as caught:
        provider.embed_documents(["text"])

    assert caught.value.code == "embedding_dimension_mismatch"
    assert caught.value.details == {"expected": 16, "actual": 2}
