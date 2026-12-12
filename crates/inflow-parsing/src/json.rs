//! JSON parsing into deterministic, searchable canonical text.
//!
//! JSON is validated and re-serialised with sorted keys and two-space
//! indentation, so the same document always produces the same canonical text
//! (and therefore the same chunks and content hash). Non-standard constants
//! (`NaN`, `Infinity`) and `//` comments are rejected because they are not JSON;
//! nothing in the payload is evaluated.
//!
//! Two fidelity rules matter for a knowledge base and are deliberately enforced:
//!
//! * numbers are parsed with `serde_json`'s `arbitrary_precision` feature, so an
//!   integer of any size keeps its exact decimal form instead of being rounded
//!   through `f64` (`123456789012345678901234567890` and `9007199254740993` stay
//!   exactly as written, matching Python's `json.loads` + `json.dumps`);
//! * nesting is bounded by an explicit pre-scan ([`MAX_JSON_DEPTH`]) before the
//!   parser runs, and the parser's own recursion limit is disabled only after
//!   that bound passed, so a hostile document cannot overflow the stack.
//!
//! Known differences from Python, all deterministic and none of them lossy:
//! integer literals are byte-identical (the whole point of the feature), while a
//! float literal keeps its significant digits but not necessarily Python's
//! rendering: `1.50` stays `1.50` (Python `1.5`), `1E3` becomes `1e+3` (Python
//! `1000.0`), `1e300` becomes `1e+300` (same as Python), and `-0` stays `-0`
//! (Python `0`). A float literal that overflows `f64` (for example `1e400`) is
//! rejected with `invalid_json` exactly like Python's `allow_nan=False` step, and
//! any representation of `NaN`/`Infinity` is a syntax error.

use serde::Deserialize;
use serde_json::Value;

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};

use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::text::{decode_utf8_text, BOM_WARNING};

/// Stable parser id of the JSON plugin.
pub const JSON_PARSER_ID: &str = "builtin.json";
/// Stable parser version of the JSON plugin.
pub const JSON_PARSER_VERSION: &str = "1";

/// Deepest `{}`/`[]` nesting accepted, measured as bracket depth.
///
/// Python detects excessive nesting through `RecursionError`, which the M3
/// rework measured at 995 levels accepted and 996 rejected (`json.loads` on
/// 2026-11-28). Rust reproduces that boundary deterministically: the pre-scan
/// rejects anything deeper with `json_too_deep`, and only a document that passed
/// it is handed to a parser with its recursion limit disabled. The input byte
/// cap (5 MiB) keeps the resulting recursion bounded.
pub const MAX_JSON_DEPTH: usize = 995;

const JSON_MIME_TYPES: [&str; 2] = ["application/json", "text/json"];
const JSON_MIME_SUFFIXES: [&str; 1] = ["+json"];
const JSON_EXTENSIONS: [&str; 1] = [".json"];

/// The JSON parser (`builtin.json`).
#[derive(Debug, Clone)]
pub struct JsonParser {
    capabilities: ParserCapabilities,
}

impl JsonParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` if a compiled-in capability rule is malformed.
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            capabilities: ParserCapabilities::new(30)
                .with_mime_types(JSON_MIME_TYPES)?
                .with_mime_suffixes(JSON_MIME_SUFFIXES)?
                .with_extensions(JSON_EXTENSIONS)?,
        })
    }
}

impl Parser for JsonParser {
    fn id(&self) -> &str {
        JSON_PARSER_ID
    }

    fn version(&self) -> &str {
        JSON_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        let (text, had_bom) = decode_utf8_text(input.data())?;
        if nesting_depth(&text) > MAX_JSON_DEPTH {
            return Err(
                IwError::new(ErrorCode::JsonTooDeep, "JSON nesting is too deep")
                    .with_detail("max_depth", MAX_JSON_DEPTH),
            );
        }
        let document = deserialize_document(&text)?;
        ensure_finite_numbers(&document)?;
        let canonical = serde_json::to_string_pretty(&document).map_err(|error| {
            IwError::new(ErrorCode::InvalidJson, "JSON cannot be normalised")
                .with_detail("reason", error.to_string())
        })?;

        let (root_type, item_count) = root_summary(&document);
        let mut metadata = JsonMap::new();
        metadata.insert("encoding".to_owned(), Value::String("utf-8".to_owned()));
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert("root_type".to_owned(), Value::String(root_type.to_owned()));
        metadata.insert("item_count".to_owned(), Value::from(item_count));
        let warnings = if had_bom {
            vec![BOM_WARNING]
        } else {
            Vec::new()
        };

        let parsed = ParsedDocument::new(canonical, JSON_PARSER_ID, JSON_PARSER_VERSION)?
            .with_metadata(metadata)
            .with_warnings(warnings)
            .with_source_locator(input.source_locator());
        Ok(parsed)
    }
}

/// Deserialize exactly one JSON value, rejecting trailing content.
///
/// The recursion limit is disabled *after* [`JsonParser::parse`] checked the
/// bracket depth, so input depth is bounded by [`MAX_JSON_DEPTH`] rather than by
/// `serde_json`'s default 128 levels (which would make the documented 995-level
/// boundary unreachable).
fn deserialize_document(text: &str) -> Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.disable_recursion_limit();
    let document = Value::deserialize(&mut deserializer).map_err(|error| malformed_json(&error))?;
    deserializer.end().map_err(|error| malformed_json(&error))?;
    Ok(document)
}

/// Build the stable `invalid_json` error for a `serde_json` failure.
///
/// The message is fixed and the details carry the line/column/reason; the input
/// itself is never echoed, so a JSON document cannot leak into an error record.
fn malformed_json(error: &serde_json::Error) -> IwError {
    IwError::new(ErrorCode::InvalidJson, "JSON is malformed")
        .with_detail("line", error.line())
        .with_detail("column", error.column())
        .with_detail("reason", error.to_string())
}

/// Reject float literals that do not fit a finite `f64`.
///
/// Python loads `1e400` as `inf` and then fails its `allow_nan=False`
/// serialization step; doing the check here keeps the same observable outcome
/// (`invalid_json`) while the exact literal is still available. Integer literals
/// of any size are unaffected: they are never converted to `f64`.
fn ensure_finite_numbers(document: &Value) -> Result<()> {
    let mut stack: Vec<&Value> = vec![document];
    while let Some(value) = stack.pop() {
        match value {
            Value::Number(number) => {
                if number_literal_is_float(&number.to_string()) && number.as_f64().is_none() {
                    return Err(
                        IwError::new(ErrorCode::InvalidJson, "JSON cannot be normalised")
                            .with_detail("reason", "number is outside the finite f64 range"),
                    );
                }
            }
            Value::Array(items) => stack.extend(items.iter()),
            Value::Object(map) => stack.extend(map.values()),
            _ => {}
        }
    }
    Ok(())
}

/// Whether a number literal is written as a float (`1.0`, `1e3`, `1.5E-2`).
///
/// `Python`'s `json.loads` produces a `float` for exactly these spellings and an
/// `int` for a pure integer literal of any magnitude, so this decides
/// `metadata.root_type` without converting (and possibly rounding) the number.
fn number_literal_is_float(literal: &str) -> bool {
    literal
        .chars()
        .any(|character| matches!(character, '.' | 'e' | 'E'))
}

/// Python-parse-compatible description of the root value and its size.
///
/// Scalars report the legacy `json.loads` type name and an item count of one;
/// containers report `object`/`array` and their entry count.
fn root_summary(document: &Value) -> (&'static str, usize) {
    match document {
        Value::Object(map) => ("object", map.len()),
        Value::Array(items) => ("array", items.len()),
        Value::Null => ("NoneType", 1),
        Value::Bool(_) => ("bool", 1),
        Value::Number(number) => {
            if number_literal_is_float(&number.to_string()) {
                ("float", 1)
            } else {
                ("int", 1)
            }
        }
        Value::String(_) => ("str", 1),
    }
}

/// Maximum bracket nesting of `text`, ignoring brackets inside strings.
///
/// This is a lexical bound, not a validation pass: `serde_json` still decides
/// whether the document is well formed.
fn nesting_depth(text: &str) -> usize {
    let mut depth = 0usize;
    let mut deepest = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for character in text.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '{' | '[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            '}' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_text(text: &str) -> Result<Value> {
        deserialize_document(text)
    }

    fn root_of(text: &str) -> (&'static str, usize) {
        let document = parse_text(text).expect("valid JSON");
        root_summary(&document)
    }

    #[test]
    fn nesting_depth_ignores_brackets_in_strings() {
        assert_eq!(nesting_depth("[]"), 1);
        assert_eq!(nesting_depth(r#"{"a": [1, {"b": 2}]}"#), 3);
        assert_eq!(nesting_depth(r#"{"a": "[[[["}"#), 1);
        assert_eq!(nesting_depth(r#"{"a": "\"[["}"#), 1);
    }

    #[test]
    fn root_summary_matches_json_loads_type_names() {
        assert_eq!(root_of(r#"{"a": 1}"#), ("object", 1));
        assert_eq!(root_of("[1, 2]"), ("array", 2));
        assert_eq!(root_of(r#""x""#), ("str", 1));
        assert_eq!(root_of("1"), ("int", 1));
        assert_eq!(root_of("1.5"), ("float", 1));
        assert_eq!(root_of("1E3"), ("float", 1));
        assert_eq!(root_of("true"), ("bool", 1));
        assert_eq!(root_of("null"), ("NoneType", 1));
    }

    #[test]
    fn arbitrary_precision_keeps_integer_digits_exact() {
        for literal in [
            "123456789012345678901234567890",
            "9007199254740993",
            "-9223372036854775809",
        ] {
            assert_eq!(root_of(literal), ("int", 1), "{literal}");
            let document = parse_text(literal).expect("valid JSON");
            assert_eq!(
                serde_json::to_string_pretty(&document).expect("serialise"),
                literal,
                "{literal}"
            );
        }
    }

    #[test]
    fn trailing_content_and_non_finite_floats_are_rejected() {
        for text in ["{} {}", "1e400", "[1e400]"] {
            let result = parse_text(text).and_then(|document| ensure_finite_numbers(&document));
            let error = result.expect_err("must be rejected");
            assert_eq!(error.code(), ErrorCode::InvalidJson, "{text}");
        }
        assert!(parse_text("1e308").is_ok());
    }
}
