"""Pluggable text-embedding providers.

The core must stay useful without any model download or network access, so the
default provider is a deterministic **local hashing embedder**.  It is honest
about what it is: a lexical feature hasher (word tokens plus CJK character
bigrams), not a semantic model.  Hybrid retrieval combines it with FTS5, and a
real model can be configured later through :class:`OpenAICompatibleEmbedding`
or :class:`OllamaEmbedding` without touching retrieval or storage code.

Vectors are always L2-normalised before leaving a provider, so stored vectors
can be compared with a plain dot product (cosine similarity).
"""

from __future__ import annotations

import hashlib
import math
import os
import re
from typing import Any, Iterable, Protocol, Sequence, runtime_checkable

from ..domain.errors import InfoWorldError
from . import http

__all__ = [
    "EMBEDDING_PROVIDERS",
    "LOCAL_HASHING_DIMENSIONS",
    "LOCAL_HASHING_MODEL",
    "EmbeddingError",
    "EmbeddingProvider",
    "HashingEmbedding",
    "OllamaEmbedding",
    "OpenAICompatibleEmbedding",
    "build_embedding_provider",
    "cosine_similarity",
    "normalize_vector",
    "vector_to_blob",
    "blob_to_vector",
]

MAX_EMBEDDING_DIMENSIONS = 8192
MAX_EMBED_BATCH = 64
MAX_EMBED_TEXT_CHARS = 32_000
LOCAL_HASHING_MODEL = "hashing-v2"
LOCAL_HASHING_DIMENSIONS = 384
EMBEDDING_PROVIDERS = ("local_hashing", "openai_compatible", "ollama")

_TOKEN_RE = re.compile(r"\w+", re.UNICODE)
_CJK_RE = re.compile(
    r"[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff"
    r"\uac00-\ud7af\U00020000-\U0002fa1f]+"
)
# Latin words are case-folded; CJK runs are broken into character unigrams and
# overlapping bigrams so unsegmented Chinese/Japanese text still produces
# overlapping features (and a query that shares only part of a phrase still
# has evidence).
_CJK_FEATURE_WEIGHT = 1.0
_CJK_UNIGRAM_WEIGHT = 0.5
_WORD_FEATURE_WEIGHT = 1.0


class EmbeddingError(InfoWorldError):
    """An embedding provider is unavailable or returned invalid vectors."""

    default_code = "embedding_error"


@runtime_checkable
class EmbeddingProvider(Protocol):
    """Minimal provider contract used by the vector index."""

    provider_id: str
    model: str
    dimensions: int

    def available(self) -> bool:
        """Return whether the provider is *configured* (no network probe)."""

    def embed_documents(self, texts: Sequence[str]) -> list[tuple[float, ...]]:
        """Embed documents (titles + chunk bodies)."""

    def embed_query(self, text: str) -> tuple[float, ...]:
        """Embed one search query."""


# ----------------------------------------------------------------------
# Vector helpers
# ----------------------------------------------------------------------
def normalize_vector(vector: Iterable[float], *, field: str = "vector") -> tuple[float, ...]:
    """Validate, convert to finite floats, and L2-normalise a vector."""

    try:
        values = tuple(float(component) for component in vector)
    except (TypeError, ValueError) as exc:
        raise EmbeddingError(
            "embedding vector must contain numbers", details={"field": field}
        ) from exc
    if not values:
        raise EmbeddingError(
            "embedding vector must not be empty", details={"field": field}
        )
    if not all(math.isfinite(component) for component in values):
        raise EmbeddingError(
            "embedding vector contains a non-finite value",
            details={"field": field},
        )
    norm = math.sqrt(sum(component * component for component in values))
    if norm <= 0.0:
        return tuple(0.0 for _ in values)
    return tuple(component / norm for component in values)


def cosine_similarity(
    left: Sequence[float], right: Sequence[float]
) -> float:
    """Cosine similarity for already-normalised vectors (plain dot product)."""

    if len(left) != len(right):
        raise EmbeddingError(
            "embedding dimensions do not match",
            details={"left": len(left), "right": len(right)},
        )
    return float(sum(a * b for a, b in zip(left, right)))


def vector_to_blob(vector: Sequence[float]) -> bytes:
    """Serialize a normalized vector as little-endian float32."""

    import struct

    return struct.pack(f"<{len(vector)}f", *vector)


def blob_to_vector(blob: bytes) -> tuple[float, ...]:
    """Deserialize a float32 BLOB produced by :func:`vector_to_blob`."""

    import struct

    if not isinstance(blob, (bytes, bytearray, memoryview)):
        raise EmbeddingError("stored embedding vector has an invalid type")
    raw = bytes(blob)
    if not raw or len(raw) % 4 != 0:
        raise EmbeddingError("stored embedding vector is corrupt")
    return struct.unpack(f"<{len(raw) // 4}f", raw)


# ----------------------------------------------------------------------
# Local deterministic hashing provider (default, always available)
# ----------------------------------------------------------------------
class HashingEmbedding:
    """Deterministic offline feature hashing.

    Features: case-folded word tokens (``\\w+``), plus CJK character unigrams
    and overlapping CJK bigrams.  Each feature is hashed with BLAKE2b into one
    dimension with a derived sign, then the vector is L2-normalised.  The
    result is a lexical similarity signal that works for Chinese text without a
    tokenizer model.
    """

    provider_id = "local_hashing"

    def __init__(self, *, dimensions: int = LOCAL_HASHING_DIMENSIONS) -> None:
        if (
            isinstance(dimensions, bool)
            or not isinstance(dimensions, int)
            or not 16 <= dimensions <= MAX_EMBEDDING_DIMENSIONS
        ):
            raise EmbeddingError(
                f"dimensions must be an integer between 16 and "
                f"{MAX_EMBEDDING_DIMENSIONS}",
                code="invalid_embedding_dimensions",
            )
        self.dimensions = dimensions
        self.model = f"{LOCAL_HASHING_MODEL}-{dimensions}"

    def available(self) -> bool:
        return True

    def embed_documents(self, texts: Sequence[str]) -> list[tuple[float, ...]]:
        return [self._embed_one(text) for text in _check_texts(texts)]

    def embed_query(self, text: str) -> tuple[float, ...]:
        return self._embed_one(_check_text(text, field="query"))

    def _embed_one(self, text: str) -> tuple[float, ...]:
        counts: dict[str, float] = {}
        for token in _TOKEN_RE.findall(text):
            cjk_runs = _CJK_RE.findall(token)
            if cjk_runs:
                for run in cjk_runs:
                    # Character unigrams keep topical overlap when a query and
                    # a document phrase share only part of a bigram; bigrams
                    # carry the stronger signal.
                    for char in run:
                        counts[char] = (
                            counts.get(char, 0.0) + _CJK_UNIGRAM_WEIGHT
                        )
                    for index in range(len(run) - 1):
                        feature = run[index : index + 2]
                        counts[feature] = (
                            counts.get(feature, 0.0) + _CJK_FEATURE_WEIGHT
                        )
                # Mixed tokens (e.g. "pdf文档") keep their word-like part too.
                remainder = _CJK_RE.sub("", token).strip()
                if remainder:
                    key = remainder.casefold()
                    counts[key] = counts.get(key, 0.0) + _WORD_FEATURE_WEIGHT
            else:
                key = token.casefold()
                counts[key] = counts.get(key, 0.0) + _WORD_FEATURE_WEIGHT
        accumulator = [0.0] * self.dimensions
        for feature, count in counts.items():
            digest = hashlib.blake2b(
                feature.encode("utf-8"), digest_size=8
            ).digest()
            value = int.from_bytes(digest, "little")
            index = value % self.dimensions
            sign = 1.0 if (value >> 63) & 1 == 0 else -1.0
            # Sub-linear term frequency, standard for hashed features.
            accumulator[index] += sign * (1.0 + math.log(count))
        return normalize_vector(accumulator)


# ----------------------------------------------------------------------
# Remote providers (opt-in; never contacted unless configured & invoked)
# ----------------------------------------------------------------------
class OpenAICompatibleEmbedding:
    """``POST {base_url}/embeddings`` against an OpenAI-compatible endpoint."""

    provider_id = "openai_compatible"

    def __init__(
        self,
        *,
        base_url: str,
        model: str,
        dimensions: int = LOCAL_HASHING_DIMENSIONS,
        api_key_env: str = "",
        timeout: float = 30.0,
        batch_size: int = 32,
    ) -> None:
        self.base_url = _clean_base_url(base_url)
        self.model = _clean_model(model)
        self.dimensions = _check_dimensions(dimensions)
        self.api_key_env = _clean_env_name(api_key_env)
        self.timeout = _check_timeout(timeout)
        self._batch_size = _check_batch(batch_size)

    def available(self) -> bool:
        if not self.base_url or not self.model:
            return False
        if self.api_key_env and not os.environ.get(self.api_key_env):
            return False
        return True

    def embed_documents(self, texts: Sequence[str]) -> list[tuple[float, ...]]:
        return self._embed(_check_texts(texts), field="documents")

    def embed_query(self, text: str) -> tuple[float, ...]:
        return self._embed(
            [_check_text(text, field="query")], field="query"
        )[0]

    def _embed(
        self, texts: list[str], *, field: str
    ) -> list[tuple[float, ...]]:
        if not self.available():
            raise EmbeddingError(
                "embedding provider is not configured",
                code="embedding_unavailable",
                details={"provider": self.provider_id},
            )
        headers: dict[str, str] = {}
        if self.api_key_env:
            headers["Authorization"] = (
                f"Bearer {os.environ.get(self.api_key_env, '')}"
            )
        vectors: list[tuple[float, ...]] = []
        for start in range(0, len(texts), self._batch_size):
            batch = texts[start : start + self._batch_size]
            try:
                payload = http.post_json(
                    f"{self.base_url}/embeddings",
                    {"model": self.model, "input": batch},
                    headers=headers,
                    timeout=self.timeout,
                )
            except InfoWorldError as exc:
                raise EmbeddingError(
                    exc.message,
                    code="embedding_provider_error",
                    details={"provider": self.provider_id},
                ) from None
            data = payload.get("data")
            if not isinstance(data, list) or len(data) != len(batch):
                raise EmbeddingError(
                    "embedding endpoint returned an unexpected payload",
                    code="embedding_provider_error",
                    details={"provider": self.provider_id, "field": field},
                )
            ordered = sorted(
                data,
                key=lambda item: (
                    item.get("index", 0) if isinstance(item, dict) else 0
                ),
            )
            for item in ordered:
                vector = item.get("embedding") if isinstance(item, dict) else None
                vectors.append(self._finish_vector(vector))
        return vectors

    def _finish_vector(self, vector: Any) -> tuple[float, ...]:
        if not isinstance(vector, list):
            raise EmbeddingError(
                "embedding endpoint returned an invalid vector",
                code="embedding_provider_error",
            )
        normalized = normalize_vector(vector)
        if len(normalized) != self.dimensions:
            raise EmbeddingError(
                "embedding dimensions do not match the configured value",
                code="embedding_dimension_mismatch",
                details={
                    "expected": self.dimensions,
                    "actual": len(normalized),
                },
            )
        return normalized


class OllamaEmbedding:
    """``POST {base_url}/api/embed`` against a local Ollama server."""

    provider_id = "ollama"

    def __init__(
        self,
        *,
        base_url: str = "http://127.0.0.1:11434",
        model: str = "bge-m3",
        dimensions: int = 1024,
        api_key_env: str = "",
        timeout: float = 30.0,
        batch_size: int = 32,
    ) -> None:
        self.base_url = _clean_base_url(base_url)
        self.model = _clean_model(model)
        self.dimensions = _check_dimensions(dimensions)
        self.api_key_env = _clean_env_name(api_key_env)
        self.timeout = _check_timeout(timeout)
        self._batch_size = _check_batch(batch_size)

    def available(self) -> bool:
        return bool(self.base_url and self.model)

    def embed_documents(self, texts: Sequence[str]) -> list[tuple[float, ...]]:
        return self._embed(_check_texts(texts))

    def embed_query(self, text: str) -> tuple[float, ...]:
        return self._embed([_check_text(text, field="query")])[0]

    def _embed(self, texts: list[str]) -> list[tuple[float, ...]]:
        headers: dict[str, str] = {}
        if self.api_key_env and os.environ.get(self.api_key_env):
            headers["Authorization"] = (
                f"Bearer {os.environ.get(self.api_key_env, '')}"
            )
        vectors: list[tuple[float, ...]] = []
        for start in range(0, len(texts), self._batch_size):
            batch = texts[start : start + self._batch_size]
            try:
                payload = http.post_json(
                    f"{self.base_url}/api/embed",
                    {"model": self.model, "input": batch},
                    headers=headers,
                    timeout=self.timeout,
                )
            except InfoWorldError as exc:
                raise EmbeddingError(
                    exc.message,
                    code="embedding_provider_error",
                    details={"provider": self.provider_id},
                ) from None
            embeddings = payload.get("embeddings")
            if not isinstance(embeddings, list) or len(embeddings) != len(batch):
                raise EmbeddingError(
                    "Ollama returned an unexpected embedding payload",
                    code="embedding_provider_error",
                    details={"provider": self.provider_id},
                )
            for vector in embeddings:
                normalized = normalize_vector(vector)
                if len(normalized) != self.dimensions:
                    raise EmbeddingError(
                        "embedding dimensions do not match the configured value",
                        code="embedding_dimension_mismatch",
                        details={
                            "expected": self.dimensions,
                            "actual": len(normalized),
                        },
                    )
                vectors.append(normalized)
        return vectors


def build_embedding_provider(settings: Any) -> EmbeddingProvider:
    """Build a provider from an :class:`~infoworld.rag.settings.EmbeddingSettings`."""

    provider = getattr(settings, "provider", "local_hashing")
    model = getattr(settings, "model", None)
    dimensions = getattr(settings, "dimensions", LOCAL_HASHING_DIMENSIONS)
    base_url = getattr(settings, "base_url", "")
    api_key_env = getattr(settings, "api_key_env", "")
    timeout = getattr(settings, "timeout_seconds", 30.0)
    if provider == "local_hashing":
        return HashingEmbedding(dimensions=dimensions)
    if provider == "openai_compatible":
        return OpenAICompatibleEmbedding(
            base_url=base_url,
            model=model or "",
            dimensions=dimensions,
            api_key_env=api_key_env,
            timeout=timeout,
        )
    if provider == "ollama":
        return OllamaEmbedding(
            base_url=base_url or "http://127.0.0.1:11434",
            model=model or "bge-m3",
            dimensions=dimensions,
            api_key_env=api_key_env,
            timeout=timeout,
        )
    raise EmbeddingError(
        "unknown embedding provider",
        code="invalid_rag_settings",
        details={"provider": str(provider)},
    )


# ----------------------------------------------------------------------
# Validation helpers
# ----------------------------------------------------------------------
def _check_texts(texts: Sequence[str]) -> list[str]:
    if isinstance(texts, (str, bytes)) or not isinstance(texts, Sequence):
        raise EmbeddingError("texts must be a sequence of strings")
    if not texts:
        raise EmbeddingError("texts must not be empty")
    if len(texts) > MAX_EMBED_BATCH * 16:
        raise EmbeddingError(
            "too many texts in one embedding call",
            details={"maximum": MAX_EMBED_BATCH * 16},
        )
    return [_check_text(text, field=f"texts[{index}]") for index, text in enumerate(texts)]


def _check_text(text: str, *, field: str) -> str:
    if not isinstance(text, str):
        raise EmbeddingError("text must be a string", details={"field": field})
    if len(text) > MAX_EMBED_TEXT_CHARS:
        raise EmbeddingError(
            "text exceeds the embedding length limit",
            details={"field": field, "maximum": MAX_EMBED_TEXT_CHARS},
        )
    return text


def _clean_base_url(value: str) -> str:
    if value is None:
        return ""
    if not isinstance(value, str):
        raise EmbeddingError(
            "base_url must be text", code="invalid_rag_settings"
        )
    cleaned = value.strip().rstrip("/")
    if cleaned and not cleaned.lower().startswith(("http://", "https://")):
        raise EmbeddingError(
            "base_url must start with http:// or https://",
            code="invalid_rag_settings",
        )
    return cleaned


def _clean_model(value: str) -> str:
    if value is None:
        return ""
    if not isinstance(value, str):
        raise EmbeddingError(
            "model must be text", code="invalid_rag_settings"
        )
    cleaned = value.strip()
    if len(cleaned) > 200:
        raise EmbeddingError(
            "model must be at most 200 characters",
            code="invalid_rag_settings",
        )
    return cleaned


def _clean_env_name(value: str) -> str:
    if value is None:
        return ""
    if not isinstance(value, str):
        raise EmbeddingError(
            "api_key_env must be text", code="invalid_rag_settings"
        )
    cleaned = value.strip()
    if cleaned and not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]{0,127}", cleaned):
        raise EmbeddingError(
            "api_key_env must be an environment variable name",
            code="invalid_rag_settings",
        )
    return cleaned


def _check_dimensions(value: Any) -> int:
    if (
        isinstance(value, bool)
        or not isinstance(value, int)
        or not 16 <= value <= MAX_EMBEDDING_DIMENSIONS
    ):
        raise EmbeddingError(
            f"dimensions must be an integer between 16 and "
            f"{MAX_EMBEDDING_DIMENSIONS}",
            code="invalid_embedding_dimensions",
        )
    return value


def _check_timeout(value: Any) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise EmbeddingError(
            "timeout_seconds must be a number", code="invalid_rag_settings"
        )
    if not 1.0 <= float(value) <= 300.0:
        raise EmbeddingError(
            "timeout_seconds must be between 1 and 300",
            code="invalid_rag_settings",
        )
    return float(value)


def _check_batch(value: Any) -> int:
    if (
        isinstance(value, bool)
        or not isinstance(value, int)
        or not 1 <= value <= MAX_EMBED_BATCH
    ):
        raise EmbeddingError(
            f"batch_size must be between 1 and {MAX_EMBED_BATCH}",
            code="invalid_rag_settings",
        )
    return value
