//! Entry create/update/feedback requests and the evidence write path.

use super::*;

/// Input for `create`.
#[derive(Debug, Clone)]
pub struct EntryCreate<'a> {
    pub kind: MemoryKind,
    pub title: &'a str,
    pub content: &'a str,
    pub intent: Option<MemoryIntent>,
    pub subject: &'a [JsonMap],
    pub status: MemoryStatus,
    pub origin: ActorKind,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub actor: &'a str,
}

impl<'a> EntryCreate<'a> {
    /// Start a candidate user entry with the safe default policy.
    #[must_use]
    pub fn new(kind: MemoryKind, title: &'a str, content: &'a str) -> Self {
        Self {
            kind,
            title,
            content,
            intent: None,
            subject: &[],
            status: MemoryStatus::Candidate,
            origin: ActorKind::User,
            security_level: SecurityLevel::Normal,
            cloud_policy: CloudPolicy::LocalOnly,
            actor: "user",
        }
    }
}

/// Input for a user correction (`update`).
#[derive(Debug, Clone)]
pub struct EntryUpdate<'a> {
    pub entry_id: &'a str,
    pub expected_revision: u32,
    pub title: Option<&'a str>,
    pub content: Option<&'a str>,
    pub intent: Option<MemoryIntent>,
    pub subject: Option<&'a [JsonMap]>,
    pub actor: &'a str,
}

impl<'a> EntryUpdate<'a> {
    /// Start a correction of one entry.
    #[must_use]
    pub fn new(entry_id: &'a str, expected_revision: u32) -> Self {
        Self {
            entry_id,
            expected_revision,
            title: None,
            content: None,
            intent: None,
            subject: None,
            actor: "user",
        }
    }
}

/// Input for trusted `confirm` / `reject` / `pin` / `unpin`.
#[derive(Debug, Clone)]
pub struct EntryFeedback<'a> {
    pub entry_id: &'a str,
    pub action: MemoryFeedbackAction,
    pub expected_revision: u32,
    pub actor: &'a str,
}

impl<'a> EntryFeedback<'a> {
    /// Start one feedback action.
    #[must_use]
    pub fn new(entry_id: &'a str, action: MemoryFeedbackAction, expected_revision: u32) -> Self {
        Self {
            entry_id,
            action,
            expected_revision,
            actor: "user",
        }
    }
}

impl EntryService {
    // ------------------------------------------------------------------
    // Create / update
    // ------------------------------------------------------------------
    /// Create one trusted `user`-, `agent`- or derived `rule`-authored entry.
    ///
    /// A user entry may start `active` when its kind allows it. An agent entry is
    /// always forced to `candidate`, `normal`, `local_only` and `is_derived =
    /// false`, and may only be a preference or a note: until the user confirms
    /// it, no context builder or retrieval path may surface it. A rule entry
    /// (T5.3b session-end candidates) may only be a `candidate` preference and is
    /// always `is_derived = true`, `normal` / `local_only`; it is still invisible
    /// until the user confirms it. Every other origin (parser / model / system)
    /// is rejected here.
    pub fn create(
        &self,
        tx: &Transaction<'_>,
        request: &EntryCreate<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        if !matches!(
            request.origin,
            ActorKind::User | ActorKind::Agent | ActorKind::Rule
        ) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "entries created through this service must be user-, agent- or rule-authored",
            )
            .with_detail("field", "origin"));
        }
        let agent = request.origin == ActorKind::Agent;
        let rule = request.origin == ActorKind::Rule;
        if rule
            && !(request.kind == MemoryKind::Preference
                && request.status == MemoryStatus::Candidate)
        {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a rule may only create a candidate preference entry",
            )
            .with_detail("field", "kind")
            .with_detail("kind", request.kind.as_str()));
        }
        if agent && !matches!(request.kind, MemoryKind::Preference | MemoryKind::Note) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "an agent may only create a preference or note entry",
            )
            .with_detail("field", "kind")
            .with_detail("kind", request.kind.as_str()));
        }
        let status = if agent || rule {
            MemoryStatus::Candidate
        } else {
            request.status
        };
        let allowed = allowed_create_statuses(request.kind);
        if !allowed.contains(&status) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "this entry kind cannot be created in that status",
            )
            .with_detail("field", "status")
            .with_detail("kind", request.kind.as_str()));
        }
        let title = normalize_title(request.title)?;
        let content = normalize_content(request.content)?;
        let subject = normalize_subject_filters(request.subject)?;
        let subject_json = subject_json(&subject)?;
        if request.kind == MemoryKind::Demand && request.intent.is_none() {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry requires an explicit intent",
            )
            .with_detail("field", "intent"));
        }
        let identity = SuppressionIdentity::for_fields(
            request.kind,
            request.intent,
            &subject_json,
            &title,
            &content,
        )?;
        self.suppressions.ensure_not_suppressed(tx, &identity)?;
        let entry = NewEntry {
            kind: request.kind,
            status,
            origin: request.origin,
            is_derived: rule,
            title: request.title.to_owned(),
            content: request.content.to_owned(),
            intent: request.intent,
            subject,
            security_level: if agent || rule {
                SecurityLevel::Normal
            } else {
                request.security_level
            },
            cloud_policy: if agent || rule {
                CloudPolicy::LocalOnly
            } else {
                request.cloud_policy
            },
            pinned: false,
            evidence_state: MemoryEvidenceState::Missing,
            evidence_epoch: 0,
            algorithm_version: None,
            last_evidence_at: None,
            last_activity_at: None,
        };
        let entry = self
            .store
            .create(tx, &entry, request.actor, "create", now)?;
        append_entry_outbox(tx, "upsert", &entry, None, now)?;
        record_audit(
            tx,
            AuditRecord {
                operation: "entry_create",
                actor: request.actor,
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_entry"),
                target_id: Some(&entry.entry_id),
                details: &map([("entry_revision", json!(entry.current_revision))]),
                now,
            },
        )?;
        Ok(entry.to_value())
    }

    /// Apply one user correction with optimistic concurrency.
    pub fn update(
        &self,
        tx: &Transaction<'_>,
        request: &EntryUpdate<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let current = self.store.require(tx, request.entry_id)?;
        if request.expected_revision != current.current_revision {
            return Err(revision_conflict(&current, request.expected_revision));
        }
        if request.title.is_none()
            && request.content.is_none()
            && request.intent.is_none()
            && request.subject.is_none()
        {
            return Ok(current.to_value());
        }
        let title = match request.title {
            Some(value) => normalize_title(value)?,
            None => current.title.clone(),
        };
        let content = match request.content {
            Some(value) => normalize_content(value)?,
            None => current.content.clone(),
        };
        let intent = request.intent.or(current.intent);
        let subject_json = match request.subject {
            Some(filters) => subject_json(&normalize_subject_filters(filters)?)?,
            None => current.subject_json.clone(),
        };
        if current.kind == MemoryKind::Demand && intent.is_none() {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry requires an explicit intent",
            )
            .with_detail("field", "intent"));
        }
        let identity =
            SuppressionIdentity::for_fields(current.kind, intent, &subject_json, &title, &content)?;
        self.suppressions.ensure_not_suppressed(tx, &identity)?;
        let changes = EntryChanges {
            title: request.title.map(str::to_owned),
            content: request.content.map(str::to_owned),
            intent: request.intent.map(Some),
            subject: match request.subject {
                Some(filters) => Some(normalize_subject_filters(filters)?),
                None => None,
            },
            ..EntryChanges::default()
        };
        let updated = self.store.update(
            tx,
            &current.entry_id,
            &changes,
            request.actor,
            "correction",
            now,
            Some(request.expected_revision),
        )?;
        append_entry_outbox(tx, "upsert", &updated, None, now)?;
        record_audit(
            tx,
            AuditRecord {
                operation: "entry_update",
                actor: request.actor,
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_entry"),
                target_id: Some(&updated.entry_id),
                details: &map([("entry_revision", json!(updated.current_revision))]),
                now,
            },
        )?;
        Ok(updated.to_value())
    }

    // ------------------------------------------------------------------
    // Feedback
    // ------------------------------------------------------------------
    /// Apply trusted `confirm` / `reject` / `pin` / `unpin`.
    pub fn feedback(
        &self,
        tx: &Transaction<'_>,
        request: &EntryFeedback<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let current = self.store.require(tx, request.entry_id)?;
        if request.expected_revision != current.current_revision {
            return Err(revision_conflict(&current, request.expected_revision));
        }
        let action = request.action;
        let audit_operation = match action {
            MemoryFeedbackAction::Confirm => "entry_confirm",
            MemoryFeedbackAction::Reject => "entry_reject",
            MemoryFeedbackAction::Pin => "entry_pin",
            MemoryFeedbackAction::Unpin => "entry_unpin",
        };
        if matches!(
            action,
            MemoryFeedbackAction::Confirm | MemoryFeedbackAction::Pin
        ) {
            let identity = SuppressionIdentity::for_entry(&current)?;
            self.suppressions.ensure_not_suppressed(tx, &identity)?;
        }
        let updated = match action {
            MemoryFeedbackAction::Confirm => self.store.confirm(
                tx,
                &current.entry_id,
                Some(request.expected_revision),
                request.actor,
                now,
            )?,
            MemoryFeedbackAction::Reject => self.store.reject(
                tx,
                &current.entry_id,
                Some(request.expected_revision),
                request.actor,
                now,
            )?,
            MemoryFeedbackAction::Pin | MemoryFeedbackAction::Unpin => {
                let pinned = action == MemoryFeedbackAction::Pin;
                let preserve = current.confirmation_is_valid();
                let mut changes = EntryChanges {
                    pinned: Some(pinned),
                    ..EntryChanges::default()
                };
                if preserve {
                    let next_revision =
                        current.current_revision.checked_add(1).ok_or_else(|| {
                            IwError::internal("memory entry revision is out of range")
                        })?;
                    changes.user_confirmed_at = Some(current.user_confirmed_at);
                    changes.confirmed_revision = Some(Some(next_revision));
                    changes.confirmed_content_hash = Some(Some(current.content_hash.clone()));
                    changes.confirmed_evidence_epoch = Some(Some(current.evidence_epoch));
                }
                let updated = self.store.update(
                    tx,
                    &current.entry_id,
                    &changes,
                    request.actor,
                    if pinned { "pin" } else { "unpin" },
                    now,
                    Some(request.expected_revision),
                )?;
                if preserve {
                    tx.execute(
                        "UPDATE memory_evidence SET confirmation_revision = ?1 \
                         WHERE entry_id = ?2 AND evidence_type = 'user_confirmation' \
                         AND confirmation_revision < ?1",
                        params![i64::from(updated.current_revision), updated.entry_id],
                    )
                    .map_err(|error| {
                        IwError::storage(format!(
                            "failed to rebind memory evidence confirmation: {error}"
                        ))
                    })?;
                }
                updated
            }
        };
        append_entry_outbox(tx, "feedback", &updated, None, now)?;
        record_audit(
            tx,
            AuditRecord {
                operation: audit_operation,
                actor: request.actor,
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_entry"),
                target_id: Some(&updated.entry_id),
                details: &map([
                    ("entry_revision", json!(updated.current_revision)),
                    ("operation", json!(action.as_str())),
                ]),
                now,
            },
        )?;
        Ok(updated.to_value())
    }

    // ------------------------------------------------------------------
    // Evidence
    // ------------------------------------------------------------------
    /// Link exactly one source and recompute the entry's evidence state.
    pub fn link_evidence(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        request: &EvidenceRequest<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let entry = self.store.require(tx, entry_id)?;
        let (link, created) = self
            .evidence
            .link_with_status(tx, &entry.entry_id, request, now)?;
        if created {
            let mut watermark = Map::new();
            watermark.insert("entry_id".to_owned(), json!(entry.entry_id));
            watermark.insert("revision".to_owned(), json!(entry.current_revision));
            watermark.insert("evidence_id".to_owned(), json!(link.evidence_id));
            let mut payload = Map::new();
            payload.insert("entry_id".to_owned(), json!(entry.entry_id));
            payload.insert("revision".to_owned(), json!(entry.current_revision));
            payload.insert("evidence_id".to_owned(), json!(link.evidence_id));
            MemoryOutbox.append(
                tx,
                OutboxAppend {
                    aggregate_type: "memory_entry",
                    aggregate_id: &entry.entry_id,
                    operation: "upsert",
                    payload: Some(&payload),
                    watermark: Some(&watermark),
                },
                now,
            )?;
        }
        let settings = load_memory_settings(tx)?;
        let result = self.recompute_evidence(tx, &entry.entry_id, &settings, now)?;
        Ok(json!({
            "evidence": link.to_value(),
            "created": created,
            "entry_id": result["entry_id"].clone(),
            "entry_revision": result["entry_revision"].clone(),
            "status": result["status"].clone(),
            "evidence_state": result["evidence_state"].clone(),
            "evidence_epoch": result["evidence_epoch"].clone(),
            "security_level": result["security_level"].clone(),
            "cloud_policy": result["cloud_policy"].clone(),
        }))
    }

    /// Re-evaluate every evidence source; write a semantic revision only when
    /// the entry semantics or policy actually change.
    pub fn recompute_evidence(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let entry = self.store.require(tx, entry_id)?;
        if entry.kind == MemoryKind::Demand && entry.is_derived {
            // A derived demand's evidence is the (intent, subject_hash) event set
            // maintained by the demand projector, not per-event memory_evidence
            // rows. Recomputing it from an (always empty) link list would wrongly
            // archive every promoted demand.
            return Ok(json!({
                "entry_id": entry.entry_id,
                "evidence_state": entry.evidence_state.as_str(),
                "skipped": true,
                "reason": "derived_demand_evidence",
                "entry_revision": entry.current_revision,
                "status": entry.status.as_str(),
                "evidence_epoch": entry.evidence_epoch,
                "security_level": entry.security_level.as_str(),
                "cloud_policy": entry.cloud_policy.as_str(),
                "changed": false,
                "archived": false,
                "source_changes": 0,
                "link_count": self.evidence.count(tx, &entry.entry_id)?,
                "valid_count": 0,
                "stale_count": 0,
                "quarantined_count": 0,
                "reasons": [],
            }));
        }
        let evaluation = self.evidence.refresh(tx, &entry)?;
        let state_changed = evaluation.state != entry.evidence_state;
        let policy_changed = evaluation.security_level != entry.security_level
            || evaluation.cloud_policy != entry.cloud_policy;
        let source_changes = evaluation.source_changes + evaluation.policy_changes;
        let mut changes = EntryChanges::default();
        if state_changed {
            changes.evidence_state = Some(evaluation.state);
        }
        if policy_changed {
            changes.security_level = Some(evaluation.security_level);
            changes.cloud_policy = Some(evaluation.cloud_policy);
        }
        let mut archived = false;
        if (evaluation.state == MemoryEvidenceState::Missing
            || evaluation.state == MemoryEvidenceState::Quarantined)
            && entry.is_derived
            && matches!(entry.status, MemoryStatus::Candidate | MemoryStatus::Active)
        {
            changes.status = Some(MemoryStatus::Archived);
            archived = true;
        }
        let mut updated = entry.clone();
        if state_changed || policy_changed || source_changes > 0 {
            changes.evidence_epoch = Some(
                entry
                    .evidence_epoch
                    .checked_add(1)
                    .ok_or_else(|| IwError::internal("evidence epoch is out of range"))?,
            );
        }
        if !changes.is_empty() {
            updated = self.store.update(
                tx,
                &entry.entry_id,
                &changes,
                ActorKind::Rule.as_str(),
                if archived { "archive" } else { "evidence" },
                now,
                None,
            )?;
            append_entry_outbox(
                tx,
                "upsert",
                &updated,
                Some(("evidence_epoch", json!(updated.evidence_epoch))),
                now,
            )?;
            let reason_code = evaluation
                .reasons
                .first()
                .map_or("policy_tightened", |reason| reason.code.as_str());
            let audit_operation = if evaluation.state == MemoryEvidenceState::Missing {
                "source_deleted"
            } else {
                "source_degraded"
            };
            record_audit(
                tx,
                AuditRecord {
                    operation: audit_operation,
                    actor: ActorKind::Rule.as_str(),
                    outcome: MemoryAuditOutcome::Ok,
                    target_kind: Some("memory_entry"),
                    target_id: Some(&updated.entry_id),
                    details: &map([
                        ("entry_revision", json!(updated.current_revision)),
                        ("reason_code", json!(reason_code)),
                        ("count", json!(source_changes)),
                        ("settings_revision", json!(settings.settings_revision)),
                    ]),
                    now,
                },
            )?;
        }
        if let Some(latest) = evaluation.last_evidence_at {
            if entry.last_evidence_at != Some(latest) {
                self.store
                    .touch_statistics(tx, &entry.entry_id, None, Some(latest))?;
            }
        }
        Ok(json!({
            "entry_id": updated.entry_id,
            "entry_revision": updated.current_revision,
            "status": updated.status.as_str(),
            "evidence_state": updated.evidence_state.as_str(),
            "evidence_epoch": updated.evidence_epoch,
            "security_level": updated.security_level.as_str(),
            "cloud_policy": updated.cloud_policy.as_str(),
            "changed": !changes.is_empty(),
            "archived": archived,
            "source_changes": source_changes,
            "link_count": evaluation.link_count,
            "valid_count": evaluation.valid_count,
            "stale_count": evaluation.stale_count,
            "quarantined_count": evaluation.quarantined_count,
            "reasons": evaluation.reasons.iter().map(|reason| json!({
                "code": reason.code,
                "count": reason.count,
            })).collect::<Vec<_>>(),
        }))
    }

    /// Return the evidence chain with per-link validation (read-only).
    pub fn evidence_payload(&self, conn: &Connection, entry_id: &str) -> Result<Value> {
        let entry = self.store.require(conn, entry_id)?;
        let evaluation = self.evidence.evaluate(conn, &entry)?;
        Ok(evaluation.to_value(&entry))
    }
}
