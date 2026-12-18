//! JSON Feed 1.0 / 1.1 parser producing normalized [`FetchedEntry`] values.

use inflow_domain::enums::{ItemType, SubscriptionKind};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::connector::{FeedContentMode, FetchedEntry};
use crate::feed::rss_atom::{
    clamp_summary, clean_title_text, parse_feed_datetime, push_unique_tag, ParsedFeed,
};
use crate::sanitize::{clean_plain_text, html_to_safe_markdown};
use crate::url::{
    content_hash_sha256, normalize_canonical_url, normalize_external_key, resolve_relative_url,
};

#[derive(Debug, Deserialize)]
struct RawJsonFeed {
    #[serde(default)]
    version: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    home_page_url: Option<String>,
    #[serde(default)]
    items: Vec<RawJsonItem>,
}

#[derive(Debug, Deserialize)]
struct RawJsonAuthor {
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawJsonItem {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    external_url: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    content_html: Option<String>,
    #[serde(default)]
    content_text: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    date_published: Option<String>,
    #[serde(default)]
    date_modified: Option<String>,
    #[serde(default)]
    author: Option<RawJsonAuthor>,
    #[serde(default)]
    authors: Vec<RawJsonAuthor>,
    #[serde(default)]
    tags: Vec<String>,
}

/// Parse JSON Feed 1.0 or 1.1 bytes into [`ParsedFeed`].
pub fn parse_json_feed(
    bytes: &[u8],
    base_feed_url: &str,
    content_mode: FeedContentMode,
) -> Result<ParsedFeed> {
    if bytes.len() > limits::MAX_FEED_BYTES {
        return Err(IwError::validation(
            "feed",
            format!(
                "feed payload exceeds maximum {} bytes",
                limits::MAX_FEED_BYTES
            ),
        ));
    }

    let raw: RawJsonFeed = serde_json::from_slice(bytes)
        .map_err(|e| IwError::validation("feed", format!("invalid JSON Feed payload: {e}")))?;

    let is_json_feed_version = raw
        .version
        .trim()
        .starts_with("https://jsonfeed.org/version/")
        || raw
            .version
            .trim()
            .starts_with("http://jsonfeed.org/version/");
    if !is_json_feed_version && raw.items.is_empty() && raw.title.trim().is_empty() {
        return Err(IwError::validation(
            "feed",
            "JSON payload is missing JSON Feed version/items",
        ));
    }

    let site_url = raw
        .home_page_url
        .as_deref()
        .and_then(|u| resolve_relative_url(base_feed_url, u));
    let feed_title = clean_title_text(&raw.title, base_feed_url);

    let mut entries = Vec::with_capacity(raw.items.len());
    for item in raw.items {
        entries.push(convert_item(item, base_feed_url, content_mode));
    }

    Ok(ParsedFeed {
        kind: SubscriptionKind::JsonFeed,
        title: feed_title,
        site_url,
        entries,
    })
}

fn convert_item(
    item: RawJsonItem,
    base_feed_url: &str,
    content_mode: FeedContentMode,
) -> FetchedEntry {
    let raw_link = item
        .url
        .as_deref()
        .or(item.external_url.as_deref())
        .and_then(|u| resolve_relative_url(base_feed_url, u));

    let canonical_url = raw_link
        .as_deref()
        .and_then(|u| normalize_canonical_url(u).ok())
        .or(raw_link.clone());

    let published_at = item
        .date_published
        .as_deref()
        .and_then(parse_feed_datetime)
        .or_else(|| item.date_modified.as_deref().and_then(parse_feed_datetime));

    let link_base = raw_link.as_deref().or(Some(base_feed_url));
    let body_from_html = item
        .content_html
        .as_deref()
        .map(|html| html_to_safe_markdown(html, link_base))
        .filter(|s| !s.is_empty());
    let body_from_text = item
        .content_text
        .as_deref()
        .map(clean_plain_text)
        .filter(|s| !s.is_empty());
    let summary_clean = item
        .summary
        .as_deref()
        .map(clean_plain_text)
        .filter(|s| !s.is_empty());

    let title = clean_title_text(
        item.title.as_deref().unwrap_or(""),
        canonical_url.as_deref().unwrap_or(base_feed_url),
    );

    let body_markdown = body_from_html
        .or(body_from_text)
        .or_else(|| summary_clean.clone())
        .unwrap_or_else(|| match canonical_url.as_deref() {
            Some(url) => format!("[{title}]({url})"),
            None => title.clone(),
        });

    let summary = summary_clean.or_else(|| {
        let s = clamp_summary(&body_markdown);
        (!s.is_empty()).then_some(s)
    });

    let id_str = item.id.and_then(|v| match v {
        Value::String(s) if !s.trim().is_empty() => Some(s),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });

    let external_raw = id_str.or_else(|| canonical_url.clone()).unwrap_or_else(|| {
        let ts = published_at.map(|t| t.timestamp()).unwrap_or(0);
        format!("hash:{}", content_hash_sha256(&format!("{title}\n{ts}")))
    });
    let external_id = normalize_external_key(&external_raw);

    let author = item
        .authors
        .into_iter()
        .chain(item.author)
        .find_map(|a| a.name)
        .map(|s| clean_plain_text(&s))
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(128).collect::<String>());

    let mut tags = Vec::new();
    for t in &item.tags {
        push_unique_tag(&mut tags, t);
    }

    let needs_full_fetch = content_mode == FeedContentMode::FullArticle && canonical_url.is_some();

    let content_hash = content_hash_sha256(&format!(
        "{title}\n{body_markdown}\n{}",
        canonical_url.as_deref().unwrap_or("")
    ));

    let mut metadata = JsonMap::new();
    metadata.insert("feedKind".to_owned(), Value::String("json_feed".to_owned()));
    metadata.insert("externalId".to_owned(), Value::String(external_id.clone()));
    if let Some(ref pub_at) = published_at {
        metadata.insert("publishedAt".to_owned(), Value::String(pub_at.to_rfc3339()));
    }
    if let Some(ref a) = author {
        metadata.insert("author".to_owned(), Value::String(a.clone()));
    }
    if !tags.is_empty() {
        metadata.insert("tags".to_owned(), json!(tags));
    }

    FetchedEntry {
        external_id,
        content_hash,
        title,
        body_markdown,
        summary,
        canonical_url,
        published_at,
        author,
        item_type: ItemType::Webpage,
        needs_full_fetch,
        metadata,
        attachments: Vec::new(),
    }
}
