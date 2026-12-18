//! Website-to-feed auto-discovery (`<link rel="alternate">` inspection and
//! bounded well-known endpoint probing).

use std::collections::HashSet;
use std::time::Duration;

use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use scraper::{Html, Selector};

use crate::connector::{
    DiscoveredEntryPreview, DiscoveredFeed, FeedContentMode, SubscriptionCredential,
};
use crate::feed::parse_feed_payload;
use crate::feed::rss_atom::{decode_feed_bytes, ParsedFeed};
use crate::transport::{
    FetchNetworkPolicy, HttpFetchOutcome, HttpFetchRequest, SubscriptionHttpTransport,
};
use crate::url::{
    normalize_canonical_url, normalize_http_url_trimmed, resolve_relative_url, url_origin_key,
};

const ACCEPT_DISCOVERY: &str = "application/feed+json, application/atom+xml, application/rss+xml, application/xml, text/xml, text/html;q=0.8, */*;q=0.5";
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CANDIDATE_PROBES: usize = 6;

const FEED_LINK_TYPES: &[&str] = &[
    "application/rss+xml",
    "application/atom+xml",
    "application/feed+json",
    "application/json",
    "application/xml",
    "text/xml",
];

const WELL_KNOWN_PATHS: &[&str] = &[
    "/feed",
    "/feed.xml",
    "/rss.xml",
    "/atom.xml",
    "/index.xml",
    "/feed.json",
];

/// Inspect `input_url` directly as a feed, or parse HTML `<link rel="alternate">`
/// metadata and bounded well-known feed paths to return candidate feeds.
pub fn discover_feeds(
    transport: &dyn SubscriptionHttpTransport,
    input_url: &str,
    network_policy: FetchNetworkPolicy,
    credential: Option<&SubscriptionCredential>,
) -> Result<Vec<DiscoveredFeed>> {
    let target_url = normalize_http_url_trimmed(input_url)?;
    let initial_origin = url_origin_key(&target_url);
    let auth_header = credential
        .map(SubscriptionCredential::to_http_header)
        .transpose()?;

    let outcome = transport.fetch(HttpFetchRequest {
        url: target_url.clone(),
        accept: ACCEPT_DISCOVERY.to_owned(),
        if_none_match: None,
        if_modified_since: None,
        auth_header: auth_header.clone(),
        network_policy,
        max_bytes: limits::MAX_FEED_BYTES,
        timeout: DISCOVERY_TIMEOUT,
    })?;

    let (final_url, content_type, body) = match outcome {
        HttpFetchOutcome::Ok {
            final_url,
            content_type,
            body,
            ..
        } => (final_url, content_type, body),
        HttpFetchOutcome::AuthFailed { status } => {
            return Err(IwError::new(
                ErrorCode::SubscriptionAuthError,
                format!("feed endpoint rejected authentication (HTTP {status})"),
            ));
        }
        HttpFetchOutcome::Gone => {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "feed endpoint returned HTTP 410 Gone",
            ));
        }
        HttpFetchOutcome::RateLimited { retry_after_sec } => {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                format!(
                    "feed endpoint rate-limited requests{}",
                    retry_after_sec
                        .map(|s| format!(" (retry after {s}s)"))
                        .unwrap_or_default()
                ),
            ));
        }
        HttpFetchOutcome::NotModified => return Ok(Vec::new()),
    };

    if let Ok(parsed) = parse_feed_payload(
        &body,
        &content_type,
        &final_url,
        FeedContentMode::FeedContent,
    ) {
        return Ok(vec![to_discovered_feed(&final_url, parsed)]);
    }

    let html = decode_feed_bytes(&body, &content_type)?;
    let mut candidates = extract_html_feed_links(&html, &final_url);
    if candidates.is_empty() {
        candidates = well_known_probe_urls(&final_url);
    }

    let mut results = Vec::new();
    let mut seen_feeds = HashSet::new();
    let mut last_auth_status = None;

    for candidate in candidates.into_iter().take(MAX_CANDIDATE_PROBES) {
        let same_origin = url_origin_key(&candidate) == initial_origin;
        let req_auth = if same_origin {
            auth_header.clone()
        } else {
            None
        };
        let resp = transport.fetch(HttpFetchRequest {
            url: candidate,
            accept: ACCEPT_DISCOVERY.to_owned(),
            if_none_match: None,
            if_modified_since: None,
            auth_header: req_auth,
            network_policy,
            max_bytes: limits::MAX_FEED_BYTES,
            timeout: DISCOVERY_TIMEOUT,
        });

        let Ok(outcome) = resp else {
            continue;
        };

        match outcome {
            HttpFetchOutcome::Ok {
                final_url: probe_final_url,
                content_type: probe_ct,
                body: probe_body,
                ..
            } => {
                if let Ok(parsed) = parse_feed_payload(
                    &probe_body,
                    &probe_ct,
                    &probe_final_url,
                    FeedContentMode::FeedContent,
                ) {
                    let dedup_key = normalize_canonical_url(&probe_final_url)
                        .unwrap_or_else(|_| probe_final_url.clone());
                    if seen_feeds.insert(dedup_key) {
                        results.push(to_discovered_feed(&probe_final_url, parsed));
                    }
                }
            }
            HttpFetchOutcome::AuthFailed { status } => {
                last_auth_status = Some(status);
            }
            _ => {}
        }
    }

    if results.is_empty() {
        if let Some(status) = last_auth_status {
            return Err(IwError::new(
                ErrorCode::SubscriptionAuthError,
                format!("discovered feed endpoint rejected authentication (HTTP {status})"),
            ));
        }
    }

    Ok(results)
}

fn to_discovered_feed(feed_url: &str, parsed: ParsedFeed) -> DiscoveredFeed {
    let sample_entries = parsed
        .entries
        .into_iter()
        .take(3)
        .map(|entry| DiscoveredEntryPreview {
            title: entry.title,
            url: entry.canonical_url,
            published_at: entry.published_at,
        })
        .collect();
    DiscoveredFeed {
        feed_url: feed_url.to_owned(),
        kind: parsed.kind,
        title: parsed.title,
        site_url: parsed.site_url,
        sample_entries,
    }
}

/// Extract normalized HTTP(S) candidate feed links from HTML `<link rel="alternate">`.
#[must_use]
pub fn extract_html_feed_links(html: &str, base_url: &str) -> Vec<String> {
    let document = Html::parse_document(html);
    let Ok(selector) = Selector::parse("link[rel][href]") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for elem in document.select(&selector) {
        let Some(rel) = elem.value().attr("rel") else {
            continue;
        };
        let has_alternate = rel
            .split_whitespace()
            .any(|token| token.eq_ignore_ascii_case("alternate"));
        if !has_alternate {
            continue;
        }
        let mime = elem
            .value()
            .attr("type")
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !FEED_LINK_TYPES.iter().any(|allowed| *allowed == mime) {
            continue;
        }
        let Some(href) = elem.value().attr("href") else {
            continue;
        };
        if let Some(resolved) = resolve_relative_url(base_url, href) {
            let dedup = normalize_canonical_url(&resolved).unwrap_or_else(|_| resolved.clone());
            if seen.insert(dedup) {
                out.push(resolved);
            }
        }
    }

    out
}

fn well_known_probe_urls(base_url: &str) -> Vec<String> {
    WELL_KNOWN_PATHS
        .iter()
        .filter_map(|path| resolve_relative_url(base_url, path))
        .collect()
}
