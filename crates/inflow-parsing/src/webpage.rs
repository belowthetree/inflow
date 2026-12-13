//! Offline HTML-to-Markdown and image-candidate extraction for captured URLs.
//!
//! Zero network access: this module only inspects already-fetched HTML bytes
//! and resolves relative URLs purely lexically against the page URL or
//! `<base href>`. Scripts, styles, templates, embedded SVGs, forms and
//! navigation chrome are stripped, and unsafe URL schemes (`javascript:`,
//! `data:`, `file:`, `blob:`) or embedded credentials are always rejected.

use std::collections::HashSet;

use inflow_domain::limits;
use inflow_domain::validate::normalize_http_url;
use inflow_domain::{ErrorCode, IwError, Result};
use scraper::{ElementRef, Html, Node, Selector};

use crate::html::decode_html;
use crate::text::clamp_text;

/// Stable parser id recorded on fetched webpage documents.
pub const WEBPAGE_PARSER_ID: &str = "builtin.webpage";
/// Stable parser version recorded on fetched webpage documents.
pub const WEBPAGE_PARSER_VERSION: &str = "1";
/// Maximum number of candidate image URLs returned for one webpage.
pub const MAX_WEBPAGE_IMAGE_CANDIDATES: usize = 24;
/// Maximum number of deduplicated HTTP(S) links extracted for background fetch from a note.
pub const MAX_TEXT_EXTRACTED_LINKS: usize = 3;

const MIN_ARTICLE_CHARS: usize = 120;
const MIN_BODY_STRIPPED_CHARS: usize = 60;
const MAX_DESCRIPTION_CHARS: usize = 500;
const MAX_ALT_CHARS: usize = 200;
const MIN_HTML_IMAGE_DIMENSION: u32 = 32;

const ALWAYS_SKIP_TAGS: [&str; 15] = [
    "script", "style", "noscript", "template", "svg", "iframe", "object", "embed", "canvas",
    "form", "button", "input", "select", "textarea", "dialog",
];

const CHROME_SKIP_TAGS: [&str; 4] = ["nav", "header", "footer", "aside"];

const BLOCK_DIV_TAGS: [&str; 9] = [
    "address",
    "article",
    "details",
    "div",
    "figcaption",
    "figure",
    "main",
    "section",
    "summary",
];

const NON_RASTER_IMAGE_EXTENSIONS: [&str; 2] = [".svg", ".ico"];

/// One candidate image discovered inside a fetched webpage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedWebpageImage {
    pub url: String,
    pub alt: String,
    pub filename: String,
    pub is_cover_hint: bool,
}

/// Extracted webpage title, meta description, structured Markdown and image URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedWebpage {
    pub title: Option<String>,
    pub description: Option<String>,
    pub markdown: String,
    pub encoding: String,
    pub warnings: Vec<String>,
    pub images: Vec<ExtractedWebpageImage>,
}

/// Deduplicated HTTP(S) links discovered inside plain or Markdown captured text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtractedTextLinks {
    /// Normalized `http://` / `https://` URLs in first-seen order (at most [`MAX_TEXT_EXTRACTED_LINKS`]).
    pub urls: Vec<String>,
    /// True only when non-whitespace text consists strictly of one valid link
    /// (optionally wrapped in `<...>`). Any text with 2+ link occurrences
    /// returns `false` so multi-link messages remain plain/linked notes.
    pub only_single_link: bool,
    /// Total number of distinct normalized HTTP(S) links detected before capping `urls`.
    pub total_unique_count: usize,
}

fn is_tier1_bare_tld(tld: &str) -> bool {
    if matches!(
        tld,
        "com"
            | "org"
            | "net"
            | "edu"
            | "gov"
            | "mil"
            | "int"
            | "io"
            | "ai"
            | "co"
            | "dev"
            | "xyz"
            | "gg"
            | "tv"
            | "wiki"
            | "icu"
            | "biz"
            | "site"
            | "online"
            | "tech"
            | "cloud"
            | "blog"
            | "news"
            | "vip"
            | "pub"
            | "wang"
            | "xin"
            | "ltd"
            | "cn"
            | "hk"
            | "tw"
            | "mo"
            | "jp"
            | "kr"
            | "sg"
            | "th"
            | "vn"
            | "ph"
            | "au"
            | "nz"
            | "uk"
            | "de"
            | "fr"
            | "es"
            | "pt"
            | "nl"
            | "ch"
            | "se"
            | "dk"
            | "fi"
            | "ie"
            | "cz"
            | "sk"
            | "hu"
            | "ro"
            | "bg"
            | "gr"
            | "tr"
            | "ua"
            | "ru"
            | "kz"
            | "il"
            | "ae"
            | "sa"
            | "za"
            | "eg"
            | "us"
            | "ca"
            | "mx"
            | "br"
            | "ar"
            | "cl"
            | "pe"
            | "eu"
            | "ly"
            | "fm"
            | "im"
            | "la"
            | "ws"
            | "cx"
            | "vc"
            | "nu"
            | "ac"
            | "sc"
            | "ee"
            | "lv"
            | "lt"
            | "si"
            | "hr"
            | "cy"
            | "mt"
            | "li"
            | "lu"
            | "su"
    ) {
        return true;
    }
    tld.starts_with("xn--")
        && tld.len() >= 6
        && tld.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !tld.ends_with('-')
}

fn is_tier2_bare_tld(tld: &str) -> bool {
    matches!(
        tld,
        "rs" | "sh"
            | "so"
            | "md"
            | "py"
            | "pl"
            | "cc"
            | "app"
            | "zip"
            | "mov"
            | "be"
            | "me"
            | "to"
            | "id"
            | "in"
            | "is"
            | "it"
            | "at"
            | "by"
            | "no"
            | "my"
            | "am"
            | "as"
            | "do"
            | "or"
            | "gl"
            | "name"
            | "info"
            | "top"
            | "page"
            | "link"
            | "live"
            | "store"
            | "shop"
            | "work"
            | "space"
            | "pro"
            | "club"
            | "fun"
            | "run"
            | "one"
            | "plus"
            | "life"
            | "art"
            | "world"
            | "today"
            | "zone"
            | "studio"
            | "design"
            | "media"
            | "press"
            | "tools"
            | "chat"
            | "social"
            | "email"
            | "video"
            | "music"
            | "games"
            | "guide"
            | "help"
            | "support"
            | "tips"
            | "show"
            | "watch"
            | "stream"
            | "home"
            | "house"
            | "city"
            | "team"
            | "group"
            | "company"
            | "digital"
            | "network"
            | "systems"
            | "solutions"
            | "services"
            | "agency"
            | "center"
            | "academy"
            | "school"
            | "bio"
            | "eco"
            | "mobi"
            | "asia"
            | "tel"
            | "jobs"
            | "travel"
            | "coop"
            | "aero"
            | "museum"
            | "ren"
    )
}

/// Extract normalized HTTP(S) links from freeform or Markdown text.
///
/// Handles both explicit `http://` / `https://` links and schemeless bare
/// domains such as `example.com/path` (defaulting them to `https://`),
/// `<url>` autolinks, `[label](url)` Markdown links (preserving balanced
/// parentheses inside Wikipedia-style URLs), CJK punctuation boundaries,
/// deduplication, and [`MAX_TEXT_EXTRACTED_LINKS`] capping (recording the full
/// deduplicated count in `total_unique_count`).
#[must_use]
pub fn extract_text_links(text: &str) -> ExtractedTextLinks {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let mut first_span: Option<(usize, usize)> = None;
    let mut valid_match_count: usize = 0;

    let mut cursor = 0;
    while cursor < text.len() {
        if let Some(scheme_len) = explicit_scheme_at(text, cursor) {
            if is_invalid_explicit_scheme_prev(text, cursor) {
                cursor += scheme_len;
                continue;
            }
            let raw_end = scan_url_end(text, cursor + scheme_len);
            let trimmed_end = trim_trailing_url_punctuation(&text[cursor..raw_end]) + cursor;
            let raw_candidate = &text[cursor..trimmed_end];
            let start = cursor;
            cursor = raw_end.max(cursor + scheme_len);

            let scheme_normalized = normalize_scheme_prefix(raw_candidate);
            let Ok(clean_url) = normalize_http_url(&scheme_normalized) else {
                continue;
            };

            valid_match_count += 1;
            if first_span.is_none() {
                first_span = Some((start, trimmed_end));
            }
            if seen.insert(clean_url.clone()) && urls.len() < MAX_TEXT_EXTRACTED_LINKS {
                urls.push(clean_url);
            }
            continue;
        }

        let Some(ch) = text[cursor..].chars().next() else {
            break;
        };
        if ch.is_ascii_alphanumeric() && !is_invalid_bare_domain_prev(text, cursor) {
            if let Some(candidate) = scan_bare_domain_candidate(text, cursor) {
                let raw_end = candidate.raw_end;
                let trimmed_end = trim_trailing_url_punctuation(&text[cursor..raw_end]) + cursor;
                let raw_candidate = &text[cursor..trimmed_end];
                if let Some(clean_url) = validate_bare_domain_candidate(
                    raw_candidate,
                    candidate.has_explicit_port,
                    candidate.has_explicit_suffix,
                ) {
                    valid_match_count += 1;
                    if first_span.is_none() {
                        first_span = Some((cursor, trimmed_end));
                    }
                    if seen.insert(clean_url.clone()) && urls.len() < MAX_TEXT_EXTRACTED_LINKS {
                        urls.push(clean_url);
                    }
                }
                cursor = raw_end.max(cursor + ch.len_utf8());
                continue;
            }
        }

        cursor += ch.len_utf8();
    }

    let only_single_link = match (valid_match_count, first_span) {
        (1, Some((start, end))) => is_single_link_only(text, start, end),
        _ => false,
    };

    ExtractedTextLinks {
        urls,
        only_single_link,
        total_unique_count: seen.len(),
    }
}

/// Validate and normalize an HTTP(S) URL for desktop entry points, allowing
/// schemeless domains such as `example.com/path` by defaulting to `https://`.
///
/// Direct `http://` / `https://` inputs are forwarded directly to
/// [`normalize_http_url`] after lowercasing the scheme prefix. Schemeless
/// inputs must pass strict single-link extraction without `<...>` wrappers or
/// surrounding non-URL prose; otherwise [`ErrorCode::InvalidUrl`] is returned.
pub fn normalize_loose_http_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IwError::invalid_url("url", "url must not be empty"));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || (ch as u32) < 0x20)
    {
        return Err(IwError::invalid_url(
            "url",
            "url must not contain whitespace or control characters",
        ));
    }
    if explicit_scheme_at(trimmed, 0).is_some() {
        let normalized = normalize_scheme_prefix(trimmed);
        return normalize_http_url(&normalized);
    }
    if trimmed.starts_with('<') || trimmed.ends_with('>') {
        return Err(IwError::invalid_url("url", "url must use http or https"));
    }
    let extracted = extract_text_links(trimmed);
    if extracted.only_single_link && extracted.urls.len() == 1 {
        return Ok(extracted.urls.into_iter().next().unwrap_or_default());
    }
    Err(IwError::invalid_url("url", "url must use http or https"))
}

fn explicit_scheme_at(text: &str, pos: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let rest = bytes.get(pos..)?;
    if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://") {
        Some(8)
    } else if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://") {
        Some(7)
    } else {
        None
    }
}

fn is_invalid_explicit_scheme_prev(text: &str, start: usize) -> bool {
    let Some(prev) = text[..start].chars().next_back() else {
        return false;
    };
    if prev.is_ascii_alphanumeric() || prev == '_' {
        return true;
    }
    if prev == ':' {
        let before_colon = text[..start - prev.len_utf8()].chars().next_back();
        return before_colon.is_some_and(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.' | '_' | ':')
        });
    }
    false
}

fn is_invalid_bare_domain_prev(text: &str, start: usize) -> bool {
    let Some(prev) = text[..start].chars().next_back() else {
        return false;
    };
    if prev.is_ascii_alphanumeric()
        || matches!(
            prev,
            '_' | '-' | '.' | '/' | '\\' | '@' | '#' | '$' | '%' | '&' | '=' | '+' | '~'
        )
    {
        return true;
    }
    if prev == ':' {
        let before_colon = text[..start - prev.len_utf8()].chars().next_back();
        return before_colon.is_some_and(|ch| ch.is_ascii() && !ch.is_ascii_whitespace());
    }
    false
}

struct BareDomainCandidate {
    raw_end: usize,
    has_explicit_port: bool,
    has_explicit_suffix: bool,
}

fn scan_bare_domain_candidate(text: &str, start: usize) -> Option<BareDomainCandidate> {
    let bytes = text.as_bytes();
    let mut authority_host_end = start;
    let mut saw_dot = false;
    while authority_host_end < bytes.len() {
        let b = bytes[authority_host_end];
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-') {
            if b == b'.' {
                saw_dot = true;
            }
            authority_host_end += 1;
        } else {
            break;
        }
    }
    if !saw_dot {
        return None;
    }

    let mut has_explicit_port = false;
    let mut authority_end = authority_host_end;
    if bytes.get(authority_host_end) == Some(&b':')
        && bytes
            .get(authority_host_end + 1)
            .is_some_and(u8::is_ascii_digit)
    {
        let mut port_end = authority_host_end + 1;
        while port_end < bytes.len() && bytes[port_end].is_ascii_digit() {
            port_end += 1;
        }
        has_explicit_port = true;
        authority_end = port_end;
    }

    if matches!(bytes.get(authority_end).copied(), Some(b'/' | b'?' | b'#')) {
        let raw_end = scan_url_end(text, authority_end);
        return Some(BareDomainCandidate {
            raw_end,
            has_explicit_port,
            has_explicit_suffix: true,
        });
    }

    if !is_valid_bare_domain_right_boundary(text, authority_end) {
        return None;
    }

    Some(BareDomainCandidate {
        raw_end: authority_end,
        has_explicit_port,
        has_explicit_suffix: false,
    })
}

fn is_valid_bare_domain_right_boundary(text: &str, pos: usize) -> bool {
    let Some(ch) = text[pos..].chars().next() else {
        return true;
    };
    if !ch.is_ascii() || ch.is_whitespace() || is_url_stop_char(ch) {
        return true;
    }
    if matches!(ch, ',' | ';' | '!' | '?' | ')' | ']') {
        return true;
    }
    if matches!(ch, ':' | '.') {
        return match text[pos + ch.len_utf8()..].chars().next() {
            None => true,
            Some(next) => !next.is_ascii() || next.is_whitespace(),
        };
    }
    false
}

fn validate_bare_domain_candidate(
    raw: &str,
    has_explicit_port: bool,
    has_explicit_suffix: bool,
) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let authority = raw.split(['/', '?', '#']).next().unwrap_or(raw);
    let host = authority.split(':').next().unwrap_or(authority);
    if host.is_empty() || host.len() > 253 {
        return None;
    }

    let segments: Vec<&str> = host.split('.').collect();
    if segments.len() < 2 {
        return None;
    }
    for segment in &segments {
        if segment.is_empty()
            || segment.len() > 63
            || segment.starts_with('-')
            || segment.ends_with('-')
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
    }

    let tld = segments.last()?.to_ascii_lowercase();
    let host_lower = host.to_ascii_lowercase();
    let allowed = is_tier1_bare_tld(&tld)
        || (is_tier2_bare_tld(&tld)
            && (host_lower.starts_with("www.") || has_explicit_port || has_explicit_suffix));
    if !allowed {
        return None;
    }

    let candidate = format!("https://{raw}");
    normalize_http_url(&candidate).ok()
}

fn scan_url_end(text: &str, after_scheme: usize) -> usize {
    for (rel_idx, ch) in text[after_scheme..].char_indices() {
        if is_url_stop_char(ch) {
            return after_scheme + rel_idx;
        }
    }
    text.len()
}

fn is_url_stop_char(ch: char) -> bool {
    ch.is_whitespace()
        || (ch as u32) < 0x20
        || matches!(
            ch,
            '<' | '>'
                | '"'
                | '\''
                | '`'
                | '{'
                | '}'
                | '|'
                | '^'
                | '\\'
                | '\u{3001}' // 、
                | '\u{3002}' // 。
                | '\u{300B}' // 》
                | '\u{300D}' // 」
                | '\u{300F}' // 』
                | '\u{3011}' // 】
                | '\u{2019}' // ’
                | '\u{201D}' // ”
                | '\u{2026}' // …
                | '\u{FF01}' // ！
                | '\u{FF09}' // ）
                | '\u{FF0C}' // ，
                | '\u{FF1A}' // ：
                | '\u{FF1B}' // ；
                | '\u{FF1F}' // ？
        )
}

fn trim_trailing_url_punctuation(raw: &str) -> usize {
    let mut candidate = raw;
    loop {
        if candidate.ends_with(['.', ',', ';', ':', '!', '?']) {
            candidate = &candidate[..candidate.len() - 1];
            continue;
        }
        if candidate.ends_with(')')
            && candidate.bytes().filter(|&b| b == b')').count()
                > candidate.bytes().filter(|&b| b == b'(').count()
        {
            candidate = &candidate[..candidate.len() - 1];
            continue;
        }
        if candidate.ends_with(']')
            && candidate.bytes().filter(|&b| b == b']').count()
                > candidate.bytes().filter(|&b| b == b'[').count()
        {
            candidate = &candidate[..candidate.len() - 1];
            continue;
        }
        break;
    }
    candidate.len()
}

fn normalize_scheme_prefix(raw: &str) -> String {
    if raw.len() >= 8 && raw.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        format!("https://{}", &raw[8..])
    } else if raw.len() >= 7 && raw.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        format!("http://{}", &raw[7..])
    } else {
        raw.to_owned()
    }
}

fn is_single_link_only(text: &str, start: usize, end: usize) -> bool {
    let prefix = text[..start].trim();
    let suffix = text[end..].trim();
    (prefix.is_empty() && suffix.is_empty()) || (prefix == "<" && suffix == ">")
}

/// Lexically resolve `raw_ref` against `base_url` as an HTTP(S) URL.
///
/// Supports absolute URLs, protocol-relative (`//host/path`), root-relative
/// (`/path`), query-only (`?k=v`), and relative dot-segment paths (`./`, `../`).
/// Strips `#fragment` and validates the final URL through
/// [`normalize_http_url`], rejecting non-HTTP schemes, whitespace, control
/// characters, and embedded credentials.
#[must_use]
pub fn resolve_http_url(base_url: &str, raw_ref: &str) -> Option<String> {
    let base = normalize_http_url(base_url).ok()?;
    let trimmed = raw_ref.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Same-document fragment references (`#top`) carry no distinct resource URL.
    let without_fragment = trimmed.split('#').next().unwrap_or(trimmed).trim();
    if without_fragment.is_empty() {
        return None;
    }

    // Explicit scheme prefix: accept only http/https and reject javascript:, data:, etc.
    if let Some(scheme) = leading_scheme(without_fragment) {
        if scheme == "http" || scheme == "https" {
            return normalize_http_url(without_fragment).ok();
        }
        return None;
    }

    let (base_scheme, base_rest) = base.split_once("://")?;
    let base_without_fragment = base_rest.split('#').next().unwrap_or(base_rest);
    let authority_end = base_without_fragment
        .find(['/', '?'])
        .unwrap_or(base_without_fragment.len());
    let authority = &base_without_fragment[..authority_end];
    let after_authority = &base_without_fragment[authority_end..];
    let base_path = after_authority.split('?').next().unwrap_or(after_authority);

    if without_fragment.starts_with("//") {
        let candidate = format!("{base_scheme}:{without_fragment}");
        return normalize_http_url(&candidate).ok();
    }

    if without_fragment.starts_with('/') {
        let candidate = format!("{base_scheme}://{authority}{without_fragment}");
        return normalize_http_url(&candidate).ok();
    }

    if without_fragment.starts_with('?') {
        let path = if base_path.is_empty() { "/" } else { base_path };
        let candidate = format!("{base_scheme}://{authority}{path}{without_fragment}");
        return normalize_http_url(&candidate).ok();
    }

    let (rel_path, rel_query) = match without_fragment.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (without_fragment, None),
    };
    let base_dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    let merged = format!("{base_dir}{rel_path}");
    let normalized_path = remove_dot_segments(&merged);
    let candidate = match rel_query {
        Some(query) => format!("{base_scheme}://{authority}{normalized_path}?{query}"),
        None => format!("{base_scheme}://{authority}{normalized_path}"),
    };
    normalize_http_url(&candidate).ok()
}

fn leading_scheme(value: &str) -> Option<String> {
    let colon = value.find(':')?;
    if colon == 0 {
        return None;
    }
    let prefix = &value[..colon];
    let mut chars = prefix.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if prefix
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
    {
        Some(prefix.to_ascii_lowercase())
    } else {
        None
    }
}

fn remove_dot_segments(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    let mut trailing_slash = path.ends_with('/');
    for segment in path.split('/') {
        match segment {
            "" | "." => {
                trailing_slash = true;
            }
            ".." => {
                stack.pop();
                trailing_slash = true;
            }
            other => {
                stack.push(other);
                trailing_slash = false;
            }
        }
    }
    if stack.is_empty() {
        return "/".to_owned();
    }
    if trailing_slash {
        format!("/{}/", stack.join("/"))
    } else {
        format!("/{}", stack.join("/"))
    }
}

/// Extract readable Markdown, title, description and image URLs from fetched HTML bytes.
///
/// Never opens network connections or executes embedded scripts.
pub fn extract_webpage(html_bytes: &[u8], page_url: &str) -> Result<ExtractedWebpage> {
    let (decoded, encoding, replaced) = decode_html(html_bytes);
    let document = Html::parse_document(&decoded);

    let effective_base =
        extract_base_href(&document, page_url).unwrap_or_else(|| page_url.to_owned());

    let og_title = meta_content(&document, "property", "og:title")
        .or_else(|| meta_content(&document, "name", "og:title"))
        .or_else(|| meta_content(&document, "name", "twitter:title"));
    let html_title = first_selector_text(&document, "title");

    let description = meta_content(&document, "name", "description")
        .or_else(|| meta_content(&document, "property", "og:description"))
        .or_else(|| meta_content(&document, "name", "og:description"))
        .or_else(|| meta_content(&document, "property", "twitter:description"))
        .or_else(|| meta_content(&document, "name", "twitter:description"))
        .map(|text| truncate_chars(&text, MAX_DESCRIPTION_CHARS));

    let (main_root, skip_chrome) = choose_main_container(&document);
    let h1_title = find_first_h1(&document, main_root);

    let title = og_title
        .or(html_title)
        .or(h1_title)
        .map(|text| truncate_chars(&text, limits::MAX_TITLE_LENGTH))
        .filter(|text| !text.is_empty());

    let mut markdown = render_markdown(main_root, &effective_base, skip_chrome);
    if markdown.is_empty() && skip_chrome {
        if let Some(body) = select_first(&document, "body") {
            let full_body = render_markdown(body, &effective_base, false);
            if !full_body.is_empty() {
                markdown = full_body;
            }
        }
    }

    let images = collect_images(&document, main_root, &effective_base, skip_chrome);

    let mut warnings = Vec::new();
    if replaced {
        warnings.push("invalid bytes replaced while decoding HTML".to_owned());
    } else if encoding != "utf-8" {
        warnings.push(format!("decoded HTML as {encoding}"));
    }

    if markdown.is_empty() {
        if let Some(desc) = description.as_deref() {
            markdown = desc.to_owned();
            warnings.push("webpage body was empty; used meta description".to_owned());
        } else if let Some(t) = title.as_deref() {
            markdown = t.to_owned();
            warnings.push("webpage body was empty; used page title".to_owned());
        } else {
            return Err(IwError::new(
                ErrorCode::HtmlNoText,
                "webpage contains no readable text",
            ));
        }
    }

    let (markdown, warnings) = clamp_text(&markdown, warnings);

    Ok(ExtractedWebpage {
        title,
        description,
        markdown,
        encoding,
        warnings,
        images,
    })
}

fn select_first<'a>(document: &'a Html, css: &str) -> Option<ElementRef<'a>> {
    let selector = Selector::parse(css).ok()?;
    document.select(&selector).next()
}

fn extract_base_href(document: &Html, page_url: &str) -> Option<String> {
    let base = select_first(document, "base[href]")?;
    let href = base.value().attr("href")?;
    resolve_http_url(page_url, href)
}

fn meta_content(document: &Html, attr_name: &str, attr_value: &str) -> Option<String> {
    let selector = Selector::parse("meta").ok()?;
    for element in document.select(&selector) {
        let Some(found) = element.value().attr(attr_name) else {
            continue;
        };
        if !found.trim().eq_ignore_ascii_case(attr_value) {
            continue;
        }
        if let Some(content) = element.value().attr("content") {
            let cleaned = normalize_spaces(content);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn first_selector_text(document: &Html, css: &str) -> Option<String> {
    let element = select_first(document, css)?;
    let joined = element.text().collect::<Vec<_>>().join(" ");
    let cleaned = normalize_spaces(&joined);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn find_first_h1(document: &Html, main_root: ElementRef<'_>) -> Option<String> {
    let selector = Selector::parse("h1").ok()?;
    if let Some(h1) = main_root.select(&selector).next() {
        let cleaned = normalize_spaces(&h1.text().collect::<Vec<_>>().join(" "));
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    first_selector_text(document, "h1")
}

/// Choose the primary content element:
/// 1) Longest `<article>`, `<main>`, or `[role="main"]` with >= 120 chars;
/// 2) Otherwise `<body>` with `nav/header/footer/aside` skipped, falling back
///    to full `<body>` if stripped output is < 60 chars;
/// 3) Finally root element for bodyless fragments.
fn choose_main_container(document: &Html) -> (ElementRef<'_>, bool) {
    if let Ok(selector) = Selector::parse("article, main, [role=\"main\"]") {
        let mut best: Option<(usize, ElementRef<'_>)> = None;
        for candidate in document.select(&selector) {
            let text_len = visible_text_chars(candidate, false);
            if text_len >= MIN_ARTICLE_CHARS
                && best
                    .as_ref()
                    .is_none_or(|(best_len, _)| text_len > *best_len)
            {
                best = Some((text_len, candidate));
            }
        }
        if let Some((_, chosen)) = best {
            return (chosen, false);
        }
    }

    if let Some(body) = select_first(document, "body") {
        let stripped_len = visible_text_chars(body, true);
        if stripped_len >= MIN_BODY_STRIPPED_CHARS {
            return (body, true);
        }
        return (body, false);
    }

    (document.root_element(), false)
}

fn should_skip_tag(tag: &str, skip_chrome: bool) -> bool {
    ALWAYS_SKIP_TAGS.contains(&tag) || (skip_chrome && CHROME_SKIP_TAGS.contains(&tag))
}

fn visible_text_chars(root: ElementRef<'_>, skip_chrome: bool) -> usize {
    let mut count = 0usize;
    let mut stack: Vec<_> = root.children().rev().collect();
    while let Some(node) = stack.pop() {
        match node.value() {
            Node::Element(el) => {
                if should_skip_tag(el.name(), skip_chrome) {
                    continue;
                }
                stack.extend(node.children().rev());
            }
            Node::Text(text) => {
                count += text.text.split_whitespace().map(str::len).sum::<usize>();
            }
            _ => {
                stack.extend(node.children().rev());
            }
        }
    }
    count
}

fn render_markdown(root: ElementRef<'_>, base_url: &str, skip_chrome: bool) -> String {
    let mut out = String::new();
    render_children_blocks(root, base_url, skip_chrome, 0, &mut out);
    collapse_blank_lines(&out)
}

fn render_children_blocks(
    parent: ElementRef<'_>,
    base_url: &str,
    skip_chrome: bool,
    list_depth: usize,
    out: &mut String,
) {
    let mut inline_buf = String::new();
    for child in parent.children() {
        match child.value() {
            Node::Text(text) => {
                append_inline_text(&mut inline_buf, &text.text);
            }
            Node::Element(el) => {
                let tag = el.name();
                if should_skip_tag(tag, skip_chrome) {
                    continue;
                }
                let Some(el_ref) = ElementRef::wrap(child) else {
                    continue;
                };
                if tag == "br" {
                    flush_inline_paragraph(&mut inline_buf, out);
                    continue;
                }
                if is_inline_element(tag) {
                    render_inline_element(el_ref, base_url, skip_chrome, &mut inline_buf);
                    continue;
                }
                flush_inline_paragraph(&mut inline_buf, out);
                render_block_element(el_ref, base_url, skip_chrome, list_depth, out);
            }
            _ => {}
        }
    }
    flush_inline_paragraph(&mut inline_buf, out);
}

fn is_inline_element(tag: &str) -> bool {
    matches!(
        tag,
        "a" | "abbr"
            | "b"
            | "bdi"
            | "bdo"
            | "cite"
            | "code"
            | "del"
            | "dfn"
            | "em"
            | "i"
            | "img"
            | "ins"
            | "kbd"
            | "label"
            | "mark"
            | "q"
            | "s"
            | "samp"
            | "small"
            | "span"
            | "strong"
            | "sub"
            | "sup"
            | "time"
            | "u"
            | "var"
    )
}

fn render_block_element(
    el: ElementRef<'_>,
    base_url: &str,
    skip_chrome: bool,
    list_depth: usize,
    out: &mut String,
) {
    let tag = el.value().name();
    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = match tag {
                "h1" => 1,
                "h2" => 2,
                "h3" => 3,
                _ => 4,
            };
            let text = collect_inline_text(el, base_url, skip_chrome);
            if !text.is_empty() {
                ensure_blank_line(out);
                out.push_str(&"#".repeat(level));
                out.push(' ');
                out.push_str(&text);
                out.push_str("\n\n");
            }
        }
        "hr" => {
            ensure_blank_line(out);
            out.push_str("---\n\n");
        }
        "pre" => {
            let raw = collect_pre_text(el, skip_chrome);
            let trimmed = raw.trim_matches(['\r', '\n']);
            if !trimmed.trim().is_empty() {
                let lang = el
                    .select(&Selector::parse("code").expect("static selector"))
                    .next()
                    .and_then(|code| code.value().attr("class"))
                    .and_then(extract_code_lang)
                    .unwrap_or_default();
                ensure_blank_line(out);
                out.push_str("```");
                out.push_str(&lang);
                out.push('\n');
                out.push_str(trimmed);
                out.push_str("\n```\n\n");
            }
        }
        "blockquote" => {
            let mut inner = String::new();
            render_children_blocks(el, base_url, skip_chrome, list_depth, &mut inner);
            let cleaned = collapse_blank_lines(&inner);
            if !cleaned.is_empty() {
                ensure_blank_line(out);
                for line in cleaned.lines() {
                    if line.trim().is_empty() {
                        out.push_str(">\n");
                    } else {
                        out.push_str("> ");
                        out.push_str(line);
                        out.push('\n');
                    }
                }
                out.push('\n');
            }
        }
        "ul" | "ol" => {
            let ordered = tag == "ol";
            let mut index = 1usize;
            if list_depth == 0 {
                ensure_blank_line(out);
            }
            for child in el.children() {
                let Some(li) = ElementRef::wrap(child) else {
                    continue;
                };
                if li.value().name() != "li" {
                    continue;
                }
                let marker = if ordered {
                    let prefix = format!("{index}. ");
                    index += 1;
                    prefix
                } else {
                    "- ".to_owned()
                };
                let indent = "  ".repeat(list_depth);
                let mut item_text = String::new();
                let mut nested_lists = Vec::new();
                for li_child in li.children() {
                    if let Some(sub) = ElementRef::wrap(li_child) {
                        if matches!(sub.value().name(), "ul" | "ol") {
                            nested_lists.push(sub);
                            continue;
                        }
                    }
                    match li_child.value() {
                        Node::Text(text) => append_inline_text(&mut item_text, &text.text),
                        Node::Element(sub_el) if !should_skip_tag(sub_el.name(), skip_chrome) => {
                            if let Some(sub_ref) = ElementRef::wrap(li_child) {
                                render_inline_element(
                                    sub_ref,
                                    base_url,
                                    skip_chrome,
                                    &mut item_text,
                                );
                            }
                        }
                        _ => {}
                    }
                }
                let cleaned = normalize_spaces(&item_text);
                if !cleaned.is_empty() {
                    out.push_str(&indent);
                    out.push_str(&marker);
                    out.push_str(&cleaned);
                    out.push('\n');
                }
                for nested in nested_lists {
                    render_block_element(nested, base_url, skip_chrome, list_depth + 1, out);
                }
            }
            if list_depth == 0 {
                out.push('\n');
            }
        }
        "p" | "dt" | "dd" => {
            let text = collect_inline_text(el, base_url, skip_chrome);
            if !text.is_empty() {
                ensure_blank_line(out);
                out.push_str(&text);
                out.push_str("\n\n");
            }
        }
        "tr" => {
            let mut cells = Vec::new();
            for cell in el.children() {
                let Some(cell_ref) = ElementRef::wrap(cell) else {
                    continue;
                };
                if matches!(cell_ref.value().name(), "th" | "td") {
                    let cell_text = collect_inline_text(cell_ref, base_url, skip_chrome);
                    if !cell_text.is_empty() {
                        cells.push(cell_text);
                    }
                }
            }
            if !cells.is_empty() {
                out.push_str(&cells.join(" | "));
                out.push('\n');
            }
        }
        _ if BLOCK_DIV_TAGS.contains(&tag) => {
            render_children_blocks(el, base_url, skip_chrome, list_depth, out);
        }
        _ => {
            render_children_blocks(el, base_url, skip_chrome, list_depth, out);
        }
    }
}

fn render_inline_element(el: ElementRef<'_>, base_url: &str, skip_chrome: bool, out: &mut String) {
    let tag = el.value().name();
    if should_skip_tag(tag, skip_chrome) {
        return;
    }
    match tag {
        "a" => {
            let mut label_buf = String::new();
            for child in el.children() {
                match child.value() {
                    Node::Text(text) => append_inline_text(&mut label_buf, &text.text),
                    Node::Element(sub_el) if !should_skip_tag(sub_el.name(), skip_chrome) => {
                        if let Some(sub_ref) = ElementRef::wrap(child) {
                            render_inline_plain(sub_ref, skip_chrome, &mut label_buf);
                        }
                    }
                    _ => {}
                }
            }
            let label = normalize_spaces(&label_buf).replace(['[', ']'], "");
            if label.is_empty() {
                return;
            }
            if let Some(resolved) = el
                .value()
                .attr("href")
                .and_then(|href| resolve_http_url(base_url, href))
            {
                let safe_href = resolved.replace(')', "%29");
                if !safe_href.chars().any(char::is_whitespace) {
                    push_space_if_needed(out);
                    out.push('[');
                    out.push_str(&label);
                    out.push_str("](");
                    out.push_str(&safe_href);
                    out.push(')');
                    return;
                }
            }
            append_inline_text(out, &label);
        }
        "code" => {
            let code_text = normalize_spaces(&el.text().collect::<Vec<_>>().join(" "));
            if !code_text.is_empty() && !code_text.contains('`') {
                push_space_if_needed(out);
                out.push('`');
                out.push_str(&code_text);
                out.push('`');
            } else if !code_text.is_empty() {
                append_inline_text(out, &code_text);
            }
        }
        "img" => {
            if let Some(alt) = el.value().attr("alt").map(normalize_spaces) {
                if !alt.is_empty() && !is_tiny_html_image(el) {
                    append_inline_text(out, &format!("[图片：{alt}]"));
                }
            }
        }
        "br" => {
            append_inline_text(out, " ");
        }
        _ => {
            for child in el.children() {
                match child.value() {
                    Node::Text(text) => append_inline_text(out, &text.text),
                    Node::Element(_) => {
                        if let Some(sub_ref) = ElementRef::wrap(child) {
                            render_inline_element(sub_ref, base_url, skip_chrome, out);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn render_inline_plain(el: ElementRef<'_>, skip_chrome: bool, out: &mut String) {
    if should_skip_tag(el.value().name(), skip_chrome) {
        return;
    }
    for child in el.children() {
        match child.value() {
            Node::Text(text) => append_inline_text(out, &text.text),
            Node::Element(_) => {
                if let Some(sub_ref) = ElementRef::wrap(child) {
                    render_inline_plain(sub_ref, skip_chrome, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_inline_text(el: ElementRef<'_>, base_url: &str, skip_chrome: bool) -> String {
    let mut buf = String::new();
    for child in el.children() {
        match child.value() {
            Node::Text(text) => append_inline_text(&mut buf, &text.text),
            Node::Element(sub_el) if !should_skip_tag(sub_el.name(), skip_chrome) => {
                if let Some(sub_ref) = ElementRef::wrap(child) {
                    render_inline_element(sub_ref, base_url, skip_chrome, &mut buf);
                }
            }
            _ => {}
        }
    }
    normalize_spaces(&buf)
}

fn collect_pre_text(el: ElementRef<'_>, skip_chrome: bool) -> String {
    let mut out = String::new();
    let mut stack: Vec<_> = el.children().rev().collect();
    while let Some(node) = stack.pop() {
        match node.value() {
            Node::Element(sub) => {
                if should_skip_tag(sub.name(), skip_chrome) {
                    continue;
                }
                if sub.name() == "br" {
                    out.push('\n');
                    continue;
                }
                stack.extend(node.children().rev());
            }
            Node::Text(text) => {
                out.push_str(&text.text);
            }
            _ => {
                stack.extend(node.children().rev());
            }
        }
    }
    out
}

fn extract_code_lang(class_attr: &str) -> Option<String> {
    for token in class_attr.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if let Some(lang) = lower
            .strip_prefix("language-")
            .or_else(|| lower.strip_prefix("lang-"))
        {
            let cleaned: String = lang
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '+'))
                .collect();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn append_inline_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
}

fn push_space_if_needed(out: &mut String) {
    if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
        out.push(' ');
    }
}

fn flush_inline_paragraph(inline_buf: &mut String, out: &mut String) {
    let cleaned = normalize_spaces(inline_buf);
    inline_buf.clear();
    if !cleaned.is_empty() {
        ensure_blank_line(out);
        out.push_str(&cleaned);
        out.push_str("\n\n");
    }
}

fn ensure_blank_line(out: &mut String) {
    if out.is_empty() {
        return;
    }
    if out.ends_with("\n\n") {
        return;
    }
    if out.ends_with('\n') {
        out.push('\n');
    } else {
        out.push_str("\n\n");
    }
}

fn collapse_blank_lines(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut empty_run = 0usize;
    for line in raw.replace("\r\n", "\n").lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            empty_run += 1;
            if empty_run == 1 && !lines.is_empty() {
                lines.push(String::new());
            }
        } else {
            empty_run = 0;
            lines.push(trimmed.to_owned());
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

fn collect_images(
    document: &Html,
    main_root: ElementRef<'_>,
    base_url: &str,
    skip_chrome: bool,
) -> Vec<ExtractedWebpageImage> {
    let mut images: Vec<ExtractedWebpageImage> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for (attr_name, attr_value) in [
        ("property", "og:image"),
        ("property", "og:image:secure_url"),
        ("name", "twitter:image"),
        ("property", "twitter:image"),
    ] {
        if let Some(raw_url) = meta_content(document, attr_name, attr_value) {
            if let Some(url) = resolve_http_url(base_url, &raw_url) {
                if !is_skipped_image_url(&url) && seen.insert(url.clone()) {
                    images.push(ExtractedWebpageImage {
                        filename: derive_image_filename(&url, images.len() + 1),
                        alt: String::new(),
                        url,
                        is_cover_hint: true,
                    });
                }
            }
        }
    }

    walk_images_in_element(main_root, base_url, skip_chrome, &mut seen, &mut images);
    images
}

fn walk_images_in_element(
    root: ElementRef<'_>,
    base_url: &str,
    skip_chrome: bool,
    seen: &mut HashSet<String>,
    images: &mut Vec<ExtractedWebpageImage>,
) {
    let mut stack: Vec<_> = root.children().rev().collect();
    while let Some(node) = stack.pop() {
        if images.len() >= MAX_WEBPAGE_IMAGE_CANDIDATES {
            break;
        }
        if let Node::Element(el) = node.value() {
            if should_skip_tag(el.name(), skip_chrome) {
                continue;
            }
            if el.name() == "img" {
                if let Some(img_ref) = ElementRef::wrap(node) {
                    if !is_tiny_html_image(img_ref) {
                        if let Some(url) = extract_img_url(img_ref, base_url) {
                            if !is_skipped_image_url(&url) {
                                let alt = extract_img_alt(img_ref);
                                if let Some(existing) =
                                    images.iter_mut().find(|item| item.url == url)
                                {
                                    if existing.alt.is_empty() && !alt.is_empty() {
                                        existing.alt = alt;
                                    }
                                } else if seen.insert(url.clone()) {
                                    images.push(ExtractedWebpageImage {
                                        filename: derive_image_filename(&url, images.len() + 1),
                                        alt,
                                        url,
                                        is_cover_hint: false,
                                    });
                                }
                            }
                        }
                    }
                }
                continue;
            }
            stack.extend(node.children().rev());
        }
    }
}

fn is_tiny_html_image(el: ElementRef<'_>) -> bool {
    for attr in ["width", "height"] {
        if let Some(raw) = el.value().attr(attr) {
            let digits = raw
                .trim()
                .strip_suffix("px")
                .unwrap_or_else(|| raw.trim())
                .trim();
            if let Ok(value) = digits.parse::<u32>() {
                if value <= MIN_HTML_IMAGE_DIMENSION {
                    return true;
                }
            }
        }
    }
    false
}

fn extract_img_url(el: ElementRef<'_>, base_url: &str) -> Option<String> {
    let val = el.value();
    for attr in [
        "src",
        "data-src",
        "data-original",
        "data-lazy-src",
        "data-actualsrc",
    ] {
        if let Some(raw) = val.attr(attr) {
            if let Some(url) = resolve_http_url(base_url, raw) {
                return Some(url);
            }
        }
    }
    for attr in ["srcset", "data-srcset"] {
        if let Some(srcset) = val.attr(attr) {
            for candidate in srcset.split(',') {
                if let Some(first_token) = candidate.split_whitespace().next() {
                    if let Some(url) = resolve_http_url(base_url, first_token) {
                        return Some(url);
                    }
                }
            }
        }
    }
    None
}

fn extract_img_alt(el: ElementRef<'_>) -> String {
    if let Some(alt) = el.value().attr("alt").map(normalize_spaces) {
        if !alt.is_empty() {
            return truncate_chars(&alt, MAX_ALT_CHARS);
        }
    }
    for ancestor in el.ancestors() {
        let Some(anc_el) = ElementRef::wrap(ancestor) else {
            continue;
        };
        if anc_el.value().name() == "figure" {
            if let Ok(selector) = Selector::parse("figcaption") {
                if let Some(caption) = anc_el.select(&selector).next() {
                    let text = normalize_spaces(&caption.text().collect::<Vec<_>>().join(" "));
                    if !text.is_empty() {
                        return truncate_chars(&text, MAX_ALT_CHARS);
                    }
                }
            }
            break;
        }
    }
    String::new()
}

fn is_skipped_image_url(url: &str) -> bool {
    let path = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    NON_RASTER_IMAGE_EXTENSIONS
        .iter()
        .any(|ext| path.ends_with(ext))
}

fn derive_image_filename(url: &str, index: usize) -> String {
    let path = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let segment = path.rsplit('/').find(|part| !part.is_empty()).unwrap_or("");
    let sanitized: String = segment
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
        .take(80)
        .collect();
    if sanitized.is_empty() || sanitized.starts_with('.') {
        format!("image-{index}.img")
    } else {
        sanitized
    }
}

fn normalize_spaces(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_http_url_handles_relative_protocol_and_rejects_unsafe_schemes() {
        let base = "https://docs.example.com:8443/guide/v1/intro.html?lang=zh#top";
        assert_eq!(
            resolve_http_url(base, "https://cdn.example.com/a.png#frag").as_deref(),
            Some("https://cdn.example.com/a.png")
        );
        assert_eq!(
            resolve_http_url(base, "//static.example.com/b.jpg").as_deref(),
            Some("https://static.example.com/b.jpg")
        );
        assert_eq!(
            resolve_http_url(base, "/assets/hero.webp").as_deref(),
            Some("https://docs.example.com:8443/assets/hero.webp")
        );
        assert_eq!(
            resolve_http_url(base, "../images/arch.png?w=800").as_deref(),
            Some("https://docs.example.com:8443/guide/images/arch.png?w=800")
        );
        assert_eq!(
            resolve_http_url(base, "./sub/page.html").as_deref(),
            Some("https://docs.example.com:8443/guide/v1/sub/page.html")
        );
        assert_eq!(
            resolve_http_url(base, "?page=2").as_deref(),
            Some("https://docs.example.com:8443/guide/v1/intro.html?page=2")
        );

        assert_eq!(resolve_http_url(base, "#section"), None);
        assert_eq!(resolve_http_url(base, "javascript:alert(1)"), None);
        assert_eq!(resolve_http_url(base, "data:image/png;base64,AAAA"), None);
        assert_eq!(resolve_http_url(base, "file:///etc/passwd"), None);
        assert_eq!(
            resolve_http_url(base, "https://user:pass@evil.example/img.png"),
            None
        );
    }

    #[test]
    fn extract_webpage_selects_article_formats_markdown_and_collects_images() {
        let long_body = "本地知识库正在从纯文件扩展到网页快照与语义检索。".repeat(6);
        let html = format!(
            r#"<!doctype html>
<html>
<head>
  <base href="https://example.com/posts/2026/launch.html">
  <title>Site Wrapper Title</title>
  <meta property="og:title" content="信息流网页抓取架构">
  <meta name="description" content="介绍离线网页提取与本地图片归档。">
  <meta property="og:image" content="/covers/hero.png">
</head>
<body>
  <nav><a href="/home">首页导航</a><img src="/nav-logo.png"></nav>
  <article>
    <h1>内部主标题</h1>
    <p>{long_body}</p>
    <h2>核心模块</h2>
    <ul>
      <li>HTML 转 Markdown</li>
      <li>参考 <a href="../spec.html">规范文档</a> 与 <a href="javascript:void(0)">忽略脚本</a></li>
    </ul>
    <blockquote>保持数据本机可控</blockquote>
    <pre><code class="language-rust">fn hello() {{}}</code></pre>
    <figure>
      <img src="/covers/hero.png">
      <img data-src="../media/diagram.jpg" alt="">
      <figcaption>系统数据流图</figcaption>
    </figure>
    <img src="/pixel.gif" width="1" height="1" alt="tracker">
    <img src="/icon.svg" alt="vector">
    <img src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==" data-src="/covers/real-lazy.webp" alt="延迟加载图">
  </article>
  <footer><p>版权所有</p><img src="/footer-ad.png"></footer>
  <script>console.log("xss")</script>
</body>
</html>"#
        );

        let extracted =
            extract_webpage(html.as_bytes(), "https://example.com/original").expect("extract ok");

        assert_eq!(extracted.title.as_deref(), Some("信息流网页抓取架构"));
        assert_eq!(
            extracted.description.as_deref(),
            Some("介绍离线网页提取与本地图片归档。")
        );
        assert!(!extracted.markdown.contains("首页导航"));
        assert!(!extracted.markdown.contains("版权所有"));
        assert!(!extracted.markdown.contains("console.log"));
        assert!(extracted.markdown.contains("# 内部主标题"));
        assert!(extracted.markdown.contains("## 核心模块"));
        assert!(extracted.markdown.contains("- HTML 转 Markdown"));
        assert!(extracted
            .markdown
            .contains("[规范文档](https://example.com/posts/spec.html)"));
        assert!(extracted.markdown.contains("忽略脚本"));
        assert!(!extracted.markdown.contains("javascript:"));
        assert!(extracted.markdown.contains("> 保持数据本机可控"));
        assert!(extracted.markdown.contains("```rust\nfn hello() {}\n```"));

        let urls: Vec<&str> = extracted
            .images
            .iter()
            .map(|img| img.url.as_str())
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/covers/hero.png",
                "https://example.com/posts/media/diagram.jpg",
                "https://example.com/covers/real-lazy.webp",
            ]
        );
        assert!(extracted.images[0].is_cover_hint);
        assert!(!extracted.images[1].is_cover_hint);
        assert_eq!(extracted.images[1].alt, "系统数据流图");
        assert_eq!(extracted.images[2].alt, "延迟加载图");
    }

    #[test]
    fn extract_webpage_handles_gb18030_empty_fallback_and_html_no_text() {
        let mut gb = b"<meta charset=\"gb18030\"><title>".to_vec();
        gb.extend_from_slice(&[0xd6, 0xd0, 0xce, 0xc4]); // 中文
        gb.extend_from_slice(b"</title><body><p>");
        gb.extend_from_slice(&[0xd6, 0xd0, 0xce, 0xc4, 0xd5, 0xfd, 0xce, 0xc4]); // 中文正文
        gb.extend_from_slice(b"</p></body>");
        let extracted = extract_webpage(&gb, "https://example.com/gb").expect("decode gb18030");
        assert_eq!(extracted.encoding, "gb18030");
        assert_eq!(extracted.title.as_deref(), Some("中文"));
        assert!(extracted.markdown.contains("中文正文"));

        let meta_only = r#"<html><head><meta name="description" content="仅摘要页"></head><body></body></html>"#.as_bytes();
        let fallback = extract_webpage(meta_only, "https://example.com/meta")
            .expect("fallback to description");
        assert_eq!(fallback.markdown, "仅摘要页");
        assert!(fallback
            .warnings
            .iter()
            .any(|w| w.contains("meta description")));

        let empty = b"<html><body><script>1</script></body></html>";
        let err = extract_webpage(empty, "https://example.com/empty").expect_err("empty must fail");
        assert_eq!(err.code(), ErrorCode::HtmlNoText);
    }

    #[test]
    fn extract_text_links_distinguishes_standalone_vs_prose_and_handles_edge_cases() {
        let single = extract_text_links("  \n  HTTPS://Example.com/docs/Rust_(v2)?a=1#frag  \t");
        assert_eq!(
            single.urls,
            vec!["https://Example.com/docs/Rust_(v2)?a=1#frag"]
        );
        assert!(single.only_single_link);
        assert_eq!(single.total_unique_count, 1);

        let wrapped = extract_text_links(" <http://[::1]:8080/health> ");
        assert_eq!(wrapped.urls, vec!["http://[::1]:8080/health"]);
        assert!(wrapped.only_single_link);
        assert_eq!(wrapped.total_unique_count, 1);

        let bare_single =
            extract_text_links("  baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1?from=1  ");
        assert_eq!(
            bare_single.urls,
            vec!["https://baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1?from=1"]
        );
        assert!(bare_single.only_single_link);
        assert_eq!(bare_single.total_unique_count, 1);

        let bare_wrapped = extract_text_links(" <docs.rs/tokio> ");
        assert_eq!(bare_wrapped.urls, vec!["https://docs.rs/tokio"]);
        assert!(bare_wrapped.only_single_link);
        assert_eq!(bare_wrapped.total_unique_count, 1);

        // Multiple links (even pure bare URLs or the same link twice) must not be treated as a single standalone link.
        let multi_pure = extract_text_links("example.com/a\nexample.org/b");
        assert_eq!(
            multi_pure.urls,
            vec!["https://example.com/a", "https://example.org/b"]
        );
        assert!(!multi_pure.only_single_link);
        assert_eq!(multi_pure.total_unique_count, 2);

        let dup_mixed = extract_text_links("example.com https://example.com");
        assert_eq!(dup_mixed.urls, vec!["https://example.com"]);
        assert!(!dup_mixed.only_single_link);
        assert_eq!(dup_mixed.total_unique_count, 1);

        let cjk_adjacent = extract_text_links(
            "访问baidu.com了解详情，官网:www.gov.cn，另有链接:https://example.org/guide_(v2)。",
        );
        assert_eq!(
            cjk_adjacent.urls,
            vec![
                "https://baidu.com",
                "https://www.gov.cn",
                "https://example.org/guide_(v2)",
            ]
        );
        assert!(!cjk_adjacent.only_single_link);
        assert_eq!(cjk_adjacent.total_unique_count, 3);

        let markdown = extract_text_links(
            "参考 [架构文档](https://example.com/spec_(draft))，还有example.com/post。",
        );
        assert_eq!(
            markdown.urls,
            vec![
                "https://example.com/spec_(draft)",
                "https://example.com/post",
            ]
        );
        assert!(!markdown.only_single_link);

        let label_only = extract_text_links("[官网](https://example.com/)");
        assert_eq!(label_only.urls, vec!["https://example.com/"]);
        assert!(!label_only.only_single_link);

        let duplicate_and_multi = extract_text_links(
            "见 https://a.com/x, (https://b.com/y), 以及 https://a.com/x。不要 ftp://c.com javascript:alert(1) nothttp://bad.com https://user:pw@secret.com",
        );
        assert_eq!(
            duplicate_and_multi.urls,
            vec!["https://a.com/x", "https://b.com/y"]
        );
        assert!(!duplicate_and_multi.only_single_link);

        let false_positives = extract_text_links(
            "忽略 alice@example.com main.rs README.md config.json user.name logger.info foo.io() foo.com:abc v1.2.3 192.168.1.1 ftp:example.com mailto:bob@example.com badHost-.com https://example.com:99999",
        );
        assert!(false_positives.urls.is_empty(), "{false_positives:?}");
        assert!(!false_positives.only_single_link);
        assert_eq!(false_positives.total_unique_count, 0);

        let query_nested =
            extract_text_links("https://jump.example.com/?next=https://inner.example.com/x");
        assert_eq!(
            query_nested.urls,
            vec!["https://jump.example.com/?next=https://inner.example.com/x"]
        );
        assert!(query_nested.only_single_link);

        // Deduplicated URLs are capped at 3 (keeping first three unique links),
        // while `total_unique_count` reports all 5 unique links.
        let many_input = (1..=5)
            .map(|n| format!("site{n}.example.com/p/{n}"))
            .chain(std::iter::once("site1.example.com/p/1".to_owned()))
            .collect::<Vec<_>>()
            .join(" ");
        let capped = extract_text_links(&many_input);
        assert_eq!(capped.urls.len(), MAX_TEXT_EXTRACTED_LINKS);
        assert_eq!(capped.urls.len(), 3);
        assert_eq!(
            capped.urls,
            vec![
                "https://site1.example.com/p/1",
                "https://site2.example.com/p/2",
                "https://site3.example.com/p/3",
            ]
        );
        assert_eq!(capped.total_unique_count, 5);
        assert!(!capped.only_single_link);
    }

    #[test]
    fn normalize_loose_http_url_accepts_schemeless_and_rejects_invalid() {
        assert_eq!(
            normalize_loose_http_url("  baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1  ").unwrap(),
            "https://baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1"
        );
        assert_eq!(
            normalize_loose_http_url("example.com").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            normalize_loose_http_url("HTTP://Localhost:8080/health").unwrap(),
            "http://Localhost:8080/health"
        );
        for bad in [
            "",
            "   ",
            "<example.com>",
            "example.com a",
            "ftp://example.com",
            "javascript:alert(1)",
            "main.rs",
            "alice@example.com",
            "example.com:99999",
        ] {
            let err = normalize_loose_http_url(bad).expect_err(bad);
            assert_eq!(err.code(), ErrorCode::InvalidUrl, "{bad}");
        }
    }
}
