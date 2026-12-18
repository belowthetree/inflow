//! Configuration schema, presets catalog, security policies, and per-mailbox
//! IMAP cursors for read-only email subscriptions.

use std::collections::BTreeMap;

use inflow_domain::limits;
use inflow_domain::{IwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connector::SubscriptionFilterRules;
use crate::transport::FetchNetworkPolicy;

pub const DEFAULT_IMAP_PORT: u16 = 993;
pub const DEFAULT_EMAIL_LOOKBACK_DAYS: u32 = limits::DEFAULT_EMAIL_LOOKBACK_DAYS;
pub const MAX_EMAIL_LOOKBACK_DAYS: u32 = 365;
pub const DEFAULT_EMAIL_INITIAL_ITEMS: u32 = limits::DEFAULT_EMAIL_INITIAL_ITEMS;
pub const MAX_EMAIL_INITIAL_ITEMS: u32 = 200;
pub const MAX_EMAIL_MAILBOXES: usize = 32;
pub const MAX_HOST_LEN: usize = 253;

/// Transport security mode for IMAP4rev1 connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImapSecurity {
    /// Implicit TLS (IMAPS, typically port 993).
    #[default]
    Tls,
    /// Clear-text greeting followed by mandatory `STARTTLS` upgrade (typically port 143).
    StartTls,
    /// Plaintext IMAP permitted ONLY for loopback test targets with `allow_private_network = true`.
    PlaintextLocalOnly,
}

/// How safe email attachments are handled during ingestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailAttachmentPolicy {
    /// Record filename/MIME/size manifest in metadata only (default).
    #[default]
    Ignore,
    /// Save whitelisted attachments (<= 20 MiB, <= 10/email) as managed items and link metadata.
    SaveDocuments,
}

/// Built-in IMAP provider preset shared by backend validation and CLI helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmailImapPreset {
    pub id: &'static str,
    pub host: &'static str,
    pub port: u16,
    pub security: ImapSecurity,
    pub send_imap_id: bool,
}

pub const EMAIL_IMAP_PRESETS: &[EmailImapPreset] = &[
    EmailImapPreset {
        id: "qq",
        host: "imap.qq.com",
        port: 993,
        security: ImapSecurity::Tls,
        send_imap_id: false,
    },
    EmailImapPreset {
        id: "exmail",
        host: "imap.exmail.qq.com",
        port: 993,
        security: ImapSecurity::Tls,
        send_imap_id: false,
    },
    EmailImapPreset {
        id: "163",
        host: "imap.163.com",
        port: 993,
        security: ImapSecurity::Tls,
        send_imap_id: true,
    },
    EmailImapPreset {
        id: "126",
        host: "imap.126.com",
        port: 993,
        security: ImapSecurity::Tls,
        send_imap_id: true,
    },
    EmailImapPreset {
        id: "icloud",
        host: "imap.mail.me.com",
        port: 993,
        security: ImapSecurity::Tls,
        send_imap_id: false,
    },
    EmailImapPreset {
        id: "gmail",
        host: "imap.gmail.com",
        port: 993,
        security: ImapSecurity::Tls,
        send_imap_id: false,
    },
    EmailImapPreset {
        id: "fastmail",
        host: "imap.fastmail.com",
        port: 993,
        security: ImapSecurity::Tls,
        send_imap_id: false,
    },
];

/// Look up a built-in IMAP preset by case-insensitive ID.
#[must_use]
pub fn find_email_preset(id: &str) -> Option<&'static EmailImapPreset> {
    let norm = id.trim().to_ascii_lowercase();
    EMAIL_IMAP_PRESETS.iter().find(|p| p.id == norm)
}

const fn default_imap_port() -> u16 {
    DEFAULT_IMAP_PORT
}

fn default_mailboxes() -> Vec<String> {
    vec!["INBOX".to_owned()]
}

const fn default_lookback_days() -> u32 {
    DEFAULT_EMAIL_LOOKBACK_DAYS
}

const fn default_email_initial_items() -> u32 {
    DEFAULT_EMAIL_INITIAL_ITEMS
}

const fn default_true() -> bool {
    true
}

/// Non-secret configuration stored in `subscriptions.config_json` for `email_imap`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EmailImapConfig {
    pub host: String,
    #[serde(default = "default_imap_port")]
    pub port: u16,
    #[serde(default)]
    pub security: ImapSecurity,
    #[serde(default = "default_mailboxes")]
    pub mailboxes: Vec<String>,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default = "default_lookback_days")]
    pub lookback_days: u32,
    #[serde(default = "default_email_initial_items")]
    pub initial_max_items: u32,
    #[serde(default)]
    pub filters: SubscriptionFilterRules,
    #[serde(default = "default_true")]
    pub skip_auto_submitted: bool,
    #[serde(default)]
    pub attachment_policy: EmailAttachmentPolicy,
    #[serde(default)]
    pub save_inline_images: bool,
    #[serde(default)]
    pub send_imap_id: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
}

impl Default for EmailImapConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: DEFAULT_IMAP_PORT,
            security: ImapSecurity::Tls,
            mailboxes: default_mailboxes(),
            allow_private_network: false,
            lookback_days: DEFAULT_EMAIL_LOOKBACK_DAYS,
            initial_max_items: DEFAULT_EMAIL_INITIAL_ITEMS,
            filters: SubscriptionFilterRules::default(),
            skip_auto_submitted: true,
            attachment_policy: EmailAttachmentPolicy::Ignore,
            save_inline_images: false,
            send_imap_id: false,
            preset_id: None,
        }
    }
}

impl EmailImapConfig {
    pub fn from_value(value: &Value) -> Result<Self> {
        let mut parsed: Self = serde_json::from_value(value.clone()).map_err(|e| {
            IwError::validation("config", format!("invalid email IMAP config: {e}"))
        })?;
        parsed.validate()?;
        Ok(parsed)
    }

    pub fn validate(&mut self) -> Result<()> {
        let host = normalize_imap_host(&self.host)?;
        self.host = host;

        if self.port == 0 {
            return Err(IwError::validation(
                "emailConfig.port",
                "IMAP port must be between 1 and 65535",
            ));
        }

        if self.security == ImapSecurity::PlaintextLocalOnly
            && (!self.allow_private_network || !is_loopback_host(&self.host))
        {
            return Err(IwError::security_violation(
                "plaintext IMAP is permitted only for loopback hosts with allowPrivateNetwork enabled",
            ));
        }

        let mut cleaned_mailboxes = Vec::new();
        for raw in &self.mailboxes {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.contains(['\r', '\n', '\0']) {
                return Err(IwError::validation(
                    "emailConfig.mailboxes",
                    "mailbox name must not contain control characters",
                ));
            }
            let normalized = if trimmed.eq_ignore_ascii_case("INBOX") {
                "INBOX".to_owned()
            } else {
                trimmed.to_owned()
            };
            if !cleaned_mailboxes
                .iter()
                .any(|existing: &String| existing == &normalized)
            {
                cleaned_mailboxes.push(normalized);
            }
        }
        if cleaned_mailboxes.is_empty() {
            cleaned_mailboxes.push("INBOX".to_owned());
        }
        if cleaned_mailboxes.len() > MAX_EMAIL_MAILBOXES {
            return Err(IwError::validation(
                "emailConfig.mailboxes",
                format!("at most {MAX_EMAIL_MAILBOXES} mailboxes are allowed"),
            ));
        }
        self.mailboxes = cleaned_mailboxes;

        if self.lookback_days == 0 || self.lookback_days > MAX_EMAIL_LOOKBACK_DAYS {
            return Err(IwError::validation(
                "emailConfig.lookbackDays",
                format!("lookbackDays must be between 1 and {MAX_EMAIL_LOOKBACK_DAYS}"),
            ));
        }
        if self.initial_max_items == 0 || self.initial_max_items > MAX_EMAIL_INITIAL_ITEMS {
            return Err(IwError::validation(
                "emailConfig.initialMaxItems",
                format!("initialMaxItems must be between 1 and {MAX_EMAIL_INITIAL_ITEMS}"),
            ));
        }

        if let Some(ref mut preset) = self.preset_id {
            let trimmed = preset.trim().to_ascii_lowercase();
            if trimmed.is_empty() {
                self.preset_id = None;
            } else {
                *preset = trimmed;
            }
        }

        self.filters.normalize_and_validate()?;
        Ok(())
    }

    #[must_use]
    pub fn network_policy(&self) -> FetchNetworkPolicy {
        if self.allow_private_network {
            FetchNetworkPolicy::AllowPrivateNoMetadata
        } else {
            FetchNetworkPolicy::PublicOnly
        }
    }

    /// NetEase mail servers (163/126/yeah.net/188.com) reject client `EXAMINE`/`SELECT`
    /// unless IMAP `ID` (RFC 2971) is sent after login.
    #[must_use]
    pub fn should_send_imap_id(&self) -> bool {
        if self.send_imap_id {
            return true;
        }
        let lower = self.host.to_ascii_lowercase();
        ["163.com", "126.com", "yeah.net", "188.com"]
            .iter()
            .any(|dom| lower == *dom || lower.ends_with(&format!(".{dom}")))
    }
}

fn normalize_imap_host(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return Err(IwError::validation(
            "emailConfig.host",
            "IMAP server host must not be empty",
        ));
    }
    if trimmed.chars().count() > MAX_HOST_LEN {
        return Err(IwError::validation(
            "emailConfig.host",
            format!("IMAP server host exceeds {MAX_HOST_LEN} characters"),
        ));
    }
    if trimmed.contains("://")
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains(['/', '\\', '?', '#', '@'])
    {
        return Err(IwError::validation(
            "emailConfig.host",
            "IMAP server host must be a bare hostname or IP address without scheme or path",
        ));
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if unbracketed.is_empty() {
        return Err(IwError::validation(
            "emailConfig.host",
            "IMAP server host must not be empty",
        ));
    }
    Ok(unbracketed.to_ascii_lowercase())
}

#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    lower
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Independent IMAP synchronization cursor for one mailbox (`UIDVALIDITY` + `lastUid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EmailMailboxCursor {
    pub uid_validity: u32,
    pub last_uid: u32,
}

/// Per-mailbox cursor map persisted in `subscriptions.cursor_json` for `email_imap`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EmailCursor {
    pub mailboxes: BTreeMap<String, EmailMailboxCursor>,
}
