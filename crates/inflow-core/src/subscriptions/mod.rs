//! Subscription settings, atomic sync/ingestion, Rustls IMAP transport,
//! power-aware scheduler service, and `IwCore` facades.

pub mod digest;
pub mod facade;
pub mod imap_transport;
pub mod ingest;
pub mod service;
pub mod settings;

pub use digest::{
    run_subscription_digest_once, DigestExecutionResult, SUBSCRIPTION_DIGEST_PARSER_ID,
    SUBSCRIPTION_DIGEST_PARSER_VERSION, SUBSCRIPTION_DIGEST_SOURCE_APP,
    SUBSCRIPTION_DIGEST_URI_PREFIX,
};
pub use imap_transport::RustlsImapTransport;
pub use inflow_subscriptions::{find_email_preset, EmailImapPreset, EMAIL_IMAP_PRESETS};
pub use ingest::{
    sync_subscription_once, SyncExecutionResult, SUBSCRIPTION_EMAIL_PARSER_ID,
    SUBSCRIPTION_EMAIL_PARSER_VERSION, SUBSCRIPTION_EMAIL_SOURCE_APP, SUBSCRIPTION_FEED_PARSER_ID,
    SUBSCRIPTION_FEED_PARSER_VERSION, SUBSCRIPTION_FEED_SOURCE_APP, SUBSCRIPTION_WEBPAGE_PARSER_ID,
    SUBSCRIPTION_WEBPAGE_PARSER_VERSION, SUBSCRIPTION_WEBPAGE_SOURCE_APP,
};
pub use service::{SubscriptionRuntimeSnapshot, SubscriptionService};
pub use settings::{
    load_subscription_settings, load_subscription_settings_in, save_subscription_settings,
    SubscriptionSettings, SUBSCRIPTION_SETTINGS_KEY,
};
