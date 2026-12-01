//! Redacted audit rows, audit allow-lists and the permission epoch.

use super::*;

/// `app_metadata` key holding the permission (visibility) epoch.
pub const PERMISSION_EPOCH_KEY: &str = "memory_permission_epoch";
/// `app_metadata` key holding the permission-epoch update instant.
pub const PERMISSION_EPOCH_UPDATED_KEY: &str = "memory_permission_epoch_updated_at";

/// Every audit operation the memory lifecycle may write.
pub const MEMORY_AUDIT_OPERATIONS: [&str; 27] = [
    "settings_update",
    "collection_enabled",
    "collection_disabled",
    "query_text_enabled",
    "backfill_requested",
    "entry_create",
    "entry_update",
    "entry_confirm",
    "entry_reject",
    "entry_pin",
    "entry_unpin",
    "entry_forget",
    "suppression_release",
    "rebuild",
    "bootstrap",
    "rebuild_requested",
    "cleanup",
    "verify",
    "export",
    "clear_behavior_history",
    "clear_all",
    "source_degraded",
    "source_deleted",
    "permission_change",
    "cloud_send_allowed",
    "cloud_send_denied",
    "cursor_expired",
];

/// Audit detail keys that are safe to persist (everything else is dropped).
pub const AUDIT_DETAIL_KEYS: [&str; 17] = [
    "action_id",
    "algorithm_version",
    "audience",
    "confirmation_id",
    "count",
    "entry_revision",
    "event_id",
    "item_count",
    "key_id",
    "limit",
    "operation",
    "read_mode",
    "reason_code",
    "settings_revision",
    "suppression_id",
    "unknown_count",
    "window_days",
];

/// Fixed audit outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryAuditOutcome {
    Ok,
    Error,
    Denied,
    NeedsConfirmation,
}

impl MemoryAuditOutcome {
    /// Persisted wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Denied => "denied",
            Self::NeedsConfirmation => "needs_confirmation",
        }
    }
}

/// One redacted audit row to append.
#[derive(Debug, Clone, Copy)]
pub struct AuditRecord<'a> {
    pub operation: &'a str,
    pub actor: &'a str,
    pub outcome: MemoryAuditOutcome,
    pub target_kind: Option<&'a str>,
    pub target_id: Option<&'a str>,
    pub details: &'a JsonMap,
    pub now: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// Permission epoch
// ---------------------------------------------------------------------------

/// Return the current permission epoch (`0` when never bumped).
pub fn permission_epoch(conn: &Connection) -> Result<i64> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [PERMISSION_EPOCH_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| {
            IwError::storage(format!(
                "failed to read the memory permission epoch: {error}"
            ))
        })?;
    let Some(raw) = raw else {
        return Ok(0);
    };
    match raw.trim().parse::<i64>() {
        Ok(value) if value >= 0 => Ok(value),
        _ => Ok(0),
    }
}

/// Increment the permission epoch inside the caller's transaction.
pub fn bump_permission_epoch(tx: &Transaction<'_>, now: DateTime<Utc>) -> Result<i64> {
    let next = permission_epoch(tx)?.saturating_add(1);
    for (key, value) in [
        (PERMISSION_EPOCH_KEY, next.to_string()),
        (
            PERMISSION_EPOCH_UPDATED_KEY,
            format_utc_micros(truncate_micros(now)),
        ),
    ] {
        tx.execute(
            "INSERT INTO app_metadata(key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )
        .map_err(|error| {
            IwError::storage(format!(
                "failed to update the memory permission epoch: {error}"
            ))
        })?;
    }
    Ok(next)
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

/// Append one redacted audit row in the caller's transaction.
///
/// Only [`AUDIT_DETAIL_KEYS`] survive; booleans, integers, short strings and
/// nulls are kept and everything else is dropped. Titles, content, queries,
/// paths, refs and previews can therefore never reach `memory_audit`.
pub fn record_audit(conn: &Connection, record: AuditRecord<'_>) -> Result<String> {
    if !MEMORY_AUDIT_OPERATIONS.contains(&record.operation) {
        return Err(IwError::validation(
            "operation",
            "unknown memory audit operation",
        ));
    }
    let actor = record.actor.trim();
    if actor.is_empty() || actor.chars().count() > 64 {
        return Err(IwError::validation(
            "actor",
            "audit actor must be 1-64 characters",
        ));
    }
    let target_kind = match record.target_kind {
        None => None,
        Some(value) => {
            if value.is_empty() || value.chars().count() > 40 {
                return Err(IwError::validation(
                    "target_kind",
                    "target_kind must be 1-40 characters",
                ));
            }
            Some(value.to_owned())
        }
    };
    let target_id = match record.target_id {
        None => None,
        Some(value) => {
            if value.is_empty() || value.chars().count() > 120 {
                return Err(IwError::validation(
                    "target_id",
                    "target_id must be 1-120 characters",
                ));
            }
            Some(value.to_owned())
        }
    };
    let mut details = Map::new();
    for (key, value) in record.details {
        if !AUDIT_DETAIL_KEYS.contains(&key.as_str()) {
            continue;
        }
        match value {
            Value::Bool(_) | Value::Number(_) | Value::Null => {
                details.insert(key.clone(), value.clone());
            }
            Value::String(text) => {
                details.insert(key.clone(), Value::String(text.chars().take(120).collect()));
            }
            _ => {}
        }
    }
    let row_id = Uuid::now_v7().to_string();
    conn.execute(
        "INSERT INTO memory_audit(id, operation, actor, outcome, target_kind, target_id, \
         details_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            row_id,
            record.operation,
            actor,
            record.outcome.as_str(),
            target_kind,
            target_id,
            canonical_json(&Value::Object(details))?,
            ts_to_micros(truncate_micros(record.now)),
        ],
    )
    .map_err(|error| IwError::storage(format!("failed to append a memory audit row: {error}")))?;
    Ok(row_id)
}
