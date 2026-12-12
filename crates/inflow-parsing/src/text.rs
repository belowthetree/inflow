//! Strict UTF-8 decoding, the canonical-text size guard and the plain-text parser.
//!
//! Text input is decoded strictly: invalid byte sequences, UTF-16/UTF-32
//! encodings and NUL bytes are reported with stable error codes instead of being
//! silently replaced, so a failed parse never produces misleading canonical
//! text. Content is stored verbatim and never executed.
//!
//! [`clamp_text`] is the canonical-text guard shared by the document parsers
//! (`src/infoworld/parsing/limits.py::clamp_text`): a format parser that
//! assembles more than [`limits::MAX_TEXT_CHARS`] characters truncates its own
//! output *and* records an explicit warning, while the registry still rejects an
//! over-limit result with `text_too_large`.

use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::Value;

use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};

/// Stable parser id of the plain-text plugin.
pub const TEXT_PARSER_ID: &str = "builtin.text";
/// Stable parser version of the plain-text plugin.
pub const TEXT_PARSER_VERSION: &str = "1";

/// UTF-8 byte order mark (`codecs.BOM_UTF8`).
pub const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

/// Warning emitted when a UTF-8 BOM was removed.
pub const BOM_WARNING: &str = "stripped UTF-8 byte-order mark";

const UTF16_BOMS: [&[u8]; 2] = [b"\xff\xfe", b"\xfe\xff"];
const UTF32_BOMS: [&[u8]; 2] = [b"\x00\x00\xfe\xff", b"\xff\xfe\x00\x00"];
const TEXT_MIME_PREFIXES: [&str; 1] = ["text/"];
const TEXT_EXTENSIONS: [&str; 12] = [
    ".txt", ".text", ".log", ".csv", ".tsv", ".rst", ".ini", ".cfg", ".conf", ".yaml", ".yml",
    ".toml",
];

/// Decode UTF-8 or UTF-8-with-BOM bytes into `(text, had_bom)`.
///
/// # Errors
///
/// * `unsupported_encoding` — the input starts with a UTF-16 or UTF-32 BOM;
/// * `binary_content` — the payload contains a NUL byte;
/// * `text_encoding_error` — the payload is not valid UTF-8. Details carry
///   `byte_offset` and `reason`; the bytes themselves are never echoed.
pub fn decode_utf8_text(data: &[u8]) -> Result<(String, bool)> {
    let has_wide_bom = UTF32_BOMS
        .iter()
        .chain(UTF16_BOMS.iter())
        .any(|bom| data.starts_with(bom));
    if has_wide_bom {
        return Err(IwError::new(
            ErrorCode::UnsupportedEncoding,
            "only UTF-8 text is supported; UTF-16/UTF-32 input is not supported",
        ));
    }
    let had_bom = data.starts_with(UTF8_BOM);
    let payload = if had_bom {
        &data[UTF8_BOM.len()..]
    } else {
        data
    };
    if payload.contains(&0) {
        return Err(IwError::new(
            ErrorCode::BinaryContent,
            "text contains NUL bytes and looks like binary content",
        ));
    }
    std::str::from_utf8(payload)
        .map(|text| (text.to_owned(), had_bom))
        .map_err(|error| {
            let reason = if error.error_len().is_some() {
                "invalid utf-8 sequence"
            } else {
                "unexpected end of data"
            };
            IwError::new(ErrorCode::TextEncodingError, "text is not valid UTF-8")
                .with_detail("byte_offset", error.valid_up_to())
                .with_detail("reason", reason)
        })
}

/// Truncate canonical text to [`limits::MAX_TEXT_CHARS`] with a warning.
///
/// Nothing is truncated silently: the returned warnings always explain the
/// truncation, so the job layer cannot mistake a shortened document for a
/// complete one.
#[must_use]
pub fn clamp_text(text: &str, warnings: Vec<String>) -> (String, Vec<String>) {
    if text.chars().count() <= limits::MAX_TEXT_CHARS {
        return (text.to_owned(), warnings);
    }
    let truncated: String = text.chars().take(limits::MAX_TEXT_CHARS).collect();
    let mut warnings = warnings;
    warnings.push(format!(
        "canonical text truncated to {} characters",
        limits::MAX_TEXT_CHARS
    ));
    (truncated, warnings)
}

/// Python `_line_count`: newline count, plus one for an unterminated last line.
fn line_count(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let newlines = text.bytes().filter(|byte| *byte == b'\n').count();
    newlines + usize::from(!text.ends_with('\n'))
}

/// Split on every boundary Python's `str.splitlines()` recognises.
///
/// Shared by the Markdown and HTML parsers so line-based scanning sees exactly
/// the lines the legacy implementation saw: `\r\n` counts as one boundary, a
/// lone `\r` and the Unicode separators (`\u{0b}`, `\u{0c}`, `\u{1c}`–`\u{1e}`,
/// `\u{85}`, `\u{2028}`, `\u{2029}`) split too, and a trailing line ending adds
/// no empty last line.
pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut iter = text.char_indices().peekable();
    while let Some((index, character)) = iter.next() {
        if !is_line_boundary(character) {
            continue;
        }
        lines.push(&text[start..index]);
        let mut next_start = index + character.len_utf8();
        if character == '\r' {
            if let Some((_, '\n')) = iter.peek() {
                iter.next();
                next_start += 1;
            }
        }
        start = next_start;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

fn is_line_boundary(character: char) -> bool {
    matches!(
        character,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// The generic plain-text parser (`builtin.text`).
///
/// It is the fallback for `text/*` MIME types and for a fixed set of plain-text
/// extensions; Markdown, JSON and HTML declare higher priorities and therefore
/// win when their own rules match.
#[derive(Debug, Clone)]
pub struct TextParser {
    capabilities: ParserCapabilities,
}

impl TextParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` if a compiled-in capability rule is malformed. This
    /// cannot happen for the constants above; the result is propagated instead
    /// of panicking so the registry never has to trust a plugin.
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            capabilities: ParserCapabilities::new(10)
                .with_mime_prefixes(TEXT_MIME_PREFIXES)?
                .with_extensions(TEXT_EXTENSIONS)?,
        })
    }
}

impl Parser for TextParser {
    fn id(&self) -> &str {
        TEXT_PARSER_ID
    }

    fn version(&self) -> &str {
        TEXT_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        let (text, had_bom) = decode_utf8_text(input.data())?;
        let mut metadata = JsonMap::new();
        metadata.insert("encoding".to_owned(), Value::String("utf-8".to_owned()));
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert("line_count".to_owned(), Value::from(line_count(&text)));
        metadata.insert("byte_order_mark".to_owned(), Value::Bool(had_bom));
        let warnings = if had_bom {
            vec![BOM_WARNING]
        } else {
            Vec::new()
        };
        let document = ParsedDocument::new(text, TEXT_PARSER_ID, TEXT_PARSER_VERSION)?
            .with_metadata(metadata)
            .with_warnings(warnings)
            .with_source_locator(input.source_locator());
        Ok(document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_accepts_utf8_with_and_without_bom() {
        let (text, had_bom) = decode_utf8_text(b"plain").expect("valid utf-8");
        assert_eq!(text, "plain");
        assert!(!had_bom);

        let (text, had_bom) = decode_utf8_text(b"\xef\xbb\xbfhello").expect("valid utf-8 bom");
        assert_eq!(text, "hello");
        assert!(had_bom);
    }

    #[test]
    fn decoding_rejects_wide_boms_nul_and_invalid_sequences() {
        for data in [b"\xff\xfeh\x00i\x00".as_slice(), b"\xfe\xff".as_slice()] {
            let error = decode_utf8_text(data).expect_err("UTF-16 must be rejected");
            assert_eq!(error.code(), ErrorCode::UnsupportedEncoding);
        }
        for data in [
            b"\x00\x00\xfe\xff".as_slice(),
            b"\xff\xfe\x00\x00".as_slice(),
        ] {
            let error = decode_utf8_text(data).expect_err("UTF-32 must be rejected");
            assert_eq!(error.code(), ErrorCode::UnsupportedEncoding);
        }
        let error = decode_utf8_text(b"a\x00b").expect_err("NUL must be rejected");
        assert_eq!(error.code(), ErrorCode::BinaryContent);
        let error = decode_utf8_text(b"\xc3\x28").expect_err("invalid utf-8 must be rejected");
        assert_eq!(error.code(), ErrorCode::TextEncodingError);
        assert_eq!(error.details()["byte_offset"], 0);
        assert!(error.details()["reason"].is_string());
    }

    #[test]
    fn clamping_is_explicit_and_bounded() {
        let (text, warnings) = clamp_text("short", Vec::new());
        assert_eq!(text, "short");
        assert!(warnings.is_empty());

        let oversized = "字".repeat(limits::MAX_TEXT_CHARS + 10);
        let (text, warnings) = clamp_text(&oversized, vec!["earlier".to_owned()]);
        assert_eq!(text.chars().count(), limits::MAX_TEXT_CHARS);
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0], "earlier");
        assert!(warnings[1].contains("truncated"));
    }

    #[test]
    fn line_count_matches_python_semantics() {
        assert_eq!(line_count(""), 0);
        assert_eq!(line_count("a"), 1);
        assert_eq!(line_count("a\n"), 1);
        assert_eq!(line_count("a\nb"), 2);
        assert_eq!(line_count("a\r\nb\r\n"), 2);
    }

    #[test]
    fn line_splitting_matches_python_splitlines() {
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("a\r\nb"), vec!["a", "b"]);
        assert_eq!(split_lines("a\rb\n"), vec!["a", "b"]);
        assert_eq!(split_lines("a\u{2028}b"), vec!["a", "b"]);
        assert_eq!(split_lines("a\n\nb"), vec!["a", "", "b"]);
    }

    #[test]
    fn text_parser_keeps_content_verbatim() {
        let payload = "__import__('os').system('echo pwned')\n<script>alert(1)</script>";
        let input = ParseInput::new(
            "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a11",
            payload.as_bytes().to_vec(),
            "text/plain",
            "note.txt",
        )
        .expect("valid input");
        let document = TextParser::try_new()
            .expect("static parser")
            .parse(&input)
            .expect("parse text");
        assert_eq!(document.text(), payload);
        assert_eq!(document.parser_id(), TEXT_PARSER_ID);
        assert_eq!(document.parser_version(), TEXT_PARSER_VERSION);
        assert!(document.warnings().is_empty());
        assert_eq!(document.metadata()["line_count"], 2);
        assert_eq!(document.metadata()["byte_order_mark"], false);
    }
}
