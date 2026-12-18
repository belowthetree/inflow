//! Monitored arbitrary HTTP(S) webpage connector (`web_page`) with CSS selector
//! scoping, exclusion filters, conditional caching, and Markdown change diffs.

pub mod config;
pub mod diff;
pub mod extract;

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use inflow_domain::enums::{ItemType, SubscriptionKind};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::{json, Value};

pub use config::{WebPageChangeMode, WebPageCursor, WebPageSubscriptionConfig};
pub use diff::{compute_line_diff, merge_line_diffs, WebPageDiff};
pub use extract::{extract_monitored_page, ExtractedMonitoredPage};

use crate::connector::{
    ConnectionProbeResult, FetchBatchOutcome, FetchedEntry, SubscriptionConnector,
    SubscriptionCredential, SyncCursor, SyncFetchOptions,
};
use crate::transport::{
    FetchNetworkPolicy, HttpFetchOutcome, HttpFetchRequest, SubscriptionHttpTransport,
};
use crate::url::content_hash_sha256;
use crate::webpage::config::{snapshot_windows, MAX_WEBPAGE_TAIL_SNAPSHOT_CHARS};

const ACCEPT_WEBPAGE: &str =
    "text/html, application/xhtml+xml, text/markdown;q=0.9, text/plain;q=0.8, */*;q=0.5";
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_SUMMARY_CHARS: usize = 360;

/// Monitors a webpage URL (optionally scoped by CSS selectors) for content changes.
pub struct WebPageConnector {
    transport: Arc<dyn SubscriptionHttpTransport>,
}

impl WebPageConnector {
    #[must_use]
    pub fn new(transport: Arc<dyn SubscriptionHttpTransport>) -> Self {
        Self { transport }
    }
}

impl SubscriptionConnector for WebPageConnector {
    fn kind(&self) -> SubscriptionKind {
        SubscriptionKind::WebPage
    }

    fn test_connection(
        &self,
        config_json: &Value,
        credential: Option<&SubscriptionCredential>,
    ) -> Result<ConnectionProbeResult> {
        let config = WebPageSubscriptionConfig::from_value(config_json)?;
        let auth_header = credential
            .map(|c| {
                c.validate_for_kind(SubscriptionKind::WebPage)?;
                c.to_http_header()
            })
            .transpose()?;
        let policy = if config.allow_private_network {
            FetchNetworkPolicy::AllowPrivateNoMetadata
        } else {
            FetchNetworkPolicy::PublicOnly
        };

        let outcome = self.transport.fetch(HttpFetchRequest {
            url: config.url.clone(),
            accept: ACCEPT_WEBPAGE.to_owned(),
            if_none_match: None,
            if_modified_since: None,
            auth_header,
            network_policy: policy,
            max_bytes: limits::MAX_WEBPAGE_MONITOR_BYTES,
            timeout: FETCH_TIMEOUT,
        })?;

        match outcome {
            HttpFetchOutcome::Ok {
                final_url,
                content_type,
                body,
                ..
            } => {
                let extracted = extract_monitored_page(&body, &content_type, &final_url, &config)?;
                Ok(ConnectionProbeResult {
                    ok: true,
                    resolved_title: Some(extracted.title),
                    resolved_kind: SubscriptionKind::WebPage,
                    sample_count: extracted.matched_element_count.max(1),
                    mailboxes: Vec::new(),
                })
            }
            HttpFetchOutcome::AuthFailed { status } => Err(IwError::new(
                ErrorCode::SubscriptionAuthError,
                format!("webpage rejected authentication with HTTP {status}"),
            )),
            HttpFetchOutcome::Gone => Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "monitored webpage returned HTTP 410 Gone",
            )),
            HttpFetchOutcome::RateLimited { retry_after_sec } => Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                format!(
                    "monitored webpage rate-limited requests{}",
                    retry_after_sec
                        .map(|s| format!(" (retry after {s}s)"))
                        .unwrap_or_default()
                ),
            )),
            HttpFetchOutcome::NotModified => Ok(ConnectionProbeResult {
                ok: true,
                resolved_title: None,
                resolved_kind: SubscriptionKind::WebPage,
                sample_count: 1,
                mailboxes: Vec::new(),
            }),
        }
    }

    fn fetch_incremental(
        &self,
        config_json: &Value,
        cursor: &SyncCursor,
        credential: Option<&SubscriptionCredential>,
        _options: &SyncFetchOptions,
    ) -> Result<FetchBatchOutcome> {
        let config = WebPageSubscriptionConfig::from_value(config_json)?;
        let prev_cursor = cursor.as_webpage();
        let auth_header = credential
            .map(|c| {
                c.validate_for_kind(SubscriptionKind::WebPage)?;
                c.to_http_header()
            })
            .transpose()?;
        let policy = if config.allow_private_network {
            FetchNetworkPolicy::AllowPrivateNoMetadata
        } else {
            FetchNetworkPolicy::PublicOnly
        };

        let outcome = self.transport.fetch(HttpFetchRequest {
            url: config.url.clone(),
            accept: ACCEPT_WEBPAGE.to_owned(),
            if_none_match: prev_cursor.etag.clone(),
            if_modified_since: prev_cursor.last_modified.clone(),
            auth_header,
            network_policy: policy,
            max_bytes: limits::MAX_WEBPAGE_MONITOR_BYTES,
            timeout: FETCH_TIMEOUT,
        })?;

        match outcome {
            HttpFetchOutcome::NotModified => Ok(FetchBatchOutcome::NotModified),
            HttpFetchOutcome::Gone => Ok(FetchBatchOutcome::Gone),
            HttpFetchOutcome::RateLimited { retry_after_sec } => {
                Ok(FetchBatchOutcome::RateLimited { retry_after_sec })
            }
            HttpFetchOutcome::AuthFailed { status } => Ok(FetchBatchOutcome::AuthFailed { status }),
            HttpFetchOutcome::Ok {
                final_url,
                permanent_redirect_url,
                content_type,
                etag,
                last_modified,
                body,
            } => {
                let extracted = extract_monitored_page(&body, &content_type, &final_url, &config)?;
                let content_hash = content_hash_sha256(&extracted.markdown);

                // Unchanged content hash: refresh HTTP cache validators only, emit zero entries.
                if prev_cursor.last_content_hash.as_deref() == Some(content_hash.as_str()) {
                    let refreshed = prev_cursor.with_refreshed_http_headers(etag, last_modified);
                    return Ok(FetchBatchOutcome::Entries {
                        entries: Vec::new(),
                        candidate_cursor: SyncCursor::from_webpage(&refreshed),
                        permanent_redirect_url,
                        has_more: false,
                    });
                }

                let is_baseline = prev_cursor.last_content_hash.is_none();
                let (curr_head, curr_tail) = snapshot_windows(&extracted.markdown);
                let (diff, suppress_as_noise) = if is_baseline {
                    (None, false)
                } else {
                    compute_snapshot_diff(
                        &prev_cursor,
                        &extracted.markdown,
                        &curr_head,
                        curr_tail.as_deref(),
                        config.min_change_chars,
                    )
                };

                // Suppress insignificant noise edits below `min_change_chars` while keeping the
                // previous baseline hash & snapshot windows intact so gradual drift isn't absorbed.
                if suppress_as_noise {
                    let refreshed = prev_cursor.with_refreshed_http_headers(etag, last_modified);
                    return Ok(FetchBatchOutcome::Entries {
                        entries: Vec::new(),
                        candidate_cursor: SyncCursor::from_webpage(&refreshed),
                        permanent_redirect_url,
                        has_more: false,
                    });
                }

                let next_seq = prev_cursor.change_seq.saturating_add(1).max(1);
                let next_cursor = WebPageCursor {
                    etag,
                    last_modified,
                    last_content_hash: Some(content_hash.clone()),
                    last_snapshot_text: Some(curr_head),
                    last_tail_snapshot_text: curr_tail,
                    last_title: Some(extracted.title.clone()),
                    change_seq: next_seq,
                };

                let entry = build_webpage_entry(
                    &config,
                    &extracted,
                    &content_hash,
                    next_seq,
                    is_baseline,
                    diff.as_ref(),
                );

                Ok(FetchBatchOutcome::Entries {
                    entries: vec![entry],
                    candidate_cursor: SyncCursor::from_webpage(&next_cursor),
                    permanent_redirect_url,
                    has_more: false,
                })
            }
        }
    }
}

fn build_webpage_entry(
    config: &WebPageSubscriptionConfig,
    extracted: &ExtractedMonitoredPage,
    content_hash: &str,
    seq: u32,
    is_baseline: bool,
    diff: Option<&WebPageDiff>,
) -> FetchedEntry {
    let sel_tag = config
        .css_selector
        .as_deref()
        .map(|sel| format!("#sel:{}", &content_hash_sha256(sel)[..8]))
        .unwrap_or_default();
    let external_id = match config.change_mode {
        WebPageChangeMode::UpdateInPlace => {
            format!("webpage:{}{}", extracted.canonical_url, sel_tag)
        }
        WebPageChangeMode::SnapshotPerChange => format!(
            "webpage:{}{}#v{seq}:{}",
            extracted.canonical_url,
            sel_tag,
            &content_hash[..12]
        ),
    };

    let (body_markdown, summary, title, added_lines, removed_lines, changed_chars) =
        if let (false, Some(d)) = (is_baseline, diff) {
            let body = if config.include_diff && !d.diff_block.is_empty() {
                format!(
                    "### Change Summary (+{} / -{} lines)\n\n```diff\n{}\n```\n\n---\n\n{}",
                    d.added_lines, d.removed_lines, d.diff_block, extracted.markdown
                )
            } else {
                extracted.markdown.clone()
            };
            let title = match config.change_mode {
                WebPageChangeMode::UpdateInPlace => extracted.title.clone(),
                WebPageChangeMode::SnapshotPerChange => {
                    format!("{} (#{seq})", extracted.title)
                }
            };
            let summary_text = match d.first_added_line.as_deref() {
                Some(line) if !line.is_empty() => clamp_chars(
                    &format!("+{} / -{}: {line}", d.added_lines, d.removed_lines),
                    MAX_SUMMARY_CHARS,
                ),
                _ => format!("Changed: +{} / -{} lines", d.added_lines, d.removed_lines),
            };
            (
                clamp_text(&body),
                Some(summary_text),
                title,
                d.added_lines,
                d.removed_lines,
                d.changed_chars,
            )
        } else if !is_baseline {
            let title = match config.change_mode {
                WebPageChangeMode::UpdateInPlace => extracted.title.clone(),
                WebPageChangeMode::SnapshotPerChange => {
                    format!("{} (#{seq})", extracted.title)
                }
            };
            (
                clamp_text(&extracted.markdown),
                Some("Content changed outside diff preview window".to_owned()),
                title,
                0,
                0,
                0,
            )
        } else {
            let snippet = derive_snippet(&extracted.markdown);
            (
                clamp_text(&extracted.markdown),
                snippet,
                extracted.title.clone(),
                0,
                0,
                0,
            )
        };

    let mut monitor_meta = serde_json::Map::new();
    monitor_meta.insert("monitoredUrl".to_owned(), Value::String(config.url.clone()));
    if let Some(ref sel) = config.css_selector {
        monitor_meta.insert("cssSelector".to_owned(), Value::String(sel.clone()));
    }
    monitor_meta.insert(
        "changeMode".to_owned(),
        serde_json::to_value(config.change_mode).unwrap_or_else(|_| json!("update_in_place")),
    );
    monitor_meta.insert("changeSequence".to_owned(), json!(seq));
    monitor_meta.insert("isBaseline".to_owned(), Value::Bool(is_baseline));
    monitor_meta.insert("addedLines".to_owned(), json!(added_lines));
    monitor_meta.insert("removedLines".to_owned(), json!(removed_lines));
    monitor_meta.insert("changedChars".to_owned(), json!(changed_chars));

    let mut metadata = JsonMap::new();
    metadata.insert("webpageMonitor".to_owned(), Value::Object(monitor_meta));

    FetchedEntry {
        external_id,
        content_hash: content_hash.to_owned(),
        title,
        body_markdown,
        summary,
        canonical_url: Some(extracted.canonical_url.clone()),
        published_at: Some(Utc::now()),
        author: None,
        item_type: ItemType::Webpage,
        needs_full_fetch: false,
        metadata,
        attachments: Vec::new(),
    }
}

fn derive_snippet(markdown: &str) -> Option<String> {
    let joined: String = markdown
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(clamp_chars(&joined, MAX_SUMMARY_CHARS))
    }
}

fn clamp_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

fn clamp_text(text: &str) -> String {
    clamp_chars(text, limits::MAX_TEXT_CHARS)
}

fn compute_snapshot_diff(
    prev_cursor: &WebPageCursor,
    curr_markdown: &str,
    curr_head: &str,
    curr_tail: Option<&str>,
    min_change_chars: u32,
) -> (Option<WebPageDiff>, bool) {
    let Some(prev_head) = prev_cursor.last_snapshot_text.as_deref() else {
        return (None, false);
    };

    // Short / untruncated previous page: compare directly against full current Markdown so
    // crossing the `MAX_WEBPAGE_SNAPSHOT_CHARS` boundary is measured cleanly.
    if prev_cursor.last_tail_snapshot_text.is_none()
        && prev_head.chars().count() < limits::MAX_WEBPAGE_SNAPSHOT_CHARS
    {
        if prev_head == curr_markdown {
            return (None, false);
        }
        let d = compute_line_diff(prev_head, curr_markdown);
        let suppress = d.changed_chars < min_change_chars as usize;
        return (Some(d), suppress);
    }

    let curr_head_slice = aligned_head_slice(prev_head, curr_markdown, curr_head);
    let head_diff = if prev_head != curr_head_slice {
        Some(compute_line_diff(prev_head, curr_head_slice))
            .filter(|d| d.added_lines > 0 || d.removed_lines > 0)
    } else {
        None
    };

    let tail_diff = if let Some(prev_tail) = prev_cursor.last_tail_snapshot_text.as_deref() {
        let doc_after_head = curr_markdown
            .get(curr_head_slice.len()..)
            .unwrap_or("")
            .trim_start_matches(['\r', '\n']);
        let curr_tail_slice = aligned_tail_slice(prev_tail, doc_after_head, curr_tail);
        if prev_tail != curr_tail_slice && (!prev_tail.is_empty() || !curr_tail_slice.is_empty()) {
            Some(compute_line_diff(prev_tail, curr_tail_slice))
                .filter(|d| d.added_lines > 0 || d.removed_lines > 0)
        } else {
            None
        }
    } else {
        None
    };

    let combined = match (head_diff, tail_diff) {
        (Some(hd), Some(td)) => merge_line_diffs(hd, td),
        (Some(hd), None) => hd,
        (None, Some(td)) => td,
        (None, None) => {
            // Content hash changed strictly outside tracked windows (middle of >80k page or
            // tail of legacy pre-tail cursor). Emit change entry without false suppression.
            return (None, false);
        }
    };
    let suppress = combined.changed_chars < min_change_chars as usize;
    (Some(combined), suppress)
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn trailing_anchor(text: &str) -> Option<&str> {
    let trimmed = text.trim_end_matches(['\r', '\n']);
    let tail = match trimmed.rfind('\n') {
        Some(pos) => {
            let one_line = &trimmed[pos + 1..];
            if one_line.len() >= 24 || pos == 0 {
                one_line
            } else if let Some(prev_nl) = trimmed[..pos].rfind('\n') {
                &trimmed[prev_nl + 1..]
            } else {
                trimmed
            }
        }
        None => trimmed,
    };
    (tail.trim().len() >= 12).then_some(tail)
}

fn leading_anchor(text: &str) -> Option<&str> {
    let trimmed = text.trim_start_matches(['\r', '\n']);
    let head = match trimmed.find('\n') {
        Some(pos) => {
            let one_line = trimmed[..pos].trim_end_matches('\r');
            if one_line.len() >= 24 {
                one_line
            } else if let Some(next_nl) = trimmed[pos + 1..].find('\n') {
                trimmed[..pos + 1 + next_nl].trim_end_matches('\r')
            } else {
                trimmed.trim_end_matches(['\r', '\n'])
            }
        }
        None => trimmed.trim_end_matches(['\r', '\n']),
    };
    (head.trim().len() >= 12).then_some(head)
}

fn aligned_head_slice<'a>(prev_head: &str, doc: &'a str, fallback: &'a str) -> &'a str {
    let Some(anchor) = trailing_anchor(prev_head) else {
        return fallback;
    };
    let search_limit = floor_char_boundary(doc, prev_head.len().saturating_add(64_000));
    let haystack = &doc[..search_limit];
    let target_end = prev_head.len();
    let mut best: Option<(usize, usize)> = None;
    let mut line_start = 0usize;
    while line_start < haystack.len() {
        if let Some(rest) = haystack[line_start..].strip_prefix(anchor) {
            let end = line_start + anchor.len();
            let at_line_end = rest.is_empty() || matches!(rest.as_bytes()[0], b'\n' | b'\r');
            if at_line_end {
                let dist = end.abs_diff(target_end);
                if best.is_none_or(|(best_dist, _)| dist < best_dist) {
                    best = Some((dist, end));
                }
            }
        }
        match haystack[line_start..].find('\n') {
            Some(nl) => line_start += nl + 1,
            None => break,
        }
    }
    match best {
        Some((_, end)) => &doc[..end],
        None => fallback,
    }
}

fn aligned_tail_slice<'a>(
    prev_tail: &str,
    doc_after_head: &'a str,
    curr_tail: Option<&'a str>,
) -> &'a str {
    if doc_after_head.chars().count() <= MAX_WEBPAGE_TAIL_SNAPSHOT_CHARS {
        return doc_after_head;
    }
    if let Some(anchor) = leading_anchor(prev_tail) {
        let target_start = doc_after_head.len().saturating_sub(prev_tail.len());
        let mut best: Option<(usize, usize)> = None;
        let mut line_start = 0usize;
        while line_start < doc_after_head.len() {
            if let Some(rest) = doc_after_head[line_start..].strip_prefix(anchor) {
                let at_line_end = rest.is_empty() || matches!(rest.as_bytes()[0], b'\n' | b'\r');
                if at_line_end
                    && doc_after_head[line_start..].chars().count()
                        <= limits::MAX_WEBPAGE_SNAPSHOT_CHARS
                {
                    let dist = line_start.abs_diff(target_start);
                    if best.is_none_or(|(best_dist, _)| dist < best_dist) {
                        best = Some((dist, line_start));
                    }
                }
            }
            match doc_after_head[line_start..].find('\n') {
                Some(nl) => line_start += nl + 1,
                None => break,
            }
        }
        if let Some((_, start)) = best {
            return &doc_after_head[start..];
        }
    }
    curr_tail.unwrap_or(doc_after_head)
}
