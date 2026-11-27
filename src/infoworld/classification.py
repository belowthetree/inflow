"""Deterministic, local-only classification of captured information.

Classification is intentionally explainable and cheap: the category comes from
the primary type and capture channel, the intrinsic format from the file
extension, MIME type, or primary type, and tags from a small keyword table
applied to the title, filename, and (after parsing) the first part of the
canonical text.  No model call, network access, or randomness is involved, so
re-running it over the same input is stable.

The result is stored on the item (``category`` + ``tags`` + ``format``) and can
be refreshed by the background parser once text is available.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import PurePath

from .domain.enums import ItemFormat, ItemType
from .domain.validation import normalize_format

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

_EXTENSION_FORMATS: tuple[tuple[frozenset[str], ItemFormat], ...] = (
    (frozenset({".pdf"}), ItemFormat.PDF),
    (frozenset({".doc", ".docx", ".odt", ".rtf"}), ItemFormat.WORD),
    (frozenset({".xls", ".xlsx", ".ods", ".csv"}), ItemFormat.EXCEL),
    (frozenset({".ppt", ".pptx", ".odp"}), ItemFormat.PPT),
    (frozenset({".html", ".htm"}), ItemFormat.HTML),
    (frozenset({".md", ".markdown"}), ItemFormat.MARKDOWN),
    (frozenset({".json"}), ItemFormat.JSON),
    (frozenset({".txt"}), ItemFormat.TEXT),
    (
        frozenset({".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff"}),
        ItemFormat.IMAGE,
    ),
    (
        frozenset({".mp3", ".wav", ".m4a", ".flac", ".ogg", ".aac"}),
        ItemFormat.AUDIO,
    ),
    (
        frozenset({".mp4", ".mkv", ".mov", ".avi", ".webm", ".wmv"}),
        ItemFormat.VIDEO,
    ),
)

# Exact MIME matches are checked before the generic text/image/audio/video
# prefixes, so text/html and text/markdown win over the text fallback.
_MIME_FORMATS: dict[str, ItemFormat] = {
    "application/pdf": ItemFormat.PDF,
    "application/msword": ItemFormat.WORD,
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document": (
        ItemFormat.WORD
    ),
    "application/rtf": ItemFormat.WORD,
    "text/rtf": ItemFormat.WORD,
    "application/vnd.oasis.opendocument.text": ItemFormat.WORD,
    "application/vnd.ms-excel": ItemFormat.EXCEL,
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet": (
        ItemFormat.EXCEL
    ),
    "text/csv": ItemFormat.EXCEL,
    "application/vnd.oasis.opendocument.spreadsheet": ItemFormat.EXCEL,
    "application/vnd.ms-powerpoint": ItemFormat.PPT,
    "application/vnd.openxmlformats-officedocument.presentationml.presentation": (
        ItemFormat.PPT
    ),
    "application/vnd.oasis.opendocument.presentation": ItemFormat.PPT,
    "text/html": ItemFormat.HTML,
    "text/markdown": ItemFormat.MARKDOWN,
    "application/json": ItemFormat.JSON,
}

_MIME_PREFIX_FORMATS: tuple[tuple[str, ItemFormat], ...] = (
    ("text/", ItemFormat.TEXT),
    ("image/", ItemFormat.IMAGE),
    ("audio/", ItemFormat.AUDIO),
    ("video/", ItemFormat.VIDEO),
)

_ITEM_TYPE_FORMATS: dict[ItemType, ItemFormat] = {
    ItemType.IMAGE: ItemFormat.IMAGE,
    ItemType.AUDIO: ItemFormat.AUDIO,
    ItemType.VIDEO: ItemFormat.VIDEO,
}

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
    format: str | None = None

    def __post_init__(self) -> None:
        if self.category not in CATEGORIES:
            raise ValueError("unknown classification category")
        if not isinstance(self.tags, tuple):
            object.__setattr__(self, "tags", tuple(self.tags))
        object.__setattr__(self, "format", normalize_format(self.format))


def classify_item(
    *,
    title: str | None,
    item_type: ItemType | str,
    mime_type: str = "",
    original_name: str | None = None,
    text: str | None = None,
    source_kind: str | None = None,
) -> Classification:
    """Return a stable category, format, and at most eight keyword tags."""

    resolved_type = ItemType.parse(item_type, field="item_type")
    category = _category_for(resolved_type, source_kind)
    resolved_format = _format_for(
        item_type=resolved_type,
        mime_type=mime_type,
        original_name=original_name,
        source_kind=source_kind,
    )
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

    return Classification(
        category=category,
        tags=tuple(tags),
        format=resolved_format.value if resolved_format is not None else None,
    )


def _format_for(
    *,
    item_type: ItemType,
    mime_type: str,
    original_name: str | None,
    source_kind: str | None,
) -> ItemFormat | None:
    """Resolve the intrinsic format: capture channel, extension, MIME, type."""

    if source_kind == "text":
        return ItemFormat.TEXT
    if source_kind == "url":
        # URLs are captured as metadata only, so their format is unknown.
        return None

    extension = _extension(original_name or "")
    for extensions, resolved in _EXTENSION_FORMATS:
        if extension in extensions:
            return resolved

    mime = (mime_type or "").split(";", 1)[0].strip().lower()
    exact = _MIME_FORMATS.get(mime)
    if exact is not None:
        return exact
    for prefix, resolved in _MIME_PREFIX_FORMATS:
        if mime.startswith(prefix):
            return resolved
    return _ITEM_TYPE_FORMATS.get(item_type)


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
