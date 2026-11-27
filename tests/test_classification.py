"""Unit tests for deterministic local classification."""

from __future__ import annotations

import pytest

from infoworld.classification import classify_item

FORMAT_LABELS = {
    "PDF",
    "Word",
    "Excel",
    "PPT",
    "HTML",
    "Markdown",
    "JSON",
    "文本",
    "图片",
    "音频",
    "视频",
}


def test_meeting_note_gets_category_keyword_tags_and_text_format() -> None:
    result = classify_item(
        title="周一会议纪要",
        item_type="note",
        text="讨论了预算与合同条款。",
        source_kind="text",
    )

    assert result.category == "笔记"
    assert result.format == "text"
    assert "会议" in result.tags
    assert "预算" in result.tags
    assert "合同" in result.tags
    assert len(result.tags) == len(set(tag.casefold() for tag in result.tags))


@pytest.mark.parametrize(
    ("original_name", "mime_type", "expected"),
    [
        ("季度报告.pdf", "application/pdf", "pdf"),
        ("contract.docx", "", "word"),
        ("contract.doc", "", "word"),
        ("sheet.xlsx", "", "excel"),
        ("legacy.csv", "text/plain", "excel"),
        ("slides.pptx", "", "ppt"),
        ("page.html", "", "html"),
        ("plan.md", "text/plain", "markdown"),
        ("data.json", "", "json"),
        ("notes.txt", "", "text"),
        ("photo.PNG", "", "image"),
        ("recording.mp3", "", "audio"),
        ("clip.mp4", "", "video"),
    ],
)
def test_file_format_comes_from_extension_first(
    original_name: str, mime_type: str, expected: str
) -> None:
    result = classify_item(
        title=original_name,
        item_type="document",
        mime_type=mime_type,
        original_name=original_name,
        source_kind="file",
    )

    assert result.format == expected


@pytest.mark.parametrize(
    ("mime_type", "expected"),
    [
        ("application/pdf", "pdf"),
        (
            "application/vnd.openxmlformats-officedocument."
            "wordprocessingml.document",
            "word",
        ),
        ("application/rtf", "word"),
        ("application/vnd.oasis.opendocument.text", "word"),
        (
            "application/vnd.openxmlformats-officedocument."
            "spreadsheetml.sheet",
            "excel",
        ),
        ("text/csv", "excel"),
        ("application/vnd.oasis.opendocument.spreadsheet", "excel"),
        (
            "application/vnd.openxmlformats-officedocument."
            "presentationml.presentation",
            "ppt",
        ),
        ("application/vnd.oasis.opendocument.presentation", "ppt"),
        ("text/html", "html"),
        ("text/markdown", "markdown"),
        ("application/json", "json"),
        ("text/plain", "text"),
        ("image/png", "image"),
        ("audio/mpeg", "audio"),
        ("video/mp4", "video"),
    ],
)
def test_file_format_falls_back_to_mime_without_extension(
    mime_type: str, expected: str
) -> None:
    result = classify_item(
        title="download",
        item_type="file",
        mime_type=mime_type,
        original_name="download",
        source_kind="file",
    )

    assert result.format == expected


@pytest.mark.parametrize(
    ("item_type", "expected"),
    [("image", "image"), ("audio", "audio"), ("video", "video")],
)
def test_media_format_falls_back_to_item_type(
    item_type: str, expected: str
) -> None:
    result = classify_item(title="clip", item_type=item_type)

    assert result.format == expected


def test_unknown_format_stays_none() -> None:
    assert classify_item(title="misc.bin", item_type="file").format is None
    assert (
        classify_item(
            title="download",
            item_type="document",
            mime_type="application/octet-stream",
            original_name="download",
            source_kind="file",
        ).format
        is None
    )


def test_text_and_url_capture_channels_win_over_names() -> None:
    text = classify_item(
        title="report.pdf",
        item_type="note",
        mime_type="application/pdf",
        original_name="report.pdf",
        source_kind="text",
    )
    url = classify_item(
        title="report.pdf",
        item_type="webpage",
        mime_type="application/pdf",
        original_name="report.pdf",
        source_kind="url",
    )

    assert text.format == "text"
    assert url.format is None


def test_file_formats_are_not_emitted_as_tags() -> None:
    pdf = classify_item(
        title="季度报告.pdf",
        item_type="document",
        mime_type="application/pdf",
        original_name="季度报告.pdf",
        source_kind="file",
    )
    word = classify_item(
        title="contract.docx",
        item_type="document",
        mime_type=(
            "application/vnd.openxmlformats-officedocument."
            "wordprocessingml.document"
        ),
        original_name="contract.docx",
        source_kind="file",
    )

    assert pdf.format == "pdf"
    assert word.format == "word"
    assert set(pdf.tags).isdisjoint(FORMAT_LABELS)
    assert set(word.tags).isdisjoint(FORMAT_LABELS)
    assert "报告" in pdf.tags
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
        source_kind="file",
    )
    second = classify_item(
        title="预算方案.md",
        item_type="document",
        mime_type="text/markdown",
        original_name="预算方案.md",
        text="预算方案正文",
        source_kind="file",
    )
    assert first == second
    assert first.format == "markdown"
