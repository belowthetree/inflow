//! One-time confirmation issuing and target-bound suppression release.

use super::*;

/// Input for issuing one one-time confirmation token.
#[derive(Debug, Clone)]
pub struct RequestConfirmation<'a> {
    pub operation: &'a str,
    pub target_id: Option<&'a str>,
    pub expected_revision: Option<u32>,
    pub action_id: Option<&'a str>,
    pub audience: MemoryAudience,
    pub ttl_seconds: u32,
    pub binding: ConfirmationBinding,
}

impl<'a> RequestConfirmation<'a> {
    /// Request a token for one high-risk operation.
    #[must_use]
    pub fn new(operation: &'a str) -> Self {
        Self {
            operation,
            target_id: None,
            expected_revision: None,
            action_id: None,
            audience: MemoryAudience::Local,
            ttl_seconds: DEFAULT_CONFIRMATION_TTL_SECONDS,
            binding: ConfirmationBinding::default(),
        }
    }
}

/// Input for an explicit, target-bound suppression release.
#[derive(Debug, Clone)]
pub struct ReleaseSuppression<'a> {
    pub suppression_id: &'a str,
    pub token: &'a str,
    pub audience: MemoryAudience,
    pub actor: &'a str,
    pub binding: ConfirmationBinding,
}

impl<'a> ReleaseSuppression<'a> {
    /// Release one suppression with its one-time token.
    #[must_use]
    pub fn new(suppression_id: &'a str, token: &'a str) -> Self {
        Self {
            suppression_id,
            token,
            audience: MemoryAudience::Local,
            actor: "user",
            binding: ConfirmationBinding::default(),
        }
    }
}

impl EntryService {
    // ------------------------------------------------------------------
    // Confirmation tokens / suppression release
    // ------------------------------------------------------------------
    /// Issue one target-bound one-time confirmation token.
    ///
    /// For `memory_forget` the target entry is resolved first so the token is
    /// bound to its current revision, content hash and evidence epoch. For
    /// `memory_release_suppression` the target suppression's immutable signature
    /// is bound as the content hash. Those bindings have no dedicated column and
    /// are folded into the stored token hash by `ConfirmationService`.
    pub fn request_confirmation(
        &self,
        conn: &Connection,
        request: &RequestConfirmation<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let issued = match request.operation {
            "memory_forget" => {
                let target_id = request.target_id.ok_or_else(|| {
                    IwError::validation("target_id", "an entry target is required")
                })?;
                let entry = self.store.require(conn, target_id)?;
                if let Some(expected) = request.expected_revision {
                    if expected != entry.current_revision {
                        return Err(revision_conflict(&entry, expected));
                    }
                }
                let mut binding = request.binding.clone();
                binding.evidence_epoch = Some(entry.evidence_epoch);
                self.confirmations.issue(
                    conn,
                    &ConfirmationRequest {
                        operation: request.operation,
                        target_kind: "memory_entry",
                        target_id: Some(&entry.entry_id),
                        expected_revision: Some(entry.current_revision),
                        content_hash: Some(&entry.content_hash),
                        action_id: request.action_id,
                        audience: request.audience,
                        ttl_seconds: request.ttl_seconds,
                        binding,
                    },
                    now,
                )?
            }
            "memory_release_suppression" => {
                let target_id = request.target_id.ok_or_else(|| {
                    IwError::validation("target_id", "a suppression target is required")
                })?;
                let stored = self.suppressions.get(conn, target_id)?.ok_or_else(|| {
                    IwError::new(ErrorCode::MemoryNotFound, "memory suppression not found")
                        .with_detail("suppression_id", target_id)
                })?;
                self.confirmations.issue(
                    conn,
                    &ConfirmationRequest {
                        operation: request.operation,
                        target_kind: "memory_suppression",
                        target_id: Some(&stored.suppression_id),
                        expected_revision: None,
                        content_hash: Some(&stored.signature),
                        action_id: request.action_id,
                        audience: request.audience,
                        ttl_seconds: request.ttl_seconds,
                        binding: request.binding.clone(),
                    },
                    now,
                )?
            }
            _ => self.confirmations.issue(
                conn,
                &ConfirmationRequest {
                    operation: request.operation,
                    target_kind: "memory_scope",
                    target_id: request.target_id,
                    expected_revision: request.expected_revision,
                    content_hash: None,
                    action_id: request.action_id,
                    audience: request.audience,
                    ttl_seconds: request.ttl_seconds,
                    binding: request.binding.clone(),
                },
                now,
            )?,
        };
        Ok(issued.to_value())
    }

    /// Release one suppression after consuming its target-bound token.
    ///
    /// Only the suppression row is deleted: deleted content, revisions and
    /// evidence are never restored.
    pub fn release_suppression(
        &self,
        tx: &Transaction<'_>,
        request: &ReleaseSuppression<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        let stored = self
            .suppressions
            .get(tx, request.suppression_id)?
            .ok_or_else(|| {
                IwError::new(ErrorCode::MemoryNotFound, "memory suppression not found")
                    .with_detail("suppression_id", request.suppression_id)
            })?;
        self.confirmations.consume(
            tx,
            &ConfirmationConsume {
                token: request.token.trim(),
                operation: "memory_release_suppression",
                target_kind: "memory_suppression",
                target_id: Some(&stored.suppression_id),
                expected_revision: None,
                content_hash: Some(&stored.signature),
                action_id: None,
                audience: request.audience,
                binding: request.binding.clone(),
            },
            now,
        )?;
        let released = self
            .suppressions
            .release(tx, &stored.suppression_id)?
            .ok_or_else(|| {
                IwError::new(ErrorCode::MemoryNotFound, "memory suppression not found")
                    .with_detail("suppression_id", stored.suppression_id.clone())
            })?;
        let mut watermark = Map::new();
        watermark.insert("suppression_id".to_owned(), json!(released.suppression_id));
        let mut payload = Map::new();
        payload.insert("suppression_id".to_owned(), json!(released.suppression_id));
        MemoryOutbox.append(
            tx,
            OutboxAppend {
                aggregate_type: "memory_suppression",
                aggregate_id: &released.suppression_id,
                operation: "release",
                payload: Some(&payload),
                watermark: Some(&watermark),
            },
            now,
        )?;
        record_audit(
            tx,
            AuditRecord {
                operation: "suppression_release",
                actor: request.actor,
                outcome: MemoryAuditOutcome::Ok,
                target_kind: Some("memory_suppression"),
                target_id: Some(&released.suppression_id),
                details: &map([("suppression_id", json!(released.suppression_id))]),
                now,
            },
        )?;
        Ok(json!({
            "suppression_id": released.suppression_id,
            "forgotten_at": format_utc_micros(released.forgotten_at),
            "algorithm_version": released.algorithm_version,
            "released": true,
        }))
    }
}
