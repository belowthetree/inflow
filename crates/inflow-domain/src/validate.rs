//! Pure validation and normalisation helpers.
//!
//! Behaviour is a deliberate port of `src/infoworld/domain/validation.py`;
//! every function is side-effect free and counts lengths in Unicode scalar
//! values (`chars().count()`), because the legacy core used Python
//! `len(str)` (code points), not bytes. The tests in this module assert the
//! values the Python implementation produced, including its quirks.

use crate::enums::ItemFormat;
use crate::error::{IwError, Result};
use crate::limits;
use chrono::{DateTime, TimeZone, Utc};
use uuid::Uuid;

const TITLE_FIELD: &str = "title";
const TAGS_FIELD: &str = "tags";
const CATEGORY_FIELD: &str = "category";
const URL_FIELD: &str = "url";
const MIME_FIELD: &str = "mime_type";

// ---------------------------------------------------------------------------
// Whitespace helpers
// ---------------------------------------------------------------------------

/// Replace every run of Unicode whitespace with a single ASCII space.
///
/// Equivalent to Python's `re.sub(r"\s+", " ", value)`; callers trim afterwards
/// when they need the `(...).strip()` half of that idiom.
fn collapse_whitespace(value: &str) -> String {
    let mut collapsed = String::with_capacity(value.len());
    let mut in_whitespace = false;
    for ch in value.chars() {
        if ch.is_whitespace() {
            if !in_whitespace {
                collapsed.push(' ');
                in_whitespace = true;
            }
        } else {
            collapsed.push(ch);
            in_whitespace = false;
        }
    }
    collapsed
}

/// `collapse_whitespace` followed by `str::trim`.
fn collapse_and_trim(value: &str) -> String {
    let collapsed = collapse_whitespace(value);
    collapsed.trim().to_owned()
}

// ---------------------------------------------------------------------------
// Display metadata
// ---------------------------------------------------------------------------

/// Trim and collapse whitespace in an explicit title.
///
/// Empty input and inputs longer than [`limits::MAX_TITLE_LENGTH`] are errors;
/// the latter carries `details["max_length"]`.
pub fn normalize_title(value: &str) -> Result<String> {
    let normalized = collapse_and_trim(value);
    if normalized.is_empty() {
        return Err(IwError::validation(TITLE_FIELD, "title must not be empty"));
    }
    if normalized.chars().count() > limits::MAX_TITLE_LENGTH {
        return Err(IwError::validation(
            TITLE_FIELD,
            format!(
                "title must be at most {} characters",
                limits::MAX_TITLE_LENGTH
            ),
        )
        .with_detail("max_length", limits::MAX_TITLE_LENGTH));
    }
    Ok(normalized)
}

/// Validate display tags as a deduplicated, bounded list of strings.
///
/// Each tag is trimmed, stripped of leading `#`, whitespace-collapsed and
/// compared case-insensitively (`to_lowercase`); the first spelling wins and
/// empty entries are skipped. Order is preserved.
pub fn normalize_tags(tags: Option<&[String]>) -> Result<Vec<String>> {
    let Some(tags) = tags else {
        return Ok(Vec::new());
    };

    let mut normalized: Vec<String> = Vec::with_capacity(tags.len());
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for raw in tags {
        let without_hash = raw.trim().trim_start_matches('#');
        let cleaned = collapse_and_trim(without_hash);
        if cleaned.is_empty() {
            continue;
        }
        if cleaned.chars().count() > limits::MAX_TAG_LENGTH {
            return Err(IwError::validation(
                TAGS_FIELD,
                format!(
                    "each tag must be at most {} characters",
                    limits::MAX_TAG_LENGTH
                ),
            ));
        }
        if !seen.insert(cleaned.to_lowercase()) {
            continue;
        }
        normalized.push(cleaned);
        if normalized.len() > limits::MAX_TAGS {
            return Err(IwError::validation(
                TAGS_FIELD,
                format!("tags must contain at most {} tags", limits::MAX_TAGS),
            ));
        }
    }
    Ok(normalized)
}

/// Validate an optional short display category.
///
/// `None`, empty and whitespace-only inputs all normalise to `None`.
pub fn normalize_category(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let cleaned = collapse_and_trim(value);
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.chars().count() > limits::MAX_CATEGORY_LENGTH {
        return Err(IwError::validation(
            CATEGORY_FIELD,
            format!(
                "category must be at most {} characters",
                limits::MAX_CATEGORY_LENGTH
            ),
        ));
    }
    Ok(Some(cleaned))
}

/// Validate an optional intrinsic item format.
///
/// `None` and blank strings are `None`; anything else goes through
/// [`ItemFormat::parse`] with `field = "format"`.
pub fn normalize_format(value: Option<&str>) -> Result<Option<ItemFormat>> {
    match value {
        None => Ok(None),
        Some(text) if text.trim().is_empty() => Ok(None),
        Some(text) => ItemFormat::parse(text, "format").map(Some),
    }
}

// ---------------------------------------------------------------------------
// Derived title
// ---------------------------------------------------------------------------

/// Python `str.splitlines()` line boundaries (superset of `\n`/`\r\n`/`\r`).
fn is_line_boundary(ch: char) -> bool {
    matches!(
        ch,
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

/// Split on every boundary Python's `str.splitlines()` recognises.
///
/// `\r\n` counts as one boundary (it is not two empty lines).
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if !is_line_boundary(ch) {
            continue;
        }
        lines.push(&text[start..index]);
        let mut next_start = index + ch.len_utf8();
        if ch == '\r' {
            if let Some((_, '\n')) = chars.peek() {
                chars.next();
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

/// Remove a leading Markdown ATX heading marker (`^#{1,6}\s+`).
///
/// Seven or more hashes, or hashes without following whitespace, are content:
/// `"####### x"` is kept verbatim, matching the legacy regex.
fn strip_heading(line: &str) -> &str {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 {
        return line;
    }
    let take = hashes.min(6);
    let after = &line[take..];
    match after.chars().next() {
        Some(ch) if ch.is_whitespace() => {
            let mut end = take;
            for ch in after.chars() {
                if !ch.is_whitespace() {
                    break;
                }
                end += ch.len_utf8();
            }
            &line[end..]
        }
        _ => line,
    }
}

/// Derive a short title from the first meaningful line of captured text.
///
/// Heading markers are stripped, whitespace collapsed, and an over-long line is
/// cut to [`limits::MAX_TITLE_LENGTH`] characters ending in `…` (499 characters
/// plus the ellipsis). `fallback` is returned when no line has content.
pub fn derive_title(text: &str, fallback: &str) -> String {
    for raw_line in split_lines(text) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let line = strip_heading(line).trim();
        if line.is_empty() {
            continue;
        }
        let line = collapse_whitespace(line);
        if line.chars().count() > limits::MAX_TITLE_LENGTH {
            let head: String = line.chars().take(limits::MAX_TITLE_LENGTH - 1).collect();
            let mut truncated = head.trim_end().to_owned();
            truncated.push('…');
            return truncated;
        }
        return line;
    }
    fallback.to_owned()
}

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------

fn is_scheme_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')
}

/// Split an RFC-3986 scheme off the front, matching `urllib.parse.urlsplit`:
/// the first `:` only starts a scheme when the prefix looks like one.
fn split_scheme(url: &str) -> (String, &str) {
    if let Some(index) = url.find(':') {
        if index > 0 {
            let head = &url[..index];
            let mut chars = head.chars();
            let starts_correctly = chars
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic());
            if starts_correctly && head.chars().all(is_scheme_char) {
                return (head.to_ascii_lowercase(), &url[index + 1..]);
            }
        }
    }
    (String::new(), url)
}

/// Authority component: stops at the first `/`, `?` or `#`.
fn netloc_of(rest: &str) -> &str {
    let Some(after) = rest.strip_prefix("//") else {
        return "";
    };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    &after[..end]
}

/// Split a netloc into `(hostname, port)` exactly like `urlsplit._hostinfo`.
///
/// Unbracketed netlocs split at the *first* `:` (so `::1:8080` yields an empty
/// host and the bogus port `:1:8080`), which is why `http://::1:8080` is
/// "malformed" rather than "no host".
fn hostinfo(netloc: &str) -> (&str, Option<&str>) {
    let hostinfo = match netloc.rfind('@') {
        Some(index) => &netloc[index + 1..],
        None => netloc,
    };

    if let Some(open) = hostinfo.find('[') {
        let bracketed = &hostinfo[open + 1..];
        let (hostname, remainder) = match bracketed.find(']') {
            Some(close) => (&bracketed[..close], &bracketed[close + 1..]),
            None => (bracketed, ""),
        };
        let port = match remainder.find(':') {
            Some(index) => &remainder[index + 1..],
            None => "",
        };
        return (hostname, non_empty(port));
    }

    match hostinfo.find(':') {
        Some(index) => (&hostinfo[..index], non_empty(&hostinfo[index + 1..])),
        None => (hostinfo, None),
    }
}

fn non_empty(value: &str) -> Option<&str> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Parse a port number, returning `None` for anything that is not 0..=65535.
///
/// Only ASCII digits are accepted, matching `urlsplit.port` as it behaves in
/// the Python 3.11 runtime this port was verified against: `+80`, `8_0` and
/// `-0` are "malformed" there too, while zero-padded digits are fine.
fn parse_port(port: &str) -> Option<u32> {
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value: u32 = port.parse().ok()?;
    (value <= 65535).then_some(value)
}

/// Validate and lightly normalise an HTTP(S) URL without any network I/O.
///
/// Only `http`/`https` are accepted. Embedded credentials, whitespace or
/// control characters, missing hosts and invalid ports are rejected so a URL
/// capture cannot smuggle another protocol or a secret into the database. The
/// returned string is the trimmed input, unchanged otherwise.
pub fn normalize_http_url(value: &str) -> Result<String> {
    let candidate = value.trim();
    if candidate.is_empty() {
        return Err(IwError::invalid_url(URL_FIELD, "url must not be empty"));
    }
    if candidate.chars().count() > limits::MAX_URL_LENGTH {
        return Err(IwError::invalid_url(
            URL_FIELD,
            format!("url must be at most {} characters", limits::MAX_URL_LENGTH),
        ));
    }
    if candidate
        .chars()
        .any(|ch| ch.is_whitespace() || (ch as u32) < 0x20)
    {
        return Err(IwError::invalid_url(
            URL_FIELD,
            "url must not contain whitespace or control characters",
        ));
    }

    let (scheme, rest) = split_scheme(candidate);
    let netloc = netloc_of(rest);
    let (hostname, port_text) = hostinfo(netloc);

    // `urlsplit.port` raises before any of the policy checks run, so a bogus
    // port wins over "wrong scheme" or "missing host".
    let port = match port_text {
        None => None,
        Some(text) => match parse_port(text) {
            Some(port) => Some(port),
            None => return Err(IwError::invalid_url(URL_FIELD, "url is malformed")),
        },
    };

    if scheme != "http" && scheme != "https" {
        return Err(IwError::invalid_url(
            URL_FIELD,
            "url must use http or https",
        ));
    }
    if netloc.is_empty() || hostname.is_empty() {
        return Err(IwError::invalid_url(URL_FIELD, "url must include a host"));
    }
    if netloc.contains('@') {
        return Err(IwError::invalid_url(
            URL_FIELD,
            "url must not embed credentials",
        ));
    }
    if let Some(port) = port {
        if !(0 < port && port < 65536) {
            return Err(IwError::invalid_url(URL_FIELD, "url has an invalid port"));
        }
    }

    Ok(candidate.to_owned())
}

// ---------------------------------------------------------------------------
// MIME types
// ---------------------------------------------------------------------------

fn is_mime_token(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    if token.chars().count() > 127 {
        return false;
    }
    chars.all(|ch| {
        ch.is_ascii_alphanumeric()
            || matches!(ch, '!' | '#' | '$' | '&' | '^' | '_' | '.' | '+' | '-')
    })
}

fn is_valid_mime_type(value: &str) -> bool {
    let mut parts = value.split('/');
    let (Some(kind), Some(subtype), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    is_mime_token(kind) && is_mime_token(subtype)
}

/// Normalise a MIME type, falling back to `default` when absent.
///
/// Parameters (`; charset=…`) are dropped, surrounding space trimmed and the
/// rest lower-cased. The result must look like `type/subtype`.
pub fn normalize_mime_type(value: Option<&str>, default: &str) -> Result<String> {
    let Some(value) = value else {
        return Ok(default.to_owned());
    };
    if value.trim().is_empty() {
        return Ok(default.to_owned());
    }
    let media_type = value.split(';').next().unwrap_or("").trim().to_lowercase();
    if !is_valid_mime_type(&media_type) {
        return Err(IwError::validation(
            MIME_FIELD,
            "mime_type must look like type/subtype",
        ));
    }
    Ok(media_type)
}

// ---------------------------------------------------------------------------
// Identifiers and digests
// ---------------------------------------------------------------------------

/// Return whether `value` is a hyphenated UUID string (upper case allowed).
pub fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

/// Validate a hyphenated UUID string and return the parsed UUID.
pub fn parse_uuid(value: &str, field: &str) -> Result<Uuid> {
    if !is_uuid(value) {
        return Err(IwError::validation(
            field,
            format!("{field} must be a UUID string"),
        ));
    }
    Uuid::parse_str(value)
        .map_err(|_| IwError::validation(field, format!("{field} must be a UUID string")))
}

/// Validate a SHA-256 hex digest and return it lower-case.
pub fn normalize_sha256(value: &str) -> Result<String> {
    normalize_sha256_field(value, "sha256")
}

/// Like [`normalize_sha256`], reporting `field` in the error details.
///
/// Domain models pass the column name (`content_hash`) so the error points at the
/// caller's field instead of the generic digest name; Python's
/// `coerce_sha256(value, field=...)` behaves the same way.
pub fn normalize_sha256_field(value: &str, field: &str) -> Result<String> {
    let lowered = value.to_lowercase();
    let valid = lowered.len() == 64 && lowered.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !valid {
        return Err(IwError::validation(
            field,
            "sha256 must be a 64-character SHA-256 hex digest",
        ));
    }
    Ok(lowered)
}

/// Validate a content-addressed object key (`ab/cd/<sha256>`).
pub fn normalize_object_key(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    // "ab/cd/" is 6 bytes, then exactly 64 hex characters -> 70 bytes.
    let valid = bytes.len() == 70
        && bytes[2] == b'/'
        && bytes[5] == b'/'
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 2 | 5) || matches!(*byte, b'0'..=b'9' | b'a'..=b'f')
        });
    if !valid {
        return Err(IwError::validation(
            "object_key",
            "object_key must have the form 'ab/cd/<sha256>'",
        ));
    }
    Ok(value.to_owned())
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// The current time as an aware UTC datetime, truncated to microseconds.
///
/// Storage keeps UTC microseconds (plan §7.2), which is also the granularity the
/// legacy Python core persisted. Truncating here means a value created in the
/// domain layer round-trips through the database unchanged, instead of differing
/// by the sub-microsecond part.
pub fn utc_now() -> DateTime<Utc> {
    let now = Utc::now();
    // Re-derive from the microsecond value instead of rounding sub-seconds, so
    // the truncation rule is the same one `inflow_storage::db` applies on the way in.
    Utc.timestamp_micros(now.timestamp_micros())
        .single()
        .unwrap_or(now)
}

/// Normalise an offset-aware timestamp to UTC.
///
/// Generic over the source zone so callers do not have to convert on the way in:
/// `DateTime<Utc>`, `DateTime<FixedOffset>`, `DateTime<Local>` and
/// `chrono_tz`-zoned values all land here. Naive datetimes cannot exist in the
/// type system, which is the point of dropping Python's "must be timezone-aware"
/// runtime check.
pub fn ensure_utc<Tz>(value: DateTime<Tz>) -> DateTime<Utc>
where
    Tz: TimeZone,
    Tz::Offset: std::fmt::Display,
{
    value.with_timezone(&Utc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn error_code(error: &IwError) -> crate::ErrorCode {
        error.code()
    }

    // -- normalize_title ----------------------------------------------------

    #[test]
    fn normalize_title_collapses_whitespace() {
        // Expected values come from the legacy Python implementation.
        assert_eq!(normalize_title("  My   note  ").unwrap(), "My note");
        assert_eq!(normalize_title("hello\tworld\n").unwrap(), "hello world");
        assert_eq!(normalize_title(" 中文   标题 ").unwrap(), "中文 标题");
        assert_eq!(normalize_title("x\u{a0}y").unwrap(), "x y");
        assert_eq!(normalize_title("line1\r\nline2").unwrap(), "line1 line2");
        assert_eq!(
            normalize_title("  leading and trailing   ").unwrap(),
            "leading and trailing"
        );
    }

    #[test]
    fn normalize_title_rejects_empty_input() {
        for blank in ["", "   ", "\n\n", "\t \r\n"] {
            let error = normalize_title(blank).expect_err("must reject");
            assert_eq!(error.code(), crate::ErrorCode::ValidationError);
            assert_eq!(error.message(), "title must not be empty");
            assert_eq!(error.details()["field"], "title");
        }
    }

    #[test]
    fn normalize_title_enforces_the_length_boundary() {
        let at_limit = "a".repeat(limits::MAX_TITLE_LENGTH);
        assert_eq!(normalize_title(&at_limit).unwrap(), at_limit);

        let over = "a".repeat(limits::MAX_TITLE_LENGTH + 1);
        let error = normalize_title(&over).expect_err("must reject");
        assert_eq!(error.message(), "title must be at most 500 characters");
        assert_eq!(
            error.details()["max_length"],
            serde_json::json!(limits::MAX_TITLE_LENGTH)
        );
        assert_eq!(error.details()["field"], "title");
    }

    #[test]
    fn normalize_title_counts_characters_not_bytes() {
        let wide = "中".repeat(limits::MAX_TITLE_LENGTH);
        assert!(normalize_title(&wide).is_ok());
        let too_wide = "中".repeat(limits::MAX_TITLE_LENGTH + 1);
        assert!(normalize_title(&too_wide).is_err());
    }

    // -- normalize_tags -----------------------------------------------------

    #[test]
    fn normalize_tags_handles_absent_and_empty_input() {
        assert!(normalize_tags(None).unwrap().is_empty());
        assert!(normalize_tags(Some(&[])).unwrap().is_empty());
        let blanks = tags(&["", "   ", "#", "###"]);
        assert!(normalize_tags(Some(&blanks)).unwrap().is_empty());
    }

    #[test]
    fn normalize_tags_strips_hash_trims_and_dedupes() {
        let input = tags(&["  a ", "#b", "##c", "A", "a", "", "  "]);
        assert_eq!(normalize_tags(Some(&input)).unwrap(), vec!["a", "b", "c"]);
    }

    #[test]
    fn normalize_tags_dedupes_case_insensitively_keeping_first_spelling() {
        let input = tags(&["dup", "DUP", "dup"]);
        assert_eq!(normalize_tags(Some(&input)).unwrap(), vec!["dup"]);

        let mixed = tags(&["Tag", "tag", "TAG"]);
        assert_eq!(normalize_tags(Some(&mixed)).unwrap(), vec!["Tag"]);
    }

    #[test]
    fn normalize_tags_collapses_inner_whitespace() {
        let spaced = tags(&["  #  spaced   tag  "]);
        assert_eq!(normalize_tags(Some(&spaced)).unwrap(), vec!["spaced tag"]);

        let duplicate_after_collapse = tags(&["a b", "a   b"]);
        assert_eq!(
            normalize_tags(Some(&duplicate_after_collapse)).unwrap(),
            vec!["a b"]
        );
    }

    #[test]
    fn normalize_tags_enforces_the_per_tag_length_limit() {
        let ok = vec!["x".repeat(limits::MAX_TAG_LENGTH)];
        assert_eq!(normalize_tags(Some(&ok)).unwrap(), ok);

        let too_long = vec!["x".repeat(limits::MAX_TAG_LENGTH + 1)];
        let error = normalize_tags(Some(&too_long)).expect_err("must reject");
        assert_eq!(error.message(), "each tag must be at most 32 characters");
        assert_eq!(error.details()["field"], "tags");
    }

    #[test]
    fn normalize_tags_enforces_the_tag_count_limit() {
        let exact: Vec<String> = (0..limits::MAX_TAGS).map(|i| format!("tag{i}")).collect();
        assert_eq!(
            normalize_tags(Some(&exact)).unwrap().len(),
            limits::MAX_TAGS
        );

        let too_many: Vec<String> = (0..=limits::MAX_TAGS).map(|i| format!("tag{i}")).collect();
        let error = normalize_tags(Some(&too_many)).expect_err("must reject");
        assert_eq!(error.message(), "tags must contain at most 12 tags");
        assert_eq!(error.details()["field"], "tags");
    }

    #[test]
    fn normalize_tags_counts_unique_tags_only() {
        // Duplicates are dropped before the count limit applies.
        let repeated: Vec<String> = (0..50).map(|_| "same".to_owned()).collect();
        assert_eq!(normalize_tags(Some(&repeated)).unwrap(), vec!["same"]);
    }

    // -- normalize_category -------------------------------------------------

    #[test]
    fn normalize_category_maps_blank_to_none() {
        assert_eq!(normalize_category(None).unwrap(), None);
        assert_eq!(normalize_category(Some("")).unwrap(), None);
        assert_eq!(normalize_category(Some("   ")).unwrap(), None);
    }

    #[test]
    fn normalize_category_trims_and_collapses() {
        assert_eq!(
            normalize_category(Some("  news  ")).unwrap(),
            Some("news".to_owned())
        );
        assert_eq!(
            normalize_category(Some("two  words")).unwrap(),
            Some("two words".to_owned())
        );
    }

    #[test]
    fn normalize_category_enforces_the_length_limit() {
        let at_limit = "a".repeat(limits::MAX_CATEGORY_LENGTH);
        assert_eq!(
            normalize_category(Some(&at_limit)).unwrap(),
            Some(at_limit.clone())
        );

        let over = "a".repeat(limits::MAX_CATEGORY_LENGTH + 1);
        let error = normalize_category(Some(&over)).expect_err("must reject");
        assert_eq!(error.message(), "category must be at most 32 characters");
        assert_eq!(error.details()["field"], "category");
    }

    // -- normalize_format ---------------------------------------------------

    #[test]
    fn normalize_format_maps_blank_to_none() {
        assert_eq!(normalize_format(None).unwrap(), None);
        assert_eq!(normalize_format(Some("")).unwrap(), None);
        assert_eq!(normalize_format(Some("   ")).unwrap(), None);
    }

    #[test]
    fn normalize_format_parses_case_insensitively() {
        assert_eq!(
            normalize_format(Some(" PDF ")).unwrap(),
            Some(ItemFormat::Pdf)
        );
        assert_eq!(
            normalize_format(Some("Markdown")).unwrap(),
            Some(ItemFormat::Markdown)
        );
        assert_eq!(
            normalize_format(Some("WORD")).unwrap(),
            Some(ItemFormat::Word)
        );
    }

    #[test]
    fn normalize_format_rejects_unknown_values() {
        let error = normalize_format(Some("document")).expect_err("must reject");
        assert_eq!(error.code(), crate::ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "format");
        assert!(error.message().contains("format must be one of: pdf, word"));
        let allowed = error.details()["allowed"].as_array().expect("allowed");
        assert_eq!(allowed.len(), ItemFormat::ALL.len());
    }

    // -- derive_title -------------------------------------------------------

    #[test]
    fn derive_title_uses_the_first_meaningful_line() {
        assert_eq!(
            derive_title("\n#  Meeting notes  \nbody", "Untitled note"),
            "Meeting notes"
        );
        assert_eq!(
            derive_title("line one\nline two", "Untitled note"),
            "line one"
        );
        assert_eq!(derive_title("\rhidden\rsecond", "Untitled note"), "hidden");
        assert_eq!(derive_title("a\u{2028}b", "Untitled note"), "a");
    }

    #[test]
    fn derive_title_strips_six_hashes_but_not_seven() {
        assert_eq!(derive_title("###### six hashes", "fb"), "six hashes");
        assert_eq!(
            derive_title("####### seven hashes", "fb"),
            "####### seven hashes"
        );
        // Bare hashes without trailing whitespace are content, not a heading.
        assert_eq!(derive_title("#\n\n#real", "fb"), "#");
    }

    #[test]
    fn derive_title_falls_back_when_there_is_no_content() {
        assert_eq!(derive_title("   \n\n", "Untitled note"), "Untitled note");
        assert_eq!(derive_title("", "Untitled note"), "Untitled note");
        assert_eq!(derive_title("\n\n\r\n\u{2028}", "fb"), "fb");
    }

    #[test]
    fn derive_title_truncates_to_499_plus_ellipsis() {
        let long = derive_title(&"x".repeat(800), "fb");
        assert_eq!(long.chars().count(), limits::MAX_TITLE_LENGTH);
        assert!(long.ends_with('…'));
        assert!(long.chars().take(499).all(|ch| ch == 'x'));

        // A line exactly at the limit is untouched.
        let exact = "a".repeat(limits::MAX_TITLE_LENGTH);
        assert_eq!(derive_title(&exact, "fb"), exact);

        // Padding is trimmed before truncation, so the result still fits.
        let padded = derive_title(&format!("  {}  ", "b".repeat(600)), "fb");
        assert_eq!(padded.chars().count(), limits::MAX_TITLE_LENGTH);
        assert!(padded.ends_with('…'));
    }

    #[test]
    fn derive_title_collapses_whitespace_inside_the_line() {
        assert_eq!(derive_title("  a    b  ", "fb"), "a b");
        assert_eq!(derive_title("title\nsecond", "fb"), "title");
    }

    #[test]
    fn derive_title_trims_before_the_ellipsis() {
        // 500 characters, then a trailing space that must be dropped before `…`.
        let text = format!("{} ", "y".repeat(600));
        let title = derive_title(&text, "fb");
        assert!(!title.ends_with(" …"));
    }

    // -- normalize_http_url -------------------------------------------------

    #[test]
    fn normalize_http_url_accepts_valid_urls_unchanged() {
        let accepted = [
            "https://example.com",
            "http://example.com/path?q=1#fragment",
            "https://例子.example/文档",
            "http://[::1]:8080/health",
            "HTTPS://Example.COM/Path",
            "https://example.com:65535/",
            "https://example.com:1",
            "https://sub.example.com/a/b?c=d&e=f",
        ];
        for url in accepted {
            assert_eq!(normalize_http_url(url).unwrap(), url);
        }
    }

    #[test]
    fn normalize_http_url_trims_surrounding_whitespace() {
        assert_eq!(
            normalize_http_url(" https://例子.example/文档 ").unwrap(),
            "https://例子.example/文档"
        );
    }

    #[test]
    fn normalize_http_url_rejects_empty_input() {
        for blank in ["", "   "] {
            let error = normalize_http_url(blank).expect_err("must reject");
            assert_eq!(error.code(), crate::ErrorCode::InvalidUrl);
            assert_eq!(error.message(), "url must not be empty");
        }
    }

    #[test]
    fn normalize_http_url_counts_characters_at_the_length_boundary() {
        let prefix = "http://example.com/";
        let at_limit = format!(
            "{prefix}{}",
            "a".repeat(limits::MAX_URL_LENGTH - prefix.len())
        );
        assert_eq!(at_limit.chars().count(), limits::MAX_URL_LENGTH);
        assert!(normalize_http_url(&at_limit).is_ok());

        let over = format!("{at_limit}a");
        let error = normalize_http_url(&over).expect_err("must reject");
        assert_eq!(error.message(), "url must be at most 4096 characters");
        assert_eq!(error.code(), crate::ErrorCode::InvalidUrl);
    }

    #[test]
    fn normalize_http_url_rejects_whitespace_and_control_characters() {
        for bad in [
            "https://exa mple.com/a",
            "https://example.com/\nnext",
            "https://example.com/\ttab",
            "https://example.com/\u{1}",
        ] {
            let error = normalize_http_url(bad).expect_err(bad);
            assert_eq!(
                error.message(),
                "url must not contain whitespace or control characters"
            );
            assert_eq!(error.code(), crate::ErrorCode::InvalidUrl);
        }
    }

    #[test]
    fn normalize_http_url_rejects_other_schemes_and_missing_scheme() {
        for bad in [
            "example.com",
            "ftp://example.com/file",
            "javascript:alert(1)",
            "file:///C:/secret.txt",
            "//example.com",
        ] {
            let error = normalize_http_url(bad).expect_err(bad);
            assert_eq!(error.message(), "url must use http or https", "{bad}");
        }
    }

    #[test]
    fn normalize_http_url_rejects_missing_host() {
        for bad in ["https://", "https://:8080/x", "http:/example.com"] {
            let error = normalize_http_url(bad).expect_err(bad);
            assert_eq!(error.message(), "url must include a host", "{bad}");
        }
    }

    #[test]
    fn normalize_http_url_rejects_embedded_credentials() {
        for bad in [
            "https://user:password@example.com",
            "https://user@example.com",
            "https://@example.com",
        ] {
            let error = normalize_http_url(bad).expect_err(bad);
            assert_eq!(error.message(), "url must not embed credentials", "{bad}");
        }
    }

    #[test]
    fn normalize_http_url_rejects_invalid_ports() {
        let zero = normalize_http_url("https://example.com:0").expect_err("port 0");
        assert_eq!(zero.message(), "url has an invalid port");

        for bad in [
            "https://example.com:99999",
            "https://example.com:70000",
            "https://example.com:65536",
            "https://example.com:abc",
            "http://::1:8080",
        ] {
            let error = normalize_http_url(bad).expect_err(bad);
            assert_eq!(error.message(), "url is malformed", "{bad}");
            assert_eq!(error.code(), crate::ErrorCode::InvalidUrl);
        }
    }

    #[test]
    fn normalize_http_url_reports_url_field_in_details() {
        let error = normalize_http_url("ftp://example.com").expect_err("reject");
        assert_eq!(error.details()["field"], "url");
        assert_eq!(error_code(&error), crate::ErrorCode::InvalidUrl);
    }

    #[test]
    fn normalize_http_url_accepts_an_empty_port_suffix() {
        // `urlsplit` treats a trailing colon with no digits as "no port".
        assert_eq!(
            normalize_http_url("https://example.com:").unwrap(),
            "https://example.com:"
        );
    }

    #[test]
    fn normalize_http_url_matches_the_legacy_edge_cases() {
        // Expected values captured from the Python implementation.
        let accepted = [
            "https://example.com?x=1",
            "https://example.com#frag",
            "https://example.com.",
            "http://[::1]",
            "http://[::1]x/",
            "https://例え.テスト/",
            "https://example.com:65535",
            "HTTPS://EXAMPLE.COM:443/",
            "https://example.com/\u{7f}",
            "https://example.com?a=1#b",
            "https://example.com:00080",
        ];
        for url in accepted {
            assert_eq!(normalize_http_url(url).expect(url), url, "{url}");
        }

        let rejected = [
            ("http://a@b@c.com", "url must not embed credentials"),
            ("https://example.com:8080:9090", "url is malformed"),
            ("https://user:pass@", "url must include a host"),
            ("http://", "url must include a host"),
            ("https:////x.y", "url must include a host"),
            ("http://[::1]:0/x", "url has an invalid port"),
            ("https://example.com:+80", "url is malformed"),
            ("https://example.com:8_0", "url is malformed"),
            ("https://example.com:-0", "url is malformed"),
        ];
        for (url, message) in rejected {
            let error = normalize_http_url(url).expect_err(url);
            assert_eq!(error.message(), message, "{url}");
            assert_eq!(error.code(), crate::ErrorCode::InvalidUrl);
        }
    }

    // -- normalize_mime_type ------------------------------------------------

    #[test]
    fn normalize_mime_type_falls_back_to_the_default() {
        assert_eq!(
            normalize_mime_type(None, "application/octet-stream").unwrap(),
            "application/octet-stream"
        );
        assert_eq!(
            normalize_mime_type(Some(""), "application/octet-stream").unwrap(),
            "application/octet-stream"
        );
        assert_eq!(
            normalize_mime_type(Some("   "), "text/plain").unwrap(),
            "text/plain"
        );
    }

    #[test]
    fn normalize_mime_type_strips_parameters_and_lowercases() {
        assert_eq!(
            normalize_mime_type(Some("Text/Plain; charset=utf-8"), "d").unwrap(),
            "text/plain"
        );
        assert_eq!(
            normalize_mime_type(Some("APPLICATION/JSON"), "d").unwrap(),
            "application/json"
        );
        assert_eq!(
            normalize_mime_type(Some("image/svg+xml"), "d").unwrap(),
            "image/svg+xml"
        );
        assert_eq!(
            normalize_mime_type(
                Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
                "d"
            )
            .unwrap(),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
    }

    #[test]
    fn normalize_mime_type_rejects_malformed_values() {
        let too_long = format!("{}/b", "a".repeat(128));
        for bad in ["text", "text/", "/plain", "text/pl ain", too_long.as_str()] {
            let error = normalize_mime_type(Some(bad), "d").expect_err(bad);
            assert_eq!(error.message(), "mime_type must look like type/subtype");
            assert_eq!(error.details()["field"], "mime_type");
            assert_eq!(error.code(), crate::ErrorCode::ValidationError);
        }
    }

    // -- UUIDs --------------------------------------------------------------

    #[test]
    fn is_uuid_accepts_only_the_hyphenated_form() {
        assert!(is_uuid("123e4567-e89b-42d3-a456-426614174000"));
        assert!(is_uuid("123E4567-E89B-42D3-A456-426614174000"));
        assert!(!is_uuid("123e4567e89b42d3a456426614174000"));
        assert!(!is_uuid("urn:uuid:123e4567-e89b-42d3-a456-426614174000"));
        assert!(!is_uuid("{123e4567-e89b-42d3-a456-426614174000}"));
        assert!(!is_uuid("not-a-uuid"));
        assert!(!is_uuid(""));
    }

    #[test]
    fn parse_uuid_normalises_case() {
        let uuid = parse_uuid("123E4567-E89B-42D3-A456-426614174000", "id").expect("parse");
        assert_eq!(uuid.to_string(), "123e4567-e89b-42d3-a456-426614174000");
    }

    #[test]
    fn parse_uuid_rejects_non_canonical_forms() {
        for bad in [
            "123e4567e89b42d3a456426614174000",
            "urn:uuid:123e4567-e89b-42d3-a456-426614174000",
            "{123e4567-e89b-42d3-a456-426614174000}",
            "not-a-uuid",
        ] {
            let error = parse_uuid(bad, "id").expect_err(bad);
            assert_eq!(error.message(), "id must be a UUID string");
            assert_eq!(error.details()["field"], "id");
        }
    }

    // -- digests and object keys -------------------------------------------

    #[test]
    fn normalize_sha256_lowercases_and_validates() {
        let upper = "A".repeat(64);
        assert_eq!(normalize_sha256(&upper).unwrap(), "a".repeat(64));

        let lower = "a".repeat(64);
        assert_eq!(normalize_sha256(&lower).unwrap(), lower);
    }

    #[test]
    fn normalize_sha256_rejects_wrong_length_or_charset() {
        for bad in [
            "a".repeat(63),
            "a".repeat(65),
            "g".repeat(64),
            String::new(),
        ] {
            let error = normalize_sha256(&bad).expect_err(bad.as_str());
            assert_eq!(
                error.message(),
                "sha256 must be a 64-character SHA-256 hex digest"
            );
            assert_eq!(error.details()["field"], "sha256");
        }
    }

    #[test]
    fn normalize_object_key_accepts_the_canonical_shape() {
        let key = format!("aa/bb/{}", "a".repeat(64));
        assert_eq!(normalize_object_key(&key).unwrap(), key);
    }

    #[test]
    fn normalize_object_key_rejects_bad_shapes() {
        let bad_keys = [
            format!("AA/bb/{}", "a".repeat(64)),
            format!("aa/bb/{}", "a".repeat(63)),
            format!("aa/bb/cc/{}", "a".repeat(64)),
            format!("aabb/{}", "a".repeat(64)),
            format!("aa/bb/{}", "A".repeat(64)),
            String::new(),
        ];
        for bad in bad_keys {
            let error = normalize_object_key(&bad).expect_err(bad.as_str());
            assert_eq!(
                error.message(),
                "object_key must have the form 'ab/cd/<sha256>'"
            );
            assert_eq!(error.details()["field"], "object_key");
        }
    }

    // -- time ---------------------------------------------------------------

    #[test]
    fn utc_now_is_aware_utc() {
        let now = utc_now();
        // A zero offset means the naive UTC and local renderings coincide.
        assert_eq!(now.naive_utc(), now.naive_local());
        assert_eq!(now.offset(), &Utc);
        assert!(now.timestamp() > 1_700_000_000);
    }

    #[test]
    fn ensure_utc_converts_an_offset_timestamp() {
        use chrono::{Datelike, FixedOffset, Timelike};

        let offset = FixedOffset::east_opt(8 * 3600).expect("offset");
        let stamp = offset
            .with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
            .single()
            .expect("timestamp");
        let utc = ensure_utc(stamp);
        assert_eq!(utc.offset(), &Utc);
        assert_eq!(utc.naive_utc(), utc.naive_local());
        assert_eq!(utc.hour(), 19);
        assert_eq!(utc.day(), 1);
    }

    #[test]
    fn ensure_utc_accepts_an_already_utc_timestamp() {
        let now = utc_now();
        assert_eq!(ensure_utc(now), now);
    }
}
