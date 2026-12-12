//! Text, Markdown, JSON and HTML parsers: normal, malformed and boundary input.
//!
//! The assertions are the Rust counterparts of
//! `tests/test_parsing_parsers.py` and the HTML cases of
//! `tests/test_parsing_documents.py`. Every parser is reached through a registry
//! that mirrors the built-in registration order, so capability selection is
//! exercised together with the format behaviour.

use std::sync::Arc;

use inflow_domain::ErrorCode;
use inflow_parsing::json::MAX_JSON_DEPTH;
use inflow_parsing::{
    HtmlParser, JsonParser, MarkdownParser, ParseInput, ParsedDocument, ParserRegistry, TextParser,
    HTML_PARSER_ID, JSON_PARSER_ID, MARKDOWN_PARSER_ID, TEXT_PARSER_ID,
};

const ITEM_ID: &str = "00000000-0000-0000-0000-000000000001";

fn parse_input(data: impl Into<Vec<u8>>, mime_type: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data, mime_type, name).expect("valid parse input")
}

/// A registry holding the four text-format parsers in the built-in order.
fn registry() -> ParserRegistry {
    let mut registry = ParserRegistry::new();
    registry
        .register(Arc::new(TextParser::try_new().expect("text parser")))
        .expect("register text");
    registry
        .register(Arc::new(
            MarkdownParser::try_new().expect("markdown parser"),
        ))
        .expect("register markdown");
    registry
        .register(Arc::new(JsonParser::try_new().expect("json parser")))
        .expect("register json");
    registry
        .register(Arc::new(HtmlParser::try_new().expect("html parser")))
        .expect("register html");
    registry
}

fn parse(data: impl Into<Vec<u8>>, mime_type: &str, name: &str) -> ParsedDocument {
    registry()
        .parse(&parse_input(data, mime_type, name))
        .expect("parse must succeed")
}

fn parse_text(source: &str) -> ParsedDocument {
    parse(source.as_bytes(), "text/plain", "note.txt")
}

// ---------------------------------------------------------------------------
// Plain text
// ---------------------------------------------------------------------------

#[test]
fn text_parser_reads_utf8_and_reports_metadata() {
    let result = parse_text("第一行\nline two\n");
    assert_eq!(result.parser_id(), "builtin.text");
    assert_eq!(result.parser_version(), "1");
    assert_eq!(result.text(), "第一行\nline two\n");
    assert_eq!(result.metadata()["encoding"], "utf-8");
    assert_eq!(result.metadata()["line_count"], 2);
    assert_eq!(result.metadata()["byte_order_mark"], false);
    assert!(result.warnings().is_empty());
    assert!(result.title().is_none());
}

#[test]
fn text_parser_strips_a_utf8_bom_with_a_warning() {
    let result = parse(b"\xef\xbb\xbfhello", "text/plain", "bom.txt");
    assert_eq!(result.text(), "hello");
    assert_eq!(result.metadata()["byte_order_mark"], true);
    assert!(result.warnings()[0].contains("byte-order mark"));
}

#[test]
fn text_parser_rejects_wide_encodings_binary_and_invalid_utf8() {
    let cases: [(Vec<u8>, ErrorCode); 4] = [
        (
            b"\xff\xfeh\x00i\x00".to_vec(),
            ErrorCode::UnsupportedEncoding,
        ),
        (b"\xff\xfe\x00\x00".to_vec(), ErrorCode::UnsupportedEncoding),
        (b"hello\x00world".to_vec(), ErrorCode::BinaryContent),
        (b"\xc3\x28".to_vec(), ErrorCode::TextEncodingError),
    ];
    for (data, code) in cases {
        let error = registry()
            .parse(&parse_input(data, "text/plain", "bad.txt"))
            .expect_err("must be rejected");
        assert_eq!(error.code(), code);
    }

    let error = registry()
        .parse(&parse_input(b"ab\xc3\x28", "text/plain", "bad.txt"))
        .expect_err("invalid utf-8");
    assert_eq!(error.details()["byte_offset"], 2);
}

#[test]
fn text_parser_preserves_suspicious_content_without_executing_it() {
    let payload = "__import__('os').system('echo pwned')\n<script>alert(1)</script>";
    let result = parse_text(payload);
    assert_eq!(result.text(), payload);
}

#[test]
fn empty_text_is_a_valid_text_document() {
    let result = parse(b"".to_vec(), "text/plain", "empty.txt");
    assert_eq!(result.text(), "");
    assert_eq!(result.metadata()["line_count"], 0);
}

#[test]
fn text_parser_matches_text_prefixes_and_plain_extensions() {
    for (mime, name) in [
        ("text/plain", "note.txt"),
        ("text/csv", "rows.csv"),
        ("application/octet-stream", "debug.LOG"),
        ("application/octet-stream", "config.toml"),
    ] {
        let result = parse(b"content", mime, name);
        assert_eq!(result.parser_id(), TEXT_PARSER_ID, "{mime} / {name}");
    }
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

#[test]
fn markdown_parser_extracts_headings_and_preserves_the_source() {
    let source = "# Trip plan\n\n## Day 1\n\n```\n# not a heading\n```\nBody text\n";
    let result = parse(source.as_bytes(), "text/markdown", "plan.md");
    assert_eq!(result.parser_id(), MARKDOWN_PARSER_ID);
    assert_eq!(result.parser_version(), "1");
    assert_eq!(result.text(), source);
    assert_eq!(result.title(), Some("Trip plan"));
    assert_eq!(result.metadata()["heading_count"], 2);

    let headings = result.metadata()["headings"]
        .as_array()
        .expect("headings array");
    assert_eq!(headings.len(), 2);
    assert_eq!(headings[0]["level"], 1);
    assert_eq!(headings[0]["text"], "Trip plan");
    assert_eq!(headings[1]["level"], 2);
    assert_eq!(headings[1]["text"], "Day 1");
    assert_eq!(result.metadata()["code_fence_markers"], 2);
    assert!(result.warnings().is_empty());
}

#[test]
fn markdown_parser_warns_on_an_unbalanced_fence() {
    let result = parse(b"```\nunclosed\n".to_vec(), "text/markdown", "broken.md");
    assert!(result
        .warnings()
        .iter()
        .any(|warning| warning == "unbalanced Markdown code fence"));
}

#[test]
fn markdown_headings_are_capped_at_two_hundred() {
    let source = (0..250)
        .map(|index| format!("# Heading {index}\n\nBody {index}."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let result = parse(source.as_bytes(), "text/markdown", "many.md");
    assert_eq!(result.metadata()["heading_count"], 200);
    assert_eq!(
        result.metadata()["headings"]
            .as_array()
            .expect("headings")
            .len(),
        200
    );
}

#[test]
fn markdown_title_is_truncated_to_the_limit_with_an_ellipsis() {
    let long = "标题".repeat(400);
    let source = format!("# {long}\n\nBody.");
    let result = parse(source.as_bytes(), "text/markdown", "long.md");
    let title = result.title().expect("title");
    assert_eq!(title.chars().count(), 500);
    assert!(title.ends_with('…'));
}

#[test]
fn markdown_heading_text_drops_inline_markup() {
    let source = "# **Bold** [link](https://x) `code` ![img](y.png)\n\nBody.";
    let result = parse(source.as_bytes(), "text/markdown", "inline.md");
    assert_eq!(result.title(), Some("Bold link code img"));
}

#[test]
fn markdown_parser_is_selected_by_mime_or_extension() {
    assert_eq!(
        parse(b"# x", "text/markdown", "no-extension").parser_id(),
        MARKDOWN_PARSER_ID
    );
    assert_eq!(
        parse(b"# x", "text/x-markdown", "no-extension").parser_id(),
        MARKDOWN_PARSER_ID
    );
    assert_eq!(
        parse(b"# x", "text/plain", "notes.MD").parser_id(),
        MARKDOWN_PARSER_ID
    );
}

#[test]
fn markdown_invalid_utf8_is_a_text_encoding_error() {
    let error = registry()
        .parse(&parse_input(b"# \xc3\x28", "text/markdown", "bad.md"))
        .expect_err("invalid utf-8");
    assert_eq!(error.code(), ErrorCode::TextEncodingError);
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

#[test]
fn json_parser_emits_deterministic_sorted_pretty_text() {
    let result = parse(
        br#"{"b": 2, "a": [1, 2]}"#.to_vec(),
        "application/json",
        "data.json",
    );
    assert_eq!(result.parser_id(), JSON_PARSER_ID);
    assert_eq!(result.parser_version(), "1");
    assert_eq!(
        result.text(),
        "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": 2\n}"
    );
    assert_eq!(result.metadata()["root_type"], "object");
    assert_eq!(result.metadata()["item_count"], 2);

    // The same payload in a different key order must produce identical text.
    let reordered = parse(
        br#"{"a": [1, 2], "b": 2}"#.to_vec(),
        "application/json",
        "data.json",
    );
    assert_eq!(reordered.text(), result.text());
}

#[test]
fn json_parser_accepts_a_bom_and_json_mime_suffixes() {
    let result = parse(
        b"\xef\xbb\xbf{\"ok\": true}".to_vec(),
        "application/ld+json",
        "data.json",
    );
    assert_eq!(result.parser_id(), JSON_PARSER_ID);
    assert_eq!(result.text(), "{\n  \"ok\": true\n}");
    assert!(result.warnings()[0].contains("byte-order mark"));

    let by_extension = parse(
        br#"{"ok": true}"#.to_vec(),
        "application/octet-stream",
        "a.json",
    );
    assert_eq!(by_extension.parser_id(), JSON_PARSER_ID);
}

#[test]
fn json_parser_reports_malformed_and_non_standard_documents() {
    for payload in [
        br#"{"a": }"#.to_vec(),
        br#"{"a": NaN}"#.to_vec(),
        br#"{"a": Infinity}"#.to_vec(),
        b"{\"a\": 1,}".to_vec(),
    ] {
        let error = registry()
            .parse(&parse_input(
                payload.clone(),
                "application/json",
                "bad.json",
            ))
            .expect_err("invalid json");
        assert_eq!(
            error.code(),
            ErrorCode::InvalidJson,
            "{}",
            String::from_utf8_lossy(&payload)
        );
    }
}

#[test]
fn json_syntax_errors_carry_line_and_column() {
    let error = registry()
        .parse(&parse_input(
            b"{\n  \"a\":\n}".to_vec(),
            "application/json",
            "bad.json",
        ))
        .expect_err("invalid json");
    assert_eq!(error.code(), ErrorCode::InvalidJson);
    assert!(error.details()["line"].as_u64().unwrap_or_default() >= 1);
    assert!(error.details()["column"].as_u64().unwrap_or_default() >= 1);
    assert!(error.details()["reason"].is_string());
}

/// `[`/`]` nesting of exactly `depth` levels.
fn nested_arrays(depth: usize) -> Vec<u8> {
    let mut text = "[".repeat(depth);
    text.push_str(&"]".repeat(depth));
    text.into_bytes()
}

/// Parse `data` with a registry whose canonical-text budget is wide enough for
/// the pretty-printed form of a maximally nested document.
fn parse_with_wide_text_budget(data: Vec<u8>, mime_type: &str, name: &str) -> ParsedDocument {
    let mut registry = ParserRegistry::with_limits(
        inflow_domain::limits::MAX_INPUT_BYTES,
        inflow_domain::limits::MAX_MEDIA_INPUT_BYTES,
        3_000_000,
    )
    .expect("valid limits");
    registry
        .register(Arc::new(JsonParser::try_new().expect("json parser")))
        .expect("register json");
    registry
        .parse(&parse_input(data, mime_type, name))
        .expect("parse must succeed")
}

#[test]
fn json_depth_boundary_is_the_python_limit_of_995() {
    assert_eq!(MAX_JSON_DEPTH, 995);

    // 995 levels parse: Python's `json.loads` accepts exactly this depth.
    let parsed =
        parse_with_wide_text_budget(nested_arrays(MAX_JSON_DEPTH), "application/json", "at.json");
    assert_eq!(parsed.parser_id(), JSON_PARSER_ID);
    assert_eq!(parsed.metadata()["root_type"], "array");

    // 996 levels are rejected before the parser runs.
    let error = registry()
        .parse(&parse_input(
            nested_arrays(MAX_JSON_DEPTH + 1),
            "application/json",
            "over.json",
        ))
        .expect_err("one level too deep");
    assert_eq!(error.code(), ErrorCode::JsonTooDeep);
    assert_eq!(error.details()["max_depth"], MAX_JSON_DEPTH);

    // With the default canonical-text budget the 995-level document parses but
    // its pretty-printed form exceeds 1,000,000 characters, so the registry's
    // output limit (not the depth limit) rejects it — the same order of checks
    // the legacy registry applied.
    let error = registry()
        .parse(&parse_input(
            nested_arrays(MAX_JSON_DEPTH),
            "application/json",
            "at.json",
        ))
        .expect_err("canonical text exceeds the default budget");
    assert_eq!(error.code(), ErrorCode::TextTooLarge);
}

#[test]
fn deep_json_stays_safe_on_a_two_mebibyte_stack() {
    // A worker thread with an explicit 2 MiB stack: deserialization,
    // normalization, pretty serialization and the `Value` drop all recurse once
    // per nesting level, so the accepted 995-level document must fit.
    let handle = std::thread::Builder::new()
        .name("json-depth-2mib".to_owned())
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let parsed = parse_with_wide_text_budget(
                nested_arrays(MAX_JSON_DEPTH),
                "application/json",
                "at.json",
            );
            assert_eq!(parsed.metadata()["root_type"], "array");
            assert!(parsed.text_length() > inflow_domain::limits::MAX_TEXT_CHARS);

            let error = registry()
                .parse(&parse_input(
                    nested_arrays(MAX_JSON_DEPTH + 1),
                    "application/json",
                    "over.json",
                ))
                .expect_err("one level too deep");
            assert_eq!(error.code(), ErrorCode::JsonTooDeep);
        })
        .expect("spawn a 2 MiB worker");
    handle.join().expect("deep JSON must fit a 2 MiB stack");
}

#[test]
fn json_numbers_keep_their_exact_decimal_digits() {
    // Python's `json.loads` keeps integers of any size exact; `f64` would round
    // both of these.
    for literal in [
        "123456789012345678901234567890",
        "9007199254740993",
        "-9223372036854775809",
    ] {
        let result = parse(literal.as_bytes(), "application/json", "number.json");
        assert_eq!(result.text(), literal, "{literal}");
        assert_eq!(result.metadata()["root_type"], "int", "{literal}");
        assert_eq!(result.metadata()["item_count"], 1);
    }

    let nested = parse(
        br#"{"huge": 123456789012345678901234567890, "unsafe": 9007199254740993}"#.to_vec(),
        "application/json",
        "numbers.json",
    );
    assert!(nested.text().contains("123456789012345678901234567890"));
    assert!(nested.text().contains("9007199254740993"));
    assert_eq!(nested.metadata()["root_type"], "object");

    // Ordinary floats are still reported as floats. `serde_json`'s
    // arbitrary-precision scanner keeps every significant digit and only
    // normalises the exponent marker to a lower-case `e` with an explicit sign
    // (`1E3` → `1e+3`); Python would re-render these through `float.__repr__`
    // (`1.5`, `1000.0`, `1e+300`).
    for (literal, expected_text, root_type) in [
        ("1.5", "1.5", "float"),
        ("1.0", "1.0", "float"),
        ("1.50", "1.50", "float"),
        ("1E3", "1e+3", "float"),
        ("1e300", "1e+300", "float"),
    ] {
        let result = parse(literal.as_bytes(), "application/json", "float.json");
        assert_eq!(result.metadata()["root_type"], root_type, "{literal}");
        assert_eq!(result.text(), expected_text, "{literal}");
    }

    // A negative integer zero keeps its sign (Python normalises it to `0`); it
    // is still an `int`, and no digits are lost.
    let negative_zero = parse(b"-0".to_vec(), "application/json", "zero.json");
    assert_eq!(negative_zero.metadata()["root_type"], "int");
    assert_eq!(negative_zero.text(), "-0");

    // A float literal that overflows f64 is rejected like Python's
    // `allow_nan=False` serialization step.
    let error = registry()
        .parse(&parse_input(
            b"1e400".to_vec(),
            "application/json",
            "huge.json",
        ))
        .expect_err("non-finite float");
    assert_eq!(error.code(), ErrorCode::InvalidJson);
}

#[test]
fn json_root_summary_matches_the_legacy_type_names() {
    for (payload, root_type, item_count) in [
        ("[1, 2, 3]", "array", 3u64),
        ("\"text\"", "str", 1),
        ("42", "int", 1),
        ("1.5", "float", 1),
        ("true", "bool", 1),
        ("null", "NoneType", 1),
    ] {
        let result = parse(payload.as_bytes(), "application/json", "value.json");
        assert_eq!(result.metadata()["root_type"], root_type, "{payload}");
        assert_eq!(result.metadata()["item_count"], item_count, "{payload}");
    }
}

#[test]
fn json_invalid_utf8_is_a_text_encoding_error() {
    let error = registry()
        .parse(&parse_input(
            b"{\"a\": \xff}".to_vec(),
            "application/json",
            "x.json",
        ))
        .expect_err("invalid utf-8");
    assert_eq!(error.code(), ErrorCode::TextEncodingError);
}

// ---------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------

const SIMPLE_HTML: &str = concat!(
    "<html><head><title>测试页面</title><style>body{color:red}</style></head>",
    "<body><h1>项目计划</h1><p>正文 &amp; 说明</p>",
    "<script>alert('xss')</script><ul><li>事项一</li></ul>",
    "<a href=\"https://example.com\">链接</a></body></html>"
);

#[test]
fn html_extracts_the_title_and_ignores_scripts_and_styles() {
    let result = parse(SIMPLE_HTML.as_bytes(), "text/html", "page.html");
    assert_eq!(result.parser_id(), HTML_PARSER_ID);
    assert_eq!(result.parser_version(), "1");
    assert_eq!(result.title(), Some("测试页面"));
    assert!(result.text().contains("项目计划"));
    assert!(result.text().contains("正文 & 说明"));
    assert!(result.text().contains("事项一"));
    assert!(!result.text().contains("alert"));
    assert!(!result.text().contains("color:red"));
    assert_eq!(result.metadata()["link_count"], 1);
    assert_eq!(result.metadata()["encoding"], "utf-8");
    assert!(result.warnings().is_empty());
}

#[test]
fn html_honours_a_declared_charset() {
    // `<meta charset="gb18030">` followed by "中文标题" and "中文正文" in GB18030.
    let mut data = b"<html><head><meta charset=\"gb18030\"><title>".to_vec();
    data.extend_from_slice(&[0xd6, 0xd0, 0xce, 0xc4, 0xb1, 0xea, 0xcc, 0xe2]);
    data.extend_from_slice(b"</title></head><body><p>");
    data.extend_from_slice(&[0xd6, 0xd0, 0xce, 0xc4, 0xd5, 0xfd, 0xce, 0xc4]);
    data.extend_from_slice(b"</p></body></html>");

    let result = parse(data, "text/html", "gbk.html");
    assert_eq!(result.text(), "中文正文");
    assert_eq!(result.title(), Some("中文标题"));
    assert_eq!(result.metadata()["encoding"], "gb18030");
    assert!(result
        .warnings()
        .iter()
        .any(|warning| warning == "decoded HTML as gb18030"));
}

#[test]
fn html_without_readable_text_is_reported() {
    let error = registry()
        .parse(&parse_input(
            b"<html><head><title>empty</title></head><body></body></html>".to_vec(),
            "text/html",
            "empty.html",
        ))
        .expect_err("no text");
    assert_eq!(error.code(), ErrorCode::HtmlNoText);
}

#[test]
fn html_skips_noscript_template_and_svg_subtrees() {
    let html = concat!(
        "<body><p>kept</p><noscript>hidden-noscript</noscript>",
        "<template>hidden-template</template><svg><text>hidden-svg</text></svg>",
        "<p>also kept</p></body>"
    );
    let result = parse(html.as_bytes(), "text/html", "skip.html");
    assert_eq!(result.text(), "kept\nalso kept");
}

#[test]
fn html_keeps_block_lines_and_collapses_whitespace() {
    let html = "<body><div>  alpha   beta  </div><p>gamma</p><br>delta</body>";
    let result = parse(html.as_bytes(), "text/html", "blocks.html");
    assert_eq!(result.text(), "alpha beta\ngamma\ndelta");
}

#[test]
fn html_decodes_a_utf8_bom_without_a_declaration() {
    let mut data = b"\xef\xbb\xbf<html><head><title>BOM</title></head><body><p>".to_vec();
    data.extend_from_slice("正文".as_bytes());
    data.extend_from_slice(b"</p></body></html>");
    let result = parse(data, "text/html", "bom.html");
    assert_eq!(result.title(), Some("BOM"));
    assert_eq!(result.text(), "正文");
    assert_eq!(result.metadata()["encoding"], "utf-8");
    assert!(result.warnings().is_empty());
}

#[test]
fn html_with_undecodable_bytes_warns_about_replacement() {
    let mut data = b"<html><body><p>".to_vec();
    data.extend_from_slice(&[0xff, 0xfe, 0xfd]);
    data.extend_from_slice(b"</p></body></html>");
    let result = parse(data, "text/html", "bad-bytes.html");
    assert!(result
        .warnings()
        .iter()
        .any(|warning| warning == "invalid bytes replaced while decoding HTML"));
}

#[test]
fn html_title_is_capped_at_five_hundred_characters() {
    let long_title = "标".repeat(600);
    let html =
        format!("<html><head><title>{long_title}</title></head><body><p>x</p></body></html>");
    let result = parse(html.as_bytes(), "application/xhtml+xml", "x.xhtml");
    assert_eq!(
        result.title().expect("title").chars().count(),
        500,
        "titles are capped without an ellipsis, like the legacy parser"
    );
}

#[test]
fn html_is_selected_by_mime_and_extension() {
    assert_eq!(
        parse(b"<p>x</p>", "text/html", "no-extension").parser_id(),
        HTML_PARSER_ID
    );
    assert_eq!(
        parse(b"<p>x</p>", "application/xhtml+xml", "no-extension").parser_id(),
        HTML_PARSER_ID
    );
    assert_eq!(
        parse(b"<p>x</p>", "application/octet-stream", "page.HTM").parser_id(),
        HTML_PARSER_ID
    );
    // HTML outranks the generic text parser, which matches `text/` too.
    assert_eq!(
        parse(b"<p>x</p>", "text/html", "page.txt").parser_id(),
        HTML_PARSER_ID
    );
}

// ---------------------------------------------------------------------------
// Real on-disk samples (M3 requires several samples per format plus failures)
//
// The bytes are embedded with `include_bytes!`, so the tests read exactly the
// files under `tests/fixtures/` without touching the file system or any user
// data at run time.
// ---------------------------------------------------------------------------

const TEXT_NOTE: &[u8] = include_bytes!("fixtures/text/note.txt");
const TEXT_BOM_CSV: &[u8] = include_bytes!("fixtures/text/bom.csv");
const TEXT_LOG: &[u8] = include_bytes!("fixtures/text/debug.log");
const TEXT_INVALID_UTF8: &[u8] = include_bytes!("fixtures/text/invalid_utf8.txt");
const TEXT_BINARY: &[u8] = include_bytes!("fixtures/text/binary.txt");
const TEXT_UTF16: &[u8] = include_bytes!("fixtures/text/utf16.txt");

const MARKDOWN_PLAN: &[u8] = include_bytes!("fixtures/markdown/plan.md");
const MARKDOWN_NOTES: &[u8] = include_bytes!("fixtures/markdown/notes.markdown");
const MARKDOWN_GUIDE: &[u8] = include_bytes!("fixtures/markdown/guide.md");
const MARKDOWN_UNBALANCED: &[u8] = include_bytes!("fixtures/markdown/unbalanced.md");
const MARKDOWN_INVALID_UTF8: &[u8] = include_bytes!("fixtures/markdown/invalid_utf8.md");

const JSON_DATA: &[u8] = include_bytes!("fixtures/json/data.json");
const JSON_BIG_NUMBERS: &[u8] = include_bytes!("fixtures/json/big_numbers.json");
const JSON_LIST: &[u8] = include_bytes!("fixtures/json/list.json");
const JSON_MALFORMED: &[u8] = include_bytes!("fixtures/json/malformed.json");
const JSON_TOO_DEEP: &[u8] = include_bytes!("fixtures/json/too_deep.json");
const JSON_INVALID_UTF8: &[u8] = include_bytes!("fixtures/json/invalid_utf8.json");

const HTML_PAGE: &[u8] = include_bytes!("fixtures/html/page.html");
const HTML_GB18030: &[u8] = include_bytes!("fixtures/html/gb18030.html");
const HTML_ARTICLE: &[u8] = include_bytes!("fixtures/html/article.xhtml");
const HTML_EMPTY: &[u8] = include_bytes!("fixtures/html/empty.html");
const HTML_BROKEN_BYTES: &[u8] = include_bytes!("fixtures/html/broken_bytes.html");

#[test]
fn fixture_text_samples_parse_through_the_registry() {
    let note = parse(TEXT_NOTE, "text/plain", "note.txt");
    assert_eq!(note.parser_id(), TEXT_PARSER_ID);
    assert!(note.text().contains("信息流文本样张"));
    assert!(note
        .text()
        .contains("line three keeps ASCII and 中文 mixed."));
    assert_eq!(note.metadata()["line_count"], 3);
    assert_eq!(note.metadata()["byte_order_mark"], false);
    assert!(note.warnings().is_empty());

    let csv = parse(TEXT_BOM_CSV, "text/csv", "bom.csv");
    assert_eq!(csv.parser_id(), TEXT_PARSER_ID);
    assert!(csv.text().starts_with("name,amount"));
    assert!(csv.text().contains("苹果,3"));
    assert_eq!(csv.metadata()["byte_order_mark"], true);
    assert_eq!(csv.metadata()["line_count"], 3);
    assert!(csv
        .warnings()
        .iter()
        .any(|warning| warning.contains("byte-order mark")));

    let log = parse(TEXT_LOG, "text/plain", "debug.log");
    assert_eq!(log.parser_id(), TEXT_PARSER_ID);
    assert!(log.text().contains("parser started"));
    assert!(log.text().contains("parser finished"));
    assert_eq!(log.metadata()["line_count"], 3);
}

#[test]
fn fixture_text_failures_report_stable_codes() {
    let hypothesis = |data: &[u8], name: &str| {
        registry()
            .parse(&parse_input(data.to_vec(), "text/plain", name))
            .expect_err("the fixture must be rejected")
            .code()
    };
    assert_eq!(
        hypothesis(TEXT_INVALID_UTF8, "invalid_utf8.txt"),
        ErrorCode::TextEncodingError
    );
    assert_eq!(
        hypothesis(TEXT_BINARY, "binary.txt"),
        ErrorCode::BinaryContent
    );
    assert_eq!(
        hypothesis(TEXT_UTF16, "utf16.txt"),
        ErrorCode::UnsupportedEncoding
    );
}

#[test]
fn fixture_markdown_samples_parse_through_the_registry() {
    let plan = parse(MARKDOWN_PLAN, "text/markdown", "plan.md");
    assert_eq!(plan.parser_id(), MARKDOWN_PARSER_ID);
    assert_eq!(plan.title(), Some("季度计划"));
    assert_eq!(plan.metadata()["heading_count"], 3);
    // The fenced block keeps its hash line out of the outline.
    assert!(plan.text().contains("# not a heading"));
    let headings = plan.metadata()["headings"]
        .as_array()
        .expect("headings array");
    assert_eq!(headings.len(), 3);
    assert_eq!(headings[1]["text"], "目标");

    let notes = parse(MARKDOWN_NOTES, "text/plain", "notes.markdown");
    assert_eq!(notes.parser_id(), MARKDOWN_PARSER_ID);
    assert_eq!(notes.title(), Some("Release notes"));
    assert_eq!(notes.metadata()["heading_count"], 3);
    // Inline markup is stripped from heading metadata only.
    assert_eq!(notes.metadata()["headings"][1]["text"], "Bold heading");
    assert!(notes.text().contains("## **Bold** heading"));

    let guide = parse(MARKDOWN_GUIDE, "application/octet-stream", "guide.md");
    assert_eq!(guide.parser_id(), MARKDOWN_PARSER_ID);
    assert_eq!(guide.title(), Some("API 使用说明"));
    assert_eq!(guide.metadata()["code_fence_markers"], 2);
    assert!(guide.warnings().is_empty());
}

#[test]
fn fixture_markdown_failures_report_warnings_and_errors() {
    let unbalanced = parse(MARKDOWN_UNBALANCED, "text/markdown", "unbalanced.md");
    assert_eq!(unbalanced.parser_id(), MARKDOWN_PARSER_ID);
    assert!(unbalanced
        .warnings()
        .iter()
        .any(|warning| warning == "unbalanced Markdown code fence"));

    let error = registry()
        .parse(&parse_input(
            MARKDOWN_INVALID_UTF8.to_vec(),
            "text/markdown",
            "invalid_utf8.md",
        ))
        .expect_err("invalid UTF-8 must fail");
    assert_eq!(error.code(), ErrorCode::TextEncodingError);
}

#[test]
fn fixture_json_samples_produce_canonical_text() {
    let data = parse(JSON_DATA, "application/json", "data.json");
    assert_eq!(data.parser_id(), JSON_PARSER_ID);
    assert_eq!(
        data.text(),
        "{\n  \"a\": [\n    1,\n    2,\n    3\n  ],\n  \"b\": 2,\n  \"ok\": true,\n  \"title\": \"示例数据\"\n}"
    );
    assert_eq!(data.metadata()["root_type"], "object");
    assert_eq!(data.metadata()["item_count"], 4);
    assert!(data.warnings().is_empty());

    let big = parse(JSON_BIG_NUMBERS, "application/json", "big_numbers.json");
    assert_eq!(big.parser_id(), JSON_PARSER_ID);
    assert_eq!(
        big.text(),
        "{\n  \"huge\": 123456789012345678901234567890,\n  \"rate\": 0.125,\n  \"unsafe\": 9007199254740993\n}"
    );
    assert_eq!(big.metadata()["root_type"], "object");
    assert_eq!(big.metadata()["item_count"], 3);

    let list = parse(JSON_LIST, "text/json", "list.json");
    assert_eq!(list.parser_id(), JSON_PARSER_ID);
    assert_eq!(
        list.text(),
        "[\n  \"alpha\",\n  {\n    \"name\": \"beta\"\n  },\n  3\n]"
    );
    assert_eq!(list.metadata()["root_type"], "array");
    assert_eq!(list.metadata()["item_count"], 3);
}

#[test]
fn fixture_json_failures_report_stable_codes() {
    let malformed = registry()
        .parse(&parse_input(
            JSON_MALFORMED.to_vec(),
            "application/json",
            "malformed.json",
        ))
        .expect_err("trailing comma");
    assert_eq!(malformed.code(), ErrorCode::InvalidJson);
    assert_eq!(malformed.details()["line"], 6);
    assert_eq!(malformed.details()["column"], 3);
    assert!(
        malformed.details()["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("trailing comma"),
        "{:?}",
        malformed.details()
    );

    let too_deep = registry()
        .parse(&parse_input(
            JSON_TOO_DEEP.to_vec(),
            "application/json",
            "too_deep.json",
        ))
        .expect_err("996 levels");
    assert_eq!(too_deep.code(), ErrorCode::JsonTooDeep);
    assert_eq!(too_deep.details()["max_depth"], MAX_JSON_DEPTH);

    let invalid = registry()
        .parse(&parse_input(
            JSON_INVALID_UTF8.to_vec(),
            "application/json",
            "invalid_utf8.json",
        ))
        .expect_err("invalid UTF-8");
    assert_eq!(invalid.code(), ErrorCode::TextEncodingError);
}

#[test]
fn fixture_html_samples_parse_through_the_registry() {
    let page = parse(HTML_PAGE, "text/html", "page.html");
    assert_eq!(page.parser_id(), HTML_PARSER_ID);
    assert_eq!(page.title(), Some("示例页面"));
    assert_eq!(
        page.text(),
        "解析器样张\n正文段落 & 实体。\n条目一\n条目二\n链接"
    );
    assert_eq!(page.metadata()["link_count"], 1);
    assert_eq!(page.metadata()["encoding"], "utf-8");
    assert!(!page.text().contains("alert"));
    assert!(!page.text().contains("color: red"));

    let gb = parse(HTML_GB18030, "text/html", "gb18030.html");
    assert_eq!(gb.parser_id(), HTML_PARSER_ID);
    assert_eq!(gb.title(), Some("中文标题"));
    assert_eq!(gb.text(), "中文正文");
    assert_eq!(gb.metadata()["encoding"], "gb18030");
    assert!(gb
        .warnings()
        .iter()
        .any(|warning| warning == "decoded HTML as gb18030"));

    let article = parse(HTML_ARTICLE, "application/xhtml+xml", "article.xhtml");
    assert_eq!(article.parser_id(), HTML_PARSER_ID);
    assert_eq!(article.title(), Some("Article"));
    assert_eq!(
        article.text(),
        "Heading\nFirst paragraph.\nSecond paragraph."
    );
}

#[test]
fn fixture_html_failures_report_stable_codes() {
    let empty = registry()
        .parse(&parse_input(HTML_EMPTY.to_vec(), "text/html", "empty.html"))
        .expect_err("no body text");
    assert_eq!(empty.code(), ErrorCode::HtmlNoText);

    // Undecodable bytes are a tolerated failure: readable text remains, and the
    // replacement is recorded instead of being silent.
    let broken = parse(HTML_BROKEN_BYTES, "text/html", "broken_bytes.html");
    assert_eq!(broken.parser_id(), HTML_PARSER_ID);
    assert!(broken.text().starts_with("bad:"));
    assert!(broken
        .warnings()
        .iter()
        .any(|warning| warning == "invalid bytes replaced while decoding HTML"));
}
