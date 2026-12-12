//! Paging-cursor storage, scope validation and expiry.

use super::*;

/// A paging cursor lives for one hour; a destructive forget invalidates all of
/// them, so an in-flight page after forget fails closed instead of leaking.
pub const CURSOR_TTL_SECONDS: i64 = 3_600;
/// Fixed, documented ordering for every `find` page.
pub const FIND_ORDER: [&str; 3] = ["pinned DESC", "updated_at DESC", "id DESC"];
/// Maximum accepted literal `find` query length.
pub const MAX_FIND_QUERY_CHARS: usize = 200;
/// Maximum accepted serialized cursor scope length.
pub const MAX_CURSOR_SCOPE_CHARS: usize = 4_096;

pub(super) struct CursorRow {
    pub(super) id: String,
    query_hash: String,
    pub(super) scope_json: String,
    audience: String,
    settings_hash: String,
    permission_epoch: i64,
    expires_at: i64,
}

pub(super) fn load_cursor(
    tx: &Transaction<'_>,
    cursor: &str,
    now: DateTime<Utc>,
) -> Result<CursorRow> {
    let cleaned = cursor.trim();
    if cleaned.is_empty() || cleaned.chars().count() > 64 {
        return Err(cursor_expired("the memory cursor is not valid"));
    }
    let canonical = match inflow_domain::validate::parse_uuid(cleaned, "cursor") {
        Ok(uuid) => uuid.to_string(),
        Err(_) => return Err(cursor_expired("the memory cursor is not valid")),
    };
    let row = tx
        .query_row(
            "SELECT id, query_hash, scope_json, audience, settings_hash, permission_epoch, \
             expires_at FROM memory_cursors WHERE id = ?1",
            [canonical.as_str()],
            |row| {
                Ok(CursorRow {
                    id: row.get(0)?,
                    query_hash: row.get(1)?,
                    scope_json: row.get(2)?,
                    audience: row.get(3)?,
                    settings_hash: row.get(4)?,
                    permission_epoch: row.get(5)?,
                    expires_at: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|error| IwError::storage(format!("failed to read a memory cursor: {error}")))?
        .ok_or_else(|| cursor_expired("the memory cursor is no longer valid"))?;
    if row.expires_at <= ts_to_micros(now) {
        tx.execute("DELETE FROM memory_cursors WHERE id = ?1", [&row.id])
            .map_err(|error| {
                IwError::storage(format!(
                    "failed to delete an expired memory cursor: {error}"
                ))
            })?;
        record_audit(
            tx,
            AuditRecord {
                operation: "cursor_expired",
                actor: ActorKind::System.as_str(),
                outcome: MemoryAuditOutcome::Denied,
                target_kind: None,
                target_id: None,
                details: &map([("reason_code", json!("expired"))]),
                now,
            },
        )?;
        return Err(cursor_expired("the memory cursor expired"));
    }
    Ok(row)
}

pub(super) fn validate_cursor_scope(
    tx: &Transaction<'_>,
    row: &CursorRow,
    query_hash: &str,
    audience: MemoryAudience,
    settings: &MemorySettings,
    now: DateTime<Utc>,
) -> Result<()> {
    let fail = |reason: &'static str| -> Result<()> {
        record_audit(
            tx,
            AuditRecord {
                operation: "cursor_expired",
                actor: ActorKind::System.as_str(),
                outcome: MemoryAuditOutcome::Denied,
                target_kind: None,
                target_id: None,
                details: &map([
                    ("reason_code", json!(reason)),
                    ("audience", json!(audience.as_str())),
                ]),
                now,
            },
        )?;
        Err(IwError::new(
            ErrorCode::MemoryScopeChanged,
            "the memory query scope changed",
        )
        .with_detail("reason", reason))
    };
    if row.query_hash != query_hash {
        return fail("query_changed");
    }
    if row.audience != audience.as_str() {
        return fail("audience_changed");
    }
    if row.settings_hash != settings.settings_hash() {
        return fail("settings_changed");
    }
    if row.permission_epoch != permission_epoch(tx)? {
        return fail("permission_changed");
    }
    Ok(())
}

pub(super) fn parse_cursor_scope(encoded: &str) -> Result<Map<String, Value>> {
    let value: Value = serde_json::from_str(encoded)
        .map_err(|_| cursor_expired("the memory cursor is not valid"))?;
    let Value::Object(scope) = value else {
        return Err(cursor_expired("the memory cursor is not valid"));
    };
    Ok(scope)
}

pub(super) fn insert_cursor(
    tx: &Transaction<'_>,
    query_hash: &str,
    scope: &Value,
    up_to_sequence: i64,
    audience: MemoryAudience,
    settings: &MemorySettings,
    now: DateTime<Utc>,
) -> Result<String> {
    let scope_json = canonical_json(scope)?;
    if scope_json.chars().count() > MAX_CURSOR_SCOPE_CHARS {
        return Err(IwError::validation(
            "cursor",
            "memory cursor scope is too large",
        ));
    }
    let cursor_id = Uuid::now_v7().to_string();
    let expires_at = now + TimeDelta::seconds(CURSOR_TTL_SECONDS);
    tx.execute(
        "INSERT INTO memory_cursors(id, query_hash, scope_json, up_to_sequence, snapshot_id, \
         audience, settings_hash, permission_epoch, created_at, expires_at) \
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9)",
        params![
            cursor_id,
            query_hash,
            scope_json,
            up_to_sequence,
            audience.as_str(),
            settings.settings_hash(),
            permission_epoch(tx)?,
            ts_to_micros(now),
            ts_to_micros(expires_at),
        ],
    )
    .map_err(|error| IwError::storage(format!("failed to insert a memory cursor: {error}")))?;
    Ok(cursor_id)
}

pub(super) fn cursor_expired(message: &'static str) -> IwError {
    IwError::new(ErrorCode::MemoryCursorExpired, message)
}
