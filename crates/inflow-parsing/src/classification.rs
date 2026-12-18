//! Deterministic, local-only classification of captured information.
//!
//! Classification is explainable and cheap: the category comes from the primary
//! item type and the capture channel, the intrinsic format from the file
//! extension, MIME type or primary type, and the tags from a small keyword table
//! applied to the title, filename and (once parsed) the first
//! [`MAX_TEXT_SCAN_CHARS`] characters of the canonical text. No model call,
//! network access or randomness is involved, so re-running it over the same
//! input yields the same result.
//!
//! The format is a family (`word` covers `.doc` and `.docx`), is returned in its
//! own field and is deliberately **not** emitted as a tag; tags come only from
//! the keyword table.

use inflow_domain::enums::{ItemFormat, ItemType, SourceKind};

/// Category of an inline note.
pub const CATEGORY_NOTE: &str = "笔记";
/// Category of a text document.
pub const CATEGORY_DOCUMENT: &str = "文档";
/// Category of a captured web page.
pub const CATEGORY_WEBPAGE: &str = "网页";
/// Category of an ingested email message.
pub const CATEGORY_EMAIL: &str = "邮件";
/// Category of an image.
pub const CATEGORY_IMAGE: &str = "图片";
/// Category of audio and video.
pub const CATEGORY_MEDIA: &str = "音视频";
/// Category of a generic file.
pub const CATEGORY_FILE: &str = "文件";
/// Category of a captured local folder.
pub const CATEGORY_FOLDER: &str = "文件夹";
/// Category of a 3D model asset.
pub const CATEGORY_MODEL_3D: &str = "3D 模型";
/// Fallback category.
pub const CATEGORY_OTHER: &str = "其他";

/// Every category this module can produce, in display order.
pub const CATEGORIES: [&str; 10] = [
    CATEGORY_NOTE,
    CATEGORY_DOCUMENT,
    CATEGORY_WEBPAGE,
    CATEGORY_EMAIL,
    CATEGORY_IMAGE,
    CATEGORY_MEDIA,
    CATEGORY_FILE,
    CATEGORY_FOLDER,
    CATEGORY_MODEL_3D,
    CATEGORY_OTHER,
];

/// Maximum number of keyword tags produced for one item.
pub const MAX_TAGS: usize = 8;

/// Maximum length of one keyword tag, in characters.
pub const MAX_TAG_LENGTH: usize = 32;

/// Longest prefix of the body scanned for keyword tags.
pub const MAX_TEXT_SCAN_CHARS: usize = 20_000;

/// Extension → format, in lookup order (families, not exact suffixes).
const EXTENSION_FORMATS: [(&[&str], ItemFormat); 12] = [
    (&[".pdf"], ItemFormat::Pdf),
    (&[".doc", ".docx", ".odt", ".rtf"], ItemFormat::Word),
    (&[".xls", ".xlsx", ".ods", ".csv"], ItemFormat::Excel),
    (&[".ppt", ".pptx", ".odp"], ItemFormat::Ppt),
    (&[".html", ".htm"], ItemFormat::Html),
    (&[".md", ".markdown"], ItemFormat::Markdown),
    (&[".json"], ItemFormat::Json),
    (&[".txt"], ItemFormat::Text),
    (
        &[
            ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff",
        ],
        ItemFormat::Image,
    ),
    (
        &[".mp3", ".wav", ".m4a", ".flac", ".ogg", ".aac"],
        ItemFormat::Audio,
    ),
    (
        &[".mp4", ".mkv", ".mov", ".avi", ".webm", ".wmv"],
        ItemFormat::Video,
    ),
    (
        &[".fbx", ".glb", ".gltf", ".obj", ".stl", ".3mf"],
        ItemFormat::Model3d,
    ),
];

/// Exact MIME → format. Checked before the generic prefixes, so `text/html`
/// and `text/markdown` win over the `text/*` fallback.
const MIME_FORMATS: [(&str, ItemFormat); 17] = [
    ("application/pdf", ItemFormat::Pdf),
    ("application/msword", ItemFormat::Word),
    (
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ItemFormat::Word,
    ),
    ("application/rtf", ItemFormat::Word),
    ("text/rtf", ItemFormat::Word),
    ("application/vnd.oasis.opendocument.text", ItemFormat::Word),
    ("application/vnd.ms-excel", ItemFormat::Excel),
    (
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ItemFormat::Excel,
    ),
    ("text/csv", ItemFormat::Excel),
    (
        "application/vnd.oasis.opendocument.spreadsheet",
        ItemFormat::Excel,
    ),
    ("application/vnd.ms-powerpoint", ItemFormat::Ppt),
    (
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ItemFormat::Ppt,
    ),
    (
        "application/vnd.oasis.opendocument.presentation",
        ItemFormat::Ppt,
    ),
    ("text/html", ItemFormat::Html),
    ("text/markdown", ItemFormat::Markdown),
    ("application/json", ItemFormat::Json),
    ("text/plain", ItemFormat::Text),
];

/// MIME prefix → format, checked after the exact table.
const MIME_PREFIX_FORMATS: [(&str, ItemFormat); 5] = [
    ("text/", ItemFormat::Text),
    ("image/", ItemFormat::Image),
    ("audio/", ItemFormat::Audio),
    ("video/", ItemFormat::Video),
    ("model/", ItemFormat::Model3d),
];

/// Keyword group → tag, in table order. Matching is case-insensitive and
/// Chinese needs no spaces, so a single `contains` over the folded haystack is
/// enough.
const KEYWORD_TAGS: [(&str, &[&str]); 13] = [
    ("会议", &["会议", "纪要", "meeting", "minutes"]),
    ("报告", &["报告", "汇报", "report"]),
    ("合同", &["合同", "协议", "contract", "agreement"]),
    ("发票", &["发票", "收据", "invoice", "receipt"]),
    ("简历", &["简历", "resume", "curriculum vitae"]),
    ("方案", &["方案", "提案", "计划书", "proposal"]),
    ("预算", &["预算", "budget"]),
    ("需求", &["需求", "prd", "requirement"]),
    ("设计", &["设计", "原型", "design"]),
    ("总结", &["总结", "复盘", "summary", "retrospective"]),
    ("教程", &["教程", "指南", "手册", "tutorial", "guide"]),
    ("论文", &["论文", "研究", "paper", "research"]),
    ("代码", &["代码", "源码", "api", "函数", "code"]),
];

/// The deterministic classification of one item.
///
/// `category` is always one of [`CATEGORIES`]; `format` is the intrinsic format
/// family (`None` when the format is unknown or the item was captured as a URL,
/// which is metadata only); `tags` are keyword tags in table order,
/// deduplicated case-insensitively and capped at [`MAX_TAGS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    /// Display category; one of [`CATEGORIES`].
    pub category: &'static str,
    /// Keyword tags in table order, at most [`MAX_TAGS`] of them.
    pub tags: Vec<String>,
    /// Intrinsic format family, independent of the tags.
    pub format: Option<ItemFormat>,
}

/// Classify one captured item locally: category, format and keyword tags.
///
/// This is a direct port of `classification.py::classify_item`. Capture
/// channels win over names and MIME types: `source_kind = text` is always the
/// `text` format, `source_kind = url` is always `None`. Otherwise the file
/// extension is consulted first, then the exact MIME table, then the generic
/// MIME prefix table, and finally the [`ItemType`] fallback for image, audio and
/// video items.
#[must_use]
pub fn classify_item(
    title: Option<&str>,
    item_type: ItemType,
    mime_type: &str,
    original_name: Option<&str>,
    text: Option<&str>,
    source_kind: Option<SourceKind>,
) -> Classification {
    let category = category_for(item_type, source_kind);
    let format = format_for(item_type, mime_type, original_name, source_kind);

    let scanned: String = text
        .unwrap_or_default()
        .chars()
        .take(MAX_TEXT_SCAN_CHARS)
        .collect();
    let parts: Vec<&str> = [
        title.unwrap_or_default(),
        original_name.unwrap_or_default(),
        scanned.as_str(),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect();
    let haystack = parts.join(" ").to_lowercase();

    let mut tags: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (tag, keywords) in KEYWORD_TAGS {
        if tags.len() >= MAX_TAGS {
            break;
        }
        let matched = keywords
            .iter()
            .any(|keyword| haystack.contains(&keyword.to_lowercase()));
        if !matched {
            continue;
        }
        let cleaned = tag.trim();
        if cleaned.is_empty() || cleaned.chars().count() > MAX_TAG_LENGTH {
            continue;
        }
        let key = cleaned.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        tags.push(cleaned.to_owned());
    }

    Classification {
        category,
        tags,
        format,
    }
}

/// Classify one inline captured text: a note whose format is `text`.
///
/// This is [`classify_item`] with `item_type = note` and `source_kind = text`,
/// which is the semantic the text-capture path has always had.
#[must_use]
pub fn classify_text(title: &str, text: &str) -> Classification {
    classify_item(
        Some(title),
        ItemType::Note,
        "",
        None,
        Some(text),
        Some(SourceKind::Text),
    )
}

/// Resolve the display category from the primary type and the capture channel.
///
/// The note and web checks come first, exactly like the legacy order, so an
/// explicit note stays a note and any item captured through the `url` channel is
/// a web page even when its primary type would suggest otherwise.
fn category_for(item_type: ItemType, source_kind: Option<SourceKind>) -> &'static str {
    if item_type == ItemType::Note {
        return CATEGORY_NOTE;
    }
    if item_type == ItemType::Webpage || source_kind == Some(SourceKind::Url) {
        return CATEGORY_WEBPAGE;
    }
    if item_type == ItemType::Folder || source_kind == Some(SourceKind::Folder) {
        return CATEGORY_FOLDER;
    }
    match item_type {
        ItemType::Document => CATEGORY_DOCUMENT,
        ItemType::Email => CATEGORY_EMAIL,
        ItemType::Image => CATEGORY_IMAGE,
        ItemType::Audio | ItemType::Video => CATEGORY_MEDIA,
        ItemType::File => CATEGORY_FILE,
        ItemType::Folder => CATEGORY_FOLDER,
        ItemType::Model3d => CATEGORY_MODEL_3D,
        ItemType::Note | ItemType::Webpage | ItemType::Other => CATEGORY_OTHER,
    }
}

/// Resolve the intrinsic format: capture channel, extension, MIME, then type.
fn format_for(
    item_type: ItemType,
    mime_type: &str,
    original_name: Option<&str>,
    source_kind: Option<SourceKind>,
) -> Option<ItemFormat> {
    match source_kind {
        Some(SourceKind::Text) => return Some(ItemFormat::Text),
        Some(SourceKind::Folder) => return Some(ItemFormat::Folder),
        // A URL is captured as metadata only, so its format is unknown.
        Some(SourceKind::Url) => return None,
        Some(SourceKind::File) | None => {}
    }
    if item_type == ItemType::Folder {
        return Some(ItemFormat::Folder);
    }

    let extension = extension_of(original_name.unwrap_or_default());
    if !extension.is_empty() {
        for (extensions, format) in EXTENSION_FORMATS {
            if extensions.contains(&extension.as_str()) {
                return Some(format);
            }
        }
    }

    let mime = mime_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if let Some((_, format)) = MIME_FORMATS
        .iter()
        .find(|(candidate, _)| *candidate == mime.as_str())
    {
        return Some(*format);
    }
    for (prefix, format) in MIME_PREFIX_FORMATS {
        if mime.starts_with(prefix) {
            return Some(format);
        }
    }
    match item_type {
        ItemType::Image => Some(ItemFormat::Image),
        ItemType::Audio => Some(ItemFormat::Audio),
        ItemType::Video => Some(ItemFormat::Video),
        ItemType::Model3d => Some(ItemFormat::Model3d),
        _ => None,
    }
}

/// Lower-case file extension including the leading dot, or an empty string.
///
/// Mirrors `PurePath(name).suffix.lower()`: only the final path segment is
/// inspected and a leading dot alone (`.bashrc`) or a trailing dot (`name.`)
/// yields no extension. The name never leaves this function, so a caller's
/// directory structure cannot leak through classification.
fn extension_of(name: &str) -> String {
    let segment = name
        .rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or(name);
    let Some(dot) = segment.rfind('.') else {
        return String::new();
    };
    if dot == 0 || dot + 1 == segment.len() {
        return String::new();
    }
    segment[dot..].to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_are_family_level_and_lower_case() {
        assert_eq!(extension_of("photo.PNG"), ".png");
        assert_eq!(extension_of(r"C:\Users\me\Quarterly Report.DOCX"), ".docx");
        assert_eq!(extension_of("/tmp/archive.tar.gz"), ".gz");
        assert_eq!(extension_of(".bashrc"), "");
        assert_eq!(extension_of("name."), "");
        assert_eq!(extension_of("no-extension"), "");
    }

    #[test]
    fn inline_text_is_a_note_with_the_text_format() {
        let classification = classify_text("周一会议纪要", "讨论了预算与合同条款。");
        assert_eq!(classification.category, CATEGORY_NOTE);
        assert_eq!(classification.format, Some(ItemFormat::Text));
        assert_eq!(classification.tags, vec!["会议", "合同", "预算"]);
    }

    #[test]
    fn every_category_constant_is_listed_once() {
        for category in CATEGORIES {
            assert_eq!(
                CATEGORIES.iter().filter(|item| **item == category).count(),
                1
            );
        }
    }
}
