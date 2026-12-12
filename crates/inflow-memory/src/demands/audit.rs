//! Demand audit and outbox helpers (allow-listed operations only).

use super::*;

/// Audit operations this projector is allowed to write.
const AUDIT_OPERATIONS: [&str; 7] = [
    "entry_create",
    "entry_update",
    "entry_confirm",
    "entry_reject",
    "entry_pin",
    "entry_unpin",
    "rebuild",
];

// ---------------------------------------------------------------------------
// Audit / outbox helpers
// ---------------------------------------------------------------------------

pub(super) fn record_audit(
    tx: &Transaction<'_>,
    operation: &str,
    actor: &str,
    target_kind: Option<&str>,
    target_id: Option<&str>,
    details: &JsonMap,
    now: DateTime<Utc>,
) -> Result<()> {
    let operation = operation.trim();
    if !AUDIT_OPERATIONS.contains(&operation) {
        return Err(IwError::validation(
            "operation",
            "unknown memory audit operation",
        ));
    }
    let actor = validate_actor(actor)?;
    let details_json = canonical_json(&Value::Object(details.clone()))?;
    tx.execute(
        "INSERT INTO memory_audit(id, operation, actor, outcome, target_kind, target_id, \
         details_json, created_at) VALUES (?1, ?2, ?3, 'ok', ?4, ?5, ?6, ?7)",
        params![
            Uuid::now_v7().to_string(),
            operation,
            actor,
            target_kind,
            target_id,
            details_json,
            ts_to_micros(now),
        ],
    )
    .map_err(|error| storage_error("failed to record a demand audit", &error))?;
    Ok(())
}

pub(super) fn append_entry_outbox(
    tx: &Transaction<'_>,
    operation: &str,
    entry: &DemandEntry,
    payload: &JsonMap,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut watermark = Map::new();
    watermark.insert("entry_revision".to_owned(), json!(entry.current_revision));
    watermark.insert("entry_id".to_owned(), Value::String(entry.entry_id.clone()));
    let _ = MemoryOutbox.append(
        tx,
        OutboxAppend {
            aggregate_type: "memory_entry",
            aggregate_id: &entry.entry_id,
            operation,
            payload: Some(payload),
            watermark: Some(&watermark),
        },
        now,
    )?;
    Ok(())
}

pub(super) fn advance_demands_checkpoint(
    tx: &Transaction<'_>,
    as_of: DateTime<Utc>,
) -> Result<i64> {
    let head: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(sequence), 0) FROM memory_outbox",
            [],
            |row| row.get(0),
        )
        .map_err(|error| storage_error("failed to read the memory outbox head", &error))?;
    MemoryOutbox.advance_checkpoint(tx, PROJECTION_DEMANDS, head, as_of)
}
