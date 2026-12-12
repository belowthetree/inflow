//! Markdown parsing: the source is the canonical text, headings are metadata.
//!
//! This is a small, dependency-free structural parser (`markdown.py`): the
//! canonical text remains the original Markdown source, which keeps every word
//! searchable, while ATX headings, fence balance and a plain-text title are
//! extracted for diagnostics. Rendering, link following and HTML execution are
//! deliberately out of scope.

use inflow_domain::models::JsonMap;
use inflow_domain::Result;
use serde_json::{json, Value};

use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::text::{decode_utf8_text, split_lines, BOM_WARNING};

/// Stable parser id of the Markdown plugin.
pub const MARKDOWN_PARSER_ID: &str = "builtin.markdown";
/// Stable parser version of the Markdown plugin.
pub const MARKDOWN_PARSER_VERSION: &str = "1";

/// Maximum number of ATX headings recorded per document.
pub const MAX_HEADINGS: usize = 200;
/// Maximum length of the extracted title, in characters.
pub const MAX_TITLE_CHARS: usize = 500;

const MARKDOWN_MIME_TYPES: [&str; 2] = ["text/markdown", "text/x-markdown"];
const MARKDOWN_EXTENSIONS: [&str; 4] = [".md", ".markdown", ".mdown", ".mkd"];

/// One ATX heading of the source document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// Heading level, 1–6 (the count of leading `#`).
    pub level: u8,
    /// Heading text with inline Markdown removed and whitespace collapsed.
    pub text: String,
}

/// The Markdown parser (`builtin.markdown`).
#[derive(Debug, Clone)]
pub struct MarkdownParser {
    capabilities: ParserCapabilities,
}

impl MarkdownParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` if a compiled-in capability rule is malformed.
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            capabilities: ParserCapabilities::new(20)
                .with_mime_types(MARKDOWN_MIME_TYPES)?
                .with_extensions(MARKDOWN_EXTENSIONS)?,
        })
    }
}

impl Parser for MarkdownParser {
    fn id(&self) -> &str {
        MARKDOWN_PARSER_ID
    }

    fn version(&self) -> &str {
        MARKDOWN_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        let (text, had_bom) = decode_utf8_text(input.data())?;
        let scan = scan(&text);

        let title = scan.headings.first().map(|heading| {
            if heading.text.chars().count() > MAX_TITLE_CHARS {
                let mut truncated: String =
                    heading.text.chars().take(MAX_TITLE_CHARS - 1).collect();
                truncated.truncate(truncated.trim_end().len());
                truncated.push('…');
                truncated
            } else {
                heading.text.clone()
            }
        });

        let mut warnings: Vec<String> = Vec::new();
        if had_bom {
            warnings.push(BOM_WARNING.to_owned());
        }
        if scan.fence_open {
            warnings.push("unbalanced Markdown code fence".to_owned());
        }

        let headings: Vec<Value> = scan
            .headings
            .iter()
            .map(|heading| json!({"level": heading.level, "text": heading.text}))
            .collect();
        let mut metadata = JsonMap::new();
        metadata.insert("encoding".to_owned(), Value::String("utf-8".to_owned()));
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert("heading_count".to_owned(), Value::from(scan.headings.len()));
        metadata.insert("headings".to_owned(), Value::Array(headings));
        metadata.insert(
            "code_fence_markers".to_owned(),
            Value::from(scan.fence_markers),
        );

        let document = ParsedDocument::new(text, MARKDOWN_PARSER_ID, MARKDOWN_PARSER_VERSION)?
            .with_title(title.as_deref())
            .with_metadata(metadata)
            .with_warnings(warnings)
            .with_source_locator(input.source_locator());
        Ok(document)
    }
}

/// Structural facts extracted from one Markdown source.
struct Scan {
    headings: Vec<Heading>,
    fence_open: bool,
    fence_markers: usize,
}

/// Walk the source once, collecting ATX headings outside fenced code blocks.
fn scan(text: &str) -> Scan {
    let mut headings: Vec<Heading> = Vec::new();
    let mut fence_open = false;
    let mut fence_markers = 0usize;
    for line in split_lines(text) {
        let stripped = line.trim_start();
        if stripped.starts_with("```") || stripped.starts_with("~~~") {
            fence_open = !fence_open;
            fence_markers += 1;
            continue;
        }
        if fence_open {
            continue;
        }
        let Some((level, raw)) = atx_heading(line) else {
            continue;
        };
        let heading = plain_inline(&raw);
        if !heading.is_empty() && headings.len() < MAX_HEADINGS {
            headings.push(Heading {
                level,
                text: heading,
            });
        }
    }
    Scan {
        headings,
        fence_open,
        fence_markers,
    }
}

/// Match `^(#{1,6})[ \t]+(.+?)[ \t]*#*[ \t]*$` against one raw line.
///
/// The `#` run may not be followed by a non-space character (so `#标题` is body
/// text), and at least one character has to remain after the run.
fn atx_heading(line: &str) -> Option<(u8, String)> {
    let chars: Vec<char> = line.chars().collect();
    let mut index = 0usize;
    let mut level = 0usize;
    while index < chars.len() && chars[index] == '#' && level < 6 {
        index += 1;
        level += 1;
    }
    if level == 0 {
        return None;
    }
    if !matches!(chars.get(index), Some(' ' | '\t')) {
        return None;
    }
    while matches!(chars.get(index), Some(' ' | '\t')) {
        index += 1;
    }
    let rest = chars.get(index..)?;
    if rest.is_empty() {
        return None;
    }
    // Trailing `[ \t]*#*[ \t]*`, but never the only captured character.
    let mut end = rest.len();
    while end > 1 && matches!(rest[end - 1], ' ' | '\t') {
        end -= 1;
    }
    while end > 1 && rest[end - 1] == '#' {
        end -= 1;
    }
    while end > 1 && matches!(rest[end - 1], ' ' | '\t') {
        end -= 1;
    }
    let text: String = rest[..end].iter().collect();
    Some((u8::try_from(level).unwrap_or(6), text))
}

/// Render one heading line as plain text (`_plain_inline` in Python).
fn plain_inline(value: &str) -> String {
    let text = replace_images(value);
    let text = replace_links(&text);
    let text = replace_inline_code(&text);
    let text = remove_emphasis(&text);
    collapse_whitespace(&text)
}

/// `_INLINE_IMAGE_RE`: `![alt](target)` becomes `alt`.
fn replace_images(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '!' && chars.get(index + 1) == Some(&'[') {
            if let Some((alt, next)) = bracketed_target(&chars, index + 2) {
                out.push_str(&alt);
                index = next;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// `_INLINE_LINK_RE`: `[label](target)` becomes `label` (a label is required).
fn replace_links(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '[' {
            if let Some((label, next)) = bracketed_target(&chars, index + 1) {
                if !label.is_empty() {
                    out.push_str(&label);
                    index = next;
                    continue;
                }
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

/// Parse `label](target)` starting just after the opening `[`.
///
/// Returns the label and the index just past the closing `)`.
fn bracketed_target(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut close = start;
    while close < chars.len() && chars[close] != ']' {
        close += 1;
    }
    if close >= chars.len() || chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let label: String = chars[start..close].iter().collect();
    let mut end = close + 2;
    while end < chars.len() && chars[end] != ')' {
        end += 1;
    }
    if end >= chars.len() {
        return None;
    }
    Some((label, end + 1))
}

/// `_INLINE_CODE_RE`: `` `code` `` becomes `code`; unmatched runs stay verbatim.
fn replace_inline_code(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] != '`' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let mut content_start = index;
        while content_start < chars.len() && chars[content_start] == '`' {
            content_start += 1;
        }
        let mut content_end = content_start;
        while content_end < chars.len() && chars[content_end] != '`' {
            content_end += 1;
        }
        if content_end >= chars.len() {
            out.extend(chars[index..content_start].iter());
            index = content_start;
            continue;
        }
        let mut close_end = content_end;
        while close_end < chars.len() && chars[close_end] == '`' {
            close_end += 1;
        }
        out.extend(chars[content_start..content_end].iter());
        index = close_end;
    }
    out
}

/// `_INLINE_EMPHASIS_RE`: drop `**`, `__`, `*`, `_` and `~~` markers.
fn remove_emphasis(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        let current = chars[index];
        let next = chars.get(index + 1).copied();
        if current == '*' && next == Some('*') {
            index += 2;
            continue;
        }
        if current == '_' && next == Some('_') {
            index += 2;
            continue;
        }
        if current == '~' && next == Some('~') {
            index += 2;
            continue;
        }
        if current == '*' || current == '_' {
            index += 1;
            continue;
        }
        out.push(current);
        index += 1;
    }
    out
}

/// `_WHITESPACE_RE.sub(" ", value).strip()`.
fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_are_limited_to_six_hashes_and_need_a_space() {
        assert_eq!(atx_heading("### Title ###"), Some((3, "Title".to_owned())));
        assert_eq!(atx_heading("###### six"), Some((6, "six".to_owned())));
        assert_eq!(atx_heading("####### seven"), None);
        assert_eq!(atx_heading("#标题"), None);
        assert_eq!(atx_heading("   # indented"), None);
        assert_eq!(atx_heading("#"), None);
        assert_eq!(atx_heading("## #"), Some((2, "#".to_owned())));
    }

    #[test]
    fn inline_markup_is_removed_from_heading_text() {
        assert_eq!(plain_inline("**bold** _em_ `code`"), "bold em code");
        assert_eq!(plain_inline("[label](https://x)"), "label");
        assert_eq!(plain_inline("![alt](img.png)"), "alt");
        assert_eq!(plain_inline("a   b"), "a b");
        assert_eq!(plain_inline("~~gone~~"), "gone");
    }
}
