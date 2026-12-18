//! Classification parity with `tests/test_classification.py`.
//!
//! Every legacy assertion is ported: category from item type and capture
//! channel, format from extension → MIME → item type, the text/url channel
//! overrides, the 13 keyword groups, the eight-tag cap and the guarantee that a
//! format never becomes a tag.

use inflow_domain::enums::{ItemFormat, ItemType, SourceKind};
use inflow_parsing::classification::{
    classify_item, classify_text, CATEGORIES, CATEGORY_DOCUMENT, CATEGORY_EMAIL, CATEGORY_FILE,
    CATEGORY_FOLDER, CATEGORY_IMAGE, CATEGORY_MEDIA, CATEGORY_MODEL_3D, CATEGORY_NOTE,
    CATEGORY_OTHER, CATEGORY_WEBPAGE, MAX_TAGS, MAX_TAG_LENGTH,
};

fn classify(
    title: Option<&str>,
    item_type: ItemType,
    mime_type: &str,
    original_name: Option<&str>,
    text: Option<&str>,
    source_kind: Option<SourceKind>,
) -> inflow_parsing::Classification {
    classify_item(
        title,
        item_type,
        mime_type,
        original_name,
        text,
        source_kind,
    )
}

/// Every name a format has been displayed as; none of them may become a tag.
const FORMAT_LABELS: [&str; 22] = [
    "pdf", "word", "excel", "ppt", "html", "markdown", "json", "text", "image", "audio", "video",
    "PDF", "Word", "Excel", "PPT", "HTML", "Markdown", "JSON", "文本", "图片", "音频", "视频",
];

#[test]
fn meeting_note_gets_category_keyword_tags_and_text_format() {
    let result = classify(
        Some("周一会议纪要"),
        ItemType::Note,
        "",
        None,
        Some("讨论了预算与合同条款。"),
        Some(SourceKind::Text),
    );

    assert_eq!(result.category, CATEGORY_NOTE);
    assert_eq!(result.format, Some(ItemFormat::Text));
    for tag in ["会议", "预算", "合同"] {
        assert!(result.tags.iter().any(|value| value == tag), "{tag}");
    }
    let mut folded: Vec<String> = result.tags.iter().map(|tag| tag.to_lowercase()).collect();
    folded.sort();
    folded.dedup();
    assert_eq!(folded.len(), result.tags.len());
}

#[test]
fn file_format_comes_from_the_extension_first() {
    let cases: [(&str, &str, ItemFormat); 13] = [
        ("季度报告.pdf", "application/pdf", ItemFormat::Pdf),
        ("contract.docx", "", ItemFormat::Word),
        ("contract.doc", "", ItemFormat::Word),
        ("sheet.xlsx", "", ItemFormat::Excel),
        ("legacy.csv", "text/plain", ItemFormat::Excel),
        ("slides.pptx", "", ItemFormat::Ppt),
        ("page.html", "", ItemFormat::Html),
        ("plan.md", "text/plain", ItemFormat::Markdown),
        ("data.json", "", ItemFormat::Json),
        ("notes.txt", "", ItemFormat::Text),
        ("photo.PNG", "", ItemFormat::Image),
        ("recording.mp3", "", ItemFormat::Audio),
        ("clip.mp4", "", ItemFormat::Video),
    ];
    for (original_name, mime_type, expected) in cases {
        let result = classify(
            Some(original_name),
            ItemType::Document,
            mime_type,
            Some(original_name),
            None,
            Some(SourceKind::File),
        );
        assert_eq!(result.format, Some(expected), "{original_name}");
    }
}

#[test]
fn file_format_falls_back_to_the_mime_type_without_an_extension() {
    let cases: [(&str, ItemFormat); 15] = [
        ("application/pdf", ItemFormat::Pdf),
        (
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ItemFormat::Word,
        ),
        ("application/rtf", ItemFormat::Word),
        ("application/vnd.oasis.opendocument.text", ItemFormat::Word),
        (
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ItemFormat::Excel,
        ),
        ("text/csv", ItemFormat::Excel),
        (
            "application/vnd.oasis.opendocument.spreadsheet",
            ItemFormat::Excel,
        ),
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
        ("image/png", ItemFormat::Image),
        ("audio/mpeg", ItemFormat::Audio),
    ];
    for (mime_type, expected) in cases {
        let result = classify(
            Some("download"),
            ItemType::File,
            mime_type,
            Some("download"),
            None,
            Some(SourceKind::File),
        );
        assert_eq!(result.format, Some(expected), "{mime_type}");
    }

    let video = classify(
        Some("download"),
        ItemType::File,
        "video/mp4",
        Some("download"),
        None,
        Some(SourceKind::File),
    );
    assert_eq!(video.format, Some(ItemFormat::Video));
}

#[test]
fn media_format_falls_back_to_the_item_type() {
    for (item_type, expected) in [
        (ItemType::Image, ItemFormat::Image),
        (ItemType::Audio, ItemFormat::Audio),
        (ItemType::Video, ItemFormat::Video),
    ] {
        let result = classify(Some("clip"), item_type, "", None, None, None);
        assert_eq!(result.format, Some(expected), "{item_type}");
    }
}

#[test]
fn an_unknown_format_stays_none() {
    assert_eq!(
        classify(Some("misc.bin"), ItemType::File, "", None, None, None).format,
        None
    );
    assert_eq!(
        classify(
            Some("download"),
            ItemType::Document,
            "application/octet-stream",
            Some("download"),
            None,
            Some(SourceKind::File),
        )
        .format,
        None
    );
}

#[test]
fn text_and_url_capture_channels_win_over_names() {
    let text = classify(
        Some("report.pdf"),
        ItemType::Note,
        "application/pdf",
        Some("report.pdf"),
        None,
        Some(SourceKind::Text),
    );
    let url = classify(
        Some("report.pdf"),
        ItemType::Webpage,
        "application/pdf",
        Some("report.pdf"),
        None,
        Some(SourceKind::Url),
    );

    assert_eq!(text.format, Some(ItemFormat::Text));
    assert_eq!(url.format, None);
}

#[test]
fn file_formats_are_not_emitted_as_tags() {
    let pdf = classify(
        Some("季度报告.pdf"),
        ItemType::Document,
        "application/pdf",
        Some("季度报告.pdf"),
        None,
        Some(SourceKind::File),
    );
    let word = classify(
        Some("contract.docx"),
        ItemType::Document,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("contract.docx"),
        None,
        Some(SourceKind::File),
    );

    assert_eq!(pdf.format, Some(ItemFormat::Pdf));
    assert_eq!(word.format, Some(ItemFormat::Word));
    for tag in pdf.tags.iter().chain(word.tags.iter()) {
        assert!(
            !FORMAT_LABELS.contains(&tag.as_str()),
            "{tag} must not be a format tag"
        );
    }
    assert!(pdf.tags.iter().any(|tag| tag == "报告"));
    assert!(word.tags.iter().any(|tag| tag == "合同"));
}

#[test]
fn media_and_web_categories_are_distinct() {
    assert_eq!(
        classify(Some("photo.png"), ItemType::Image, "", None, None, None).category,
        CATEGORY_IMAGE
    );
    assert_eq!(
        classify(Some("recording.mp3"), ItemType::Audio, "", None, None, None).category,
        CATEGORY_MEDIA
    );
    assert_eq!(
        classify(Some("clip.mp4"), ItemType::Video, "", None, None, None).category,
        CATEGORY_MEDIA
    );
    assert_eq!(
        classify(
            Some("Article"),
            ItemType::Webpage,
            "",
            None,
            None,
            Some(SourceKind::Url)
        )
        .category,
        CATEGORY_WEBPAGE
    );
    assert_eq!(
        classify(Some("misc.bin"), ItemType::File, "", None, None, None).category,
        CATEGORY_FILE
    );
    assert_eq!(
        classify(Some("x"), ItemType::Other, "", None, None, None).category,
        CATEGORY_OTHER
    );
    assert_eq!(
        classify(Some("x"), ItemType::Document, "", None, None, None).category,
        CATEGORY_DOCUMENT
    );
    assert_eq!(
        classify(
            Some("Newsletter"),
            ItemType::Email,
            "text/markdown",
            None,
            None,
            Some(SourceKind::Text)
        )
        .category,
        CATEGORY_EMAIL
    );

    // A file captured through the url channel is a web page, like the baseline.
    assert_eq!(
        classify(
            Some("x"),
            ItemType::File,
            "",
            None,
            None,
            Some(SourceKind::Url)
        )
        .category,
        CATEGORY_WEBPAGE
    );
    for category in [
        CATEGORY_NOTE,
        CATEGORY_DOCUMENT,
        CATEGORY_WEBPAGE,
        CATEGORY_EMAIL,
        CATEGORY_IMAGE,
        CATEGORY_MEDIA,
        CATEGORY_FOLDER,
        CATEGORY_MODEL_3D,
        CATEGORY_FILE,
        CATEGORY_OTHER,
    ] {
        assert!(CATEGORIES.contains(&category));
    }

    let fbx = classify(
        Some("hero_knight.fbx"),
        ItemType::Model3d,
        "model/vnd.autodesk.fbx",
        Some("hero_knight.fbx"),
        None,
        Some(SourceKind::File),
    );
    assert_eq!(fbx.category, CATEGORY_MODEL_3D);
    assert_eq!(fbx.format, Some(ItemFormat::Model3d));
}

#[test]
fn tags_are_bounded_deduplicated_and_short() {
    let keywords = "会议 报告 合同 发票 简历 方案 预算 需求 设计 总结 教程 论文 代码";
    let result = classify(
        Some(keywords),
        ItemType::Note,
        "",
        None,
        Some(keywords),
        None,
    );

    assert!(result.tags.len() <= MAX_TAGS);
    assert_eq!(result.tags.len(), MAX_TAGS);
    let mut folded: Vec<String> = result.tags.iter().map(|tag| tag.to_lowercase()).collect();
    folded.sort();
    folded.dedup();
    assert_eq!(folded.len(), result.tags.len());
    for tag in &result.tags {
        assert!(tag.chars().count() <= MAX_TAG_LENGTH);
    }
    // The cap cuts the table off in order, so 设计 and later groups are absent.
    assert!(!result.tags.iter().any(|tag| tag == "设计"));
}

#[test]
fn every_keyword_group_produces_its_tag() {
    let cases: [(&str, &str); 13] = [
        ("meeting", "会议"),
        ("report", "报告"),
        ("contract", "合同"),
        ("invoice", "发票"),
        ("resume", "简历"),
        ("proposal", "方案"),
        ("budget", "预算"),
        ("prd", "需求"),
        ("design", "设计"),
        ("retrospective", "总结"),
        ("tutorial", "教程"),
        ("paper", "论文"),
        ("code", "代码"),
    ];
    for (keyword, expected) in cases {
        let result = classify(None, ItemType::Note, "", None, Some(keyword), None);
        assert!(
            result.tags.iter().any(|tag| tag == expected),
            "{keyword} must produce {expected}: {:?}",
            result.tags
        );
    }
}

#[test]
fn only_the_first_twenty_thousand_characters_are_scanned() {
    let mut late = "a".repeat(20_000);
    late.push_str("预算");
    let result = classify(None, ItemType::Note, "", None, Some(&late), None);
    assert!(result.tags.is_empty(), "{:?}", result.tags);

    let early = format!("预算{}", "a".repeat(40_000));
    let result = classify(None, ItemType::Note, "", None, Some(&early), None);
    assert_eq!(result.tags, vec!["预算"]);
}

#[test]
fn the_filename_is_scanned_too() {
    let result = classify(
        Some("untitled"),
        ItemType::File,
        "application/octet-stream",
        Some("2026 预算草案.xlsx"),
        None,
        Some(SourceKind::File),
    );
    assert_eq!(result.format, Some(ItemFormat::Excel));
    assert!(result.tags.iter().any(|tag| tag == "预算"));
}

#[test]
fn classification_is_stable_for_the_same_input() {
    let first = classify(
        Some("预算方案.md"),
        ItemType::Document,
        "text/markdown",
        Some("预算方案.md"),
        Some("预算方案正文"),
        Some(SourceKind::File),
    );
    let second = classify(
        Some("预算方案.md"),
        ItemType::Document,
        "text/markdown",
        Some("预算方案.md"),
        Some("预算方案正文"),
        Some(SourceKind::File),
    );
    assert_eq!(first, second);
    assert_eq!(first.format, Some(ItemFormat::Markdown));
}

#[test]
fn classify_text_keeps_the_inline_note_semantics() {
    let result = classify_text("周一会议纪要", "讨论了预算与合同条款。");
    assert_eq!(result.category, CATEGORY_NOTE);
    assert_eq!(result.format, Some(ItemFormat::Text));
    assert_eq!(result.tags, vec!["会议", "合同", "预算"]);

    let plain = classify_text("随手写的一句话", "今天天气很好");
    assert!(plain.tags.is_empty());
    assert_eq!(plain.category, CATEGORY_NOTE);
    assert_eq!(plain.format, Some(ItemFormat::Text));

    let english = classify_text("Weekly report", "Meeting MINUTES about the contract");
    assert_eq!(english.tags, vec!["会议", "报告", "合同"]);
}
