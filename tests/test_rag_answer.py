"""Tests for grounded RAG answers (extractive + LLM) over hybrid retrieval.

Everything is offline and deterministic: the default local hashing embedder
builds a real vector generation over ``tmp_path`` data, and the optional chat
model is always a fake provider that records the prompts it receives.  No
socket is opened and no API key is read.
"""

from __future__ import annotations

import json
import re

import pytest

from infoworld.domain.retrieval import SearchFilters
from infoworld.rag.answer import NO_ANSWER_TEXT, AnswerService
from infoworld.rag.chat import ChatError, ChatReply
from infoworld.rag.embeddings import HashingEmbedding
from infoworld.rag.hybrid import HybridSearcher
from infoworld.rag.settings import RagSettings
from infoworld.services import InfoService

QUESTION = "向量召回方案"


class FakeChatProvider:
    """Deterministic chat provider that records every prompt it receives."""

    supports_tools = False

    def __init__(
        self,
        text: str,
        *,
        provider_id: str = "ollama",
        model: str = "fake-chat",
    ) -> None:
        self._text = text
        self.provider_id = provider_id
        self.model = model
        self.calls: list[list[dict]] = []

    def available(self) -> bool:
        return True

    def chat(self, messages, *, tools=None) -> ChatReply:
        self.calls.append([dict(message) for message in messages])
        return ChatReply(text=self._text)

    @property
    def last_user_message(self) -> str:
        return self.calls[-1][1]["content"]


def _service(tmp_path) -> InfoService:
    return InfoService(tmp_path / "data")


def _answer_service(
    service: InfoService,
    provider: FakeChatProvider | None = None,
    *,
    settings: RagSettings | None = None,
) -> AnswerService:
    """Build an AnswerService over the service's real DB and embedder config."""

    searcher = HybridSearcher(service._db, embedder=HashingEmbedding())
    return AnswerService(
        searcher, chat_provider=provider, settings=settings
    )


def _llm_answer(
    service: InfoService,
    reply: str,
    *,
    provider_id: str = "ollama",
    settings: RagSettings | None = None,
) -> tuple[FakeChatProvider, dict]:
    provider = FakeChatProvider(reply, provider_id=provider_id)
    answer = (
        _answer_service(service, provider, settings=settings)
        .ask(QUESTION, mode="llm")
        .to_dict()
    )
    return provider, answer


# ----------------------------------------------------------------------
# 1. Extractive answers (default, fully offline)
# ----------------------------------------------------------------------
def test_extractive_answer_quotes_evidence_with_citations(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        item = service.capture_text(
            "向量召回方案：使用嵌入向量进行语义相似度计算。今天天气很好。",
            title="向量召回方案",
        )

        answer = service.ask(QUESTION)

        assert answer["status"] == "answered"
        assert answer["mode"] == "extractive"
        assert answer["grounded"] is True
        assert "[1]" in answer["answer"]
        # A sentence from the captured document is quoted verbatim.
        assert "使用嵌入向量进行语义相似度计算。" in answer["answer"]

        assert len(answer["citations"]) >= 1
        citation = answer["citations"][0]
        assert citation["index"] == 1
        assert citation["item_id"] == item.id
        assert isinstance(citation["chunk_id"], str) and citation["chunk_id"]
        assert "source_locator" in citation
        assert citation["document_id"]

        assert answer["evidence"]
        assert answer["model"] is None
        assert answer["degraded"] is False

        # The service boundary payload must always be JSON-serialisable.
        encoded = json.dumps(answer)
        assert json.loads(encoded)["status"] == "answered"
    finally:
        service.close()


# ----------------------------------------------------------------------
# 2. Honest no-answer behaviour
# ----------------------------------------------------------------------
def test_no_answer_on_empty_and_irrelevant_libraries(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        empty = service.ask("量子纠缠贝尔不等式验证")
        assert empty["status"] == "no_answer"
        assert empty["answer"] == NO_ANSWER_TEXT
        assert empty["citations"] == []
        assert empty["grounded"] is False

        # Capture an unrelated document: retrieval may return weak vector
        # neighbours, but weak evidence must never be presented as an answer.
        service.capture_text("今天天气很好，适合出门散步。", title="天气记录")
        irrelevant = service.ask("量子纠缠贝尔不等式验证")
        assert irrelevant["status"] == "no_answer"
        assert irrelevant["answer"] == NO_ANSWER_TEXT
        assert irrelevant["citations"] == []
        assert irrelevant["grounded"] is False
    finally:
        service.close()


# ----------------------------------------------------------------------
# 3. Filters restrict the evidence set
# ----------------------------------------------------------------------
def test_answer_filters_restrict_evidence(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        item = service.capture_text(
            "会议纪要：向量召回方案的评审要点与下一步计划。",
            title="会议纪要：向量召回方案",
        )

        matching_type = service.ask(
            QUESTION, filters=SearchFilters(item_type="note")
        )
        matching_category = service.ask(
            QUESTION, filters=SearchFilters(category=item.category)
        )
        assert matching_type["status"] == "answered"
        assert matching_type["citations"][0]["item_id"] == item.id
        assert matching_category["status"] == "answered"

        mismatching_type = service.ask(
            QUESTION, filters=SearchFilters(item_type="webpage")
        )
        mismatching_category = service.ask(
            QUESTION, filters=SearchFilters(category="文档")
        )
        assert mismatching_type["status"] == "no_answer"
        assert mismatching_type["citations"] == []
        assert mismatching_category["status"] == "no_answer"
        assert mismatching_category["answer"] == NO_ANSWER_TEXT
    finally:
        service.close()


# ----------------------------------------------------------------------
# 4. Instrumented LLM answers
# ----------------------------------------------------------------------
def _seed_llm_library(service: InfoService) -> str:
    item = service.capture_text(
        "向量召回方案：使用嵌入向量进行语义相似度计算。",
        title="向量召回方案",
    )
    return item.id


def test_llm_answer_with_valid_citation_is_grounded(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        item_id = _seed_llm_library(service)
        provider, answer = _llm_answer(service, "答案是 使用嵌入向量进行语义相似度计算 [1]")

        assert answer["status"] == "answered"
        assert answer["mode"] == "llm"
        assert answer["grounded"] is True
        assert answer["answer"] == "答案是 使用嵌入向量进行语义相似度计算 [1]"
        assert [citation["index"] for citation in answer["citations"]] == [1]
        assert answer["citations"][0]["item_id"] == item_id
        assert answer["citation_warnings"] == []
        assert answer["model"]["provider"] == "ollama"

        # The provider saw the numbered context block it had to cite.
        assert len(provider.calls) == 1
        messages = provider.calls[0]
        assert [message["role"] for message in messages] == ["system", "user"]
        assert "[1]" in messages[1]["content"]
        assert "item_id: " + item_id in messages[1]["content"]
    finally:
        service.close()


def test_llm_insufficient_evidence_is_no_answer(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        _seed_llm_library(service)
        provider, answer = _llm_answer(service, "INSUFFICIENT_EVIDENCE")

        assert len(provider.calls) == 1
        assert answer["status"] == "no_answer"
        assert answer["mode"] == "llm"
        assert answer["answer"] == NO_ANSWER_TEXT
        assert answer["citations"] == []
        assert answer["grounded"] is False
    finally:
        service.close()


def test_llm_invalid_citation_is_stripped_and_reported(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        _seed_llm_library(service)
        provider, answer = _llm_answer(service, "无效引用来源 [99] 的回答")

        assert provider.calls
        assert answer["status"] == "answered"
        assert 99 in answer["citation_warnings"]
        assert "[99]" not in answer["answer"]
        assert "无效引用来源" in answer["answer"]
        # An invented marker cannot fabricate a citation.
        assert answer["citations"] == []
        assert answer["grounded"] is False
    finally:
        service.close()


def test_llm_answer_without_citations_is_not_grounded(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        _seed_llm_library(service)
        _provider, answer = _llm_answer(service, "这是一个没有任何引用的回答。")

        assert answer["status"] == "answered"
        assert answer["answer"] == "这是一个没有任何引用的回答。"
        assert answer["citations"] == []
        assert answer["citation_warnings"] == []
        assert answer["grounded"] is False
    finally:
        service.close()


# ----------------------------------------------------------------------
# 5. Cloud policy enforcement per provider
# ----------------------------------------------------------------------
@pytest.mark.parametrize("remote_provider_id", ["openai_compatible", "opencode_go"])
def test_remote_provider_only_receives_cloud_allowed_content(
    tmp_path, remote_provider_id
) -> None:
    service = _service(tmp_path)
    try:
        service.capture_text(
            "向量召回方案云端说明：云端允许处理的内容。",
            title="云端资料",
            cloud_policy="cloud_allowed",
        )
        service.capture_text(
            "向量召回方案本地说明：仅限本地处理的内容。",
            title="本地资料",
        )

        remote_provider, remote_answer = _llm_answer(
            service, "答案 [1]", provider_id=remote_provider_id
        )
        remote_prompt = remote_provider.last_user_message
        assert "云端说明" in remote_prompt
        assert "本地说明" not in remote_prompt
        assert remote_answer["excluded_cloud_items"] == 1
        assert [c["index"] for c in remote_answer["citations"]] == [1]

        local_provider, local_answer = _llm_answer(
            service, "答案 [1] [2]", provider_id="ollama"
        )
        local_prompt = local_provider.last_user_message
        assert "云端说明" in local_prompt
        assert "本地说明" in local_prompt
        assert local_answer["excluded_cloud_items"] == 0
        assert len(local_answer["citations"]) >= 1
    finally:
        service.close()


def test_remote_provider_with_only_local_evidence_returns_no_answer(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        service.capture_text(
            "向量召回方案本地说明：只允许本地处理的内容。", title="本地资料"
        )

        provider, answer = _llm_answer(
            service, "[1]", provider_id="openai_compatible"
        )

        assert provider.calls == []
        # Everything was excluded before leaving the machine: the provider is
        # never even invoked, so no local-only content can leak into a prompt.
        assert answer["status"] == "no_answer"
        assert answer["answer"] == NO_ANSWER_TEXT
        assert answer["citations"] == []
        assert answer["grounded"] is False
        assert answer["excluded_cloud_items"] == 1
        assert answer["degraded"] is True
        assert answer["degraded_reason"] == "cloud_policy_excluded"
    finally:
        service.close()


def test_llm_mode_without_chat_provider_raises(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        _seed_llm_library(service)
        answer_service = _answer_service(service, None)

        with pytest.raises(ChatError) as caught:
            answer_service.ask(QUESTION, mode="llm")
        assert caught.value.code == "llm_unavailable"
    finally:
        service.close()


# ----------------------------------------------------------------------
# 6. Context budget and per-item chunk cap
# ----------------------------------------------------------------------
def test_llm_context_respects_budget_and_per_item_cap(tmp_path) -> None:
    service = _service(tmp_path)
    try:
        for index in range(4):
            service.capture_text(
                f"预算方案文档{index}：向量召回方案的第{index}份材料。"
                + "补充说明内容。" * 20,
                title=f"预算材料{index}",
            )
        settings = RagSettings(
            context_max_chars=1200, max_context_chunks_per_item=1
        )
        provider = FakeChatProvider("答案 [1]")

        answer = (
            _answer_service(service, provider, settings=settings)
            .ask(QUESTION, mode="llm")
            .to_dict()
        )

        assert len(provider.calls) == 1
        prompt = provider.last_user_message
        assert prompt.startswith(f"Question:\n{QUESTION}\n\nContext:\n")
        context = prompt.split("Context:\n", 1)[1]

        # The character budget is respected (small bounded overhead only).
        assert len(context) <= settings.context_max_chars + 5
        assert answer["context_chars"] <= settings.context_max_chars + 5
        assert len(prompt) <= settings.context_max_chars + len(QUESTION) + 100

        # Numbered blocks are contiguous and no item exceeds the per-item cap.
        block_numbers = re.findall(r"^\[(\d+)\] ", context, flags=re.MULTILINE)
        assert len(block_numbers) >= 2
        assert block_numbers == [str(number) for number in range(1, len(block_numbers) + 1)]
        item_ids = re.findall(r"item_id: ([0-9a-f-]{36})", context)
        assert item_ids
        for item_id in set(item_ids):
            assert item_ids.count(item_id) <= settings.max_context_chunks_per_item

        assert answer["status"] == "answered"
        assert [citation["index"] for citation in answer["citations"]] == [1]
    finally:
        service.close()
