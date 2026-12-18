//! Persistence primitives for external subscriptions, deduplication/ownership
//! ledger rows, and sync run audit history (`subscriptions`, `subscription_items`,
//! `subscription_runs`, schema v15).
//!
//! All write operations take a `&Transaction` so callers compose them inside a
//! single `Db::write` unit; read helpers take `&Connection` (which `&Transaction`
//! also derefs to) and chunk key lookups at 500 parameters.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use inflow_domain::enums::{
    CloudPolicy, SecurityLevel, SourceKind, SubscriptionAutoPipelineMode,
    SubscriptionDigestCadence, SubscriptionDigestGenerationMode, SubscriptionDigestRunStatus,
    SubscriptionDigestScopeKind, SubscriptionKind, SubscriptionRunStatus, SubscriptionRunTrigger,
    SubscriptionStatus,
};
use inflow_domain::ids::ItemId;
use inflow_domain::limits;
use inflow_domain::{IwError, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, Transaction};
use uuid::Uuid;

use crate::db::{
    storage_error, ts_from_micros, ts_from_micros_opt, ts_to_micros, ts_to_micros_opt,
};

const BATCH_SIZE: usize = 500;

const SUBSCRIPTION_COLUMNS: &str = "id, kind, name, enabled, status, config_json, cursor_json, \
    poll_interval_sec, security_level, cloud_policy, default_category, default_tags_json, \
    auto_pipeline_mode, max_items_per_sync, last_synced_at, next_sync_at, consecutive_failures, \
    backoff_until, last_error_code, last_error_message, created_at, updated_at";

const SUBSCRIPTION_ITEM_COLUMNS: &str =
    "id, subscription_id, external_key, content_hash, item_id, \
    ownership, published_at, first_seen_at, last_seen_at, status";

const SUBSCRIPTION_RUN_COLUMNS: &str = "id, subscription_id, trigger, status, fetched_count, \
    ingested_count, deduped_count, filtered_count, error_code, error_message, started_at, \
    finished_at, duration_ms";

const SUBSCRIPTION_DIGEST_COLUMNS: &str = "id, name, enabled, scope_kind, \
    scope_subscription_ids_json, scope_value, cadence, schedule_hour, schedule_minute, \
    schedule_weekday, tz_offset_minutes, max_source_items, skip_when_empty, custom_prompt, \
    security_level, cloud_policy, output_category, output_tags_json, last_run_at, \
    last_window_end_at, next_run_at, last_digest_item_id, last_error_code, last_error_message, \
    created_at, updated_at";

const SUBSCRIPTION_DIGEST_RUN_COLUMNS: &str = "id, digest_id, trigger, status, generation_mode, \
    window_start_at, window_end_at, source_item_count, cited_item_count, excluded_private_count, \
    digest_item_id, model_id, error_code, error_message, started_at, finished_at, duration_ms";

/// Whether a `subscription_items` ledger row owns a newly created `Item` or
/// merely links to a pre-existing / shared `Item` (e.g. cross-feed URL dedup).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubscriptionItemOwnership {
    Created,
    LinkedExisting,
}

impl SubscriptionItemOwnership {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::LinkedExisting => "linked_existing",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim() {
            "created" => Ok(Self::Created),
            "linked_existing" => Ok(Self::LinkedExisting),
            other => Err(IwError::validation(
                "ownership",
                format!("unknown subscription_items.ownership: {other}"),
            )),
        }
    }
}

/// Disposition recorded in `subscription_items` so duplicates, user deletions,
/// and bounded initial-window skips are never re-imported unexpectedly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubscriptionItemStatus {
    Ingested,
    Filtered,
    DeletedByUser,
    SkippedInitial,
}

impl SubscriptionItemStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ingested => "ingested",
            Self::Filtered => "filtered",
            Self::DeletedByUser => "deleted_by_user",
            Self::SkippedInitial => "skipped_initial",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim() {
            "ingested" => Ok(Self::Ingested),
            "filtered" => Ok(Self::Filtered),
            "deleted_by_user" => Ok(Self::DeletedByUser),
            "skipped_initial" => Ok(Self::SkippedInitial),
            other => Err(IwError::validation(
                "status",
                format!("unknown subscription_items.status: {other}"),
            )),
        }
    }
}

/// Persisted row from `subscriptions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionRecord {
    pub id: String,
    pub kind: SubscriptionKind,
    pub name: String,
    pub enabled: bool,
    pub status: SubscriptionStatus,
    pub config_json: String,
    pub cursor_json: String,
    pub poll_interval_sec: u32,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub default_category: Option<String>,
    pub default_tags: Vec<String>,
    pub auto_pipeline_mode: SubscriptionAutoPipelineMode,
    pub max_items_per_sync: u32,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub next_sync_at: Option<DateTime<Utc>>,
    pub consecutive_failures: u32,
    pub backoff_until: Option<DateTime<Utc>>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Scheduler / sync state fields updated in-place after a sync attempt.
#[derive(Debug, Clone)]
pub struct SubscriptionSyncStatePatch {
    pub id: String,
    pub status: SubscriptionStatus,
    pub config_json: Option<String>,
    pub cursor_json: String,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub next_sync_at: Option<DateTime<Utc>>,
    pub consecutive_failures: u32,
    pub backoff_until: Option<DateTime<Utc>>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Persisted row from `subscription_items`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionItemRecord {
    pub id: String,
    pub subscription_id: String,
    pub external_key: String,
    pub content_hash: String,
    pub item_id: Option<ItemId>,
    pub ownership: SubscriptionItemOwnership,
    pub published_at: Option<DateTime<Utc>>,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub status: SubscriptionItemStatus,
}

/// Persisted row from `subscription_runs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionRunRecord {
    pub id: String,
    pub subscription_id: String,
    pub trigger: SubscriptionRunTrigger,
    pub status: SubscriptionRunStatus,
    pub fetched_count: u32,
    pub ingested_count: u32,
    pub deduped_count: u32,
    pub filtered_count: u32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i64>,
}

/// Terminal update for one `subscription_runs` row.
#[derive(Debug, Clone)]
pub struct FinishSubscriptionRun {
    pub id: String,
    pub status: SubscriptionRunStatus,
    pub fetched_count: u32,
    pub ingested_count: u32,
    pub deduped_count: u32,
    pub filtered_count: u32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub finished_at: DateTime<Utc>,
    pub duration_ms: i64,
}

/// Ownership-verified deletion plan produced before deleting a subscription
/// with `delete_ingested_items = true`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubscriptionItemDeletionPlan {
    pub deletable_exclusive_item_ids: Vec<ItemId>,
    pub retained_shared_count: u64,
}

fn validate_uuid(raw: &str, field: &str) -> Result<String> {
    let parsed = Uuid::parse_str(raw.trim())
        .map_err(|_| IwError::validation(field, format!("{field} must be a valid UUID")))?;
    Ok(parsed.hyphenated().to_string())
}

fn validate_json_object(raw: &str, field: &str) -> Result<()> {
    let parsed: serde_json::Value = serde_json::from_str(raw)
        .map_err(|_| IwError::validation(field, format!("{field} must be valid JSON")))?;
    if !parsed.is_object() {
        return Err(IwError::validation(
            field,
            format!("{field} must be a JSON object"),
        ));
    }
    Ok(())
}

pub fn validate_subscription_record(record: &SubscriptionRecord) -> Result<()> {
    validate_uuid(&record.id, "id")?;
    let trimmed_name = record.name.trim();
    if trimmed_name.is_empty()
        || trimmed_name.chars().count() > limits::MAX_SUBSCRIPTION_NAME_LENGTH
    {
        return Err(IwError::validation(
            "name",
            format!(
                "name must be 1..={} characters",
                limits::MAX_SUBSCRIPTION_NAME_LENGTH
            ),
        ));
    }
    if record.poll_interval_sec < limits::MIN_SUBSCRIPTION_POLL_SEC {
        return Err(IwError::validation(
            "poll_interval_sec",
            format!(
                "poll_interval_sec must be at least {}",
                limits::MIN_SUBSCRIPTION_POLL_SEC
            ),
        ));
    }
    if record.max_items_per_sync == 0
        || record.max_items_per_sync > limits::MAX_SUBSCRIPTION_ITEMS_PER_SYNC
    {
        return Err(IwError::validation(
            "max_items_per_sync",
            format!(
                "max_items_per_sync must be between 1 and {}",
                limits::MAX_SUBSCRIPTION_ITEMS_PER_SYNC
            ),
        ));
    }
    if record.security_level == SecurityLevel::Secret {
        return Err(IwError::secret_not_supported(
            "subscriptions cannot use security_level = secret",
        )
        .with_detail("field", "security_level"));
    }
    if record.security_level == SecurityLevel::Private
        && record.cloud_policy == CloudPolicy::CloudAllowed
    {
        return Err(IwError::validation(
            "cloud_policy",
            "private subscriptions must use cloud_policy = local_only",
        )
        .with_detail("reason", "private_requires_local_only"));
    }
    if record.default_tags.len() > limits::MAX_TAGS {
        return Err(IwError::validation(
            "default_tags",
            format!("default_tags may have at most {} items", limits::MAX_TAGS),
        ));
    }
    validate_json_object(&record.config_json, "config_json")?;
    validate_json_object(&record.cursor_json, "cursor_json")?;
    Ok(())
}

fn validate_subscription_item_record(record: &SubscriptionItemRecord) -> Result<()> {
    validate_uuid(&record.id, "id")?;
    validate_uuid(&record.subscription_id, "subscription_id")?;
    if record.external_key.is_empty()
        || record.external_key.len() > limits::MAX_SUBSCRIPTION_EXTERNAL_KEY_LENGTH
    {
        return Err(IwError::validation(
            "external_key",
            format!(
                "external_key must be 1..={} bytes",
                limits::MAX_SUBSCRIPTION_EXTERNAL_KEY_LENGTH
            ),
        ));
    }
    if record.content_hash.len() != 64 {
        return Err(IwError::validation(
            "content_hash",
            "content_hash must be a 64-character hex string",
        ));
    }
    Ok(())
}

fn subscription_from_row(row: &Row<'_>) -> Result<SubscriptionRecord> {
    let id: String = row
        .get("id")
        .map_err(|e| storage_error("read subscription.id", &e))?;
    let kind_raw: String = row
        .get("kind")
        .map_err(|e| storage_error("read subscription.kind", &e))?;
    let status_raw: String = row
        .get("status")
        .map_err(|e| storage_error("read subscription.status", &e))?;
    let sec_raw: String = row
        .get("security_level")
        .map_err(|e| storage_error("read subscription.security_level", &e))?;
    let cloud_raw: String = row
        .get("cloud_policy")
        .map_err(|e| storage_error("read subscription.cloud_policy", &e))?;
    let tags_raw: String = row
        .get("default_tags_json")
        .map_err(|e| storage_error("read subscription.default_tags_json", &e))?;
    let pipeline_raw: String = row
        .get("auto_pipeline_mode")
        .map_err(|e| storage_error("read subscription.auto_pipeline_mode", &e))?;

    let default_tags: Vec<String> = serde_json::from_str(&tags_raw)
        .map_err(|_| IwError::storage("corrupt subscription default_tags_json"))?;

    Ok(SubscriptionRecord {
        id,
        kind: SubscriptionKind::parse(&kind_raw, "kind")?,
        name: row
            .get("name")
            .map_err(|e| storage_error("read subscription.name", &e))?,
        enabled: row
            .get::<_, i64>("enabled")
            .map_err(|e| storage_error("read subscription.enabled", &e))?
            != 0,
        status: SubscriptionStatus::parse(&status_raw, "status")?,
        config_json: row
            .get("config_json")
            .map_err(|e| storage_error("read subscription.config_json", &e))?,
        cursor_json: row
            .get("cursor_json")
            .map_err(|e| storage_error("read subscription.cursor_json", &e))?,
        poll_interval_sec: u32::try_from(
            row.get::<_, i64>("poll_interval_sec")
                .map_err(|e| storage_error("read subscription.poll_interval_sec", &e))?,
        )
        .map_err(|_| IwError::storage("negative poll_interval_sec"))?,
        security_level: SecurityLevel::parse(&sec_raw, "security_level")?,
        cloud_policy: CloudPolicy::parse(&cloud_raw, "cloud_policy")?,
        default_category: row
            .get("default_category")
            .map_err(|e| storage_error("read subscription.default_category", &e))?,
        default_tags,
        auto_pipeline_mode: SubscriptionAutoPipelineMode::parse(
            &pipeline_raw,
            "auto_pipeline_mode",
        )?,
        max_items_per_sync: u32::try_from(
            row.get::<_, i64>("max_items_per_sync")
                .map_err(|e| storage_error("read subscription.max_items_per_sync", &e))?,
        )
        .map_err(|_| IwError::storage("negative max_items_per_sync"))?,
        last_synced_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("last_synced_at")
                .map_err(|e| storage_error("read subscription.last_synced_at", &e))?,
        )?,
        next_sync_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("next_sync_at")
                .map_err(|e| storage_error("read subscription.next_sync_at", &e))?,
        )?,
        consecutive_failures: u32::try_from(
            row.get::<_, i64>("consecutive_failures")
                .map_err(|e| storage_error("read subscription.consecutive_failures", &e))?,
        )
        .map_err(|_| IwError::storage("negative consecutive_failures"))?,
        backoff_until: ts_from_micros_opt(
            row.get::<_, Option<i64>>("backoff_until")
                .map_err(|e| storage_error("read subscription.backoff_until", &e))?,
        )?,
        last_error_code: row
            .get("last_error_code")
            .map_err(|e| storage_error("read subscription.last_error_code", &e))?,
        last_error_message: row
            .get("last_error_message")
            .map_err(|e| storage_error("read subscription.last_error_message", &e))?,
        created_at: ts_from_micros(
            row.get::<_, i64>("created_at")
                .map_err(|e| storage_error("read subscription.created_at", &e))?,
        )?,
        updated_at: ts_from_micros(
            row.get::<_, i64>("updated_at")
                .map_err(|e| storage_error("read subscription.updated_at", &e))?,
        )?,
    })
}

fn subscription_item_from_row(row: &Row<'_>) -> Result<SubscriptionItemRecord> {
    let item_raw: Option<String> = row
        .get("item_id")
        .map_err(|e| storage_error("read subscription_item.item_id", &e))?;
    let ownership_raw: String = row
        .get("ownership")
        .map_err(|e| storage_error("read subscription_item.ownership", &e))?;
    let status_raw: String = row
        .get("status")
        .map_err(|e| storage_error("read subscription_item.status", &e))?;

    Ok(SubscriptionItemRecord {
        id: row
            .get("id")
            .map_err(|e| storage_error("read subscription_item.id", &e))?,
        subscription_id: row
            .get("subscription_id")
            .map_err(|e| storage_error("read subscription_item.subscription_id", &e))?,
        external_key: row
            .get("external_key")
            .map_err(|e| storage_error("read subscription_item.external_key", &e))?,
        content_hash: row
            .get("content_hash")
            .map_err(|e| storage_error("read subscription_item.content_hash", &e))?,
        item_id: match item_raw {
            None => None,
            Some(raw) => Some(ItemId::parse(&raw, "item_id")?),
        },
        ownership: SubscriptionItemOwnership::parse(&ownership_raw)?,
        published_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("published_at")
                .map_err(|e| storage_error("read subscription_item.published_at", &e))?,
        )?,
        first_seen_at: ts_from_micros(
            row.get::<_, i64>("first_seen_at")
                .map_err(|e| storage_error("read subscription_item.first_seen_at", &e))?,
        )?,
        last_seen_at: ts_from_micros(
            row.get::<_, i64>("last_seen_at")
                .map_err(|e| storage_error("read subscription_item.last_seen_at", &e))?,
        )?,
        status: SubscriptionItemStatus::parse(&status_raw)?,
    })
}

fn subscription_run_from_row(row: &Row<'_>) -> Result<SubscriptionRunRecord> {
    let trigger_raw: String = row
        .get("trigger")
        .map_err(|e| storage_error("read subscription_run.trigger", &e))?;
    let status_raw: String = row
        .get("status")
        .map_err(|e| storage_error("read subscription_run.status", &e))?;
    Ok(SubscriptionRunRecord {
        id: row
            .get("id")
            .map_err(|e| storage_error("read subscription_run.id", &e))?,
        subscription_id: row
            .get("subscription_id")
            .map_err(|e| storage_error("read subscription_run.subscription_id", &e))?,
        trigger: SubscriptionRunTrigger::parse(&trigger_raw, "trigger")?,
        status: SubscriptionRunStatus::parse(&status_raw, "status")?,
        fetched_count: u32::try_from(
            row.get::<_, i64>("fetched_count")
                .map_err(|e| storage_error("read subscription_run.fetched_count", &e))?,
        )
        .map_err(|_| IwError::storage("negative fetched_count"))?,
        ingested_count: u32::try_from(
            row.get::<_, i64>("ingested_count")
                .map_err(|e| storage_error("read subscription_run.ingested_count", &e))?,
        )
        .map_err(|_| IwError::storage("negative ingested_count"))?,
        deduped_count: u32::try_from(
            row.get::<_, i64>("deduped_count")
                .map_err(|e| storage_error("read subscription_run.deduped_count", &e))?,
        )
        .map_err(|_| IwError::storage("negative deduped_count"))?,
        filtered_count: u32::try_from(
            row.get::<_, i64>("filtered_count")
                .map_err(|e| storage_error("read subscription_run.filtered_count", &e))?,
        )
        .map_err(|_| IwError::storage("negative filtered_count"))?,
        error_code: row
            .get("error_code")
            .map_err(|e| storage_error("read subscription_run.error_code", &e))?,
        error_message: row
            .get("error_message")
            .map_err(|e| storage_error("read subscription_run.error_message", &e))?,
        started_at: ts_from_micros(
            row.get::<_, i64>("started_at")
                .map_err(|e| storage_error("read subscription_run.started_at", &e))?,
        )?,
        finished_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("finished_at")
                .map_err(|e| storage_error("read subscription_run.finished_at", &e))?,
        )?,
        duration_ms: row
            .get("duration_ms")
            .map_err(|e| storage_error("read subscription_run.duration_ms", &e))?,
    })
}

/// Insert a validated subscription row.
pub fn insert_subscription(tx: &Transaction<'_>, record: &SubscriptionRecord) -> Result<()> {
    validate_subscription_record(record)?;
    let tags_json = serde_json::to_string(&record.default_tags)
        .map_err(|e| IwError::storage(format!("serialize default_tags: {e}")))?;
    tx.execute(
        &format!(
            "INSERT INTO subscriptions ({SUBSCRIPTION_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)"
        ),
        params![
            record.id,
            record.kind.as_str(),
            record.name.trim(),
            i64::from(record.enabled),
            record.status.as_str(),
            record.config_json,
            record.cursor_json,
            i64::from(record.poll_interval_sec),
            record.security_level.as_str(),
            record.cloud_policy.as_str(),
            record.default_category.as_deref(),
            tags_json,
            record.auto_pipeline_mode.as_str(),
            i64::from(record.max_items_per_sync),
            ts_to_micros_opt(record.last_synced_at),
            ts_to_micros_opt(record.next_sync_at),
            i64::from(record.consecutive_failures),
            ts_to_micros_opt(record.backoff_until),
            record.last_error_code.as_deref(),
            record.last_error_message.as_deref(),
            ts_to_micros(record.created_at),
            ts_to_micros(record.updated_at),
        ],
    )
    .map_err(|error| storage_error("failed to insert subscription", &error))?;
    Ok(())
}

/// Fetch one subscription by id.
pub fn get_subscription(conn: &Connection, id: &str) -> Result<Option<SubscriptionRecord>> {
    let id = validate_uuid(id, "subscription_id")?;
    let sql = format!("SELECT {SUBSCRIPTION_COLUMNS} FROM subscriptions WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare get_subscription", &error))?;
    let mut rows = stmt
        .query(params![id])
        .map_err(|error| storage_error("failed to query subscription", &error))?;
    let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read subscription row", &error))?
    else {
        return Ok(None);
    };
    subscription_from_row(row).map(Some)
}

/// List every configured subscription ordered stably by creation time and id.
pub fn list_subscriptions(conn: &Connection) -> Result<Vec<SubscriptionRecord>> {
    let sql =
        format!("SELECT {SUBSCRIPTION_COLUMNS} FROM subscriptions ORDER BY created_at ASC, id ASC");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare list_subscriptions", &error))?;
    let mut rows = stmt
        .query([])
        .map_err(|error| storage_error("failed to query subscriptions", &error))?;
    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to iterate subscriptions", &error))?
    {
        out.push(subscription_from_row(row)?);
    }
    Ok(out)
}

/// Replace editable settings and state of an existing subscription.
pub fn update_subscription(tx: &Transaction<'_>, record: &SubscriptionRecord) -> Result<bool> {
    validate_subscription_record(record)?;
    let tags_json = serde_json::to_string(&record.default_tags)
        .map_err(|e| IwError::storage(format!("serialize default_tags: {e}")))?;
    let updated = tx
        .execute(
            "UPDATE subscriptions
             SET kind = ?2,
                 name = ?3,
                 enabled = ?4,
                 status = ?5,
                 config_json = ?6,
                 cursor_json = ?7,
                 poll_interval_sec = ?8,
                 security_level = ?9,
                 cloud_policy = ?10,
                 default_category = ?11,
                 default_tags_json = ?12,
                 auto_pipeline_mode = ?13,
                 max_items_per_sync = ?14,
                 last_synced_at = ?15,
                 next_sync_at = ?16,
                 consecutive_failures = ?17,
                 backoff_until = ?18,
                 last_error_code = ?19,
                 last_error_message = ?20,
                 updated_at = ?21
             WHERE id = ?1",
            params![
                record.id,
                record.kind.as_str(),
                record.name.trim(),
                i64::from(record.enabled),
                record.status.as_str(),
                record.config_json,
                record.cursor_json,
                i64::from(record.poll_interval_sec),
                record.security_level.as_str(),
                record.cloud_policy.as_str(),
                record.default_category.as_deref(),
                tags_json,
                record.auto_pipeline_mode.as_str(),
                i64::from(record.max_items_per_sync),
                ts_to_micros_opt(record.last_synced_at),
                ts_to_micros_opt(record.next_sync_at),
                i64::from(record.consecutive_failures),
                ts_to_micros_opt(record.backoff_until),
                record.last_error_code.as_deref(),
                record.last_error_message.as_deref(),
                ts_to_micros(record.updated_at),
            ],
        )
        .map_err(|error| storage_error("failed to update subscription", &error))?;
    Ok(updated > 0)
}

/// Update runtime sync state & cursor after a sync attempt without touching
/// user-edited configuration unless `config_json` changed (e.g. HTTP 301).
pub fn update_subscription_sync_state(
    tx: &Transaction<'_>,
    patch: &SubscriptionSyncStatePatch,
) -> Result<bool> {
    let id = validate_uuid(&patch.id, "subscription_id")?;
    validate_json_object(&patch.cursor_json, "cursor_json")?;
    if let Some(cfg) = patch.config_json.as_deref() {
        validate_json_object(cfg, "config_json")?;
    }
    let updated = tx
        .execute(
            "UPDATE subscriptions
             SET status = ?2,
                 config_json = COALESCE(?3, config_json),
                 cursor_json = ?4,
                 last_synced_at = ?5,
                 next_sync_at = ?6,
                 consecutive_failures = ?7,
                 backoff_until = ?8,
                 last_error_code = ?9,
                 last_error_message = ?10,
                 updated_at = ?11
             WHERE id = ?1",
            params![
                id,
                patch.status.as_str(),
                patch.config_json.as_deref(),
                patch.cursor_json,
                ts_to_micros_opt(patch.last_synced_at),
                ts_to_micros_opt(patch.next_sync_at),
                i64::from(patch.consecutive_failures),
                ts_to_micros_opt(patch.backoff_until),
                patch.last_error_code.as_deref(),
                patch.last_error_message.as_deref(),
                ts_to_micros(patch.updated_at),
            ],
        )
        .map_err(|error| storage_error("failed to update subscription sync state", &error))?;
    Ok(updated > 0)
}

/// Delete one subscription row (`subscription_items` and `subscription_runs`
/// cascade automatically).
pub fn delete_subscription(tx: &Transaction<'_>, id: &str) -> Result<bool> {
    let id = validate_uuid(id, "subscription_id")?;
    let deleted = tx
        .execute("DELETE FROM subscriptions WHERE id = ?1", params![id])
        .map_err(|error| storage_error("failed to delete subscription", &error))?;
    Ok(deleted > 0)
}

/// Fetch one ledger row by `(subscription_id, external_key)`.
pub fn get_subscription_item(
    conn: &Connection,
    subscription_id: &str,
    external_key: &str,
) -> Result<Option<SubscriptionItemRecord>> {
    let subscription_id = validate_uuid(subscription_id, "subscription_id")?;
    let sql = format!(
        "SELECT {SUBSCRIPTION_ITEM_COLUMNS}
         FROM subscription_items
         WHERE subscription_id = ?1 AND external_key = ?2"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare get_subscription_item", &error))?;
    let mut rows = stmt
        .query(params![subscription_id, external_key])
        .map_err(|error| storage_error("failed to query subscription_item", &error))?;
    let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read subscription_item", &error))?
    else {
        return Ok(None);
    };
    subscription_item_from_row(row).map(Some)
}

/// Batch-read `subscription_items` for a set of `external_key` values (chunks of 500).
pub fn subscription_items_by_keys(
    conn: &Connection,
    subscription_id: &str,
    keys: &[String],
) -> Result<HashMap<String, SubscriptionItemRecord>> {
    let mut result = HashMap::new();
    if keys.is_empty() {
        return Ok(result);
    }
    let subscription_id = validate_uuid(subscription_id, "subscription_id")?;
    for chunk in keys.chunks(BATCH_SIZE) {
        let placeholders: String = (0..chunk.len())
            .map(|idx| format!("?{}", idx + 2))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {SUBSCRIPTION_ITEM_COLUMNS}
             FROM subscription_items
             WHERE subscription_id = ?1 AND external_key IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql).map_err(|error| {
            storage_error("failed to prepare subscription_items_by_keys", &error)
        })?;
        let mut bind: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
        bind.push(&subscription_id);
        for key in chunk {
            bind.push(key);
        }
        let mut rows = stmt
            .query(params_from_iter(bind))
            .map_err(|error| storage_error("failed to query subscription_items_by_keys", &error))?;
        while let Some(row) = rows
            .next()
            .map_err(|error| storage_error("failed to read batched subscription_item", &error))?
        {
            let record = subscription_item_from_row(row)?;
            result.insert(record.external_key.clone(), record);
        }
    }
    Ok(result)
}

/// Insert or update a `subscription_items` ledger entry on `(subscription_id, external_key)`.
pub fn upsert_subscription_item(
    tx: &Transaction<'_>,
    record: &SubscriptionItemRecord,
) -> Result<()> {
    validate_subscription_item_record(record)?;
    let item_id_str = record.item_id.map(|id| id.to_string());
    tx.execute(
        &format!(
            "INSERT INTO subscription_items ({SUBSCRIPTION_ITEM_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(subscription_id, external_key) DO UPDATE SET
                 content_hash = excluded.content_hash,
                 item_id = excluded.item_id,
                 ownership = excluded.ownership,
                 published_at = excluded.published_at,
                 last_seen_at = excluded.last_seen_at,
                 status = excluded.status"
        ),
        params![
            record.id,
            record.subscription_id,
            record.external_key,
            record.content_hash,
            item_id_str.as_deref(),
            record.ownership.as_str(),
            ts_to_micros_opt(record.published_at),
            ts_to_micros(record.first_seen_at),
            ts_to_micros(record.last_seen_at),
            record.status.as_str(),
        ],
    )
    .map_err(|error| storage_error("failed to upsert subscription_item", &error))?;
    Ok(())
}

/// Mark every subscription ledger entry referencing `item_id` as `deleted_by_user`
/// so future sync passes will never resurrect a user-deleted item.
pub fn mark_subscription_items_deleted_for_item(
    tx: &Transaction<'_>,
    item_id: ItemId,
    now: DateTime<Utc>,
) -> Result<u64> {
    let changed = tx
        .execute(
            "UPDATE subscription_items
             SET status = 'deleted_by_user', last_seen_at = ?2
             WHERE item_id = ?1 AND status <> 'deleted_by_user'",
            params![item_id.to_string(), ts_to_micros(now)],
        )
        .map_err(|error| {
            storage_error(
                "failed to mark subscription_items as deleted_by_user",
                &error,
            )
        })?;
    Ok(u64::try_from(changed).unwrap_or(0))
}

/// Compute which active `items` may be soft-deleted when deleting `subscription_id`
/// with `delete_ingested_items = true`:
/// * Only items whose ledger row has `ownership = 'created'` AND has zero references
///   from any other subscription are eligible for deletion;
/// * Shared items and `linked_existing` items (including user-captured items) are
///   counted in `retained_shared_count` and preserved.
pub fn plan_subscription_item_deletion(
    conn: &Connection,
    subscription_id: &str,
) -> Result<SubscriptionItemDeletionPlan> {
    let subscription_id = validate_uuid(subscription_id, "subscription_id")?;
    let mut stmt = conn
        .prepare(
            "SELECT si.item_id, si.ownership,
                    (SELECT COUNT(*) FROM subscription_items other
                     WHERE other.item_id = si.item_id
                       AND other.subscription_id <> ?1) AS other_refs,
                    (i.deleted_at IS NULL) AS is_active
             FROM subscription_items si
             JOIN items i ON i.id = si.item_id
             WHERE si.subscription_id = ?1
               AND si.item_id IS NOT NULL",
        )
        .map_err(|error| storage_error("failed to plan subscription item deletion", &error))?;
    let mut rows = stmt
        .query(params![subscription_id])
        .map_err(|error| storage_error("failed to query subscription deletion plan", &error))?;
    let mut plan = SubscriptionItemDeletionPlan::default();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read deletion plan row", &error))?
    {
        let is_active: i64 = row
            .get(3)
            .map_err(|error| storage_error("read plan.is_active", &error))?;
        if is_active == 0 {
            continue;
        }
        let item_raw: String = row
            .get(0)
            .map_err(|error| storage_error("read plan.item_id", &error))?;
        let ownership_raw: String = row
            .get(1)
            .map_err(|error| storage_error("read plan.ownership", &error))?;
        let other_refs: i64 = row
            .get(2)
            .map_err(|error| storage_error("read plan.other_refs", &error))?;
        let ownership = SubscriptionItemOwnership::parse(&ownership_raw)?;
        if ownership == SubscriptionItemOwnership::Created && other_refs == 0 {
            plan.deletable_exclusive_item_ids
                .push(ItemId::parse(&item_raw, "item_id")?);
        } else {
            plan.retained_shared_count = plan.retained_shared_count.saturating_add(1);
        }
    }
    Ok(plan)
}

/// Check whether each referenced active `item_id` is still active (`deleted_at IS NULL`).
pub fn active_item_ids(conn: &Connection, ids: &[ItemId]) -> Result<HashMap<ItemId, bool>> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    for chunk in ids.chunks(BATCH_SIZE) {
        let placeholders: String = (0..chunk.len())
            .map(|idx| format!("?{}", idx + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT id, (deleted_at IS NULL) AS is_active FROM items WHERE id IN ({placeholders})"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|error| storage_error("failed to prepare active_item_ids", &error))?;
        let owned: Vec<String> = chunk.iter().map(|id| id.to_string()).collect();
        let mut rows = stmt
            .query(params_from_iter(owned.iter()))
            .map_err(|error| storage_error("failed to query active_item_ids", &error))?;
        while let Some(row) = rows
            .next()
            .map_err(|error| storage_error("failed to read active_item_ids row", &error))?
        {
            let id_raw: String = row
                .get(0)
                .map_err(|error| storage_error("read active_item.id", &error))?;
            let is_active: i64 = row
                .get(1)
                .map_err(|error| storage_error("read active_item.is_active", &error))?;
            out.insert(ItemId::parse(&id_raw, "item_id")?, is_active != 0);
        }
    }
    Ok(out)
}

/// Batch count of active ingested items per subscription (zero N+1).
pub fn ingested_counts_by_subscription(conn: &Connection) -> Result<HashMap<String, u64>> {
    let mut stmt = conn
        .prepare(
            "SELECT si.subscription_id, COUNT(*)
             FROM subscription_items si
             JOIN items i ON i.id = si.item_id
             WHERE si.status = 'ingested' AND i.deleted_at IS NULL
             GROUP BY si.subscription_id",
        )
        .map_err(|error| storage_error("failed to count ingested subscription items", &error))?;
    let mut rows = stmt
        .query([])
        .map_err(|error| storage_error("failed to query ingested counts", &error))?;
    let mut out = HashMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read ingested count row", &error))?
    {
        let sub_id: String = row
            .get(0)
            .map_err(|error| storage_error("read count.subscription_id", &error))?;
        let count: i64 = row
            .get(1)
            .map_err(|error| storage_error("read count.value", &error))?;
        out.insert(sub_id, u64::try_from(count).unwrap_or(0));
    }
    Ok(out)
}

/// Insert a new sync run audit row (typically in `running` state).
pub fn insert_subscription_run(tx: &Transaction<'_>, run: &SubscriptionRunRecord) -> Result<()> {
    validate_uuid(&run.id, "id")?;
    validate_uuid(&run.subscription_id, "subscription_id")?;
    tx.execute(
        &format!(
            "INSERT INTO subscription_runs ({SUBSCRIPTION_RUN_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)"
        ),
        params![
            run.id,
            run.subscription_id,
            run.trigger.as_str(),
            run.status.as_str(),
            i64::from(run.fetched_count),
            i64::from(run.ingested_count),
            i64::from(run.deduped_count),
            i64::from(run.filtered_count),
            run.error_code.as_deref(),
            run.error_message.as_deref(),
            ts_to_micros(run.started_at),
            ts_to_micros_opt(run.finished_at),
            run.duration_ms,
        ],
    )
    .map_err(|error| storage_error("failed to insert subscription_run", &error))?;
    Ok(())
}

/// Finalize a sync run row with terminal counts and status.
pub fn finish_subscription_run(
    tx: &Transaction<'_>,
    patch: &FinishSubscriptionRun,
) -> Result<bool> {
    let id = validate_uuid(&patch.id, "run_id")?;
    let updated = tx
        .execute(
            "UPDATE subscription_runs
             SET status = ?2,
                 fetched_count = ?3,
                 ingested_count = ?4,
                 deduped_count = ?5,
                 filtered_count = ?6,
                 error_code = ?7,
                 error_message = ?8,
                 finished_at = ?9,
                 duration_ms = ?10
             WHERE id = ?1",
            params![
                id,
                patch.status.as_str(),
                i64::from(patch.fetched_count),
                i64::from(patch.ingested_count),
                i64::from(patch.deduped_count),
                i64::from(patch.filtered_count),
                patch.error_code.as_deref(),
                patch.error_message.as_deref(),
                ts_to_micros(patch.finished_at),
                patch.duration_ms.max(0),
            ],
        )
        .map_err(|error| storage_error("failed to finish subscription_run", &error))?;
    Ok(updated > 0)
}

/// Fetch a single sync run row directly by its primary key.
pub fn get_subscription_run(
    conn: &Connection,
    run_id: &str,
) -> Result<Option<SubscriptionRunRecord>> {
    let run_id = validate_uuid(run_id, "run_id")?;
    let sql = format!("SELECT {SUBSCRIPTION_RUN_COLUMNS} FROM subscription_runs WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare get_subscription_run", &error))?;
    let mut rows = stmt
        .query(params![run_id])
        .map_err(|error| storage_error("failed to query subscription_run", &error))?;
    let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read subscription_run", &error))?
    else {
        return Ok(None);
    };
    subscription_run_from_row(row).map(Some)
}

/// Prune historical runs beyond the newest `keep` rows for one subscription,
/// never deleting in-flight `running` rows.
pub fn prune_subscription_runs(
    tx: &Transaction<'_>,
    subscription_id: &str,
    keep: usize,
) -> Result<u64> {
    let subscription_id = validate_uuid(subscription_id, "subscription_id")?;
    let keep_i64 = i64::try_from(keep).unwrap_or(i64::MAX);
    let deleted = tx
        .execute(
            "DELETE FROM subscription_runs
             WHERE subscription_id = ?1
               AND status <> 'running'
               AND id NOT IN (
                   SELECT id FROM subscription_runs
                   WHERE subscription_id = ?1
                   ORDER BY started_at DESC, id DESC
                   LIMIT ?2
               )",
            params![subscription_id, keep_i64],
        )
        .map_err(|error| storage_error("failed to prune subscription_runs", &error))?;
    Ok(u64::try_from(deleted).unwrap_or(0))
}

/// Paginated list of run history rows for one subscription, newest first.
pub fn list_subscription_runs(
    conn: &Connection,
    subscription_id: &str,
    limit: u32,
    offset: u32,
) -> Result<Vec<SubscriptionRunRecord>> {
    let subscription_id = validate_uuid(subscription_id, "subscription_id")?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let clamped = limit.min(limits::MAX_SUBSCRIPTION_RUN_HISTORY as u32);
    let sql = format!(
        "SELECT {SUBSCRIPTION_RUN_COLUMNS}
         FROM subscription_runs
         WHERE subscription_id = ?1
         ORDER BY started_at DESC, id DESC
         LIMIT ?2 OFFSET ?3"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare list_subscription_runs", &error))?;
    let mut rows = stmt
        .query(params![
            subscription_id,
            i64::from(clamped),
            i64::from(offset)
        ])
        .map_err(|error| storage_error("failed to query list_subscription_runs", &error))?;
    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to iterate subscription_runs", &error))?
    {
        out.push(subscription_run_from_row(row)?);
    }
    Ok(out)
}

/// Batch read the latest run record per subscription (zero N+1).
pub fn latest_runs_by_subscription(
    conn: &Connection,
) -> Result<HashMap<String, SubscriptionRunRecord>> {
    let sql = format!(
        "SELECT {SUBSCRIPTION_RUN_COLUMNS} FROM (
             SELECT {SUBSCRIPTION_RUN_COLUMNS},
                    ROW_NUMBER() OVER (
                        PARTITION BY subscription_id
                        ORDER BY started_at DESC, id DESC
                    ) AS rn
             FROM subscription_runs
         )
         WHERE rn = 1"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare latest_runs_by_subscription", &error))?;
    let mut rows = stmt
        .query([])
        .map_err(|error| storage_error("failed to query latest_runs_by_subscription", &error))?;
    let mut out = HashMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to iterate latest_runs_by_subscription", &error))?
    {
        let run = subscription_run_from_row(row)?;
        out.insert(run.subscription_id.clone(), run);
    }
    Ok(out)
}

/// Read the latest `last_seen_at` or check if `subscription_id` exists quickly.
pub fn subscription_exists(conn: &Connection, id: &str) -> Result<bool> {
    let id = validate_uuid(id, "subscription_id")?;
    conn.query_row(
        "SELECT 1 FROM subscriptions WHERE id = ?1",
        params![id],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
    .map_err(|error| storage_error("failed to check subscription existence", &error))
}

/// Look up an existing active (`deleted_at IS NULL`) library item carrying a
/// matching `(kind, uri_or_path)` source reference (used for cross-subscription URL
/// and normalized `email:<message_id>` deduplication).
pub fn find_active_item_by_source_uri(
    conn: &Connection,
    kind: SourceKind,
    uri: &str,
) -> Result<Option<ItemId>> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT i.id
             FROM sources s
             JOIN items i ON i.id = s.item_id
             WHERE s.kind = ?1
               AND s.uri_or_path = ?2
               AND i.deleted_at IS NULL
             ORDER BY i.created_at ASC
             LIMIT 1",
            params![kind.as_str(), trimmed],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to look up active item by source URI", &error))?;
    match raw {
        Some(id_str) => Ok(Some(ItemId::parse(&id_str, "item_id")?)),
        None => Ok(None),
    }
}

/// Look up an existing active (`deleted_at IS NULL`) library item carrying a
/// `sources.kind = 'url'` reference with the exact normalized URI.
pub fn find_active_item_by_url_source(conn: &Connection, uri: &str) -> Result<Option<ItemId>> {
    find_active_item_by_source_uri(conn, SourceKind::Url, uri)
}

/// Look up active managed child attachment items created for the given email parent items.
pub fn find_email_child_attachment_items(
    conn: &Connection,
    parent_ids: &[ItemId],
) -> Result<Vec<ItemId>> {
    if parent_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for chunk in parent_ids.chunks(BATCH_SIZE) {
        let placeholders: String = (0..chunk.len())
            .map(|idx| format!("?{}", idx + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT DISTINCT i.id
             FROM sources s
             JOIN items i ON i.id = s.item_id
             WHERE s.kind = 'file'
               AND s.source_app = 'subscription_email'
               AND i.deleted_at IS NULL
               AND json_extract(s.metadata_json, '$.parentEmailItemId') IN ({placeholders})"
        );
        let mut stmt = conn.prepare(&sql).map_err(|error| {
            storage_error(
                "failed to prepare find_email_child_attachment_items",
                &error,
            )
        })?;
        let parent_strs: Vec<String> = chunk.iter().map(ToString::to_string).collect();
        let mut rows = stmt
            .query(params_from_iter(parent_strs.iter()))
            .map_err(|error| {
                storage_error("failed to query find_email_child_attachment_items", &error)
            })?;
        while let Some(row) = rows
            .next()
            .map_err(|error| storage_error("failed to read child attachment id", &error))?
        {
            let id_raw: String = row
                .get(0)
                .map_err(|error| storage_error("read child attachment item_id", &error))?;
            let id = ItemId::parse(&id_raw, "item_id")?;
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Phase 3: AI Periodic Subscription Digests
// ---------------------------------------------------------------------------

/// Persisted row from `subscription_digests`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionDigestRecord {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub scope_kind: SubscriptionDigestScopeKind,
    pub scope_subscription_ids: Vec<String>,
    pub scope_value: Option<String>,
    pub cadence: SubscriptionDigestCadence,
    pub schedule_hour: u8,
    pub schedule_minute: u8,
    pub schedule_weekday: u8,
    pub tz_offset_minutes: i32,
    pub max_source_items: u32,
    pub skip_when_empty: bool,
    pub custom_prompt: Option<String>,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub output_category: Option<String>,
    pub output_tags: Vec<String>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_window_end_at: Option<DateTime<Utc>>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_digest_item_id: Option<ItemId>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Scheduler / runtime state fields updated after a digest run attempt.
#[derive(Debug, Clone)]
pub struct SubscriptionDigestStatePatch {
    pub id: String,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_window_end_at: Option<DateTime<Utc>>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_digest_item_id: Option<ItemId>,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Persisted row from `subscription_digest_runs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionDigestRunRecord {
    pub id: String,
    pub digest_id: String,
    pub trigger: SubscriptionRunTrigger,
    pub status: SubscriptionDigestRunStatus,
    pub generation_mode: SubscriptionDigestGenerationMode,
    pub window_start_at: DateTime<Utc>,
    pub window_end_at: DateTime<Utc>,
    pub source_item_count: u32,
    pub cited_item_count: u32,
    pub excluded_private_count: u32,
    pub digest_item_id: Option<ItemId>,
    pub model_id: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i64>,
}

/// Terminal update for one `subscription_digest_runs` row.
#[derive(Debug, Clone)]
pub struct FinishSubscriptionDigestRun {
    pub id: String,
    pub status: SubscriptionDigestRunStatus,
    pub generation_mode: SubscriptionDigestGenerationMode,
    pub source_item_count: u32,
    pub cited_item_count: u32,
    pub excluded_private_count: u32,
    pub digest_item_id: Option<ItemId>,
    pub model_id: Option<String>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub finished_at: DateTime<Utc>,
    pub duration_ms: i64,
}

/// Joined candidate source item fetched inside a digest time window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestCandidateItemRow {
    pub item_id: ItemId,
    pub title: String,
    pub summary: Option<String>,
    pub canonical_text: String,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub subscription_id: String,
    pub subscription_name: String,
    pub subscription_kind: SubscriptionKind,
    pub source_url: Option<String>,
    pub author: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

pub fn validate_digest_record(record: &SubscriptionDigestRecord) -> Result<()> {
    validate_uuid(&record.id, "id")?;
    let trimmed_name = record.name.trim();
    if trimmed_name.is_empty() || trimmed_name.chars().count() > limits::MAX_DIGEST_NAME_LENGTH {
        return Err(IwError::validation(
            "name",
            format!(
                "name must be 1..={} characters",
                limits::MAX_DIGEST_NAME_LENGTH
            ),
        ));
    }
    if record.scope_subscription_ids.len() > limits::MAX_DIGEST_SCOPE_SUBSCRIPTIONS {
        return Err(IwError::validation(
            "scope_subscription_ids",
            format!(
                "scope_subscription_ids may reference at most {} subscriptions",
                limits::MAX_DIGEST_SCOPE_SUBSCRIPTIONS
            ),
        ));
    }
    for sub_id in &record.scope_subscription_ids {
        validate_uuid(sub_id, "scope_subscription_ids")?;
    }
    match record.scope_kind {
        SubscriptionDigestScopeKind::Subscriptions => {
            if record.scope_subscription_ids.is_empty() {
                return Err(IwError::validation(
                    "scope_subscription_ids",
                    "subscriptions digest scope requires at least one subscription id",
                ));
            }
        }
        SubscriptionDigestScopeKind::Category | SubscriptionDigestScopeKind::Tag => {
            let valid = record
                .scope_value
                .as_deref()
                .map(str::trim)
                .is_some_and(|v| !v.is_empty());
            if !valid {
                return Err(IwError::validation(
                    "scope_value",
                    "category/tag digest scope requires a non-empty scope value",
                ));
            }
        }
        SubscriptionDigestScopeKind::All => {}
    }
    if record.schedule_hour > 23 {
        return Err(IwError::validation(
            "schedule_hour",
            "schedule_hour must be between 0 and 23",
        ));
    }
    if record.schedule_minute > 59 {
        return Err(IwError::validation(
            "schedule_minute",
            "schedule_minute must be between 0 and 59",
        ));
    }
    if !(1..=7).contains(&record.schedule_weekday) {
        return Err(IwError::validation(
            "schedule_weekday",
            "schedule_weekday must be between 1 (Monday) and 7 (Sunday)",
        ));
    }
    if !(-720..=840).contains(&record.tz_offset_minutes) {
        return Err(IwError::validation(
            "tz_offset_minutes",
            "tz_offset_minutes must be between -720 and 840",
        ));
    }
    if record.max_source_items == 0 || record.max_source_items > limits::MAX_DIGEST_SOURCE_ITEMS {
        return Err(IwError::validation(
            "max_source_items",
            format!(
                "max_source_items must be between 1 and {}",
                limits::MAX_DIGEST_SOURCE_ITEMS
            ),
        ));
    }
    if let Some(ref prompt) = record.custom_prompt {
        if prompt.chars().count() > limits::MAX_DIGEST_CUSTOM_PROMPT_CHARS {
            return Err(IwError::validation(
                "custom_prompt",
                format!(
                    "custom_prompt must be at most {} characters",
                    limits::MAX_DIGEST_CUSTOM_PROMPT_CHARS
                ),
            ));
        }
    }
    if record.security_level == SecurityLevel::Secret {
        return Err(IwError::secret_not_supported(
            "subscription digests cannot use security_level = secret",
        )
        .with_detail("field", "security_level"));
    }
    if record.security_level == SecurityLevel::Private
        && record.cloud_policy == CloudPolicy::CloudAllowed
    {
        return Err(IwError::validation(
            "cloud_policy",
            "private digests must use cloud_policy = local_only",
        )
        .with_detail("reason", "private_requires_local_only"));
    }
    if record.output_tags.len() > limits::MAX_TAGS {
        return Err(IwError::validation(
            "output_tags",
            format!("output_tags may have at most {} items", limits::MAX_TAGS),
        ));
    }
    Ok(())
}

fn digest_from_row(row: &Row<'_>) -> Result<SubscriptionDigestRecord> {
    let scope_raw: String = row
        .get("scope_kind")
        .map_err(|e| storage_error("read digest.scope_kind", &e))?;
    let sub_ids_raw: String = row
        .get("scope_subscription_ids_json")
        .map_err(|e| storage_error("read digest.scope_subscription_ids_json", &e))?;
    let cadence_raw: String = row
        .get("cadence")
        .map_err(|e| storage_error("read digest.cadence", &e))?;
    let sec_raw: String = row
        .get("security_level")
        .map_err(|e| storage_error("read digest.security_level", &e))?;
    let cloud_raw: String = row
        .get("cloud_policy")
        .map_err(|e| storage_error("read digest.cloud_policy", &e))?;
    let tags_raw: String = row
        .get("output_tags_json")
        .map_err(|e| storage_error("read digest.output_tags_json", &e))?;
    let last_item_raw: Option<String> = row
        .get("last_digest_item_id")
        .map_err(|e| storage_error("read digest.last_digest_item_id", &e))?;

    let scope_subscription_ids: Vec<String> = serde_json::from_str(&sub_ids_raw)
        .map_err(|_| IwError::storage("corrupt digest scope_subscription_ids_json"))?;
    let output_tags: Vec<String> = serde_json::from_str(&tags_raw)
        .map_err(|_| IwError::storage("corrupt digest output_tags_json"))?;

    let schedule_hour = u8::try_from(
        row.get::<_, i64>("schedule_hour")
            .map_err(|e| storage_error("read digest.schedule_hour", &e))?,
    )
    .map_err(|_| IwError::storage("invalid schedule_hour"))?;
    let schedule_minute = u8::try_from(
        row.get::<_, i64>("schedule_minute")
            .map_err(|e| storage_error("read digest.schedule_minute", &e))?,
    )
    .map_err(|_| IwError::storage("invalid schedule_minute"))?;
    let schedule_weekday = u8::try_from(
        row.get::<_, i64>("schedule_weekday")
            .map_err(|e| storage_error("read digest.schedule_weekday", &e))?,
    )
    .map_err(|_| IwError::storage("invalid schedule_weekday"))?;
    let tz_offset_minutes = i32::try_from(
        row.get::<_, i64>("tz_offset_minutes")
            .map_err(|e| storage_error("read digest.tz_offset_minutes", &e))?,
    )
    .map_err(|_| IwError::storage("invalid tz_offset_minutes"))?;
    let max_source_items = u32::try_from(
        row.get::<_, i64>("max_source_items")
            .map_err(|e| storage_error("read digest.max_source_items", &e))?,
    )
    .map_err(|_| IwError::storage("invalid max_source_items"))?;

    Ok(SubscriptionDigestRecord {
        id: row
            .get("id")
            .map_err(|e| storage_error("read digest.id", &e))?,
        name: row
            .get("name")
            .map_err(|e| storage_error("read digest.name", &e))?,
        enabled: row
            .get::<_, i64>("enabled")
            .map_err(|e| storage_error("read digest.enabled", &e))?
            != 0,
        scope_kind: SubscriptionDigestScopeKind::parse(&scope_raw, "scope_kind")?,
        scope_subscription_ids,
        scope_value: row
            .get("scope_value")
            .map_err(|e| storage_error("read digest.scope_value", &e))?,
        cadence: SubscriptionDigestCadence::parse(&cadence_raw, "cadence")?,
        schedule_hour,
        schedule_minute,
        schedule_weekday,
        tz_offset_minutes,
        max_source_items,
        skip_when_empty: row
            .get::<_, i64>("skip_when_empty")
            .map_err(|e| storage_error("read digest.skip_when_empty", &e))?
            != 0,
        custom_prompt: row
            .get("custom_prompt")
            .map_err(|e| storage_error("read digest.custom_prompt", &e))?,
        security_level: SecurityLevel::parse(&sec_raw, "security_level")?,
        cloud_policy: CloudPolicy::parse(&cloud_raw, "cloud_policy")?,
        output_category: row
            .get("output_category")
            .map_err(|e| storage_error("read digest.output_category", &e))?,
        output_tags,
        last_run_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("last_run_at")
                .map_err(|e| storage_error("read digest.last_run_at", &e))?,
        )?,
        last_window_end_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("last_window_end_at")
                .map_err(|e| storage_error("read digest.last_window_end_at", &e))?,
        )?,
        next_run_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("next_run_at")
                .map_err(|e| storage_error("read digest.next_run_at", &e))?,
        )?,
        last_digest_item_id: match last_item_raw {
            None => None,
            Some(raw) => Some(ItemId::parse(&raw, "last_digest_item_id")?),
        },
        last_error_code: row
            .get("last_error_code")
            .map_err(|e| storage_error("read digest.last_error_code", &e))?,
        last_error_message: row
            .get("last_error_message")
            .map_err(|e| storage_error("read digest.last_error_message", &e))?,
        created_at: ts_from_micros(
            row.get::<_, i64>("created_at")
                .map_err(|e| storage_error("read digest.created_at", &e))?,
        )?,
        updated_at: ts_from_micros(
            row.get::<_, i64>("updated_at")
                .map_err(|e| storage_error("read digest.updated_at", &e))?,
        )?,
    })
}

fn digest_run_from_row(row: &Row<'_>) -> Result<SubscriptionDigestRunRecord> {
    let trigger_raw: String = row
        .get("trigger")
        .map_err(|e| storage_error("read digest_run.trigger", &e))?;
    let status_raw: String = row
        .get("status")
        .map_err(|e| storage_error("read digest_run.status", &e))?;
    let mode_raw: String = row
        .get("generation_mode")
        .map_err(|e| storage_error("read digest_run.generation_mode", &e))?;
    let digest_item_raw: Option<String> = row
        .get("digest_item_id")
        .map_err(|e| storage_error("read digest_run.digest_item_id", &e))?;

    Ok(SubscriptionDigestRunRecord {
        id: row
            .get("id")
            .map_err(|e| storage_error("read digest_run.id", &e))?,
        digest_id: row
            .get("digest_id")
            .map_err(|e| storage_error("read digest_run.digest_id", &e))?,
        trigger: SubscriptionRunTrigger::parse(&trigger_raw, "trigger")?,
        status: SubscriptionDigestRunStatus::parse(&status_raw, "status")?,
        generation_mode: SubscriptionDigestGenerationMode::parse(&mode_raw, "generation_mode")?,
        window_start_at: ts_from_micros(
            row.get::<_, i64>("window_start_at")
                .map_err(|e| storage_error("read digest_run.window_start_at", &e))?,
        )?,
        window_end_at: ts_from_micros(
            row.get::<_, i64>("window_end_at")
                .map_err(|e| storage_error("read digest_run.window_end_at", &e))?,
        )?,
        source_item_count: u32::try_from(
            row.get::<_, i64>("source_item_count")
                .map_err(|e| storage_error("read digest_run.source_item_count", &e))?,
        )
        .map_err(|_| IwError::storage("negative source_item_count"))?,
        cited_item_count: u32::try_from(
            row.get::<_, i64>("cited_item_count")
                .map_err(|e| storage_error("read digest_run.cited_item_count", &e))?,
        )
        .map_err(|_| IwError::storage("negative cited_item_count"))?,
        excluded_private_count: u32::try_from(
            row.get::<_, i64>("excluded_private_count")
                .map_err(|e| storage_error("read digest_run.excluded_private_count", &e))?,
        )
        .map_err(|_| IwError::storage("negative excluded_private_count"))?,
        digest_item_id: match digest_item_raw {
            None => None,
            Some(raw) => Some(ItemId::parse(&raw, "digest_item_id")?),
        },
        model_id: row
            .get("model_id")
            .map_err(|e| storage_error("read digest_run.model_id", &e))?,
        error_code: row
            .get("error_code")
            .map_err(|e| storage_error("read digest_run.error_code", &e))?,
        error_message: row
            .get("error_message")
            .map_err(|e| storage_error("read digest_run.error_message", &e))?,
        started_at: ts_from_micros(
            row.get::<_, i64>("started_at")
                .map_err(|e| storage_error("read digest_run.started_at", &e))?,
        )?,
        finished_at: ts_from_micros_opt(
            row.get::<_, Option<i64>>("finished_at")
                .map_err(|e| storage_error("read digest_run.finished_at", &e))?,
        )?,
        duration_ms: row
            .get("duration_ms")
            .map_err(|e| storage_error("read digest_run.duration_ms", &e))?,
    })
}

/// Insert a validated subscription digest schedule row.
pub fn insert_subscription_digest(
    tx: &Transaction<'_>,
    record: &SubscriptionDigestRecord,
) -> Result<()> {
    validate_digest_record(record)?;
    let sub_ids_json = serde_json::to_string(&record.scope_subscription_ids)
        .map_err(|e| IwError::storage(format!("serialize scope_subscription_ids: {e}")))?;
    let tags_json = serde_json::to_string(&record.output_tags)
        .map_err(|e| IwError::storage(format!("serialize output_tags: {e}")))?;
    let last_item_id_str = record.last_digest_item_id.map(|id| id.to_string());
    tx.execute(
        &format!(
            "INSERT INTO subscription_digests ({SUBSCRIPTION_DIGEST_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)"
        ),
        params![
            record.id,
            record.name.trim(),
            i64::from(record.enabled),
            record.scope_kind.as_str(),
            sub_ids_json,
            record.scope_value.as_deref(),
            record.cadence.as_str(),
            i64::from(record.schedule_hour),
            i64::from(record.schedule_minute),
            i64::from(record.schedule_weekday),
            i64::from(record.tz_offset_minutes),
            i64::from(record.max_source_items),
            i64::from(record.skip_when_empty),
            record.custom_prompt.as_deref(),
            record.security_level.as_str(),
            record.cloud_policy.as_str(),
            record.output_category.as_deref(),
            tags_json,
            ts_to_micros_opt(record.last_run_at),
            ts_to_micros_opt(record.last_window_end_at),
            ts_to_micros_opt(record.next_run_at),
            last_item_id_str.as_deref(),
            record.last_error_code.as_deref(),
            record.last_error_message.as_deref(),
            ts_to_micros(record.created_at),
            ts_to_micros(record.updated_at),
        ],
    )
    .map_err(|error| storage_error("failed to insert subscription_digest", &error))?;
    Ok(())
}

/// Fetch one digest schedule row by id.
pub fn get_subscription_digest(
    conn: &Connection,
    id: &str,
) -> Result<Option<SubscriptionDigestRecord>> {
    let id = validate_uuid(id, "digest_id")?;
    let sql =
        format!("SELECT {SUBSCRIPTION_DIGEST_COLUMNS} FROM subscription_digests WHERE id = ?1");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare get_subscription_digest", &error))?;
    let mut rows = stmt
        .query(params![id])
        .map_err(|error| storage_error("failed to query subscription_digest", &error))?;
    let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read subscription_digest row", &error))?
    else {
        return Ok(None);
    };
    digest_from_row(row).map(Some)
}

/// List all digest schedules stably ordered by creation time and id.
pub fn list_subscription_digests(conn: &Connection) -> Result<Vec<SubscriptionDigestRecord>> {
    let sql = format!(
        "SELECT {SUBSCRIPTION_DIGEST_COLUMNS} FROM subscription_digests ORDER BY created_at ASC, id ASC"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare list_subscription_digests", &error))?;
    let mut rows = stmt
        .query([])
        .map_err(|error| storage_error("failed to query subscription_digests", &error))?;
    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to iterate subscription_digests", &error))?
    {
        out.push(digest_from_row(row)?);
    }
    Ok(out)
}

/// Update editable settings and state on an existing digest schedule.
pub fn update_subscription_digest(
    tx: &Transaction<'_>,
    record: &SubscriptionDigestRecord,
) -> Result<bool> {
    validate_digest_record(record)?;
    let sub_ids_json = serde_json::to_string(&record.scope_subscription_ids)
        .map_err(|e| IwError::storage(format!("serialize scope_subscription_ids: {e}")))?;
    let tags_json = serde_json::to_string(&record.output_tags)
        .map_err(|e| IwError::storage(format!("serialize output_tags: {e}")))?;
    let last_item_id_str = record.last_digest_item_id.map(|id| id.to_string());
    let updated = tx
        .execute(
            "UPDATE subscription_digests
             SET name = ?2,
                 enabled = ?3,
                 scope_kind = ?4,
                 scope_subscription_ids_json = ?5,
                 scope_value = ?6,
                 cadence = ?7,
                 schedule_hour = ?8,
                 schedule_minute = ?9,
                 schedule_weekday = ?10,
                 tz_offset_minutes = ?11,
                 max_source_items = ?12,
                 skip_when_empty = ?13,
                 custom_prompt = ?14,
                 security_level = ?15,
                 cloud_policy = ?16,
                 output_category = ?17,
                 output_tags_json = ?18,
                 last_run_at = ?19,
                 last_window_end_at = ?20,
                 next_run_at = ?21,
                 last_digest_item_id = ?22,
                 last_error_code = ?23,
                 last_error_message = ?24,
                 updated_at = ?25
             WHERE id = ?1",
            params![
                record.id,
                record.name.trim(),
                i64::from(record.enabled),
                record.scope_kind.as_str(),
                sub_ids_json,
                record.scope_value.as_deref(),
                record.cadence.as_str(),
                i64::from(record.schedule_hour),
                i64::from(record.schedule_minute),
                i64::from(record.schedule_weekday),
                i64::from(record.tz_offset_minutes),
                i64::from(record.max_source_items),
                i64::from(record.skip_when_empty),
                record.custom_prompt.as_deref(),
                record.security_level.as_str(),
                record.cloud_policy.as_str(),
                record.output_category.as_deref(),
                tags_json,
                ts_to_micros_opt(record.last_run_at),
                ts_to_micros_opt(record.last_window_end_at),
                ts_to_micros_opt(record.next_run_at),
                last_item_id_str.as_deref(),
                record.last_error_code.as_deref(),
                record.last_error_message.as_deref(),
                ts_to_micros(record.updated_at),
            ],
        )
        .map_err(|error| storage_error("failed to update subscription_digest", &error))?;
    Ok(updated > 0)
}

/// Update runtime execution timestamps and error summary after a digest attempt.
pub fn update_subscription_digest_state(
    tx: &Transaction<'_>,
    patch: &SubscriptionDigestStatePatch,
) -> Result<bool> {
    let id = validate_uuid(&patch.id, "digest_id")?;
    let last_item_id_str = patch.last_digest_item_id.map(|item_id| item_id.to_string());
    let updated = tx
        .execute(
            "UPDATE subscription_digests
             SET last_run_at = ?2,
                 last_window_end_at = ?3,
                 next_run_at = ?4,
                 last_digest_item_id = ?5,
                 last_error_code = ?6,
                 last_error_message = ?7,
                 updated_at = ?8
             WHERE id = ?1",
            params![
                id,
                ts_to_micros_opt(patch.last_run_at),
                ts_to_micros_opt(patch.last_window_end_at),
                ts_to_micros_opt(patch.next_run_at),
                last_item_id_str.as_deref(),
                patch.last_error_code.as_deref(),
                patch.last_error_message.as_deref(),
                ts_to_micros(patch.updated_at),
            ],
        )
        .map_err(|error| storage_error("failed to update subscription_digest state", &error))?;
    Ok(updated > 0)
}

/// Delete one digest schedule row (`subscription_digest_runs` cascades automatically).
pub fn delete_subscription_digest(tx: &Transaction<'_>, id: &str) -> Result<bool> {
    let id = validate_uuid(id, "digest_id")?;
    let deleted = tx
        .execute(
            "DELETE FROM subscription_digests WHERE id = ?1",
            params![id],
        )
        .map_err(|error| storage_error("failed to delete subscription_digest", &error))?;
    Ok(deleted > 0)
}

/// Insert a new digest execution run row (typically in `running` state).
pub fn insert_subscription_digest_run(
    tx: &Transaction<'_>,
    run: &SubscriptionDigestRunRecord,
) -> Result<()> {
    validate_uuid(&run.id, "id")?;
    validate_uuid(&run.digest_id, "digest_id")?;
    let digest_item_str = run.digest_item_id.map(|id| id.to_string());
    tx.execute(
        &format!(
            "INSERT INTO subscription_digest_runs ({SUBSCRIPTION_DIGEST_RUN_COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"
        ),
        params![
            run.id,
            run.digest_id,
            run.trigger.as_str(),
            run.status.as_str(),
            run.generation_mode.as_str(),
            ts_to_micros(run.window_start_at),
            ts_to_micros(run.window_end_at),
            i64::from(run.source_item_count),
            i64::from(run.cited_item_count),
            i64::from(run.excluded_private_count),
            digest_item_str.as_deref(),
            run.model_id.as_deref(),
            run.error_code.as_deref(),
            run.error_message.as_deref(),
            ts_to_micros(run.started_at),
            ts_to_micros_opt(run.finished_at),
            run.duration_ms,
        ],
    )
    .map_err(|error| storage_error("failed to insert subscription_digest_run", &error))?;
    Ok(())
}

/// Finalize a digest run row with terminal counts and status.
pub fn finish_subscription_digest_run(
    tx: &Transaction<'_>,
    patch: &FinishSubscriptionDigestRun,
) -> Result<bool> {
    let id = validate_uuid(&patch.id, "run_id")?;
    let digest_item_str = patch.digest_item_id.map(|item_id| item_id.to_string());
    let updated = tx
        .execute(
            "UPDATE subscription_digest_runs
             SET status = ?2,
                 generation_mode = ?3,
                 source_item_count = ?4,
                 cited_item_count = ?5,
                 excluded_private_count = ?6,
                 digest_item_id = ?7,
                 model_id = ?8,
                 error_code = ?9,
                 error_message = ?10,
                 finished_at = ?11,
                 duration_ms = ?12
             WHERE id = ?1",
            params![
                id,
                patch.status.as_str(),
                patch.generation_mode.as_str(),
                i64::from(patch.source_item_count),
                i64::from(patch.cited_item_count),
                i64::from(patch.excluded_private_count),
                digest_item_str.as_deref(),
                patch.model_id.as_deref(),
                patch.error_code.as_deref(),
                patch.error_message.as_deref(),
                ts_to_micros(patch.finished_at),
                patch.duration_ms.max(0),
            ],
        )
        .map_err(|error| storage_error("failed to finish subscription_digest_run", &error))?;
    Ok(updated > 0)
}

/// Fetch one digest run row directly by its primary key.
pub fn get_subscription_digest_run(
    conn: &Connection,
    run_id: &str,
) -> Result<Option<SubscriptionDigestRunRecord>> {
    let run_id = validate_uuid(run_id, "run_id")?;
    let sql = format!(
        "SELECT {SUBSCRIPTION_DIGEST_RUN_COLUMNS} FROM subscription_digest_runs WHERE id = ?1"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare get_subscription_digest_run", &error))?;
    let mut rows = stmt
        .query(params![run_id])
        .map_err(|error| storage_error("failed to query subscription_digest_run", &error))?;
    let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read subscription_digest_run", &error))?
    else {
        return Ok(None);
    };
    digest_run_from_row(row).map(Some)
}

/// Prune historical digest runs beyond the newest `keep` rows, never deleting `running` rows.
pub fn prune_subscription_digest_runs(
    tx: &Transaction<'_>,
    digest_id: &str,
    keep: usize,
) -> Result<u64> {
    let digest_id = validate_uuid(digest_id, "digest_id")?;
    let keep_i64 = i64::try_from(keep).unwrap_or(i64::MAX);
    let deleted = tx
        .execute(
            "DELETE FROM subscription_digest_runs
             WHERE digest_id = ?1
               AND status <> 'running'
               AND id NOT IN (
                   SELECT id FROM subscription_digest_runs
                   WHERE digest_id = ?1
                   ORDER BY started_at DESC, id DESC
                   LIMIT ?2
               )",
            params![digest_id, keep_i64],
        )
        .map_err(|error| storage_error("failed to prune subscription_digest_runs", &error))?;
    Ok(u64::try_from(deleted).unwrap_or(0))
}

/// Paginated list of run history rows for one digest schedule, newest first.
pub fn list_subscription_digest_runs(
    conn: &Connection,
    digest_id: &str,
    limit: u32,
    offset: u32,
) -> Result<Vec<SubscriptionDigestRunRecord>> {
    let digest_id = validate_uuid(digest_id, "digest_id")?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    let clamped = limit.min(limits::MAX_DIGEST_RUNS_PER_DIGEST);
    let sql = format!(
        "SELECT {SUBSCRIPTION_DIGEST_RUN_COLUMNS}
         FROM subscription_digest_runs
         WHERE digest_id = ?1
         ORDER BY started_at DESC, id DESC
         LIMIT ?2 OFFSET ?3"
    );
    let mut stmt = conn.prepare(&sql).map_err(|error| {
        storage_error("failed to prepare list_subscription_digest_runs", &error)
    })?;
    let mut rows = stmt
        .query(params![digest_id, i64::from(clamped), i64::from(offset)])
        .map_err(|error| storage_error("failed to query list_subscription_digest_runs", &error))?;
    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to iterate subscription_digest_runs", &error))?
    {
        out.push(digest_run_from_row(row)?);
    }
    Ok(out)
}

/// Batch read the latest run record per digest schedule (zero N+1).
pub fn latest_digest_runs_by_digest(
    conn: &Connection,
) -> Result<HashMap<String, SubscriptionDigestRunRecord>> {
    let sql = format!(
        "SELECT {SUBSCRIPTION_DIGEST_RUN_COLUMNS} FROM (
             SELECT {SUBSCRIPTION_DIGEST_RUN_COLUMNS},
                    ROW_NUMBER() OVER (
                        PARTITION BY digest_id
                        ORDER BY started_at DESC, id DESC
                    ) AS rn
             FROM subscription_digest_runs
         )
         WHERE rn = 1"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare latest_digest_runs_by_digest", &error))?;
    let mut rows = stmt
        .query([])
        .map_err(|error| storage_error("failed to query latest_digest_runs_by_digest", &error))?;
    let mut out = HashMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to iterate latest_digest_runs_by_digest", &error))?
    {
        let run = digest_run_from_row(row)?;
        out.insert(run.digest_id.clone(), run);
    }
    Ok(out)
}

/// Return active (`deleted_at IS NULL`) generated digest `ItemId`s created for `digest_id`.
/// Never returns original subscribed articles/emails.
pub fn list_digest_generated_item_ids(conn: &Connection, digest_id: &str) -> Result<Vec<ItemId>> {
    let digest_id = validate_uuid(digest_id, "digest_id")?;
    let uri_prefix = format!("subscription-digest:{digest_id}/%");
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT i.id
             FROM sources s
             JOIN items i ON i.id = s.item_id
             WHERE s.kind = 'text'
               AND s.source_app = 'subscription_digest'
               AND s.uri_or_path LIKE ?1
               AND i.deleted_at IS NULL",
        )
        .map_err(|error| {
            storage_error("failed to prepare list_digest_generated_item_ids", &error)
        })?;
    let mut rows = stmt
        .query(params![uri_prefix])
        .map_err(|error| storage_error("failed to query list_digest_generated_item_ids", &error))?;
    let mut out = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| storage_error("failed to read digest item id", &error))?
    {
        let raw: String = row
            .get(0)
            .map_err(|error| storage_error("read digest item_id", &error))?;
        let item_id = ItemId::parse(&raw, "item_id")?;
        if !out.contains(&item_id) {
            out.push(item_id);
        }
    }
    Ok(out)
}

/// Query ingested subscription items within `[window_start, window_end]` for the given
/// subscriptions, deduplicated across shared items in the same digest group and ordered
/// newest-first by `COALESCE(published_at, item.created_at) DESC`.
pub fn list_digest_candidate_items(
    conn: &Connection,
    subscription_ids: &[String],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    limit: u32,
) -> Result<Vec<DigestCandidateItemRow>> {
    if subscription_ids.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let validated_ids: Vec<String> = subscription_ids
        .iter()
        .map(|id| validate_uuid(id, "subscription_id"))
        .collect::<Result<Vec<_>>>()?;

    let start_us = ts_to_micros(window_start);
    let end_us = ts_to_micros(window_end);

    struct RawCandidate {
        sort_ts: i64,
        ownership_rank: i64,
        item_id_str: String,
        row: DigestCandidateItemRow,
    }

    let mut collected = Vec::new();
    for chunk in validated_ids.chunks(490) {
        let placeholders: String = (0..chunk.len())
            .map(|idx| format!("?{}", idx + 3))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT
                 i.id AS item_id,
                 i.title AS title,
                 i.summary AS summary,
                 i.security_level AS security_level,
                 i.cloud_policy AS cloud_policy,
                 i.created_at AS item_created_at,
                 COALESCE(d.canonical_text, '') AS canonical_text,
                 si.subscription_id AS subscription_id,
                 sub.name AS subscription_name,
                 sub.kind AS subscription_kind,
                 si.ownership AS ownership,
                 si.published_at AS published_at,
                 s.kind AS source_kind,
                 s.uri_or_path AS source_uri,
                 s.metadata_json AS source_metadata_json,
                 COALESCE(si.published_at, i.created_at) AS sort_ts
             FROM subscription_items si
             JOIN items i ON i.id = si.item_id
             JOIN subscriptions sub ON sub.id = si.subscription_id
             LEFT JOIN documents d ON d.item_id = i.id AND d.revision = i.current_revision
             LEFT JOIN sources s ON s.id = (
                 SELECT s2.id
                 FROM sources s2
                 WHERE s2.item_id = i.id
                 ORDER BY s2.captured_at ASC, s2.rowid ASC
                 LIMIT 1
             )
             WHERE si.subscription_id IN ({placeholders})
               AND si.status = 'ingested'
               AND si.item_id IS NOT NULL
               AND si.first_seen_at >= ?1
               AND si.first_seen_at <= ?2
               AND i.deleted_at IS NULL
               AND i.security_level <> 'secret'
             ORDER BY sort_ts DESC, (CASE WHEN si.ownership = 'created' THEN 0 ELSE 1 END) ASC, i.id DESC"
        );

        let mut stmt = conn.prepare(&sql).map_err(|error| {
            storage_error("failed to prepare list_digest_candidate_items", &error)
        })?;
        let mut bind: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 2);
        bind.push(&start_us);
        bind.push(&end_us);
        for id in chunk {
            bind.push(id);
        }
        let mut rows = stmt.query(params_from_iter(bind)).map_err(|error| {
            storage_error("failed to query list_digest_candidate_items", &error)
        })?;
        while let Some(row) = rows
            .next()
            .map_err(|error| storage_error("failed to read digest candidate row", &error))?
        {
            let item_id_str: String = row
                .get("item_id")
                .map_err(|e| storage_error("read candidate.item_id", &e))?;
            let item_id = ItemId::parse(&item_id_str, "item_id")?;
            let sec_raw: String = row
                .get("security_level")
                .map_err(|e| storage_error("read candidate.security_level", &e))?;
            let cloud_raw: String = row
                .get("cloud_policy")
                .map_err(|e| storage_error("read candidate.cloud_policy", &e))?;
            let sub_kind_raw: String = row
                .get("subscription_kind")
                .map_err(|e| storage_error("read candidate.subscription_kind", &e))?;
            let ownership_raw: String = row
                .get("ownership")
                .map_err(|e| storage_error("read candidate.ownership", &e))?;
            let ownership_rank = if ownership_raw == "created" { 0 } else { 1 };
            let source_kind: Option<String> = row
                .get("source_kind")
                .map_err(|e| storage_error("read candidate.source_kind", &e))?;
            let source_uri: Option<String> = row
                .get("source_uri")
                .map_err(|e| storage_error("read candidate.source_uri", &e))?;
            let source_meta_raw: Option<String> = row
                .get("source_metadata_json")
                .map_err(|e| storage_error("read candidate.source_metadata_json", &e))?;
            let sort_ts: i64 = row
                .get("sort_ts")
                .map_err(|e| storage_error("read candidate.sort_ts", &e))?;

            let source_url = match (source_kind.as_deref(), source_uri.as_deref()) {
                (Some("url"), Some(uri)) => {
                    let trimmed = uri.trim();
                    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                        Some(trimmed.to_owned())
                    } else {
                        None
                    }
                }
                _ => None,
            };

            let author = source_meta_raw
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|val| {
                    val.get("author")
                        .and_then(serde_json::Value::as_str)
                        .or_else(|| {
                            val.get("email")
                                .and_then(|email| email.get("from"))
                                .and_then(serde_json::Value::as_str)
                        })
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });

            collected.push(RawCandidate {
                sort_ts,
                ownership_rank,
                item_id_str,
                row: DigestCandidateItemRow {
                    item_id,
                    title: row
                        .get("title")
                        .map_err(|e| storage_error("read candidate.title", &e))?,
                    summary: row
                        .get("summary")
                        .map_err(|e| storage_error("read candidate.summary", &e))?,
                    canonical_text: row
                        .get("canonical_text")
                        .map_err(|e| storage_error("read candidate.canonical_text", &e))?,
                    security_level: SecurityLevel::parse(&sec_raw, "security_level")?,
                    cloud_policy: CloudPolicy::parse(&cloud_raw, "cloud_policy")?,
                    subscription_id: row
                        .get("subscription_id")
                        .map_err(|e| storage_error("read candidate.subscription_id", &e))?,
                    subscription_name: row
                        .get("subscription_name")
                        .map_err(|e| storage_error("read candidate.subscription_name", &e))?,
                    subscription_kind: SubscriptionKind::parse(&sub_kind_raw, "subscription_kind")?,
                    source_url,
                    author,
                    published_at: ts_from_micros_opt(
                        row.get::<_, Option<i64>>("published_at")
                            .map_err(|e| storage_error("read candidate.published_at", &e))?,
                    )?,
                    created_at: ts_from_micros(
                        row.get::<_, i64>("item_created_at")
                            .map_err(|e| storage_error("read candidate.item_created_at", &e))?,
                    )?,
                },
            });
        }
    }

    let mut deduped: HashMap<ItemId, RawCandidate> = HashMap::new();
    for mut entry in collected {
        match deduped.get_mut(&entry.row.item_id) {
            Some(existing) => {
                let max_ts = existing.sort_ts.max(entry.sort_ts);
                let replace_provenance = entry.ownership_rank < existing.ownership_rank
                    || (entry.ownership_rank == existing.ownership_rank
                        && entry.sort_ts > existing.sort_ts);
                if replace_provenance {
                    entry.sort_ts = max_ts;
                    *existing = entry;
                } else {
                    existing.sort_ts = max_ts;
                }
            }
            None => {
                deduped.insert(entry.row.item_id, entry);
            }
        }
    }

    let mut unique: Vec<RawCandidate> = deduped.into_values().collect();
    unique.sort_by(|a, b| {
        b.sort_ts
            .cmp(&a.sort_ts)
            .then_with(|| a.ownership_rank.cmp(&b.ownership_rank))
            .then_with(|| b.item_id_str.cmp(&a.item_id_str))
    });

    let max_out = limit as usize;
    let mut out = Vec::with_capacity(unique.len().min(max_out));
    for entry in unique.into_iter().take(max_out) {
        out.push(entry.row);
    }
    Ok(out)
}
