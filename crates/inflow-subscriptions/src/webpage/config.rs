//! Configuration and persistent cursor state for `web_page` subscriptions.

use inflow_domain::limits;
use inflow_domain::{IwError, Result};
use scraper::Selector;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connector::SubscriptionFilterRules;
use crate::url::normalize_http_url_trimmed;

/// How detected webpage changes are recorded in the user's library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebPageChangeMode {
    /// Update the single monitored library item in place, advancing its revision cleanly.
    #[default]
    UpdateInPlace,
    /// Create a distinct change-snapshot library item each time a significant change occurs.
    SnapshotPerChange,
}

const fn default_true() -> bool {
    true
}

const fn default_min_change_chars() -> u32 {
    limits::DEFAULT_WEBPAGE_MIN_CHANGE_CHARS
}

/// Non-secret configuration stored in `subscriptions.config_json` for `web_page`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebPageSubscriptionConfig {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub css_selector: Option<String>,
    #[serde(default)]
    pub exclude_selectors: Vec<String>,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    pub change_mode: WebPageChangeMode,
    #[serde(default = "default_true")]
    pub include_diff: bool,
    #[serde(default = "default_min_change_chars")]
    pub min_change_chars: u32,
    #[serde(default)]
    pub filters: SubscriptionFilterRules,
}

impl Default for WebPageSubscriptionConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            css_selector: None,
            exclude_selectors: Vec::new(),
            allow_private_network: false,
            change_mode: WebPageChangeMode::UpdateInPlace,
            include_diff: true,
            min_change_chars: default_min_change_chars(),
            filters: SubscriptionFilterRules::default(),
        }
    }
}

impl WebPageSubscriptionConfig {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut parsed: Self = serde_json::from_value(value.clone())
            .map_err(|e| IwError::validation("config", format!("invalid web_page config: {e}")))?;
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn validate(&mut self) -> Result<()> {
        self.url = normalize_http_url_trimmed(&self.url)?;

        self.css_selector = match self.css_selector.take() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    validate_css_selector(trimmed, "webPageConfig.cssSelector")?;
                    Some(trimmed.to_owned())
                }
            }
            None => None,
        };

        let mut cleaned_excludes = Vec::with_capacity(self.exclude_selectors.len());
        for raw in &self.exclude_selectors {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            validate_css_selector(trimmed, "webPageConfig.excludeSelectors")?;
            if !cleaned_excludes.iter().any(|existing| existing == trimmed) {
                cleaned_excludes.push(trimmed.to_owned());
            }
        }
        if cleaned_excludes.len() > limits::MAX_WEBPAGE_EXCLUDE_SELECTORS {
            return Err(IwError::validation(
                "webPageConfig.excludeSelectors",
                format!(
                    "excludeSelectors may contain at most {} selectors",
                    limits::MAX_WEBPAGE_EXCLUDE_SELECTORS
                ),
            ));
        }
        self.exclude_selectors = cleaned_excludes;

        if self.min_change_chars > limits::MAX_WEBPAGE_MIN_CHANGE_CHARS {
            return Err(IwError::validation(
                "webPageConfig.minChangeChars",
                format!(
                    "minChangeChars must be between 0 and {}",
                    limits::MAX_WEBPAGE_MIN_CHANGE_CHARS
                ),
            ));
        }

        self.filters.normalize_and_validate()?;
        Ok(())
    }
}

fn validate_css_selector(raw: &str, field: &str) -> Result<()> {
    if raw.contains(['\r', '\n', '\0']) {
        return Err(IwError::validation(
            field,
            "CSS selector must not contain control characters",
        ));
    }
    if raw.chars().count() > limits::MAX_WEBPAGE_SELECTOR_LENGTH {
        return Err(IwError::validation(
            field,
            format!(
                "CSS selector must be at most {} characters",
                limits::MAX_WEBPAGE_SELECTOR_LENGTH
            ),
        ));
    }
    Selector::parse(raw)
        .map_err(|_| IwError::validation(field, format!("invalid CSS selector `{raw}`")))?;
    Ok(())
}

pub(crate) const MAX_WEBPAGE_TAIL_SNAPSHOT_CHARS: usize = 16_000;

/// Persisted HTTP conditional cache + previous normalized text snapshot in `subscriptions.cursor_json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebPageCursor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_content_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_snapshot_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_tail_snapshot_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_title: Option<String>,
    pub change_seq: u32,
}

impl WebPageCursor {
    /// Return a cursor keeping the existing content baseline while refreshing HTTP cache validators.
    #[must_use]
    pub fn with_refreshed_http_headers(
        &self,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Self {
        let mut next = self.clone();
        next.etag = etag;
        next.last_modified = last_modified;
        next
    }
}

/// Bound stored head snapshot text on a clean line boundary so `cursor_json` never
/// grows without bound and lines aren't clipped mid-sentence.
#[must_use]
pub(crate) fn clamp_snapshot_text(text: &str) -> String {
    if text.chars().count() <= limits::MAX_WEBPAGE_SNAPSHOT_CHARS {
        return text.to_owned();
    }
    let prefix: String = text
        .chars()
        .take(limits::MAX_WEBPAGE_SNAPSHOT_CHARS)
        .collect();
    if let Some(nl) = prefix.rfind('\n') {
        if nl > prefix.len() / 2 {
            return prefix[..nl].trim_end_matches(['\r', '\n']).to_owned();
        }
    }
    prefix
}

/// Bound stored tail snapshot text on a clean line boundary so additions at the bottom
/// of long webpages diff accurately against a stable suffix anchor.
#[must_use]
pub(crate) fn clamp_tail_snapshot_text(text: &str) -> String {
    let total = text.chars().count();
    if total <= MAX_WEBPAGE_TAIL_SNAPSHOT_CHARS {
        return text.to_owned();
    }
    let suffix: String = text
        .chars()
        .skip(total - MAX_WEBPAGE_TAIL_SNAPSHOT_CHARS)
        .collect();
    if let Some(nl) = suffix.find('\n') {
        if suffix.len() - nl > suffix.len() / 2 {
            return suffix[nl + 1..].trim_start_matches(['\r', '\n']).to_owned();
        }
    }
    suffix
}

/// Return bounded non-overlapping head and optional tail snapshots (tail is `Some` iff
/// the page exceeded [`limits::MAX_WEBPAGE_SNAPSHOT_CHARS`]).
#[must_use]
pub(crate) fn snapshot_windows(text: &str) -> (String, Option<String>) {
    let total_chars = text.chars().count();
    if total_chars <= limits::MAX_WEBPAGE_SNAPSHOT_CHARS {
        return (text.to_owned(), None);
    }
    let head = clamp_snapshot_text(text);
    let after_head = text
        .get(head.len()..)
        .unwrap_or("")
        .trim_start_matches(['\r', '\n']);
    let tail = if after_head.chars().count() <= MAX_WEBPAGE_TAIL_SNAPSHOT_CHARS {
        after_head.to_owned()
    } else {
        clamp_tail_snapshot_text(text)
    };
    (head, Some(tail))
}
