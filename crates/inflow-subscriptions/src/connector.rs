//! Shared subscription connector traits, configuration schemas, cursors, and
//! normalized fetched entries.

use std::fmt;

use chrono::{DateTime, Utc};
use inflow_domain::enums::{ItemType, SubscriptionKind};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How a Feed connector obtains full article text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedContentMode {
    /// Use full content / summary included in the feed payload (default).
    #[default]
    FeedContent,
    /// Write the feed summary at revision 1 and force-enqueue `FetchWebpage`
    /// (`fetch_webpage:subscription:`) to extract the full webpage at revision 2.
    FullArticle,
}

/// Keyword and sender filtering rules applied before ingesting fetched entries.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubscriptionFilterRules {
    pub include_keywords: Vec<String>,
    pub exclude_keywords: Vec<String>,
    pub allowed_senders: Vec<String>,
    pub blocked_senders: Vec<String>,
    pub require_list_unsubscribe: bool,
}

impl SubscriptionFilterRules {
    pub fn normalize_and_validate(&mut self) -> Result<()> {
        normalize_keyword_list(&mut self.include_keywords, "filters.includeKeywords")?;
        normalize_keyword_list(&mut self.exclude_keywords, "filters.excludeKeywords")?;
        normalize_keyword_list(&mut self.allowed_senders, "filters.allowedSenders")?;
        normalize_keyword_list(&mut self.blocked_senders, "filters.blockedSenders")?;
        Ok(())
    }
}

fn normalize_keyword_list(items: &mut Vec<String>, field: &str) -> Result<()> {
    let mut cleaned = Vec::with_capacity(items.len());
    for raw in items.iter() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > limits::MAX_SUBSCRIPTION_FILTER_KEYWORD_LENGTH {
            return Err(IwError::validation(
                field,
                format!(
                    "{field} entries must be at most {} characters",
                    limits::MAX_SUBSCRIPTION_FILTER_KEYWORD_LENGTH
                ),
            ));
        }
        if !cleaned
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            cleaned.push(trimmed.to_owned());
        }
    }
    if cleaned.len() > limits::MAX_SUBSCRIPTION_FILTER_KEYWORDS {
        return Err(IwError::validation(
            field,
            format!(
                "{field} may contain at most {} entries",
                limits::MAX_SUBSCRIPTION_FILTER_KEYWORDS
            ),
        ));
    }
    *items = cleaned;
    Ok(())
}

/// Non-secret configuration stored in `subscriptions.config_json` for RSS/Atom/JSON feeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedSubscriptionConfig {
    pub url: String,
    #[serde(default)]
    pub content_mode: FeedContentMode,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    pub filters: SubscriptionFilterRules,
    #[serde(default = "default_feed_initial_items")]
    pub initial_max_items: u32,
    #[serde(default)]
    pub follow_item_updates: bool,
}

const fn default_feed_initial_items() -> u32 {
    limits::DEFAULT_SUBSCRIPTION_INITIAL_ITEMS
}

impl FeedSubscriptionConfig {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut parsed: Self = serde_json::from_value(value.clone())
            .map_err(|e| IwError::validation("config", format!("invalid feed config: {e}")))?;
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn validate(&mut self) -> Result<()> {
        self.url = crate::url::normalize_http_url_trimmed(&self.url)?;
        self.filters.normalize_and_validate()?;
        if self.initial_max_items == 0
            || self.initial_max_items > limits::MAX_SUBSCRIPTION_INITIAL_ITEMS
        {
            return Err(IwError::validation(
                "initialMaxItems",
                format!(
                    "initialMaxItems must be between 1 and {}",
                    limits::MAX_SUBSCRIPTION_INITIAL_ITEMS
                ),
            ));
        }
        Ok(())
    }
}

/// Encrypted credential decrypted in-process from `secrets.json`.
///
/// Custom [`fmt::Debug`] deliberately redacts secret strings so credentials never
/// appear in logs or diagnostics.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubscriptionCredential {
    HttpBearer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        header_name: Option<String>,
        token: String,
    },
    HttpBasic {
        username: String,
        password: String,
    },
    ImapPassword {
        username: String,
        password: String,
    },
}

impl fmt::Debug for SubscriptionCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpBearer { header_name, .. } => f
                .debug_struct("HttpBearer")
                .field("header_name", header_name)
                .field("token", &"[redacted]")
                .finish(),
            Self::HttpBasic { .. } => f
                .debug_struct("HttpBasic")
                .field("username", &"[redacted]")
                .field("password", &"[redacted]")
                .finish(),
            Self::ImapPassword { .. } => f
                .debug_struct("ImapPassword")
                .field("username", &"[redacted]")
                .field("password", &"[redacted]")
                .finish(),
        }
    }
}

impl SubscriptionCredential {
    /// Serialize into compact single-line JSON suitable for `SecretFile::write_subscription_secret`.
    pub fn to_secret_json(&self) -> Result<String> {
        serde_json::to_string(self)
            .map_err(|_| IwError::validation("credential", "invalid subscription credential"))
    }

    pub fn from_secret_json(raw: &str) -> Result<Self> {
        serde_json::from_str(raw).map_err(|_| {
            IwError::new(
                inflow_domain::ErrorCode::SecretStoreError,
                "corrupt subscription credential",
            )
        })
    }

    /// Validate that the credential matches `kind` and contains well-formed secret material.
    pub fn validate_for_kind(&self, kind: SubscriptionKind) -> Result<()> {
        match (kind, self) {
            (SubscriptionKind::EmailImap, Self::ImapPassword { username, password }) => {
                if username.trim().is_empty()
                    || contains_crlf(username)
                    || password.is_empty()
                    || contains_crlf(password)
                {
                    return Err(IwError::validation(
                        "credential",
                        "IMAP username and app password must be non-empty without control characters",
                    ));
                }
                Ok(())
            }
            (SubscriptionKind::EmailImap, _) => Err(IwError::validation(
                "credential",
                "email_imap subscriptions require imap_password credentials",
            )),
            (
                SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed | SubscriptionKind::WebPage,
                Self::ImapPassword { .. },
            ) => Err(IwError::validation(
                "credential",
                "HTTP subscriptions require http_bearer or http_basic credentials",
            )),
            (
                SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed | SubscriptionKind::WebPage,
                Self::HttpBearer { .. } | Self::HttpBasic { .. },
            ) => {
                let _ = self.to_http_header()?;
                Ok(())
            }
            (SubscriptionKind::LocalMaildir, _) => Err(IwError::validation(
                "credential",
                "local_maildir subscriptions do not accept credentials",
            )),
        }
    }

    /// Build the `(header_name, header_value)` pair sent on HTTP requests.
    pub fn to_http_header(&self) -> Result<(String, String)> {
        match self {
            Self::HttpBearer { header_name, token } => {
                let trimmed_token = token.trim();
                if trimmed_token.is_empty() {
                    return Err(IwError::validation("token", "token must not be empty"));
                }
                let header = header_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Authorization");
                if !is_valid_http_header_name(header) || contains_crlf(trimmed_token) {
                    return Err(IwError::validation(
                        "credential",
                        "HTTP header name or token contains invalid characters",
                    ));
                }
                let value = if header.eq_ignore_ascii_case("authorization")
                    && !trimmed_token.contains(' ')
                {
                    format!("Bearer {trimmed_token}")
                } else {
                    trimmed_token.to_owned()
                };
                Ok((header.to_owned(), value))
            }
            Self::HttpBasic { username, password } => {
                if username.trim().is_empty() || contains_crlf(username) || contains_crlf(password)
                {
                    return Err(IwError::validation(
                        "credential",
                        "HTTP Basic username or password is invalid",
                    ));
                }
                if username.contains(':') {
                    return Err(IwError::validation(
                        "username",
                        "HTTP Basic username must not contain ':'",
                    ));
                }
                let encoded = base64_encode(format!("{username}:{password}").as_bytes());
                Ok(("Authorization".to_owned(), format!("Basic {encoded}")))
            }
            Self::ImapPassword { .. } => Err(IwError::validation(
                "credential",
                "IMAP password credential cannot be converted into an HTTP Authorization header",
            )),
        }
    }
}

fn contains_crlf(s: &str) -> bool {
    s.contains(['\r', '\n', '\0'])
}

fn is_valid_http_header_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Conditional HTTP cache state persisted in `subscriptions.cursor_json` for feeds.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeedCursor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

/// Opaque protocol cursor persisted as JSON on `subscriptions.cursor_json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncCursor {
    pub state_json: Value,
}

impl SyncCursor {
    #[must_use]
    pub fn from_raw_json(raw: &str) -> Self {
        let state_json = serde_json::from_str(raw).unwrap_or_else(|_| serde_json::json!({}));
        Self { state_json }
    }

    #[must_use]
    pub fn as_feed(&self) -> FeedCursor {
        serde_json::from_value(self.state_json.clone()).unwrap_or_default()
    }

    #[must_use]
    pub fn from_feed(feed: &FeedCursor) -> Self {
        Self {
            state_json: serde_json::to_value(feed).unwrap_or_else(|_| serde_json::json!({})),
        }
    }

    #[must_use]
    pub fn as_email(&self) -> crate::email::EmailCursor {
        serde_json::from_value(self.state_json.clone()).unwrap_or_default()
    }

    #[must_use]
    pub fn from_email(email: &crate::email::EmailCursor) -> Self {
        Self {
            state_json: serde_json::to_value(email).unwrap_or_else(|_| serde_json::json!({})),
        }
    }

    #[must_use]
    pub fn as_webpage(&self) -> crate::webpage::WebPageCursor {
        serde_json::from_value(self.state_json.clone()).unwrap_or_default()
    }

    #[must_use]
    pub fn from_webpage(webpage: &crate::webpage::WebPageCursor) -> Self {
        Self {
            state_json: serde_json::to_value(webpage).unwrap_or_else(|_| serde_json::json!({})),
        }
    }

    #[must_use]
    pub fn as_maildir(&self) -> crate::maildir::LocalMaildirCursor {
        serde_json::from_value(self.state_json.clone()).unwrap_or_default()
    }

    #[must_use]
    pub fn from_maildir(maildir: &crate::maildir::LocalMaildirCursor) -> Self {
        Self {
            state_json: serde_json::to_value(maildir).unwrap_or_else(|_| serde_json::json!({})),
        }
    }

    #[must_use]
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(&self.state_json).unwrap_or_else(|_| "{}".to_owned())
    }
}

/// Safe email attachment extracted by an email connector for optional document storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedAttachment {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub content_id: Option<String>,
    pub is_inline: bool,
}

/// Execution-context sizing passed to [`SubscriptionConnector::fetch_incremental`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncFetchOptions {
    pub is_initial_sync: bool,
    pub batch_limit: u32,
    /// Optional byte cap across raw + retained batch payloads (defaults to connector ceiling).
    pub max_batch_bytes: Option<usize>,
}

impl Default for SyncFetchOptions {
    fn default() -> Self {
        Self {
            is_initial_sync: false,
            batch_limit: limits::MAX_SUBSCRIPTION_ITEMS_PER_SYNC,
            max_batch_bytes: None,
        }
    }
}

/// One normalized entry yielded by a connector before deduplication & ingest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedEntry {
    pub external_id: String,
    pub content_hash: String,
    pub title: String,
    pub body_markdown: String,
    pub summary: Option<String>,
    pub canonical_url: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub author: Option<String>,
    pub item_type: ItemType,
    pub needs_full_fetch: bool,
    pub metadata: JsonMap,
    pub attachments: Vec<FetchedAttachment>,
}

/// Short entry preview surfaced when discovering candidate feeds from a website URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredEntryPreview {
    pub title: String,
    pub url: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
}

/// Candidate subscription source discovered from a URL or direct feed probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredFeed {
    pub feed_url: String,
    pub kind: SubscriptionKind,
    pub title: String,
    pub site_url: Option<String>,
    pub sample_entries: Vec<DiscoveredEntryPreview>,
}

/// Connectivity probe output returned by [`SubscriptionConnector::test_connection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionProbeResult {
    pub ok: bool,
    pub resolved_title: Option<String>,
    pub resolved_kind: SubscriptionKind,
    pub sample_count: u32,
    pub mailboxes: Vec<String>,
}

/// Protocol outcome returned by [`SubscriptionConnector::fetch_incremental`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchBatchOutcome {
    Entries {
        entries: Vec<FetchedEntry>,
        candidate_cursor: SyncCursor,
        permanent_redirect_url: Option<String>,
        has_more: bool,
    },
    NotModified,
    Gone,
    RateLimited {
        retry_after_sec: Option<u64>,
    },
    AuthFailed {
        status: u16,
    },
}

/// Common connector contract implemented per external protocol (`FeedConnector`, `EmailImapConnector`, future `WebPage`).
pub trait SubscriptionConnector: Send + Sync {
    fn kind(&self) -> SubscriptionKind;

    fn test_connection(
        &self,
        config_json: &Value,
        credential: Option<&SubscriptionCredential>,
    ) -> Result<ConnectionProbeResult>;

    fn fetch_incremental(
        &self,
        config_json: &Value,
        cursor: &SyncCursor,
        credential: Option<&SubscriptionCredential>,
        options: &SyncFetchOptions,
    ) -> Result<FetchBatchOutcome>;
}
