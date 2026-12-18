//! Configuration and persistent cursor state for strictly read-only `local_maildir` subscriptions.

use std::collections::BTreeSet;
use std::path::Path;

use inflow_domain::limits;
use inflow_domain::{IwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connector::SubscriptionFilterRules;
use crate::email::config::{
    EmailAttachmentPolicy, DEFAULT_EMAIL_INITIAL_ITEMS, MAX_EMAIL_INITIAL_ITEMS,
};

const fn default_true() -> bool {
    true
}

const fn default_lookback_days() -> u32 {
    limits::DEFAULT_MAILDIR_LOOKBACK_DAYS
}

const fn default_initial_max_items() -> u32 {
    DEFAULT_EMAIL_INITIAL_ITEMS
}

/// Non-secret configuration stored in `subscriptions.config_json` for `local_maildir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalMaildirConfig {
    pub root_path: String,
    #[serde(default = "default_true")]
    pub include_subfolders: bool,
    #[serde(default = "default_lookback_days")]
    pub lookback_days: u32,
    #[serde(default = "default_initial_max_items")]
    pub initial_max_items: u32,
    #[serde(default)]
    pub filters: SubscriptionFilterRules,
    #[serde(default = "default_true")]
    pub skip_auto_submitted: bool,
    #[serde(default)]
    pub attachment_policy: EmailAttachmentPolicy,
    #[serde(default)]
    pub save_inline_images: bool,
}

impl Default for LocalMaildirConfig {
    fn default() -> Self {
        Self {
            root_path: String::new(),
            include_subfolders: true,
            lookback_days: default_lookback_days(),
            initial_max_items: default_initial_max_items(),
            filters: SubscriptionFilterRules::default(),
            skip_auto_submitted: true,
            attachment_policy: EmailAttachmentPolicy::Ignore,
            save_inline_images: false,
        }
    }
}

impl LocalMaildirConfig {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut parsed: Self = serde_json::from_value(value.clone()).map_err(|e| {
            IwError::validation("config", format!("invalid local_maildir config: {e}"))
        })?;
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn validate(&mut self) -> Result<()> {
        let trimmed = self.root_path.trim();
        if trimmed.is_empty() {
            return Err(IwError::validation(
                "localMaildirConfig.rootPath",
                "maildir directory path must not be empty",
            ));
        }
        if trimmed.contains(['\r', '\n', '\0']) {
            return Err(IwError::validation(
                "localMaildirConfig.rootPath",
                "maildir directory path must not contain control characters",
            ));
        }
        if trimmed.chars().count() > limits::MAX_MAILDIR_PATH_LENGTH {
            return Err(IwError::validation(
                "localMaildirConfig.rootPath",
                format!(
                    "maildir directory path must be at most {} characters",
                    limits::MAX_MAILDIR_PATH_LENGTH
                ),
            ));
        }
        if !Path::new(trimmed).is_absolute() {
            return Err(IwError::validation(
                "localMaildirConfig.rootPath",
                "maildir directory path must be an absolute local path",
            ));
        }
        self.root_path = trimmed.to_owned();

        if self.lookback_days > limits::MAX_MAILDIR_LOOKBACK_DAYS {
            return Err(IwError::validation(
                "localMaildirConfig.lookbackDays",
                format!(
                    "lookbackDays must be between 0 and {}",
                    limits::MAX_MAILDIR_LOOKBACK_DAYS
                ),
            ));
        }
        if self.initial_max_items == 0 || self.initial_max_items > MAX_EMAIL_INITIAL_ITEMS {
            return Err(IwError::validation(
                "localMaildirConfig.initialMaxItems",
                format!("initialMaxItems must be between 1 and {MAX_EMAIL_INITIAL_ITEMS}"),
            ));
        }

        self.filters.normalize_and_validate()?;
        Ok(())
    }
}

/// Bounded set of processed Maildir/`.eml` file hashes stored in `subscriptions.cursor_json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalMaildirCursor {
    pub seen_hashes: BTreeSet<String>,
}
