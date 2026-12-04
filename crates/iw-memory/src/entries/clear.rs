//! Irreversible "clear behaviour history": every retained event and every
//! demand derived from it, without touching user-authored entries.
//!
//! Clearing is the safety control that must exist before behaviour collection
//! becomes the default. It consumes a one-time `memory_scope` token inside the
//! caller's transaction and then:
//!
//! * hard-deletes every `memory_events` row;
//! * hard-deletes every derived demand (`kind='demand' AND is_derived=1`) with
//!   its revisions, evidence and rolling windows (the `forget` cascade order,
//!   but **without** writing a suppression: new behaviour may derive a fresh
//!   demand afterwards);
//! * drops the rolling windows of every remaining demand entry, because those
//!   counters were computed from the deleted events;
//! * re-evaluates the evidence of each kept entry that lost event evidence;
//! * marks ready snapshots stale, invalidates every paging cursor, drops the
//!   observation watermark and advances the demand projection checkpoint, so the
//!   next read/replay starts from the now-empty event history.
//!
//! User-authored entries (`preference`, `note`, non-derived `demand`) and every
//! authoritative table are never touched. Audit details are counts only.

use super::*;

use crate::outbox::PROJECTION_DEMANDS;
use crate::snapshots::SnapshotService;

/// One-time confirmation operation authorising a behaviour-history clear.
const CLEAR_BEHAVIOR_HISTORY_OPERATION: &str = "memory_clear_behavior_history";
/// Stable snapshot coverage reason recorded by a behaviour-history clear.
const BEHAVIOR_HISTORY_CLEARED: &str = "behavior_history_cleared";
/// Outbox `last_error_code` for change-feed rows whose subject was cleared.
const CLEARED_ERROR_CODE: &str = "cleared";

impl EntryService {
    /// Delete the retained behaviour history and its derived demand entries.
    ///
    /// Order inside the caller's transaction (all-or-nothing):
    ///
    /// 1. an empty token is a `validation_error` on `confirmation_token`;
    /// 2. consume the one-time `memory_clear_behavior_history` /
    ///    `memory_scope` token **before** anything is deleted;
    /// 3. isolate pending outbox work for the rows about to disappear;
    /// 4. hard-delete the derived demand entries and every event;
    /// 5. drop the rolling demand windows and re-evaluate kept-entry evidence;
    /// 6. invalidate snapshots, paging cursors and the demand checkpoint;
    /// 7. write one redacted audit row whose details are counts only.
    pub fn clear_behavior_history(
        &self,
        tx: &Transaction<'_>,
        token: &str,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let token = token.trim();
        if token.is_empty() {
            return Err(IwError::validation(
                "confirmation_token",
                "a one-time confirmation token is required",
            ));
        }
        self.confirmations.consume(
            tx,
            &ConfirmationConsume::new(token, CLEAR_BEHAVIOR_HISTORY_OPERATION, "memory_scope"),
            now,
        )?;
        isolate_cleared_outbox(tx, ts_to_micros(now))?;
        let derived_demands = tx
            .execute(
                "DELETE FROM memory_entries WHERE kind = 'demand' AND is_derived = 1",
                [],
            )
            .map_err(|error| {
                IwError::storage(format!("failed to delete derived demand entries: {error}"))
            })?;
        // Collected after the cascade above: every remaining row belongs to a
        // kept entry and its event evidence disappears with the event rows.
        let affected = event_evidence_entries(tx)?;
        let events = tx
            .execute("DELETE FROM memory_events", [])
            .map_err(|error| {
                IwError::storage(format!("failed to delete memory events: {error}"))
            })?;
        // The observation watermark says "behaviour has been observed since
        // then". After a clear that is no longer true for the erased period, so
        // it is dropped: until the next recorded event marks a fresh start, the
        // window coverage must not claim to know the (now empty) past.
        tx.execute(
            "DELETE FROM app_metadata WHERE key = ?1",
            params![crate::events::OBSERVATION_STARTED_KEY],
        )
        .map_err(|error| {
            IwError::storage(format!(
                "failed to reset the observation watermark: {error}"
            ))
        })?;
        // Rolling windows are a projection of the deleted events: drop them so
        // the next read reports empty history instead of the old aggregates.
        tx.execute("DELETE FROM memory_demands", [])
            .map_err(|error| {
                IwError::storage(format!("failed to clear demand windows: {error}"))
            })?;
        for entry_id in affected {
            if self.store.get(tx, &entry_id)?.is_some() {
                self.recompute_evidence(tx, &entry_id, settings, now)?;
            }
        }
        SnapshotService.mark_stale(tx, None, None, BEHAVIOR_HISTORY_CLEARED, now)?;
        tx.execute("DELETE FROM memory_cursors", [])
            .map_err(|error| {
                IwError::storage(format!("failed to invalidate memory cursors: {error}"))
            })?;
        let head = current_outbox_head(tx)?;
        MemoryOutbox.advance_checkpoint(tx, PROJECTION_DEMANDS, head, now)?;
        let kept_entries = count_entries(tx)?;
        record_audit(
            tx,
            AuditRecord {
                operation: "clear_behavior_history",
                actor: "user",
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_scope"),
                target_id: None,
                details: &map([
                    ("events", json!(events)),
                    ("derived_demands", json!(derived_demands)),
                    ("kept_entries", json!(kept_entries)),
                ]),
                now,
            },
        )?;
        Ok(json!({
            "cleared": {
                "events": events,
                "derived_demands": derived_demands,
            },
            "kept_entries": kept_entries,
            "occurred_at": format_utc_micros(now),
        }))
    }
}

/// Terminate pending change-feed work for the events and derived demands that
/// are about to be deleted, so a later replay never retries a missing row.
fn isolate_cleared_outbox(tx: &Transaction<'_>, stamp: i64) -> Result<()> {
    tx.execute(
        "UPDATE memory_outbox SET status = 'failed', last_error_code = ?1, \
         processed_at = ?2 WHERE status IN ('pending', 'processing') \
         AND (aggregate_type = 'memory_event' OR (aggregate_type = 'memory_entry' \
              AND aggregate_id IN (SELECT id FROM memory_entries WHERE kind = 'demand' \
              AND is_derived = 1)))",
        params![CLEARED_ERROR_CODE, stamp],
    )
    .map_err(|error| {
        IwError::storage(format!(
            "failed to isolate cleared memory outbox rows: {error}"
        ))
    })?;
    Ok(())
}

/// Entry ids that still link event evidence (after the derived demand delete).
fn event_evidence_entries(tx: &Transaction<'_>) -> Result<Vec<String>> {
    let mut statement = tx
        .prepare(
            "SELECT DISTINCT entry_id FROM memory_evidence \
             WHERE event_id IS NOT NULL ORDER BY entry_id",
        )
        .map_err(|error| {
            IwError::storage(format!(
                "failed to prepare the cleared-evidence query: {error}"
            ))
        })?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| {
            IwError::storage(format!("failed to read cleared-evidence entries: {error}"))
        })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| {
            IwError::storage(format!(
                "failed to decode cleared-evidence entries: {error}"
            ))
        })
}

fn current_outbox_head(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM memory_outbox",
        [],
        |row| row.get(0),
    )
    .map_err(|error| IwError::storage(format!("failed to read the memory outbox head: {error}")))
}

fn count_entries(conn: &Connection) -> Result<usize> {
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_entries", [], |row| row.get(0))
        .map_err(|error| {
            IwError::storage(format!("failed to count the kept memory entries: {error}"))
        })?;
    usize::try_from(total).map_err(|_| IwError::internal("memory entry count is out of range"))
}
