//! RSS / Atom / JSON Feed connector, website discovery, and OPML helpers.

pub mod discover;
pub mod json_feed;
pub mod opml;
pub mod rss_atom;

use std::sync::Arc;
use std::time::Duration;

use inflow_domain::enums::SubscriptionKind;
use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::Value;

use crate::connector::{
    ConnectionProbeResult, FeedContentMode, FeedCursor, FeedSubscriptionConfig, FetchBatchOutcome,
    SubscriptionConnector, SubscriptionCredential, SyncCursor, SyncFetchOptions,
};
use crate::feed::json_feed::parse_json_feed;
use crate::feed::rss_atom::{parse_rss_or_atom, ParsedFeed};
use crate::transport::{
    FetchNetworkPolicy, HttpFetchOutcome, HttpFetchRequest, SubscriptionHttpTransport,
};

const ACCEPT_FEED: &str =
    "application/feed+json, application/atom+xml, application/rss+xml, application/xml, text/xml;q=0.9, */*;q=0.5";
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);

/// Parse raw bytes of an RSS 2.0, RSS 1.0 (RDF), Atom 1.0, or JSON Feed 1.0/1.1 document.
pub fn parse_feed_payload(
    bytes: &[u8],
    http_content_type: &str,
    base_feed_url: &str,
    content_mode: FeedContentMode,
) -> Result<ParsedFeed> {
    if bytes.is_empty() {
        return Err(IwError::validation("feed", "feed payload is empty"));
    }
    if bytes.len() > limits::MAX_FEED_BYTES {
        return Err(IwError::validation(
            "feed",
            format!(
                "feed payload exceeds maximum {} bytes",
                limits::MAX_FEED_BYTES
            ),
        ));
    }

    let trimmed_start = bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
    let ct_lower = http_content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let looks_like_json = matches!(
        ct_lower.as_str(),
        "application/feed+json" | "application/json" | "text/json"
    ) || trimmed_start == Some(b'{');

    if looks_like_json {
        return parse_json_feed(bytes, base_feed_url, content_mode);
    }

    parse_rss_or_atom(bytes, http_content_type, base_feed_url, content_mode)
}

/// Unified [`SubscriptionConnector`] handling RSS 2.0, RSS 1.0, Atom 1.0, and JSON Feed
/// atop an injected [`SubscriptionHttpTransport`].
pub struct FeedConnector {
    transport: Arc<dyn SubscriptionHttpTransport>,
    kind: SubscriptionKind,
}

impl FeedConnector {
    #[must_use]
    pub fn new(transport: Arc<dyn SubscriptionHttpTransport>) -> Self {
        Self {
            transport,
            kind: SubscriptionKind::RssAtom,
        }
    }

    #[must_use]
    pub fn with_kind(
        transport: Arc<dyn SubscriptionHttpTransport>,
        kind: SubscriptionKind,
    ) -> Self {
        Self { transport, kind }
    }
}

impl SubscriptionConnector for FeedConnector {
    fn kind(&self) -> SubscriptionKind {
        self.kind
    }

    fn test_connection(
        &self,
        config_json: &Value,
        credential: Option<&SubscriptionCredential>,
    ) -> Result<ConnectionProbeResult> {
        let config = FeedSubscriptionConfig::from_value(config_json)?;
        let auth_header = credential
            .map(SubscriptionCredential::to_http_header)
            .transpose()?;
        let policy = if config.allow_private_network {
            FetchNetworkPolicy::AllowPrivateNoMetadata
        } else {
            FetchNetworkPolicy::PublicOnly
        };

        let outcome = self.transport.fetch(HttpFetchRequest {
            url: config.url,
            accept: ACCEPT_FEED.to_owned(),
            if_none_match: None,
            if_modified_since: None,
            auth_header,
            network_policy: policy,
            max_bytes: limits::MAX_FEED_BYTES,
            timeout: FETCH_TIMEOUT,
        })?;

        match outcome {
            HttpFetchOutcome::Ok {
                final_url,
                content_type,
                body,
                ..
            } => {
                let parsed =
                    parse_feed_payload(&body, &content_type, &final_url, config.content_mode)?;
                Ok(ConnectionProbeResult {
                    ok: true,
                    resolved_title: Some(parsed.title),
                    resolved_kind: parsed.kind,
                    sample_count: parsed.entries.len() as u32,
                    mailboxes: Vec::new(),
                })
            }
            HttpFetchOutcome::AuthFailed { status } => Err(IwError::new(
                ErrorCode::SubscriptionAuthError,
                format!("feed rejected authentication with HTTP {status}"),
            )),
            HttpFetchOutcome::Gone => Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "feed endpoint returned HTTP 410 Gone",
            )),
            HttpFetchOutcome::RateLimited { retry_after_sec } => Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                format!(
                    "feed endpoint rate-limited requests{}",
                    retry_after_sec
                        .map(|s| format!(" (retry after {s}s)"))
                        .unwrap_or_default()
                ),
            )),
            HttpFetchOutcome::NotModified => Ok(ConnectionProbeResult {
                ok: true,
                resolved_title: None,
                resolved_kind: self.kind,
                sample_count: 0,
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
        let config = FeedSubscriptionConfig::from_value(config_json)?;
        let feed_cursor = cursor.as_feed();
        let auth_header = credential
            .map(SubscriptionCredential::to_http_header)
            .transpose()?;
        let policy = if config.allow_private_network {
            FetchNetworkPolicy::AllowPrivateNoMetadata
        } else {
            FetchNetworkPolicy::PublicOnly
        };

        let outcome = self.transport.fetch(HttpFetchRequest {
            url: config.url,
            accept: ACCEPT_FEED.to_owned(),
            if_none_match: feed_cursor.etag,
            if_modified_since: feed_cursor.last_modified,
            auth_header,
            network_policy: policy,
            max_bytes: limits::MAX_FEED_BYTES,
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
                let parsed =
                    parse_feed_payload(&body, &content_type, &final_url, config.content_mode)?;
                let candidate_cursor = SyncCursor::from_feed(&FeedCursor {
                    etag,
                    last_modified,
                });
                Ok(FetchBatchOutcome::Entries {
                    entries: parsed.entries,
                    candidate_cursor,
                    permanent_redirect_url,
                    has_more: false,
                })
            }
        }
    }
}
