"""Unit tests for deterministic local classification."""

from __future__ import annotations

from infoworld.classification import classify_item


def test_meeting_note_gets_category_and_keyword_tags() -> None:
    result = classify_item(
        title="周一会议纪要",
        item_type="note",
        text="讨论了预算与合同条款。",
    )

    assert result.category == "笔记"
    assert "会议" in result.tags
    assert "预算" in result.tags
    assert "合同" in result.tags
    assert len(result.tags) == len(set(tag.casefold() for tag in result.tags))


def test_file_format_tags_come_from_extension_then_mime() -> None:
    pdf = classify_item(
        title="季度报告.pdf",
        item_type="document",
        mime_type="application/pdf",
        original_name="季度报告.pdf",
    )
    assert pdf.category == "文档"
    assert pdf.tags[0] == "PDF"
    assert "报告" in pdf.tags

    word = classify_item(
        title="contract.docx",
        item_type="document",
        mime_type="application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        original_name="contract.docx",
    )
    assert word.tags[0] == "Word"
    assert "合同" in word.tags


def test_media_and_web_categories_are_distinct() -> None:
    assert (
        classify_item(title="photo.png", item_type="image").category == "图片"
    )
    assert (
        classify_item(title="recording.mp3", item_type="audio").category
        == "音视频"
    )
    assert (
        classify_item(title="clip.mp4", item_type="video").category == "音视频"
    )
    assert (
        classify_item(title="Article", item_type="webpage", source_kind="url").category
        == "网页"
    )
    assert classify_item(title="misc.bin", item_type="file").category == "文件"
    assert classify_item(title="x", item_type="other").category == "其他"


def test_tags_are_bounded_and_deduplicated() -> None:
    result = classify_item(
        title="会议 报告 合同 发票 简历 方案 预算 需求 设计 总结 教程 论文 代码",
        item_type="note",
        text="会议 报告 合同 发票 简历 方案 预算 需求 设计 总结 教程 论文 代码",
    )

    assert len(result.tags) <= 8
    lowered = [tag.casefold() for tag in result.tags]
    assert len(lowered) == len(set(lowered))


def test_classification_is_stable_for_the_same_input() -> None:
    first = classify_item(
        title="预算方案.md",
        item_type="document",
        mime_type="text/markdown",
        original_name="预算方案.md",
        text="预算方案正文",
    )
    second = classify_item(
        title="预算方案.md",
        item_type="document",
        mime_type="text/markdown",
        original_name="预算方案.md",
        text="预算方案正文",
    )
    assert first == second
