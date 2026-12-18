//! Validated persistent settings for automatic external subscription polling
//! and power-aware scheduling (`app_metadata["subscription_settings"]`, v1).

use inflow_domain::enums::{
    CloudPolicy, SecurityLevel, SubscriptionAutoPipelineMode, SubscriptionKind,
};
use inflow_domain::limits;
use inflow_domain::{IwError, Result};
use inflow_storage::db::{self, Connection, Db};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::core::{default_cloud_policy, ensure_private_stays_local};

/// Key inside `app_metadata`.
pub const SUBSCRIPTION_SETTINGS_KEY: &str = "subscription_settings";
/// Persisted JSON schema version.
pub const SUBSCRIPTION_SETTINGS_VERSION: u32 = 1;

const MAX_SUBSCRIPTION_POLL_SEC: u32 = 86_400;
const MAX_CONCURRENT_SYNCS: u32 = 8;

/// Persisted user configuration governing subscription scheduling, power gating,
/// and defaults applied when adding new subscriptions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionSettings {
    #[serde(default = "default_true", alias = "enabled")]
    pub enabled: bool,
    #[serde(
        default = "default_poll_interval_sec",
        alias = "default_poll_interval_sec"
    )]
    pub default_poll_interval_sec: u32,
    #[serde(
        default = "default_max_items_per_sync",
        alias = "default_max_items_per_sync"
    )]
    pub default_max_items_per_sync: u32,
    #[serde(
        default = "default_auto_pipeline_mode",
        alias = "default_auto_pipeline_mode"
    )]
    pub default_auto_pipeline_mode: SubscriptionAutoPipelineMode,
    #[serde(default = "default_security_normal", alias = "default_security_level")]
    pub default_security_level: SecurityLevel,
    #[serde(default = "default_cloud_allowed", alias = "default_cloud_policy")]
    pub default_cloud_policy: CloudPolicy,
    #[serde(default, alias = "pause_on_battery")]
    pub pause_on_battery: bool,
    #[serde(default = "default_true", alias = "pause_on_energy_saver")]
    pub pause_on_energy_saver: bool,
    #[serde(
        default = "default_max_concurrent_syncs",
        alias = "max_concurrent_syncs"
    )]
    pub max_concurrent_syncs: u32,
}

const fn default_true() -> bool {
    true
}

const fn default_poll_interval_sec() -> u32 {
    limits::DEFAULT_FEED_POLL_SEC
}

const fn default_max_items_per_sync() -> u32 {
    20
}

const fn default_auto_pipeline_mode() -> SubscriptionAutoPipelineMode {
    SubscriptionAutoPipelineMode::FollowGlobal
}

const fn default_security_normal() -> SecurityLevel {
    SecurityLevel::Normal
}

const fn default_cloud_allowed() -> CloudPolicy {
    CloudPolicy::CloudAllowed
}

const fn default_max_concurrent_syncs() -> u32 {
    2
}

impl Default for SubscriptionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            default_poll_interval_sec: limits::DEFAULT_FEED_POLL_SEC,
            default_max_items_per_sync: 20,
            default_auto_pipeline_mode: SubscriptionAutoPipelineMode::FollowGlobal,
            default_security_level: SecurityLevel::Normal,
            default_cloud_policy: CloudPolicy::CloudAllowed,
            pause_on_battery: false,
            pause_on_energy_saver: true,
            max_concurrent_syncs: 2,
        }
    }
}

impl SubscriptionSettings {
    /// Default poll interval for newly created subscriptions of `kind`.
    #[must_use]
    pub fn default_poll_interval_for(&self, kind: SubscriptionKind) -> u32 {
        match kind {
            SubscriptionKind::EmailImap | SubscriptionKind::LocalMaildir => {
                limits::DEFAULT_EMAIL_POLL_SEC
            }
            SubscriptionKind::WebPage => limits::DEFAULT_WEBPAGE_POLL_SEC,
            SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
                self.default_poll_interval_sec
            }
        }
    }

    /// Validate and normalize every knob, enforcing non-`Secret` security and
    /// `private => local_only`.
    pub fn validate(&self) -> Result<Self> {
        if !(limits::MIN_SUBSCRIPTION_POLL_SEC..=MAX_SUBSCRIPTION_POLL_SEC)
            .contains(&self.default_poll_interval_sec)
        {
            return Err(IwError::validation(
                "defaultPollIntervalSec",
                format!(
                    "defaultPollIntervalSec must be between {} and {}",
                    limits::MIN_SUBSCRIPTION_POLL_SEC,
                    MAX_SUBSCRIPTION_POLL_SEC
                ),
            ));
        }
        if self.default_max_items_per_sync == 0
            || self.default_max_items_per_sync > limits::MAX_SUBSCRIPTION_ITEMS_PER_SYNC
        {
            return Err(IwError::validation(
                "defaultMaxItemsPerSync",
                format!(
                    "defaultMaxItemsPerSync must be between 1 and {}",
                    limits::MAX_SUBSCRIPTION_ITEMS_PER_SYNC
                ),
            ));
        }
        if self.default_security_level == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "subscriptions cannot default to security_level = secret",
            )
            .with_detail("field", "defaultSecurityLevel"));
        }
        ensure_private_stays_local(self.default_security_level, self.default_cloud_policy)?;

        if self.max_concurrent_syncs == 0 || self.max_concurrent_syncs > MAX_CONCURRENT_SYNCS {
            return Err(IwError::validation(
                "maxConcurrentSyncs",
                format!("maxConcurrentSyncs must be between 1 and {MAX_CONCURRENT_SYNCS}"),
            ));
        }
        Ok(self.clone())
    }

    /// Resolve effective `(security_level, cloud_policy)` for a newly created subscription.
    pub fn resolve_item_policies(
        &self,
        security_override: Option<SecurityLevel>,
        cloud_override: Option<CloudPolicy>,
    ) -> Result<(SecurityLevel, CloudPolicy)> {
        let sec = security_override.unwrap_or(self.default_security_level);
        if sec == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "subscriptions do not support security_level = secret",
            )
            .with_detail("field", "securityLevel"));
        }
        let cloud = cloud_override.unwrap_or_else(|| {
            if sec == self.default_security_level {
                self.default_cloud_policy
            } else {
                default_cloud_policy(sec)
            }
        });
        ensure_private_stays_local(sec, cloud)?;
        Ok((sec, cloud))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredSubscriptionSettings {
    version: u32,
    #[serde(flatten)]
    settings: SubscriptionSettings,
}

/// Load subscription settings inside an existing read/write connection.
pub fn load_subscription_settings_in(conn: &Connection) -> Result<SubscriptionSettings> {
    let raw = db::read_metadata(conn, SUBSCRIPTION_SETTINGS_KEY)?;
    let Some(raw) = raw else {
        return Ok(SubscriptionSettings::default());
    };
    let Ok(stored) = serde_json::from_str::<StoredSubscriptionSettings>(&raw) else {
        return Ok(SubscriptionSettings::default());
    };
    if stored.version != SUBSCRIPTION_SETTINGS_VERSION {
        return Ok(SubscriptionSettings::default());
    }
    Ok(stored
        .settings
        .validate()
        .unwrap_or_else(|_| SubscriptionSettings::default()))
}

/// Load persisted subscription settings, falling back to defaults when missing/corrupt.
pub fn load_subscription_settings(db_handle: &Db) -> Result<SubscriptionSettings> {
    db_handle.snapshot(load_subscription_settings_in)
}

/// Validate and persist subscription settings inside `app_metadata`.
pub fn save_subscription_settings(
    db_handle: &Db,
    input: &SubscriptionSettings,
) -> Result<SubscriptionSettings> {
    let validated = input.validate()?;
    let envelope = StoredSubscriptionSettings {
        version: SUBSCRIPTION_SETTINGS_VERSION,
        settings: validated.clone(),
    };
    let encoded = serde_json::to_string(&envelope).map_err(|e| {
        IwError::internal(format!("failed to serialize subscription settings: {e}"))
    })?;
    db_handle.write(|tx| db::write_metadata(tx, SUBSCRIPTION_SETTINGS_KEY, &encoded))?;
    Ok(validated)
}
