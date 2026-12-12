//! All-or-nothing `forget` cascade (single caller transaction).

use super::*;

/// Input for one all-or-nothing `forget`.
#[derive(Debug, Clone)]
pub struct ForgetRequest<'a> {
    pub entry_id: &'a str,
    pub expected_revision: u32,
    pub token: &'a str,
    pub audience: MemoryAudience,
    pub actor: &'a str,
    /// Extra authorization scopes the caller still holds (bound at issue time).
    pub binding: ConfirmationBinding,
}

impl<'a> ForgetRequest<'a> {
    /// Forget one entry with a target-bound token.
    #[must_use]
    pub fn new(entry_id: &'a str, expected_revision: u32, token: &'a str) -> Self {
        Self {
            entry_id,
            expected_revision,
            token,
            audience: MemoryAudience::Local,
            actor: "user",
            binding: ConfirmationBinding::default(),
        }
    }
}

impl EntryService {
    // ------------------------------------------------------------------
    // Forget
    // ------------------------------------------------------------------
    /// Hard-delete one entry and everything derived from it.
    ///
    /// Order inside the caller's transaction (all-or-nothing):
    ///
    /// 1. consume the target-bound one-time confirmation;
    /// 2. write the durable suppression first (a verification failure rolls the
    ///    whole forget back -- no silent "deleted but relearnable" state);
    /// 3. isolate pending outbox rows, hard-delete the entry (cascading
    ///    revisions/evidence/demands) and its evidence-linked events;
    /// 4. mark every ready snapshot stale and every paging cursor invalid, then
    ///    recompute entries that shared a deleted event;
    /// 5. append the forget outbox row and the redacted audit row.
    ///
    /// Authoritative tables (items/sources/assets/documents/chunks/jobs/agent
    /// sessions and messages) are never touched.
    pub fn forget(
        &self,
        tx: &Transaction<'_>,
        request: &ForgetRequest<'_>,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let entry = self.store.require(tx, request.entry_id)?;
        if request.expected_revision != entry.current_revision {
            return Err(revision_conflict(&entry, request.expected_revision));
        }
        if request.token.trim().is_empty() {
            return Err(IwError::new(
                ErrorCode::MemoryConfirmationRequired,
                "a one-time confirmation token is required",
            )
            .with_detail("reason", "missing_token"));
        }
        self.confirmations.consume(
            tx,
            &ConfirmationConsume {
                token: request.token.trim(),
                operation: "memory_forget",
                target_kind: "memory_entry",
                target_id: Some(&entry.entry_id),
                expected_revision: Some(entry.current_revision),
                content_hash: Some(&entry.content_hash),
                action_id: None,
                audience: request.audience,
                binding: ConfirmationBinding {
                    evidence_epoch: Some(entry.evidence_epoch),
                    scopes: request.binding.scopes.clone(),
                },
            },
            now,
        )?;
        let links = self.evidence.list(tx, &entry.entry_id)?;
        let direct_event_ids = links
            .iter()
            .filter_map(|link| link.event_id.clone())
            .collect::<BTreeSet<_>>();
        let mut event_ids = direct_event_ids.iter().cloned().collect::<Vec<_>>();
        if !direct_event_ids.is_empty() {
            let mut statement = tx
                .prepare(&format!(
                    "SELECT id FROM memory_events WHERE duplicate_of_event_id IN ({})",
                    placeholders(direct_event_ids.len())
                ))
                .map_err(|error| {
                    IwError::storage(format!("failed to prepare the forget event query: {error}"))
                })?;
            let duplicates = statement
                .query_map(
                    params_from_iter(direct_event_ids.iter().map(|id| SqlValue::Text(id.clone()))),
                    |row| row.get::<_, String>(0),
                )
                .map_err(|error| {
                    IwError::storage(format!(
                        "failed to read forgotten burst duplicates: {error}"
                    ))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| {
                    IwError::storage(format!(
                        "failed to decode forgotten burst duplicates: {error}"
                    ))
                })?;
            event_ids.extend(duplicates);
            event_ids.sort();
            event_ids.dedup();
        }
        let shared_entry_ids = if event_ids.is_empty() {
            Vec::new()
        } else {
            let mut statement = tx
                .prepare(&format!(
                    "SELECT DISTINCT entry_id FROM memory_evidence WHERE event_id IN ({})",
                    placeholders(event_ids.len())
                ))
                .map_err(|error| {
                    IwError::storage(format!("failed to prepare shared evidence query: {error}"))
                })?;
            let shared = statement
                .query_map(
                    params_from_iter(event_ids.iter().map(|id| SqlValue::Text(id.clone()))),
                    |row| row.get::<_, String>(0),
                )
                .map_err(|error| {
                    IwError::storage(format!("failed to read shared evidence entries: {error}"))
                })?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|error| {
                    IwError::storage(format!("failed to decode shared evidence entries: {error}"))
                })?;
            shared
        };
        let revisions = count_where(tx, "memory_entry_revisions", "entry_id", &entry.entry_id)?;
        let demands = count_where(tx, "memory_demands", "entry_id", &entry.entry_id)?;
        let suppression = self.suppressions.write_forget(tx, &entry, now)?;
        let stamp = ts_to_micros(now);
        let isolated = isolate_outbox(tx, stamp, &entry.entry_id, &event_ids)?;
        self.store.delete(tx, &entry.entry_id)?;
        let mut events_deleted = 0_usize;
        if !event_ids.is_empty() {
            events_deleted = event_ids.len();
            tx.execute(
                &format!(
                    "DELETE FROM memory_events WHERE id IN ({})",
                    placeholders(event_ids.len())
                ),
                params_from_iter(event_ids.iter().map(|id| SqlValue::Text(id.clone()))),
            )
            .map_err(|error| {
                IwError::storage(format!("failed to delete forgotten memory events: {error}"))
            })?;
        }
        let coverage = json!({
            "state": "partial",
            "unknown_count": 0,
            "stale": true,
            "reasons": [{"code": "entry_forgotten", "count": 1}],
        })
        .to_string();
        let snapshots = tx
            .execute(
                "UPDATE memory_snapshots SET state = 'stale', stale_at = ?1, coverage_json = ?2 \
                 WHERE state = 'ready'",
                params![stamp, coverage],
            )
            .map_err(|error| {
                IwError::storage(format!("failed to invalidate memory snapshots: {error}"))
            })?;
        let cursors = tx
            .execute("DELETE FROM memory_cursors", [])
            .map_err(|error| {
                IwError::storage(format!("failed to invalidate memory cursors: {error}"))
            })?;
        if cursors > 0 {
            record_audit(
                tx,
                AuditRecord {
                    operation: "cursor_expired",
                    actor: ActorKind::System.as_str(),
                    outcome: MemoryAuditOutcome::Denied,
                    target_kind: None,
                    target_id: None,
                    details: &map([
                        ("reason_code", json!("entry_forgotten")),
                        ("count", json!(cursors)),
                    ]),
                    now,
                },
            )?;
        }
        let mut watermark = Map::new();
        watermark.insert("entry_id".to_owned(), json!(entry.entry_id));
        watermark.insert("revision".to_owned(), json!(entry.current_revision));
        let mut payload = Map::new();
        payload.insert("entry_id".to_owned(), json!(entry.entry_id));
        payload.insert(
            "suppression_id".to_owned(),
            json!(suppression.suppression_id),
        );
        MemoryOutbox.append(
            tx,
            OutboxAppend {
                aggregate_type: "memory_entry",
                aggregate_id: &entry.entry_id,
                operation: "forget",
                payload: Some(&payload),
                watermark: Some(&watermark),
            },
            now,
        )?;
        let mut recomputed = 0_usize;
        for shared_id in shared_entry_ids {
            if shared_id == entry.entry_id {
                continue;
            }
            if self.store.get(tx, &shared_id)?.is_none() {
                continue;
            }
            self.recompute_evidence(tx, &shared_id, settings, now)?;
            recomputed += 1;
        }
        let deleted_total =
            revisions + links.len() + events_deleted + demands + cursors + snapshots;
        record_audit(
            tx,
            AuditRecord {
                operation: "entry_forget",
                actor: request.actor,
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_entry"),
                target_id: Some(&entry.entry_id),
                details: &map([
                    ("suppression_id", json!(suppression.suppression_id)),
                    ("entry_revision", json!(entry.current_revision)),
                    ("count", json!(deleted_total)),
                ]),
                now,
            },
        )?;
        Ok(json!({
            "entry_id": entry.entry_id,
            "suppression_id": suppression.suppression_id,
            "suppression_ids": suppression.suppression_ids,
            "forgotten_at": format_utc_micros(now),
            "deleted": {
                "revisions": revisions,
                "evidence": links.len(),
                "events": events_deleted,
                "demands": demands,
                "cursors": cursors,
                "snapshots": snapshots,
                "outbox": isolated,
                "recomputed_entries": recomputed,
            },
        }))
    }
}
