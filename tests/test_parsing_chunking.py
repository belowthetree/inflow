"""Unit tests for structure-aware chunking."""

from __future__ import annotations

import pytest

from infoworld.parsing.chunking import (
    CHUNKER_VERSION,
    DEFAULT_MAX_CHARS,
    chunk_text,
)


def test_empty_or_blank_text_has_no_chunks() -> None:
    assert chunk_text("") == ()
    assert chunk_text(" \n\n\t") == ()


def test_short_text_is_one_chunk_with_offsets() -> None:
    text = "一条简短笔记。"
    chunks = chunk_text(text)

    assert len(chunks) == 1
    chunk = chunks[0]
    assert chunk.ordinal == 0
    assert chunk.text == text
    assert chunk.char_start == 0
    assert chunk.char_end == len(text)
    assert chunk.heading is None
    assert chunk.content_hash
    assert CHUNKER_VERSION


def test_markdown_headings_start_new_chunks_and_carry_heading() -> None:
    text = (
        "# 项目计划\n\n"
        "第一段介绍。\n\n"
        "## 里程碑\n\n"
        "第二段内容。\n\n"
        "### 风险\n\n"
        "第三段内容。"
    )
    chunks = chunk_text(text)

    assert [chunk.heading for chunk in chunks] == ["项目计划", "里程碑", "风险"]
    assert "第一段介绍。" in chunks[0].text
    assert "第二段内容。" in chunks[1].text
    assert "第三段内容。" in chunks[2].text
    # The heading text itself is not duplicated into the chunk body.
    assert "## 里程碑" not in chunks[1].text


def test_numbered_section_headings_are_recognised() -> None:
    text = "一、背景\n\n背景正文。\n\n2.1 目标\n\n目标正文。"
    chunks = chunk_text(text)

    assert [chunk.heading for chunk in chunks] == ["一、背景", "2.1 目标"]
    assert [chunk.ordinal for chunk in chunks] == [0, 1]


def test_long_paragraph_is_split_near_punctuation() -> None:
    sentence = "这是一个用于测试分块的句子。"
    text = sentence * 200
    chunks = chunk_text(text, max_chars=220)

    assert len(chunks) > 1
    assert all(len(chunk.text) <= 220 for chunk in chunks)
    # No content is dropped: joining the pieces contains every occurrence.
    assert sum(chunk.text.count("这是一个") for chunk in chunks) == 200
    assert chunks[0].ordinal == 0
    assert [chunk.ordinal for chunk in chunks] == list(range(len(chunks)))
    assert chunks[0].char_start == 0
    assert chunks[-1].char_end == len(text)


def test_paragraph_merging_respects_the_maximum() -> None:
    paragraphs = ["段落" * 30 for _ in range(20)]
    chunks = chunk_text("\n\n".join(paragraphs), max_chars=300)

    assert all(len(chunk.text) <= 300 for chunk in chunks)
    assert len(chunks) >= 2


def test_crlf_offsets_point_into_the_original_text() -> None:
    text = "# 标题\r\n\r\n第一段。\r\n\r\n第二段。"
    chunks = chunk_text(text)

    for chunk in chunks:
        span = text[chunk.char_start : chunk.char_end]
        assert chunk.text.replace("\n", "").replace("\r", "") in span.replace(
            "\n", ""
        ).replace("\r", "")
    assert chunks[0].heading == "标题"
    assert chunks[0].char_start <= chunks[-1].char_end


def test_invalid_arguments_are_rejected() -> None:
    with pytest.raises(TypeError):
        chunk_text(b"bytes")  # type: ignore[arg-type]
    with pytest.raises(ValueError):
        chunk_text("text", max_chars=10)
    with pytest.raises(TypeError):
        chunk_text("text", max_chars=True)  # type: ignore[arg-type]
    assert DEFAULT_MAX_CHARS >= 100
