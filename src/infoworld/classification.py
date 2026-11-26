"""Deterministic, local-only classification of captured information.

Classification is intentionally explainable and cheap: the primary type already
comes from MIME/extension inference, while tags come from the file format and a
small keyword table applied to the title, filename, and (after parsing) the
first part of the canonical text.  No model call, network access, or randomness
is involved, so re-running it over the same input is stable.

The result is stored on the item (``category`` + ``tags``) and can be refreshed
by the background parser once text is available.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import PurePath

from .domain.enums import ItemType

__all__ = [
    "CATEGORIES",
    "Classification",
    "classify_item",
]

CATEGORY_NOTE = "笔记"
CATEGORY_DOCUMENT = "文档"
CATEGORY_WEBPAGE = "网页"
CATEGORY_IMAGE = "图片"
CATEGORY_MEDIA = "音视频"
CATEGORY_FILE = "文件"
CATEGORY_OTHER = "其他"
CATEGORIES = (
    CATEGORY_NOTE,
    CATEGORY_DOCUMENT,
    CATEGORY_WEBPAGE,
    CATEGORY_IMAGE,
    CATEGORY_MEDIA,
    CATEGORY_FILE,
    CATEGORY_OTHER,
)

MAX_TAGS = 8
MAX_TAG_LENGTH = 32
MAX_TEXT_SCAN_CHARS = 20_000

_FORMAT_TAGS: tuple[tuple[frozenset[str], str], ...] = (
    (frozenset({".pdf"}), "PDF"),
    (frozenset({".doc", ".docx", ".odt", ".rtf"}), "Word"),
    (frozenset({".xls", ".xlsx", ".ods", ".csv"}), "Excel"),
    (frozenset({".ppt", ".pptx", ".odp"}), "PPT"),
    (frozenset({".html", ".htm"}), "HTML"),
    (frozenset({".md", ".markdown"}), "Markdown"),
    (frozenset({".json"}), "JSON"),
    (frozenset({".txt"}), "文本"),
    (frozenset({".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff"}), "图片"),
    (
        frozenset({".mp3", ".wav", ".m4a", ".flac", ".ogg", ".aac"}),
        "音频",
    ),
    (
        frozenset({".mp4", ".mkv", ".mov", ".avi", ".webm", ".wmv"}),
        "视频",
    ),
)

# Keyword -> tag.  Matching is case-insensitive; Chinese does not need spaces.
_KEYWORD_TAGS: tuple[tuple[str, tuple[str, ...]], ...] = (
    ("会议", ("会议", "纪要", "meeting", "minutes")),
    ("报告", ("报告", "汇报", "report")),
    ("合同", ("合同", "协议", "contract", "agreement")),
    ("发票", ("发票", "收据", "invoice", "receipt")),
    ("简历", ("简历", "resume", "curriculum vitae")),
    ("方案", ("方案", "提案", "计划书", "proposal")),
    ("预算", ("预算", "budget")),
    ("需求", ("需求", "prd", "requirement")),
    ("设计", ("设计", "原型", "design")),
    ("总结", ("总结", "复盘", "summary", "retrospective")),
    ("教程", ("教程", "指南", "手册", "tutorial", "guide")),
    ("论文", ("论文", "研究", "paper", "research")),
    ("代码", ("代码", "源码", "api", "函数", "code")),
)


@dataclass(frozen=True, slots=True)
class Classification:
    category: str
    tags: tuple[str, ...]

    def __post_init__(self) -> None:
        if self.category not in CATEGORIES:
            raise ValueError("unknown classification category")
        if not isinstance(self.tags, tuple):
            object.__setattr__(self, "tags", tuple(self.tags))


def classify_item(
    *,
    title: str | None,
    item_type: ItemType | str,
    mime_type: str = "",
    original_name: str | None = None,
    text: str | None = None,
    source_kind: str | None = None,
) -> Classification:
    """Return a stable category and at most eight tags for one item."""

    resolved_type = ItemType.parse(item_type, field="item_type")
    category = _category_for(resolved_type, source_kind)
    tags: list[str] = []
    seen: set[str] = set()

    def add(tag: str) -> None:
        cleaned = tag.strip()
        if not cleaned or len(cleaned) > MAX_TAG_LENGTH:
            return
        key = cleaned.casefold()
        if key in seen or len(tags) >= MAX_TAGS:
            return
        seen.add(key)
        tags.append(cleaned)

    extension = _extension(original_name or title or "")
    mime = (mime_type or "").strip().lower()
    for extensions, format_tag in _FORMAT_TAGS:
        if extension in extensions:
            add(format_tag)
            break
    else:
        if mime.startswith("image/"):
            add("图片")
        elif mime.startswith("audio/"):
            add("音频")
        elif mime.startswith("video/"):
            add("视频")
        elif mime == "application/pdf":
            add("PDF")
        elif mime.startswith("text/"):
            add("文本")

    haystack = " ".join(
        part
        for part in (
            title or "",
            original_name or "",
            (text or "")[:MAX_TEXT_SCAN_CHARS],
        )
        if part
    ).casefold()
    for tag, keywords in _KEYWORD_TAGS:
        if any(keyword.casefold() in haystack for keyword in keywords):
            add(tag)
        if len(tags) >= MAX_TAGS:
            break

    return Classification(category=category, tags=tuple(tags))


def _category_for(item_type: ItemType, source_kind: str | None) -> str:
    if item_type is ItemType.NOTE:
        return CATEGORY_NOTE
    if item_type is ItemType.WEBPAGE or source_kind == "url":
        return CATEGORY_WEBPAGE
    if item_type is ItemType.DOCUMENT:
        return CATEGORY_DOCUMENT
    if item_type is ItemType.IMAGE:
        return CATEGORY_IMAGE
    if item_type in {ItemType.AUDIO, ItemType.VIDEO}:
        return CATEGORY_MEDIA
    if item_type is ItemType.FILE:
        return CATEGORY_FILE
    return CATEGORY_OTHER


def _extension(name: str) -> str:
    try:
        return PurePath(name).suffix.lower()
    except (TypeError, ValueError):
        return ""
