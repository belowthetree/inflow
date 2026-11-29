//! Trusted semantic-entry service: create, revise, feedback, evidence, find,
//! read, confirm, forget, and suppression release.
//!
//! This module owns the policy that the policy-free [`crate::entry_store`] does
//! not: which kind may be created in which status, when a suppression blocks a
//! write, the same-transaction outbox/audit rows, evidence re-evaluation, the
//! keyset-paged `find`/`read` surface, and the all-or-nothing `forget` cascade.
//!
//! The rules mirror the Python service:
//!
//! * a trusted user-authored `note` may be created `active`; preferences and
//!   demands are created as `candidate`; `origin` is always `user`;
//! * `confirm` is the only way to make a preference active; `reject` clears the
//!   confirmation and blocks confirm; `pin` only affects ordering/retention and
//!   never confirms, reactivates, or bypasses a suppression;
//! * a semantic change increments the revision and clears the old confirmation,
//!   while a statistics refresh writes no revision;
//! * evidence is one source per row; the entry takes the strictest security and
//!   cloud policy; source changes/deletion/secret escalation degrade the entry
//!   and a derived entry without evidence is archived (a trusted user note stays
//!   active but reports `missing`); a derived demand skips per-event evidence;
//! * `find` is literal, case-sensitive, keyset-paged and cursor-bound to the
//!   query, audience, settings hash, permission epoch and expiry; `read` slices
//!   by Unicode code point and re-authorises against the *current* policy;
//! * `forget` consumes a one-time target-bound token, writes the durable
//!   suppression first, isolates pending outbox work, hard-deletes memory
//!   semantics only, marks ready snapshots stale, invalidates every cursor, and
//!   never touches items/sources/assets/documents/chunks/jobs/agent history.
//!
//! Audit rows contain only an allow-listed metadata whitelist; titles, content,
//! queries, paths, refs and previews are never written.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension, Transaction,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use iw_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use iw_domain::models::JsonMap;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::{ts_from_micros, ts_to_micros};

use crate::confirmations::{
    ConfirmationBinding, ConfirmationConsume, ConfirmationRequest, ConfirmationService,
    DEFAULT_CONFIRMATION_TTL_SECONDS,
};
use crate::contracts::{
    canonical_json, decode_ref, encode_ref, normalize_subject_filters, sha256_hex, subject_json,
    MemoryAudience, MemoryEvidenceState, MemoryFeedbackAction, MemoryIntent, MemoryKind,
    MemoryStatus, DEFAULT_FIND_LIMIT, DEFAULT_READ_LIMIT, ENTRY_ALGORITHM_VERSION, MAX_FIND_LIMIT,
    MAX_READ_LIMIT,
};
use crate::entry_store::{
    normalize_content, normalize_title, EntryChanges, EntrySnapshot, EntryStore, NewEntry,
};
use crate::evidence::{EvidenceRequest, EvidenceStore};
use crate::outbox::{MemoryOutbox, OutboxAppend};
use crate::settings::{load_memory_settings, MemorySettings};
use crate::suppression::{SuppressionIdentity, SuppressionStore};
use crate::timezones::{format_utc_micros, parse_utc_micros, truncate_micros};

/// A paging cursor lives for one hour; a destructive forget invalidates all of
/// them, so an in-flight page after forget fails closed instead of leaking.
pub const CURSOR_TTL_SECONDS: i64 = 3_600;
/// Fixed, documented ordering for every `find` page.
pub const FIND_ORDER: [&str; 3] = ["pinned DESC", "updated_at DESC", "id DESC"];
/// Maximum accepted literal `find` query length.
pub const MAX_FIND_QUERY_CHARS: usize = 200;
/// Maximum accepted serialized cursor scope length.
pub const MAX_CURSOR_SCOPE_CHARS: usize = 4_096;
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

/// Filters for the literal, keyset-paged `find` surface.
#[derive(Debug, Clone)]
pub struct FindQuery<'a> {
    pub kind: Option<MemoryKind>,
    pub status: Option<MemoryStatus>,
    pub origin: Option<ActorKind>,
    pub intent: Option<MemoryIntent>,
    pub query: Option<&'a str>,
    pub subject: Option<&'a [JsonMap]>,
    pub pinned: Option<bool>,
    pub derived: Option<bool>,
    pub limit: u32,
    pub cursor: Option<&'a str>,
    pub audience: MemoryAudience,
}

impl Default for FindQuery<'_> {
    fn default() -> Self {
        Self {
            kind: None,
            status: None,
            origin: None,
            intent: None,
            query: None,
            subject: None,
            pinned: None,
            derived: None,
            limit: DEFAULT_FIND_LIMIT,
            cursor: None,
            audience: MemoryAudience::Local,
        }
    }
}

/// One revision-bound `read` request.
#[derive(Debug, Clone)]
pub struct ReadQuery<'a> {
    pub reference: &'a str,
    pub offset: u32,
    pub limit: u32,
    pub audience: MemoryAudience,
}

impl<'a> ReadQuery<'a> {
    /// Read a ref from its beginning with the default page size.
    #[must_use]
    pub fn new(reference: &'a str) -> Self {
        Self {
            reference,
            offset: 0,
            limit: DEFAULT_READ_LIMIT,
            audience: MemoryAudience::Local,
        }
    }
}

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

/// Trusted semantic-entry service.
///
/// Every method takes the caller's connection/transaction: an entry revision,
/// its evidence, the audit row, the outbox row and the cursor are committed or
/// rolled back together. The service never opens its own transaction.
#[derive(Debug, Clone)]
pub struct EntryService {
    data_dir: PathBuf,
    store: EntryStore,
    evidence: EvidenceStore,
    confirmations: ConfirmationService,
    suppressions: SuppressionStore,
}

impl EntryService {
    /// Build a service rooted at the application data directory.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        Self {
            suppressions: SuppressionStore::new(&data_dir),
            data_dir,
            store: EntryStore,
            evidence: EvidenceStore,
            confirmations: ConfirmationService,
        }
    }

    /// The application data directory this service was built with.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The policy-free entry store.
    #[must_use]
    pub fn store(&self) -> &EntryStore {
        &self.store
    }

    /// The evidence store.
    #[must_use]
    pub fn evidence(&self) -> &EvidenceStore {
        &self.evidence
    }

    /// The suppression store (minimal retrieval/context check interface).
    #[must_use]
    pub fn suppressions(&self) -> &SuppressionStore {
        &self.suppressions
    }

    // ------------------------------------------------------------------
    // Create / update
    // ------------------------------------------------------------------
    /// Create one trusted user-authored entry.
    pub fn create(
        &self,
        tx: &Transaction<'_>,
        request: &EntryCreate<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        if request.origin != ActorKind::User {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "entries created through this service are user-authored",
            )
            .with_detail("field", "origin"));
        }
        let allowed = allowed_create_statuses(request.kind);
        if !allowed.contains(&request.status) {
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
            status: request.status,
            origin: ActorKind::User,
            is_derived: false,
            title: request.title.to_owned(),
            content: request.content.to_owned(),
            intent: request.intent,
            subject,
            security_level: request.security_level,
            cloud_policy: request.cloud_policy,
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

    // ------------------------------------------------------------------
    // Find
    // ------------------------------------------------------------------
    /// Structured, literal (case-sensitive), keyset-paged entry search.
    pub fn find(
        &self,
        tx: &Transaction<'_>,
        request: &FindQuery<'_>,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        if !(1..=MAX_FIND_LIMIT).contains(&request.limit) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                format!("limit must be between 1 and {MAX_FIND_LIMIT}"),
            )
            .with_detail("field", "limit"));
        }
        let mut query = request.query;
        if let Some(text) = query {
            if text.chars().count() > MAX_FIND_QUERY_CHARS {
                return Err(IwError::new(
                    ErrorCode::MemoryInvalidQuery,
                    format!("query must be at most {MAX_FIND_QUERY_CHARS} characters"),
                )
                .with_detail("field", "query"));
            }
            if text.trim().is_empty() {
                query = None;
            }
        }
        let subject = match request.subject {
            Some(filters) => normalize_subject_filters(filters)?,
            None => Vec::new(),
        };
        let query_hash = find_query_hash(request, query, &subject)?;
        let head = outbox_head(tx)?;
        let mut boundary_max = ts_to_micros(now);
        let mut last_position: Option<Map<String, Value>> = None;
        if let Some(cursor) = request.cursor {
            let row = load_cursor(tx, cursor, now)?;
            validate_cursor_scope(tx, &row, &query_hash, request.audience, settings, now)?;
            let scope = parse_cursor_scope(&row.scope_json)?;
            let boundary = scope
                .get("boundary")
                .and_then(Value::as_object)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            let max_updated = boundary
                .get("max_updated_at")
                .and_then(Value::as_str)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            boundary_max = ts_to_micros(parse_utc_micros(max_updated)?);
            last_position = boundary.get("last").and_then(Value::as_object).cloned();
            tx.execute("DELETE FROM memory_cursors WHERE id = ?1", [&row.id])
                .map_err(|error| {
                    IwError::storage(format!("failed to consume a memory cursor: {error}"))
                })?;
        } else {
            tx.execute(
                "DELETE FROM memory_cursors WHERE expires_at <= ?1",
                [ts_to_micros(now)],
            )
            .map_err(|error| {
                IwError::storage(format!("failed to recycle memory cursors: {error}"))
            })?;
        }
        let mut where_clauses = vec!["security_level IN ('normal', 'private')".to_owned()];
        let mut sql_params: Vec<SqlValue> = Vec::new();
        if let Some(kind) = request.kind {
            where_clauses.push("kind = ?".to_owned());
            sql_params.push(SqlValue::Text(kind.as_str().to_owned()));
        }
        if let Some(status) = request.status {
            where_clauses.push("status = ?".to_owned());
            sql_params.push(SqlValue::Text(status.as_str().to_owned()));
        }
        if let Some(origin) = request.origin {
            where_clauses.push("origin = ?".to_owned());
            sql_params.push(SqlValue::Text(origin.as_str().to_owned()));
        }
        if let Some(intent) = request.intent {
            where_clauses.push("intent = ?".to_owned());
            sql_params.push(SqlValue::Text(intent.as_str().to_owned()));
        }
        if let Some(text) = query {
            where_clauses.push("(instr(title, ?) > 0 OR instr(content, ?) > 0)".to_owned());
            sql_params.push(SqlValue::Text(text.to_owned()));
            sql_params.push(SqlValue::Text(text.to_owned()));
        }
        for filter in &subject {
            where_clauses.push("instr(subject_json, ?) > 0".to_owned());
            sql_params.push(SqlValue::Text(filter_fragment(filter)?));
        }
        if request.audience == MemoryAudience::Cloud {
            where_clauses
                .push("cloud_policy = 'cloud_allowed' AND security_level = 'normal'".to_owned());
        }
        if let Some(pinned) = request.pinned {
            where_clauses.push("pinned = ?".to_owned());
            sql_params.push(SqlValue::Integer(i64::from(u8::from(pinned))));
        }
        if let Some(derived) = request.derived {
            where_clauses.push("is_derived = ?".to_owned());
            sql_params.push(SqlValue::Integer(i64::from(u8::from(derived))));
        }
        where_clauses.push("updated_at <= ?".to_owned());
        sql_params.push(SqlValue::Integer(boundary_max));
        if let Some(last) = &last_position {
            let pinned = last.get("pinned").and_then(Value::as_i64).unwrap_or(0);
            let updated_at = last
                .get("updated_at")
                .and_then(Value::as_str)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            let updated_at = ts_to_micros(parse_utc_micros(updated_at)?);
            let entry_id = last
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            where_clauses.push(
                "(pinned < ? OR (pinned = ? AND (updated_at < ? OR \
                 (updated_at = ? AND id < ?))))"
                    .to_owned(),
            );
            sql_params.push(SqlValue::Integer(pinned));
            sql_params.push(SqlValue::Integer(pinned));
            sql_params.push(SqlValue::Integer(updated_at));
            sql_params.push(SqlValue::Integer(updated_at));
            sql_params.push(SqlValue::Text(entry_id.to_owned()));
        }
        let limit_plus_one = i64::from(request.limit) + 1;
        sql_params.push(SqlValue::Integer(limit_plus_one));
        let sql = format!(
            "SELECT id FROM memory_entries WHERE {} ORDER BY pinned DESC, updated_at DESC, \
             id DESC LIMIT ?",
            where_clauses.join(" AND ")
        );
        let mut statement = tx.prepare(&sql).map_err(|error| {
            IwError::storage(format!("failed to prepare the memory entry find: {error}"))
        })?;
        let ids = statement
            .query_map(params_from_iter(sql_params.iter()), |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| IwError::storage(format!("failed to read memory entries: {error}")))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| {
                IwError::storage(format!("failed to decode memory entry ids: {error}"))
            })?;
        let has_more = ids.len() > request.limit as usize;
        let mut entries = Vec::with_capacity(ids.len().min(request.limit as usize));
        for id in ids.iter().take(request.limit as usize) {
            if let Some(entry) = self.store.get(tx, id)? {
                entries.push(entry);
            }
        }
        let mut next_cursor = None;
        if has_more {
            if let Some(last) = entries.last() {
                let scope = json!({
                    "v": 1,
                    "order": FIND_ORDER,
                    "boundary": {
                        "max_updated_at": format_utc_micros(now),
                        "last": {
                            "pinned": i64::from(u8::from(last.pinned)),
                            "updated_at": format_utc_micros(last.updated_at),
                            "id": last.entry_id,
                        },
                    },
                });
                next_cursor = Some(insert_cursor(
                    tx,
                    &query_hash,
                    &scope,
                    head,
                    request.audience,
                    settings,
                    now,
                )?);
            }
        }
        let mut payload_entries = Vec::with_capacity(entries.len());
        for entry in &entries {
            payload_entries.push(entry_dto_with_ref(entry)?);
        }
        let reasons = if has_more {
            json!([{"code": "truncated", "count": 1}])
        } else {
            json!([])
        };
        Ok(json!({
            "entries": payload_entries,
            "count": entries.len(),
            "limit": request.limit,
            "cursor": next_cursor,
            "audience": request.audience.as_str(),
            "coverage": {
                "state": if has_more { "partial" } else { "full" },
                "unknown_count": 0,
                "stale": false,
                "reasons": reasons,
            },
        }))
    }

    // ------------------------------------------------------------------
    // Read
    // ------------------------------------------------------------------
    /// Read the current or a retained old revision, split by Unicode code point.
    pub fn read(
        &self,
        conn: &Connection,
        request: &ReadQuery<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let _now = now;
        let decoded = decode_ref(request.reference)?;
        if !(1..=MAX_READ_LIMIT).contains(&request.limit) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                format!("limit must be between 1 and {MAX_READ_LIMIT}"),
            )
            .with_detail("field", "limit"));
        }
        let entry_id = decoded.entry_id.to_string();
        let entry = self.store.get(conn, &entry_id)?.ok_or_else(|| {
            IwError::new(ErrorCode::MemoryNotFound, "memory entry not found")
                .with_detail("entry_id", entry_id.clone())
        })?;
        if decoded.revision > entry.current_revision {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidRef,
                "memory ref points past the current revision",
            )
            .with_detail("entry_id", entry.entry_id.clone())
            .with_detail("revision", decoded.revision));
        }
        let snapshot = if decoded.revision == entry.current_revision {
            entry.clone()
        } else {
            self.store
                .get_revision(conn, &entry.entry_id, decoded.revision)?
                .ok_or_else(|| {
                    IwError::new(
                        ErrorCode::MemoryInvalidRef,
                        "memory ref revision does not exist",
                    )
                    .with_detail("entry_id", entry.entry_id.clone())
                    .with_detail("revision", decoded.revision)
                })?
        };
        if snapshot.content_hash != decoded.content_hash {
            return Err(IwError::new(
                ErrorCode::MemorySourceChanged,
                "memory ref no longer matches the stored revision",
            )
            .with_detail("entry_id", entry.entry_id.clone())
            .with_detail("revision", decoded.revision));
        }
        authorize(&entry, request.audience)?;
        let content_chars = snapshot.content.chars().collect::<Vec<_>>();
        let total = content_chars.len();
        let offset = request.offset as usize;
        let start = offset.min(total);
        let end = (offset + request.limit as usize).min(total);
        let chunk = content_chars[start..end].iter().collect::<String>();
        let next_offset = if end < total {
            u32::try_from(end).ok()
        } else {
            None
        };
        let mut entry_payload = snapshot.to_value();
        if let Value::Object(map) = &mut entry_payload {
            map.remove("content");
            map.insert("content_length".to_owned(), json!(total));
        }
        let mut reasons: Vec<Value> = Vec::new();
        if entry.evidence_state != MemoryEvidenceState::Supported {
            reasons.push(json!({
                "code": format!("evidence_{}", entry.evidence_state.as_str()),
                "count": 1,
            }));
        }
        let stale = matches!(
            entry.evidence_state,
            MemoryEvidenceState::Stale | MemoryEvidenceState::Quarantined
        );
        let coverage_state = if reasons.is_empty() {
            "full"
        } else {
            "partial"
        };
        Ok(json!({
            "ref": request.reference,
            "entry": entry_payload,
            "current": decoded.revision == entry.current_revision,
            "revision": snapshot.current_revision,
            "content": chunk,
            "offset": request.offset,
            "next_offset": next_offset,
            "audience": request.audience.as_str(),
            "coverage": {
                "state": coverage_state,
                "unknown_count": 0,
                "stale": stale,
                "reasons": reasons,
            },
        }))
    }
}

// ---------------------------------------------------------------------------
// Authorisation and cursor helpers
// ---------------------------------------------------------------------------

fn authorize(entry: &EntrySnapshot, audience: MemoryAudience) -> Result<()> {
    if entry.security_level == SecurityLevel::Secret {
        return Err(IwError::new(
            ErrorCode::MemoryNotFound,
            "memory entry not found",
        ));
    }
    if audience == MemoryAudience::Cloud
        && (entry.cloud_policy != CloudPolicy::CloudAllowed
            || entry.security_level != SecurityLevel::Normal)
    {
        return Err(IwError::new(
            ErrorCode::MemoryNotFound,
            "memory entry not found",
        ));
    }
    Ok(())
}

fn find_query_hash(
    request: &FindQuery<'_>,
    query: Option<&str>,
    subject: &[JsonMap],
) -> Result<String> {
    let mut filters = Map::new();
    filters.insert(
        "kind".to_owned(),
        request
            .kind
            .map_or(Value::Null, |kind| json!(kind.as_str())),
    );
    filters.insert(
        "status".to_owned(),
        request
            .status
            .map_or(Value::Null, |status| json!(status.as_str())),
    );
    filters.insert(
        "origin".to_owned(),
        request
            .origin
            .map_or(Value::Null, |origin| json!(origin.as_str())),
    );
    filters.insert(
        "intent".to_owned(),
        request
            .intent
            .map_or(Value::Null, |intent| json!(intent.as_str())),
    );
    filters.insert(
        "query".to_owned(),
        query.map_or(Value::Null, |text| json!(text)),
    );
    filters.insert(
        "subject".to_owned(),
        Value::Array(subject.iter().cloned().map(Value::Object).collect()),
    );
    filters.insert(
        "pinned".to_owned(),
        request.pinned.map_or(Value::Null, |value| json!(value)),
    );
    filters.insert(
        "derived".to_owned(),
        request.derived.map_or(Value::Null, |value| json!(value)),
    );
    let payload = json!({
        "v": 1,
        "filters": Value::Object(filters),
        "order": FIND_ORDER,
        "audience": request.audience.as_str(),
    });
    Ok(sha256_hex(&canonical_json(&payload)?))
}

struct CursorRow {
    id: String,
    query_hash: String,
    scope_json: String,
    audience: String,
    settings_hash: String,
    permission_epoch: i64,
    expires_at: i64,
}

fn load_cursor(tx: &Transaction<'_>, cursor: &str, now: DateTime<Utc>) -> Result<CursorRow> {
    let cleaned = cursor.trim();
    if cleaned.is_empty() || cleaned.chars().count() > 64 {
        return Err(cursor_expired("the memory cursor is not valid"));
    }
    let canonical = match iw_domain::validate::parse_uuid(cleaned, "cursor") {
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

fn validate_cursor_scope(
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

fn parse_cursor_scope(encoded: &str) -> Result<Map<String, Value>> {
    let value: Value = serde_json::from_str(encoded)
        .map_err(|_| cursor_expired("the memory cursor is not valid"))?;
    let Value::Object(scope) = value else {
        return Err(cursor_expired("the memory cursor is not valid"));
    };
    Ok(scope)
}

fn insert_cursor(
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

fn cursor_expired(message: &'static str) -> IwError {
    IwError::new(ErrorCode::MemoryCursorExpired, message)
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

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn allowed_create_statuses(kind: MemoryKind) -> &'static [MemoryStatus] {
    match kind {
        MemoryKind::Preference | MemoryKind::Demand => &[MemoryStatus::Candidate],
        MemoryKind::Note => &[MemoryStatus::Candidate, MemoryStatus::Active],
    }
}

fn map<const N: usize>(pairs: [(&'static str, Value); N]) -> JsonMap {
    let mut result = Map::new();
    for (key, value) in pairs {
        result.insert(key.to_owned(), value);
    }
    result
}

fn revision_conflict(entry: &EntrySnapshot, expected: u32) -> IwError {
    IwError::new(
        ErrorCode::MemoryRevisionConflict,
        "memory entry revision conflict",
    )
    .with_detail("entry_id", entry.entry_id.clone())
    .with_detail("expected_revision", expected)
    .with_detail("current_revision", entry.current_revision)
}

fn entry_dto_with_ref(entry: &EntrySnapshot) -> Result<Value> {
    let mut payload = entry.to_value();
    let reference = encode_ref(&crate::contracts::MemoryRef {
        entry_id: iw_domain::ids::MemoryEntryId::parse(&entry.entry_id, "entry_id")?,
        revision: entry.current_revision,
        content_hash: entry.content_hash.clone(),
        algorithm_version: entry
            .algorithm_version
            .clone()
            .unwrap_or_else(|| ENTRY_ALGORITHM_VERSION.to_owned()),
    })?;
    if let Value::Object(map) = &mut payload {
        map.insert("ref".to_owned(), Value::String(reference));
    }
    Ok(payload)
}

fn filter_fragment(filter: &JsonMap) -> Result<String> {
    let encoded = canonical_json(&Value::Array(vec![Value::Object(filter.clone())]))?;
    let start = usize::from(encoded.starts_with('['));
    let end = encoded
        .len()
        .saturating_sub(usize::from(encoded.ends_with(']')));
    Ok(encoded[start..end].to_owned())
}

fn append_entry_outbox(
    tx: &Transaction<'_>,
    operation: &str,
    entry: &EntrySnapshot,
    extra: Option<(&str, Value)>,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut watermark = Map::new();
    watermark.insert("entry_id".to_owned(), json!(entry.entry_id));
    watermark.insert("revision".to_owned(), json!(entry.current_revision));
    if let Some((key, value)) = &extra {
        watermark.insert((*key).to_owned(), value.clone());
    }
    let payload = map([
        ("entry_id", json!(entry.entry_id)),
        ("revision", json!(entry.current_revision)),
    ]);
    MemoryOutbox.append(
        tx,
        OutboxAppend {
            aggregate_type: "memory_entry",
            aggregate_id: &entry.entry_id,
            operation,
            payload: Some(&payload),
            watermark: Some(&watermark),
        },
        now,
    )?;
    Ok(())
}

fn count_where(conn: &Connection, table: &str, column: &str, value: &str) -> Result<usize> {
    // `table`/`column` are only ever passed as the fixed literals below.
    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
            [value],
            |row| row.get(0),
        )
        .map_err(|error| IwError::storage(format!("failed to count {table} rows: {error}")))?;
    usize::try_from(total).map_err(|_| IwError::internal("memory row count is out of range"))
}

fn isolate_outbox(
    tx: &Transaction<'_>,
    stamp: i64,
    entry_id: &str,
    event_ids: &[String],
) -> Result<usize> {
    let mut total = tx
        .execute(
            "UPDATE memory_outbox SET status = 'failed', last_error_code = 'forgotten', \
             processed_at = ?1 WHERE aggregate_type = 'memory_entry' AND aggregate_id = ?2 \
             AND status IN ('pending', 'processing')",
            params![stamp, entry_id],
        )
        .map_err(|error| {
            IwError::storage(format!(
                "failed to isolate forgotten memory outbox rows: {error}"
            ))
        })?;
    if !event_ids.is_empty() {
        total += tx
            .execute(
                &format!(
                    "UPDATE memory_outbox SET status = 'failed', \
                     last_error_code = 'forgotten', processed_at = ?1 \
                     WHERE aggregate_type = 'memory_event' AND aggregate_id IN ({}) \
                     AND status IN ('pending', 'processing')",
                    placeholders(event_ids.len())
                ),
                params_from_iter(
                    std::iter::once(SqlValue::Integer(stamp))
                        .chain(event_ids.iter().cloned().map(SqlValue::Text)),
                ),
            )
            .map_err(|error| {
                IwError::storage(format!(
                    "failed to isolate forgotten event outbox rows: {error}"
                ))
            })?;
    }
    Ok(total)
}

fn outbox_head(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM memory_outbox",
        [],
        |row| row.get(0),
    )
    .map_err(|error| IwError::storage(format!("failed to read the outbox head: {error}")))
}

fn placeholders(count: usize) -> String {
    std::iter::repeat_n("?", count)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse a stored RFC3339 timestamp back into UTC microseconds (test helper).
pub fn timestamp_micros(value: &str) -> Result<i64> {
    Ok(ts_to_micros(parse_utc_micros(value)?))
}

/// Read one stored timestamp column as RFC3339 text (test helper).
pub fn micros_timestamp(value: i64) -> Result<String> {
    Ok(format_utc_micros(ts_from_micros(value)?))
}
