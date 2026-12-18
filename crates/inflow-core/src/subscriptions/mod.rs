//! Subscription settings, atomic sync/ingestion, power-aware scheduler service,
//! and `IwCore` facades.

pub mod facade;
pub mod ingest;
pub mod service;
pub mod settings;

pub use ingest::{
    sync_subscription_once, SyncExecutionResult, SUBSCRIPTION_FEED_PARSER_ID,
    SUBSCRIPTION_FEED_PARSER_VERSION, SUBSCRIPTION_FEED_SOURCE_APP,
};
pub use service::{SubscriptionRuntimeSnapshot, SubscriptionService};
pub use settings::{
    load_subscription_settings, load_subscription_settings_in, save_subscription_settings,
    SubscriptionSettings, SUBSCRIPTION_SETTINGS_KEY,
};
