//! Offline HTML/text extraction and CSS selector scoping for `web_page` monitoring.

use std::collections::HashSet;

use encoding_rs::Encoding;
use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use scraper::{ElementRef, Html, Selector};

use crate::sanitize::{clean_plain_text, html_elements_to_safe_markdown, MarkdownSanitizeOptions};
use crate::url::{normalize_canonical_url, resolve_relative_url};
use crate::webpage::config::WebPageSubscriptionConfig;

/// Normalized text extracted from a monitored webpage response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedMonitoredPage {
    pub title: String,
    pub canonical_url: String,
    pub markdown: String,
    pub matched_element_count: u32,
}

/// Extract clean Markdown, title, and canonical URL from raw HTTP bytes of a monitored webpage.
pub fn extract_monitored_page(
    bytes: &[u8],
    http_content_type: &str,
    final_url: &str,
    config: &WebPageSubscriptionConfig,
) -> Result<ExtractedMonitoredPage> {
    if bytes.is_empty() {
        return Err(IwError::new(
            ErrorCode::SubscriptionSyncError,
            "monitored webpage returned an empty response body",
        ));
    }
    if bytes.len() > limits::MAX_WEBPAGE_MONITOR_BYTES {
        return Err(IwError::new(
            ErrorCode::SubscriptionSyncError,
            format!(
                "monitored webpage payload exceeds {} bytes limit",
                limits::MAX_WEBPAGE_MONITOR_BYTES
            ),
        ));
    }

    let ct_lower = http_content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if is_disallowed_binary_mime(&ct_lower) {
        return Err(IwError::new(
            ErrorCode::SubscriptionSyncError,
            format!("monitored webpage returned non-text content-type `{ct_lower}`"),
        ));
    }

    let canonical_url = normalize_canonical_url(final_url).unwrap_or_else(|_| final_url.to_owned());
    let decoded = decode_webpage_bytes(bytes, http_content_type);

    if matches!(ct_lower.as_str(), "text/plain" | "text/markdown") {
        if let Some(ref sel) = config.css_selector {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                format!("CSS selector `{sel}` matched no elements on plain-text response"),
            ));
        }
        let markdown = clean_plain_text(&decoded);
        if markdown.trim().is_empty() {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "monitored webpage yielded no readable text",
            ));
        }
        let title = fallback_title_from_url(&canonical_url);
        return Ok(ExtractedMonitoredPage {
            title,
            canonical_url,
            markdown,
            matched_element_count: 1,
        });
    }

    let document = Html::parse_document(&decoded);
    let effective_base =
        extract_base_href(&document, final_url).unwrap_or_else(|| final_url.to_owned());
    let exclude_selectors = compile_selectors(&config.exclude_selectors)?;

    let (roots, matched_count, skip_nav) = if let Some(ref css) = config.css_selector {
        let sel = Selector::parse(css).map_err(|_| {
            IwError::validation(
                "webPageConfig.cssSelector",
                format!("invalid CSS selector `{css}`"),
            )
        })?;
        let matched: Vec<ElementRef<'_>> = document.select(&sel).collect();
        let outer = deduplicate_nested_roots(matched);
        if outer.is_empty() {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                format!("CSS selector `{css}` matched no elements"),
            ));
        }
        let count = u32::try_from(outer.len()).unwrap_or(u32::MAX);
        (outer, count, false)
    } else if let Some(chosen) = choose_primary_container(&document, &exclude_selectors) {
        (vec![chosen], 1, false)
    } else if let Some(body) = select_first(&document, "body") {
        (vec![body], 1, true)
    } else {
        (vec![document.root_element()], 1, true)
    };

    let markdown = html_elements_to_safe_markdown(
        &roots,
        &exclude_selectors,
        skip_nav,
        Some(&effective_base),
        MarkdownSanitizeOptions {
            allow_remote_images: true,
        },
    );
    if markdown.trim().is_empty() {
        return Err(IwError::new(
            ErrorCode::SubscriptionSyncError,
            "monitored webpage yielded no readable text",
        ));
    }

    let title = extract_page_title(&document, &roots, &canonical_url);
    Ok(ExtractedMonitoredPage {
        title,
        canonical_url,
        markdown,
        matched_element_count: matched_count,
    })
}

fn is_disallowed_binary_mime(ct_lower: &str) -> bool {
    if ct_lower.is_empty() {
        return false;
    }
    if ct_lower.starts_with("text/")
        || ct_lower.ends_with("+xml")
        || matches!(
            ct_lower,
            "application/xml" | "application/xhtml+xml" | "application/json"
        )
    {
        return false;
    }
    true
}

fn compile_selectors(raw: &[String]) -> Result<Vec<Selector>> {
    let mut compiled = Vec::with_capacity(raw.len());
    for css in raw {
        let sel = Selector::parse(css).map_err(|_| {
            IwError::validation(
                "webPageConfig.excludeSelectors",
                format!("invalid CSS selector `{css}`"),
            )
        })?;
        compiled.push(sel);
    }
    Ok(compiled)
}

fn deduplicate_nested_roots<'a>(roots: Vec<ElementRef<'a>>) -> Vec<ElementRef<'a>> {
    if roots.len() <= 1 {
        return roots;
    }
    let ids: HashSet<_> = roots.iter().map(|el| el.id()).collect();
    roots
        .into_iter()
        .filter(|el| !el.ancestors().any(|anc| ids.contains(&anc.id())))
        .collect()
}

fn choose_primary_container<'a>(
    document: &'a Html,
    exclude_selectors: &[Selector],
) -> Option<ElementRef<'a>> {
    let sel = Selector::parse("main, article, [role=\"main\"]").ok()?;
    let mut best: Option<(usize, ElementRef<'a>)> = None;
    for candidate in document.select(&sel) {
        if exclude_selectors.iter().any(|ex| ex.matches(&candidate)) {
            continue;
        }
        let text_len: usize = candidate
            .text()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().count())
            .sum();
        if text_len >= 80
            && best
                .as_ref()
                .is_none_or(|(best_len, _)| text_len > *best_len)
        {
            best = Some((text_len, candidate));
        }
    }
    best.map(|(_, elem)| elem)
}

fn select_first<'a>(document: &'a Html, css: &str) -> Option<ElementRef<'a>> {
    let sel = Selector::parse(css).ok()?;
    document.select(&sel).next()
}

fn extract_base_href(document: &Html, page_url: &str) -> Option<String> {
    let base = select_first(document, "base[href]")?;
    let href = base.value().attr("href")?;
    resolve_relative_url(page_url, href)
}

fn extract_page_title(document: &Html, roots: &[ElementRef<'_>], fallback_url: &str) -> String {
    let og_title = meta_content(document, "property", "og:title")
        .or_else(|| meta_content(document, "name", "og:title"))
        .or_else(|| meta_content(document, "name", "twitter:title"));
    let doc_title = first_selector_text(document, "title");
    let h1_title = Selector::parse("h1").ok().and_then(|sel| {
        roots
            .iter()
            .flat_map(|r| r.select(&sel))
            .map(|el| collapse_ws(&el.text().collect::<Vec<_>>().join(" ")))
            .find(|s| !s.is_empty())
            .or_else(|| first_selector_text(document, "h1"))
    });

    let chosen = og_title
        .or(doc_title)
        .or(h1_title)
        .unwrap_or_else(|| fallback_title_from_url(fallback_url));
    clamp_title(&chosen)
}

fn meta_content(document: &Html, attr_name: &str, attr_value: &str) -> Option<String> {
    let sel = Selector::parse("meta").ok()?;
    for el in document.select(&sel) {
        if !el
            .value()
            .attr(attr_name)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(attr_value))
        {
            continue;
        }
        if let Some(content) = el.value().attr("content") {
            let cleaned = collapse_ws(content);
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn first_selector_text(document: &Html, css: &str) -> Option<String> {
    let el = select_first(document, css)?;
    let cleaned = collapse_ws(&el.text().collect::<Vec<_>>().join(" "));
    (!cleaned.is_empty()).then_some(cleaned)
}

fn collapse_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clamp_title(raw: &str) -> String {
    if raw.chars().count() <= limits::MAX_TITLE_LENGTH {
        return raw.to_owned();
    }
    raw.chars().take(limits::MAX_TITLE_LENGTH).collect()
}

fn fallback_title_from_url(url: &str) -> String {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let clean = without_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let trimmed = clean.trim_end_matches('/');
    if trimmed.is_empty() {
        url.to_owned()
    } else {
        clamp_title(trimmed)
    }
}

fn decode_webpage_bytes(bytes: &[u8], http_content_type: &str) -> String {
    if let Some((enc, bom_len)) = Encoding::for_bom(bytes) {
        let (decoded, _, _) = enc.decode(&bytes[bom_len..]);
        return decoded.into_owned();
    }
    if let Some(enc) =
        charset_from_content_type(http_content_type).or_else(|| charset_from_html_meta(bytes))
    {
        let (decoded, _, _) = enc.decode(bytes);
        return decoded.into_owned();
    }
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    let (gbk, _, had_errors) = encoding_rs::GB18030.decode(bytes);
    if !had_errors {
        return gbk.into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn charset_from_content_type(content_type: &str) -> Option<&'static Encoding> {
    for part in content_type.split(';').skip(1) {
        if let Some((k, v)) = part.trim().split_once('=') {
            if k.trim().eq_ignore_ascii_case("charset") {
                let label = v.trim().trim_matches(|c| c == '"' || c == '\'');
                if let Some(enc) = Encoding::for_label(label.as_bytes()) {
                    return Some(enc);
                }
            }
        }
    }
    None
}

fn charset_from_html_meta(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = &bytes[..bytes.len().min(2048)];
    let lower = String::from_utf8_lossy(head).to_ascii_lowercase();
    let idx = lower.find("charset=")?;
    let after = &lower[idx + "charset=".len()..];
    let stripped = after.trim_start();
    let label = if let Some(rest) = stripped.strip_prefix('"') {
        rest.split('"').next()?
    } else if let Some(rest) = stripped.strip_prefix('\'') {
        rest.split('\'').next()?
    } else {
        stripped
            .split(|c: char| c.is_ascii_whitespace() || matches!(c, ';' | '>' | '"'))
            .next()?
    };
    Encoding::for_label(label.trim().as_bytes())
}
