//! HTML parsing into readable text.
//!
//! Scripts, styles, templates and embedded SVG are ignored; no link is
//! followed, no script is executed and no remote resource is loaded. The charset
//! is taken from a UTF-8 BOM or a `<meta charset>`/`http-equiv` declaration, with
//! UTF-8 and GB18030 fallbacks for local Chinese documents; when every candidate
//! fails the bytes are decoded lossily and an explicit warning records it.
//!
//! The extractor keeps the legacy line structure: block-level elements
//! (`p`, `div`, `li`, headings, table cells, …) start and end a line, inline
//! elements do not, and whitespace inside a line is collapsed.

use encoding_rs::{Encoding, GB18030, UTF_8};
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use scraper::{Html, Node};
use serde_json::Value;

use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::text::{clamp_text, split_lines, UTF8_BOM};

/// Stable parser id of the HTML plugin.
pub const HTML_PARSER_ID: &str = "builtin.html";
/// Stable parser version of the HTML plugin.
pub const HTML_PARSER_VERSION: &str = "1";

/// Maximum length of the extracted `<title>`, in characters.
pub const MAX_TITLE_CHARS: usize = 500;

/// Bytes scanned for a `<meta charset>` declaration.
const CHARSET_WINDOW_BYTES: usize = 8192;

const HTML_MIME_TYPES: [&str; 2] = ["text/html", "application/xhtml+xml"];
const HTML_EXTENSIONS: [&str; 3] = [".html", ".htm", ".xhtml"];

/// Elements whose whole subtree is ignored.
const SKIP_TAGS: [&str; 5] = ["script", "style", "noscript", "template", "svg"];

/// Elements that start and end a line of canonical text.
const BLOCK_TAGS: [&str; 36] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// The HTML parser (`builtin.html`).
#[derive(Debug, Clone)]
pub struct HtmlParser {
    capabilities: ParserCapabilities,
}

impl HtmlParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` if a compiled-in capability rule is malformed.
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            capabilities: ParserCapabilities::new(25)
                .with_mime_types(HTML_MIME_TYPES)?
                .with_extensions(HTML_EXTENSIONS)?,
        })
    }
}

impl Parser for HtmlParser {
    fn id(&self) -> &str {
        HTML_PARSER_ID
    }

    fn version(&self) -> &str {
        HTML_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        let (source, encoding, replaced) = decode_html(input.data());
        let extracted = extract(&source);
        let canonical = normalize_lines(&extracted.body);
        if canonical.trim().is_empty() {
            return Err(IwError::new(
                ErrorCode::HtmlNoText,
                "HTML contains no readable text",
            ));
        }

        let title = normalize_spaces(&extracted.title);
        let title = if title.is_empty() {
            None
        } else {
            Some(title.chars().take(MAX_TITLE_CHARS).collect::<String>())
        };

        let mut warnings: Vec<String> = Vec::new();
        if replaced {
            warnings.push("invalid bytes replaced while decoding HTML".to_owned());
        } else if encoding != "utf-8" {
            warnings.push(format!("decoded HTML as {encoding}"));
        }
        let (canonical, warnings) = clamp_text(&canonical, warnings);

        let mut metadata = JsonMap::new();
        metadata.insert("encoding".to_owned(), Value::String(encoding));
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert("link_count".to_owned(), Value::from(extracted.link_count));

        let document = ParsedDocument::new(canonical, HTML_PARSER_ID, HTML_PARSER_VERSION)?
            .with_title(title.as_deref())
            .with_metadata(metadata)
            .with_warnings(warnings)
            .with_source_locator(input.source_locator());
        Ok(document)
    }
}

/// Text and link count collected from one parsed document.
struct Extracted {
    body: String,
    title: String,
    link_count: usize,
}

/// Collect body text, the `<title>` text and the number of links.
///
/// The traversal mirrors the legacy streaming extractor: a skipped element
/// drops its whole subtree, block elements contribute a line break on entry and
/// exit, and `<title>` text is kept out of the body.
fn extract(source: &str) -> Extracted {
    let html = Html::parse_document(source);
    let mut state = Extractor {
        body: String::new(),
        title: String::new(),
        link_count: 0,
        title_depth: 0,
    };
    // `(node, closing)` entries make this a pre-order walk that can also emit
    // the "end of element" event without naming the tree's node type.
    let mut stack: Vec<_> = html
        .tree
        .root()
        .children()
        .rev()
        .map(|node| (node, false))
        .collect();
    while let Some((node, closing)) = stack.pop() {
        match node.value() {
            Node::Element(element) => {
                let tag = element.name();
                if closing {
                    if tag == "title" {
                        state.title_depth = state.title_depth.saturating_sub(1);
                    } else if BLOCK_TAGS.contains(&tag) {
                        state.body.push('\n');
                    }
                    continue;
                }
                if SKIP_TAGS.contains(&tag) {
                    continue;
                }
                if tag == "title" {
                    state.title_depth += 1;
                    stack.push((node, true));
                    stack.extend(node.children().rev().map(|child| (child, false)));
                    continue;
                }
                if tag == "a" {
                    state.link_count += 1;
                }
                if tag == "br" {
                    state.body.push('\n');
                    continue;
                }
                if BLOCK_TAGS.contains(&tag) {
                    state.body.push('\n');
                    stack.push((node, true));
                }
                stack.extend(node.children().rev().map(|child| (child, false)));
            }
            Node::Text(text) => {
                if state.title_depth > 0 {
                    state.title.push_str(&text.text);
                } else {
                    state.body.push_str(&text.text);
                }
            }
            _ => {
                stack.extend(node.children().rev().map(|child| (child, false)));
            }
        }
    }
    Extracted {
        body: state.body,
        title: state.title,
        link_count: state.link_count,
    }
}

/// Mutable accumulator for [`extract`].
struct Extractor {
    body: String,
    title: String,
    link_count: usize,
    title_depth: u32,
}

/// Collapse whitespace per line and drop blank lines (`_normalize` in Python).
fn normalize_lines(parts: &str) -> String {
    split_lines(parts)
        .into_iter()
        .map(normalize_spaces)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Collapse every whitespace run to one space and trim (`_WHITESPACE_RE`).
fn normalize_spaces(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Decode HTML bytes into `(text, encoding name, replacement used)`.
///
/// Order: UTF-8 BOM, declared `<meta charset>`, UTF-8, GB18030, then a lossy
/// UTF-8 decode with the `replacement used` flag set.
pub(crate) fn decode_html(data: &[u8]) -> (String, String, bool) {
    if let Some(payload) = data.strip_prefix(UTF8_BOM) {
        let (text, had_errors) = UTF_8.decode_without_bom_handling(payload);
        return (text.into_owned(), "utf-8".to_owned(), had_errors);
    }

    let mut candidates: Vec<&'static Encoding> = Vec::new();
    if let Some(label) = declared_charset(data) {
        if let Some(encoding) = Encoding::for_label(label.as_bytes()) {
            candidates.push(encoding);
        }
    }
    candidates.push(UTF_8);
    candidates.push(GB18030);
    for encoding in candidates {
        let (text, had_errors) = encoding.decode_without_bom_handling(data);
        if !had_errors {
            return (
                text.into_owned(),
                encoding.name().to_ascii_lowercase(),
                false,
            );
        }
    }
    let (text, _) = UTF_8.decode_without_bom_handling(data);
    (text.into_owned(), "utf-8".to_owned(), true)
}

/// Extract the first declared charset label of a `<meta>` tag.
///
/// Mirrors `_CHARSET_RE`: `<meta … charset = ["']? label>` searched in the first
/// [`CHARSET_WINDOW_BYTES`] bytes, ASCII case-insensitively.
fn declared_charset(data: &[u8]) -> Option<String> {
    let window = &data[..data.len().min(CHARSET_WINDOW_BYTES)];
    let lower = window.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(relative) = find(&lower, b"<meta", search_from) {
        let after_meta = relative + b"<meta".len();
        let tag_end = find(&lower, b">", after_meta).unwrap_or(lower.len());
        // `<meta[^>]+charset`: at least one byte between the tag name and the
        // attribute, and both inside the same tag.
        if tag_end > after_meta + 1 {
            if let Some(charset_at) = find(&lower[after_meta + 1..tag_end], b"charset", 0) {
                if let Some(label) = charset_label(&lower, after_meta + 1 + charset_at, tag_end) {
                    return Some(String::from_utf8_lossy(&lower[label.0..label.1]).into_owned());
                }
            }
        }
        search_from = after_meta;
    }
    None
}

/// Read `= ["']? label` starting at the `charset` attribute name.
fn charset_label(lower: &[u8], charset_at: usize, tag_end: usize) -> Option<(usize, usize)> {
    let mut index = charset_at + b"charset".len();
    while index < tag_end && lower[index].is_ascii_whitespace() {
        index += 1;
    }
    if index >= tag_end || lower[index] != b'=' {
        return None;
    }
    index += 1;
    while index < tag_end && lower[index].is_ascii_whitespace() {
        index += 1;
    }
    if index < tag_end && (lower[index] == b'"' || lower[index] == b'\'') {
        index += 1;
    }
    while index < tag_end && lower[index].is_ascii_whitespace() {
        index += 1;
    }
    let start = index;
    while index < tag_end
        && (lower[index].is_ascii_alphanumeric() || matches!(lower[index], b'.' | b'_' | b'-'))
    {
        index += 1;
    }
    (index > start).then_some((start, index))
}

/// Find `needle` in `haystack` starting at `from`.
fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() || haystack.len() - from < needle.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charset_declaration_is_found_in_meta_tags() {
        let data = br#"<html><head><meta charset="gb18030"></head></html>"#;
        assert_eq!(declared_charset(data).as_deref(), Some("gb18030"));

        let equiv = br#"<meta http-equiv="Content-Type" content="text/html; charset=GBK">"#;
        assert_eq!(declared_charset(equiv).as_deref(), Some("gbk"));

        let spaced = br#"<meta charset = ' UTF-8 '>"#;
        assert_eq!(declared_charset(spaced).as_deref(), Some("utf-8"));

        assert_eq!(declared_charset(b"<html><body>x</body></html>"), None);
    }

    #[test]
    fn whitespace_normalisation_matches_the_legacy_extractor() {
        assert_eq!(normalize_spaces("  a \t b  "), "a b");
        assert_eq!(normalize_lines(" a \n\n b \t c \n"), "a\nb c");
        assert_eq!(normalize_lines("   \n\t\n"), "");
    }

    #[test]
    fn decoding_prefers_the_declared_charset() {
        // "中文正文" in GB18030.
        let mut data = b"<meta charset=\"gb18030\"><p>".to_vec();
        data.extend_from_slice(&[0xd6, 0xd0, 0xce, 0xc4, 0xd5, 0xfd, 0xce, 0xc4]);
        data.extend_from_slice(b"</p>");
        let (text, encoding, replaced) = decode_html(&data);
        assert!(text.contains("中文正文"));
        assert_eq!(encoding, "gb18030");
        assert!(!replaced);
    }

    #[test]
    fn undecodable_bytes_are_replaced_with_a_warning() {
        let (_, encoding, replaced) = decode_html(b"<p>\xff\xfe\xfd</p>");
        assert_eq!(encoding, "utf-8");
        assert!(replaced);
    }

    #[test]
    fn extraction_keeps_blocks_and_skips_scripts() {
        let extracted = extract(
            "<html><head><title>T</title><style>b{}</style></head>\
             <body><h1>标题</h1><p>a &amp; b</p><script>alert(1)</script>\
             <ul><li>one</li></ul><a href=\"x\">link</a></body></html>",
        );
        assert_eq!(extracted.title, "T");
        assert_eq!(extracted.body, "\n标题\n\na & b\n\n\none\n\nlink");
        assert_eq!(extracted.link_count, 1);
        assert!(!extracted.body.contains("alert"));
        assert!(!extracted.body.contains("b{}"));
    }
}
