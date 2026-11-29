//! Semantic entry store: current projection plus complete revision history.
//!
//! `memory_entries` is the current projection and `memory_entry_revisions` is
//! the full semantic history. They are always written in the same transaction:
//!
//! * a **semantic** change (create, confirm, reject, pin/unpin, correction,
//!   derived promotion, auto archive, evidence-driven state change) increments
//!   `current_revision` and appends a complete revision row;
//! * a **statistics** refresh (counters, retained window, decayed score) never
//!   touches `current_revision` and never changes `updated_at`, the time of the
//!   last semantic change.
//!
//! The store is deliberately free of policy: modules above it decide *why* a
//! change happens, and pass an `actor` plus `change_reason` so every revision is
//! auditable. It also never writes an audit or outbox row; the entry service
//! owns those side effects.
//!
//! A confirmation binds `(entry_id, revision, content_hash, evidence_epoch)`.
//! Any semantic edit, evidence epoch change or policy tightening invalidates the
//! old confirmation instead of silently carrying it to the new revision.

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use iw_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use iw_domain::ids::MemoryEntryId;
use iw_domain::models::JsonMap;
use iw_domain::{ErrorCode, IwError, Result};
use iw_storage::db::{ts_from_micros, ts_from_micros_opt, ts_to_micros};

use crate::contracts::{
    entry_content_hash, normalize_subject_filters, subject_json, MemoryEvidenceState, MemoryIntent,
    MemoryKind, MemoryStatus, MAX_MEMORY_CONTENT_CHARS, MAX_MEMORY_TITLE_CHARS,
};
use crate::timezones::{format_utc_micros, truncate_micros};

/// Maximum characters in an audit/revision actor label (matches the DDL).
pub const MAX_ACTOR_CHARS: usize = 64;
/// Maximum characters in a revision `change_reason` (matches the DDL).
pub const MAX_CHANGE_REASON_CHARS: usize = 100;

const ENTRY_COLUMNS: &str = "id, kind, status, origin, is_derived, title, content, intent, \
     subject_json, subject_hash, security_level, cloud_policy, pinned, user_confirmed_at, \
     confirmed_revision, confirmed_content_hash, confirmed_evidence_epoch, current_revision, \
     content_hash, algorithm_version, evidence_state, evidence_epoch, last_evidence_at, \
     last_activity_at, created_at, updated_at";

/// One complete semantic snapshot of an entry (current or historical).
#[derive(Debug, Clone, PartialEq)]
pub struct EntrySnapshot {
    pub entry_id: String,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub origin: ActorKind,
    pub is_derived: bool,
    pub title: String,
    pub content: String,
    pub intent: Option<MemoryIntent>,
    pub subject_json: String,
    pub subject_hash: Option<String>,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub pinned: bool,
    pub user_confirmed_at: Option<DateTime<Utc>>,
    pub confirmed_revision: Option<u32>,
    pub confirmed_content_hash: Option<String>,
    pub confirmed_evidence_epoch: Option<i64>,
    pub current_revision: u32,
    pub content_hash: String,
    pub algorithm_version: Option<String>,
    pub evidence_state: MemoryEvidenceState,
    pub evidence_epoch: i64,
    pub last_evidence_at: Option<DateTime<Utc>>,
    pub last_activity_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl EntrySnapshot {
    /// A confirmation is valid only for the exact revision, content hash and
    /// evidence epoch it was given for, and only while it has not been revoked.
    #[must_use]
    pub fn confirmation_is_valid(&self) -> bool {
        self.user_confirmed_at.is_some()
            && self.confirmed_revision == Some(self.current_revision)
            && self.confirmed_content_hash.as_deref() == Some(self.content_hash.as_str())
            && self.confirmed_evidence_epoch == Some(self.evidence_epoch)
    }

    /// Decode the persisted explicit subject filters.
    pub fn subject_filters(&self) -> Result<Vec<JsonMap>> {
        decode_subject(&self.subject_json)
    }

    /// JSON-safe DTO payload (`entry_id`, `revision`, decoded subject).
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "entry_id": self.entry_id,
            "kind": self.kind.as_str(),
            "status": self.status.as_str(),
            "origin": self.origin.as_str(),
            "is_derived": self.is_derived,
            "title": self.title,
            "content": self.content,
            "intent": self.intent.map(MemoryIntent::as_str),
            "subject": decode_subject(&self.subject_json).unwrap_or_default(),
            "subject_hash": self.subject_hash,
            "security_level": self.security_level.as_str(),
            "cloud_policy": self.cloud_policy.as_str(),
            "pinned": self.pinned,
            "user_confirmed_at": self.user_confirmed_at.map(format_utc_micros),
            "confirmed_revision": self.confirmed_revision,
            "confirmed_evidence_epoch": self.confirmed_evidence_epoch,
            "revision": self.current_revision,
            "content_hash": self.content_hash,
            "algorithm_version": self.algorithm_version,
            "evidence_state": self.evidence_state.as_str(),
            "evidence_epoch": self.evidence_epoch,
            "last_evidence_at": self.last_evidence_at.map(format_utc_micros),
            "last_activity_at": self.last_activity_at.map(format_utc_micros),
            "created_at": format_utc_micros(self.created_at),
            "updated_at": format_utc_micros(self.updated_at),
        })
    }

    /// The entry's intent or a stable `memory_invalid_query` error.
    pub fn require_intent(&self) -> Result<MemoryIntent> {
        self.intent.ok_or_else(|| {
            IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry requires an explicit intent",
            )
            .with_detail("field", "intent")
        })
    }

    /// The entry's subject hash or a stable `memory_invalid_query` error.
    pub fn require_subject_hash(&self) -> Result<&str> {
        self.subject_hash.as_deref().ok_or_else(|| {
            IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry requires a subject hash",
            )
            .with_detail("field", "subject_hash")
        })
    }

    fn validate_confirmation(&self) -> Result<()> {
        let fields = (
            self.user_confirmed_at.is_some(),
            self.confirmed_revision.is_some(),
            self.confirmed_content_hash.is_some(),
            self.confirmed_evidence_epoch.is_some(),
        );
        match fields {
            (false, false, false, false) => {}
            (true, true, true, true) => {
                if self.confirmed_revision != Some(self.current_revision) {
                    return Err(IwError::validation(
                        "confirmed_revision",
                        "a confirmation must bind the current revision",
                    ));
                }
                if self.confirmed_content_hash.as_deref() != Some(self.content_hash.as_str()) {
                    return Err(IwError::validation(
                        "confirmed_content_hash",
                        "a confirmation must bind the current content hash",
                    ));
                }
            }
            _ => {
                return Err(IwError::validation(
                    "user_confirmed_at",
                    "a confirmation requires revision, content hash, and evidence epoch",
                ));
            }
        }
        if self.kind == MemoryKind::Demand && self.intent.is_none() {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry requires an explicit intent",
            )
            .with_detail("field", "intent"));
        }
        Ok(())
    }
}

/// Input for creating one entry.
#[derive(Debug, Clone)]
pub struct NewEntry {
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub origin: ActorKind,
    pub is_derived: bool,
    pub title: String,
    pub content: String,
    pub intent: Option<MemoryIntent>,
    pub subject: Vec<JsonMap>,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub pinned: bool,
    pub evidence_state: MemoryEvidenceState,
    pub evidence_epoch: i64,
    pub algorithm_version: Option<String>,
    pub last_evidence_at: Option<DateTime<Utc>>,
    pub last_activity_at: Option<DateTime<Utc>>,
}

impl NewEntry {
    /// Start a candidate user entry with the safe default policy.
    #[must_use]
    pub fn new(kind: MemoryKind, title: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            kind,
            status: MemoryStatus::Candidate,
            origin: ActorKind::User,
            is_derived: false,
            title: title.into(),
            content: content.into(),
            intent: None,
            subject: Vec::new(),
            security_level: SecurityLevel::Normal,
            cloud_policy: CloudPolicy::LocalOnly,
            pinned: false,
            evidence_state: MemoryEvidenceState::Supported,
            evidence_epoch: 0,
            algorithm_version: None,
            last_evidence_at: None,
            last_activity_at: None,
        }
    }
}

/// Validated field changes for [`EntryStore::update`].
///
/// A `None` field means "leave unchanged". Nullable columns use
/// `Option<Option<T>>`: `Some(None)` clears the column.
#[derive(Debug, Clone, Default)]
pub struct EntryChanges {
    pub kind: Option<MemoryKind>,
    pub status: Option<MemoryStatus>,
    pub origin: Option<ActorKind>,
    pub is_derived: Option<bool>,
    pub title: Option<String>,
    pub content: Option<String>,
    pub intent: Option<Option<MemoryIntent>>,
    pub subject: Option<Vec<JsonMap>>,
    pub security_level: Option<SecurityLevel>,
    pub cloud_policy: Option<CloudPolicy>,
    pub pinned: Option<bool>,
    pub user_confirmed_at: Option<Option<DateTime<Utc>>>,
    pub confirmed_revision: Option<Option<u32>>,
    pub confirmed_content_hash: Option<Option<String>>,
    pub confirmed_evidence_epoch: Option<Option<i64>>,
    pub evidence_state: Option<MemoryEvidenceState>,
    pub evidence_epoch: Option<i64>,
    pub algorithm_version: Option<Option<String>>,
    pub last_evidence_at: Option<Option<DateTime<Utc>>>,
    pub last_activity_at: Option<Option<DateTime<Utc>>>,
}

impl EntryChanges {
    /// Whether any change is present at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.kind.is_none()
            && self.status.is_none()
            && self.origin.is_none()
            && self.is_derived.is_none()
            && self.title.is_none()
            && self.content.is_none()
            && self.intent.is_none()
            && self.subject.is_none()
            && self.security_level.is_none()
            && self.cloud_policy.is_none()
            && self.pinned.is_none()
            && self.user_confirmed_at.is_none()
            && self.confirmed_revision.is_none()
            && self.confirmed_content_hash.is_none()
            && self.confirmed_evidence_epoch.is_none()
            && self.evidence_state.is_none()
            && self.evidence_epoch.is_none()
            && self.algorithm_version.is_none()
            && self.last_evidence_at.is_none()
            && self.last_activity_at.is_none()
    }

    fn touches_semantics(&self) -> bool {
        self.kind.is_some()
            || self.status.is_some()
            || self.origin.is_some()
            || self.is_derived.is_some()
            || self.title.is_some()
            || self.content.is_some()
            || self.intent.is_some()
            || self.subject.is_some()
            || self.security_level.is_some()
            || self.cloud_policy.is_some()
            || self.pinned.is_some()
            || self.user_confirmed_at.is_some()
            || self.confirmed_revision.is_some()
            || self.confirmed_content_hash.is_some()
            || self.confirmed_evidence_epoch.is_some()
            || self.evidence_state.is_some()
            || self.evidence_epoch.is_some()
            || self.algorithm_version.is_some()
    }

    fn touches_confirmation(&self) -> bool {
        self.user_confirmed_at.is_some()
            || self.confirmed_revision.is_some()
            || self.confirmed_content_hash.is_some()
            || self.confirmed_evidence_epoch.is_some()
    }
}

/// Read and write `memory_entries` plus its complete revision history.
#[derive(Debug, Clone, Copy, Default)]
pub struct EntryStore;

impl EntryStore {
    /// Read the current projection of one entry.
    pub fn get(&self, conn: &Connection, entry_id: &str) -> Result<Option<EntrySnapshot>> {
        let canonical = canonical_entry_id(entry_id)?;
        let sql = format!("SELECT {ENTRY_COLUMNS} FROM memory_entries WHERE id = ?1");
        let raw = conn
            .query_row(&sql, [canonical.as_str()], raw_entry_row)
            .optional()
            .map_err(|error| storage_error("failed to read a memory entry", &error))?;
        match raw {
            Some(raw) => raw.into_snapshot().map(Some),
            None => Ok(None),
        }
    }

    /// Read the current projection of one entry or fail with `memory_not_found`.
    pub fn require(&self, conn: &Connection, entry_id: &str) -> Result<EntrySnapshot> {
        let canonical = canonical_entry_id(entry_id)?;
        self.get(conn, &canonical)?.ok_or_else(|| {
            IwError::new(ErrorCode::MemoryNotFound, "memory entry not found")
                .with_detail("entry_id", canonical)
        })
    }

    /// Read one retained historical revision; `None` when it is absent or the
    /// entry has already been forgotten.
    pub fn get_revision(
        &self,
        conn: &Connection,
        entry_id: &str,
        revision: u32,
    ) -> Result<Option<EntrySnapshot>> {
        if revision == 0 {
            return Err(IwError::validation(
                "revision",
                "revision must be a positive integer",
            ));
        }
        let canonical = canonical_entry_id(entry_id)?;
        if self.get(conn, &canonical)?.is_none() {
            return Ok(None);
        }
        let row = conn
            .query_row(
                "SELECT revision, kind, status, origin, is_derived, title, content, intent, \
                 subject_json, security_level, cloud_policy, pinned, user_confirmed_at, \
                 confirmed_revision, confirmed_content_hash, confirmed_evidence_epoch, \
                 evidence_state, evidence_epoch, content_hash, actor, change_reason, created_at \
                 FROM memory_entry_revisions WHERE entry_id = ?1 AND revision = ?2",
                params![canonical.as_str(), i64::from(revision)],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, Option<i64>>(12)?,
                        row.get::<_, Option<i64>>(13)?,
                        row.get::<_, Option<String>>(14)?,
                        row.get::<_, Option<i64>>(15)?,
                        row.get::<_, String>(16)?,
                        row.get::<_, i64>(17)?,
                        row.get::<_, String>(18)?,
                        row.get::<_, String>(19)?,
                        row.get::<_, String>(20)?,
                        row.get::<_, i64>(21)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| storage_error("failed to read a memory entry revision", &error))?;
        let Some((
            stored_revision,
            kind,
            status,
            origin,
            is_derived,
            title,
            content,
            intent,
            revision_subject_json,
            security_level,
            cloud_policy,
            pinned,
            user_confirmed_at,
            confirmed_revision,
            confirmed_content_hash,
            confirmed_evidence_epoch,
            evidence_state,
            evidence_epoch,
            content_hash,
            _actor,
            _change_reason,
            created_at,
        )) = row
        else {
            return Ok(None);
        };
        let current = self.require(conn, &canonical)?;
        Ok(Some(EntrySnapshot {
            entry_id: canonical,
            kind: MemoryKind::parse(&kind)?,
            status: MemoryStatus::parse(&status)?,
            origin: ActorKind::parse(&origin, "origin")?,
            is_derived: is_derived != 0,
            title,
            content,
            intent: intent
                .map(|value| MemoryIntent::parse(&value))
                .transpose()?,
            subject_hash: Some(crate::contracts::sha256_hex(&revision_subject_json)),
            subject_json: revision_subject_json,
            security_level: SecurityLevel::parse(&security_level, "security_level")?,
            cloud_policy: CloudPolicy::parse(&cloud_policy, "cloud_policy")?,
            pinned: pinned != 0,
            user_confirmed_at: ts_from_micros_opt(user_confirmed_at)?,
            confirmed_revision: confirmed_revision.and_then(|value| u32::try_from(value).ok()),
            confirmed_content_hash,
            confirmed_evidence_epoch,
            current_revision: u32::try_from(stored_revision).map_err(|_| corrupt("revision"))?,
            content_hash,
            algorithm_version: current.algorithm_version,
            evidence_state: MemoryEvidenceState::parse(&evidence_state)?,
            evidence_epoch,
            last_evidence_at: current.last_evidence_at,
            last_activity_at: current.last_activity_at,
            created_at: ts_from_micros(created_at)?,
            updated_at: ts_from_micros(created_at)?,
        }))
    }

    /// Insert the current projection and revision 1 atomically.
    pub fn create(
        &self,
        tx: &Transaction<'_>,
        entry: &NewEntry,
        actor: &str,
        reason: &str,
        now: DateTime<Utc>,
    ) -> Result<EntrySnapshot> {
        let now = truncate_micros(now);
        let title = normalize_title(&entry.title)?;
        let content = normalize_content(&entry.content)?;
        let security_level = validate_security(entry.security_level)?;
        let cloud_policy = entry.cloud_policy;
        if entry.evidence_epoch < 0 {
            return Err(IwError::validation(
                "evidence_epoch",
                "evidence_epoch must be a non-negative integer",
            ));
        }
        let subject = normalize_subject_filters(&entry.subject)?;
        let subject_json = subject_json(&subject)?;
        let subject_hash = Some(crate::contracts::sha256_hex(&subject_json));
        let algorithm_version = match entry.algorithm_version.as_deref() {
            None => None,
            Some(value) => Some(clean_algorithm_version(value)?),
        };
        if entry.kind == MemoryKind::Demand && (entry.intent.is_none() || subject_hash.is_none()) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a demand entry requires an explicit intent and subject",
            )
            .with_detail("field", "intent"));
        }
        let content_hash =
            entry_content_hash(entry.kind, &title, &content, entry.intent, &subject_json)?;
        let snapshot = EntrySnapshot {
            entry_id: Uuid::now_v7().to_string(),
            kind: entry.kind,
            status: entry.status,
            origin: entry.origin,
            is_derived: entry.is_derived,
            title,
            content,
            intent: entry.intent,
            subject_json,
            subject_hash,
            security_level,
            cloud_policy,
            pinned: entry.pinned,
            user_confirmed_at: None,
            confirmed_revision: None,
            confirmed_content_hash: None,
            confirmed_evidence_epoch: None,
            current_revision: 1,
            content_hash,
            algorithm_version,
            evidence_state: entry.evidence_state,
            evidence_epoch: entry.evidence_epoch,
            last_evidence_at: entry.last_evidence_at.map(truncate_micros),
            last_activity_at: entry.last_activity_at.map(truncate_micros),
            created_at: now,
            updated_at: now,
        };
        snapshot.validate_confirmation()?;
        insert_entry_row(tx, &snapshot)?;
        insert_revision_row(
            tx,
            &snapshot,
            validate_actor(actor)?,
            validate_reason(reason)?,
            now,
        )?;
        Ok(snapshot)
    }

    /// Apply validated changes, optionally creating a new semantic revision.
    ///
    /// A change that touches any semantic field appends a complete revision and
    /// invalidates the stored confirmation unless the change itself supplies new
    /// confirmation fields. Statistics-only changes update no revision.
    pub fn update(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        changes: &EntryChanges,
        actor: &str,
        reason: &str,
        now: DateTime<Utc>,
        expected_revision: Option<u32>,
    ) -> Result<EntrySnapshot> {
        let now = truncate_micros(now);
        let current = self.require(tx, entry_id)?;
        check_expected_revision(&current, expected_revision)?;
        if changes.is_empty() {
            return Ok(current);
        }
        let mut updated = current.clone();
        apply_changes(&mut updated, changes)?;
        if !changes.touches_semantics() {
            update_statistics_row(tx, &updated)?;
            return self.require(tx, &updated.entry_id);
        }
        if !changes.touches_confirmation() {
            updated.user_confirmed_at = None;
            updated.confirmed_revision = None;
            updated.confirmed_content_hash = None;
            updated.confirmed_evidence_epoch = None;
        }
        updated.current_revision = current
            .current_revision
            .checked_add(1)
            .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
        updated.content_hash = entry_content_hash(
            updated.kind,
            &updated.title,
            &updated.content,
            updated.intent,
            &updated.subject_json,
        )?;
        updated.updated_at = now;
        updated.validate_confirmation()?;
        let changed = tx
            .execute(
                "UPDATE memory_entries SET kind = ?1, status = ?2, origin = ?3, \
                 is_derived = ?4, title = ?5, content = ?6, intent = ?7, subject_json = ?8, \
                 subject_hash = ?9, security_level = ?10, cloud_policy = ?11, pinned = ?12, \
                 user_confirmed_at = ?13, confirmed_revision = ?14, confirmed_content_hash = ?15, \
                 confirmed_evidence_epoch = ?16, current_revision = ?17, content_hash = ?18, \
                 algorithm_version = ?19, evidence_state = ?20, evidence_epoch = ?21, \
                 last_evidence_at = ?22, last_activity_at = ?23, updated_at = ?24 \
                 WHERE id = ?25 AND current_revision = ?26",
                params![
                    updated.kind.as_str(),
                    updated.status.as_str(),
                    updated.origin.as_str(),
                    i64::from(u8::from(updated.is_derived)),
                    updated.title,
                    updated.content,
                    updated.intent.map(MemoryIntent::as_str),
                    updated.subject_json,
                    updated.subject_hash.as_deref(),
                    updated.security_level.as_str(),
                    updated.cloud_policy.as_str(),
                    i64::from(u8::from(updated.pinned)),
                    updated.user_confirmed_at.map(ts_to_micros),
                    updated.confirmed_revision.map(i64::from),
                    updated.confirmed_content_hash.as_deref(),
                    updated.confirmed_evidence_epoch,
                    i64::from(updated.current_revision),
                    updated.content_hash,
                    updated.algorithm_version.as_deref(),
                    updated.evidence_state.as_str(),
                    updated.evidence_epoch,
                    updated.last_evidence_at.map(ts_to_micros),
                    updated.last_activity_at.map(ts_to_micros),
                    ts_to_micros(now),
                    updated.entry_id.as_str(),
                    i64::from(current.current_revision),
                ],
            )
            .map_err(|error| storage_error("failed to update a memory entry", &error))?;
        if changed == 0 {
            return Err(revision_conflict(&current));
        }
        insert_revision_row(
            tx,
            &updated,
            validate_actor(actor)?,
            validate_reason(reason)?,
            now,
        )?;
        self.require(tx, &updated.entry_id)
    }

    /// Mark one entry as user-confirmed at its new revision.
    pub fn confirm(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        expected_revision: Option<u32>,
        actor: &str,
        now: DateTime<Utc>,
    ) -> Result<EntrySnapshot> {
        let current = self.require(tx, entry_id)?;
        if current.status == MemoryStatus::Rejected {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                "a rejected entry must be restored before it can be confirmed",
            )
            .with_detail("field", "status"));
        }
        check_expected_revision(&current, expected_revision)?;
        let next_revision = current
            .current_revision
            .checked_add(1)
            .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
        let changes = EntryChanges {
            user_confirmed_at: Some(Some(truncate_micros(now))),
            confirmed_revision: Some(Some(next_revision)),
            confirmed_content_hash: Some(Some(current.content_hash.clone())),
            confirmed_evidence_epoch: Some(Some(current.evidence_epoch)),
            status: Some(MemoryStatus::Active),
            ..EntryChanges::default()
        };
        self.update(tx, &current.entry_id, &changes, actor, "confirm", now, None)
    }

    /// Reject one entry and clear its stored confirmation.
    pub fn reject(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        expected_revision: Option<u32>,
        actor: &str,
        now: DateTime<Utc>,
    ) -> Result<EntrySnapshot> {
        let changes = EntryChanges {
            status: Some(MemoryStatus::Rejected),
            user_confirmed_at: Some(None),
            confirmed_revision: Some(None),
            confirmed_content_hash: Some(None),
            confirmed_evidence_epoch: Some(None),
            ..EntryChanges::default()
        };
        self.update(
            tx,
            entry_id,
            &changes,
            actor,
            "reject",
            now,
            expected_revision,
        )
    }

    /// Pin or unpin one entry (ordering/retention only; never a confirmation).
    pub fn set_pinned(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        pinned: bool,
        expected_revision: Option<u32>,
        actor: &str,
        now: DateTime<Utc>,
    ) -> Result<EntrySnapshot> {
        let changes = EntryChanges {
            pinned: Some(pinned),
            ..EntryChanges::default()
        };
        self.update(
            tx,
            entry_id,
            &changes,
            actor,
            if pinned { "pin" } else { "unpin" },
            now,
            expected_revision,
        )
    }

    /// Refresh non-semantic activity/evidence timestamps without a revision.
    pub fn touch_statistics(
        &self,
        conn: &Connection,
        entry_id: &str,
        last_activity_at: Option<DateTime<Utc>>,
        last_evidence_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        let canonical = canonical_entry_id(entry_id)?;
        if last_activity_at.is_none() && last_evidence_at.is_none() {
            return Ok(());
        }
        conn.execute(
            "UPDATE memory_entries SET \
             last_activity_at = COALESCE(?2, last_activity_at), \
             last_evidence_at = COALESCE(?3, last_evidence_at) WHERE id = ?1",
            params![
                canonical.as_str(),
                last_activity_at.map(|value| ts_to_micros(truncate_micros(value))),
                last_evidence_at.map(|value| ts_to_micros(truncate_micros(value))),
            ],
        )
        .map_err(|error| storage_error("failed to refresh memory entry statistics", &error))?;
        Ok(())
    }

    /// Hard-delete one entry; revisions/evidence/demands cascade (forget).
    pub fn delete(&self, conn: &Connection, entry_id: &str) -> Result<bool> {
        let canonical = canonical_entry_id(entry_id)?;
        let changed = conn
            .execute(
                "DELETE FROM memory_entries WHERE id = ?1",
                [canonical.as_str()],
            )
            .map_err(|error| storage_error("failed to delete a memory entry", &error))?;
        Ok(changed > 0)
    }
}

fn apply_changes(updated: &mut EntrySnapshot, changes: &EntryChanges) -> Result<()> {
    if let Some(kind) = changes.kind {
        updated.kind = kind;
    }
    if let Some(status) = changes.status {
        updated.status = status;
    }
    if let Some(origin) = changes.origin {
        updated.origin = origin;
    }
    if let Some(is_derived) = changes.is_derived {
        updated.is_derived = is_derived;
    }
    if let Some(title) = changes.title.as_deref() {
        updated.title = normalize_title(title)?;
    }
    if let Some(content) = changes.content.as_deref() {
        updated.content = normalize_content(content)?;
    }
    if let Some(intent) = changes.intent {
        updated.intent = intent;
    }
    if let Some(subject) = changes.subject.as_ref() {
        let normalized = normalize_subject_filters(subject)?;
        updated.subject_json = subject_json(&normalized)?;
        updated.subject_hash = Some(crate::contracts::sha256_hex(&updated.subject_json));
    }
    if let Some(security_level) = changes.security_level {
        updated.security_level = validate_security(security_level)?;
    }
    if let Some(cloud_policy) = changes.cloud_policy {
        updated.cloud_policy = cloud_policy;
    }
    if let Some(pinned) = changes.pinned {
        updated.pinned = pinned;
    }
    if let Some(value) = changes.user_confirmed_at {
        updated.user_confirmed_at = value.map(truncate_micros);
    }
    if let Some(value) = changes.confirmed_revision {
        if value == Some(0) {
            return Err(IwError::validation(
                "confirmed_revision",
                "confirmed_revision must be a positive integer",
            ));
        }
        updated.confirmed_revision = value;
    }
    if let Some(value) = changes.confirmed_content_hash.as_ref() {
        if let Some(encoded) = value {
            validate_sha256(encoded, "confirmed_content_hash")?;
        }
        updated.confirmed_content_hash = value.clone();
    }
    if let Some(value) = changes.confirmed_evidence_epoch {
        if value == Some(-1) || value.is_some_and(|epoch| epoch < 0) {
            return Err(IwError::validation(
                "confirmed_evidence_epoch",
                "confirmed_evidence_epoch must be a non-negative integer",
            ));
        }
        updated.confirmed_evidence_epoch = value;
    }
    if let Some(state) = changes.evidence_state {
        updated.evidence_state = state;
    }
    if let Some(epoch) = changes.evidence_epoch {
        if epoch < 0 {
            return Err(IwError::validation(
                "evidence_epoch",
                "evidence_epoch must be a non-negative integer",
            ));
        }
        updated.evidence_epoch = epoch;
    }
    if let Some(value) = changes.algorithm_version.as_ref() {
        updated.algorithm_version = match value {
            None => None,
            Some(encoded) => Some(clean_algorithm_version(encoded)?),
        };
    }
    if let Some(value) = changes.last_evidence_at {
        updated.last_evidence_at = value.map(truncate_micros);
    }
    if let Some(value) = changes.last_activity_at {
        updated.last_activity_at = value.map(truncate_micros);
    }
    Ok(())
}

fn update_statistics_row(tx: &Transaction<'_>, updated: &EntrySnapshot) -> Result<()> {
    tx.execute(
        "UPDATE memory_entries SET last_evidence_at = ?2, last_activity_at = ?3 \
         WHERE id = ?1",
        params![
            updated.entry_id.as_str(),
            updated.last_evidence_at.map(ts_to_micros),
            updated.last_activity_at.map(ts_to_micros),
        ],
    )
    .map_err(|error| storage_error("failed to refresh memory entry statistics", &error))?;
    Ok(())
}

fn insert_entry_row(tx: &Transaction<'_>, snapshot: &EntrySnapshot) -> Result<()> {
    tx.execute(
        "INSERT INTO memory_entries(id, kind, status, origin, is_derived, title, content, \
         intent, subject_json, subject_hash, security_level, cloud_policy, pinned, \
         user_confirmed_at, confirmed_revision, confirmed_content_hash, \
         confirmed_evidence_epoch, current_revision, content_hash, algorithm_version, \
         evidence_state, evidence_epoch, last_evidence_at, last_activity_at, created_at, \
         updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
         ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
        params![
            snapshot.entry_id,
            snapshot.kind.as_str(),
            snapshot.status.as_str(),
            snapshot.origin.as_str(),
            i64::from(u8::from(snapshot.is_derived)),
            snapshot.title,
            snapshot.content,
            snapshot.intent.map(MemoryIntent::as_str),
            snapshot.subject_json,
            snapshot.subject_hash.as_deref(),
            snapshot.security_level.as_str(),
            snapshot.cloud_policy.as_str(),
            i64::from(u8::from(snapshot.pinned)),
            snapshot.user_confirmed_at.map(ts_to_micros),
            snapshot.confirmed_revision.map(i64::from),
            snapshot.confirmed_content_hash.as_deref(),
            snapshot.confirmed_evidence_epoch,
            i64::from(snapshot.current_revision),
            snapshot.content_hash,
            snapshot.algorithm_version.as_deref(),
            snapshot.evidence_state.as_str(),
            snapshot.evidence_epoch,
            snapshot.last_evidence_at.map(ts_to_micros),
            snapshot.last_activity_at.map(ts_to_micros),
            ts_to_micros(snapshot.created_at),
            ts_to_micros(snapshot.updated_at),
        ],
    )
    .map_err(|error| storage_error("failed to insert a memory entry", &error))?;
    Ok(())
}

fn insert_revision_row(
    tx: &Transaction<'_>,
    snapshot: &EntrySnapshot,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<()> {
    tx.execute(
        "INSERT INTO memory_entry_revisions(entry_id, revision, kind, status, origin, \
         is_derived, title, content, intent, subject_json, security_level, cloud_policy, \
         pinned, user_confirmed_at, confirmed_revision, confirmed_content_hash, \
         confirmed_evidence_epoch, evidence_state, evidence_epoch, content_hash, actor, \
         change_reason, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, \
         ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        params![
            snapshot.entry_id,
            i64::from(snapshot.current_revision),
            snapshot.kind.as_str(),
            snapshot.status.as_str(),
            snapshot.origin.as_str(),
            i64::from(u8::from(snapshot.is_derived)),
            snapshot.title,
            snapshot.content,
            snapshot.intent.map(MemoryIntent::as_str),
            snapshot.subject_json,
            snapshot.security_level.as_str(),
            snapshot.cloud_policy.as_str(),
            i64::from(u8::from(snapshot.pinned)),
            snapshot.user_confirmed_at.map(ts_to_micros),
            snapshot.confirmed_revision.map(i64::from),
            snapshot.confirmed_content_hash.as_deref(),
            snapshot.confirmed_evidence_epoch,
            snapshot.evidence_state.as_str(),
            snapshot.evidence_epoch,
            snapshot.content_hash,
            actor,
            reason,
            ts_to_micros(now),
        ],
    )
    .map_err(|error| storage_error("failed to insert a memory entry revision", &error))?;
    Ok(())
}

fn check_expected_revision(current: &EntrySnapshot, expected: Option<u32>) -> Result<()> {
    if let Some(expected) = expected {
        if expected != current.current_revision {
            return Err(revision_conflict(current).with_detail("expected_revision", expected));
        }
    }
    Ok(())
}

fn revision_conflict(current: &EntrySnapshot) -> IwError {
    IwError::new(
        ErrorCode::MemoryRevisionConflict,
        "memory entry revision conflict",
    )
    .with_detail("entry_id", current.entry_id.clone())
    .with_detail("current_revision", current.current_revision)
}

fn canonical_entry_id(entry_id: &str) -> Result<String> {
    Ok(MemoryEntryId::parse(entry_id.trim(), "entry_id")?.to_string())
}

/// Collapse whitespace and validate one entry title.
pub fn normalize_title(value: &str) -> Result<String> {
    let cleaned = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || cleaned.chars().count() > MAX_MEMORY_TITLE_CHARS {
        return Err(IwError::validation(
            "title",
            format!("title must be 1-{MAX_MEMORY_TITLE_CHARS} characters"),
        ));
    }
    Ok(cleaned)
}

/// Trim and validate one entry content body.
pub fn normalize_content(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.chars().count() > MAX_MEMORY_CONTENT_CHARS {
        return Err(IwError::validation(
            "content",
            format!("content must be at most {MAX_MEMORY_CONTENT_CHARS} characters"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn clean_algorithm_version(value: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > 64 {
        return Err(IwError::validation(
            "algorithm_version",
            "algorithm_version must be 1-64 characters",
        ));
    }
    Ok(cleaned.to_owned())
}

fn validate_security(value: SecurityLevel) -> Result<SecurityLevel> {
    if value == SecurityLevel::Secret {
        return Err(IwError::validation(
            "security_level",
            "secret content is never stored in memory entries",
        ));
    }
    Ok(value)
}

fn validate_actor(value: &str) -> Result<&'static str> {
    let cleaned = value.trim();
    if cleaned.chars().count() > MAX_ACTOR_CHARS {
        return Err(IwError::validation(
            "actor",
            format!("actor must be at most {MAX_ACTOR_CHARS} characters"),
        ));
    }
    Ok(ActorKind::parse(cleaned, "actor")?.as_str())
}

fn validate_reason(value: &str) -> Result<&str> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > MAX_CHANGE_REASON_CHARS {
        return Err(IwError::validation(
            "change_reason",
            format!("change_reason must be 1-{MAX_CHANGE_REASON_CHARS} characters"),
        ));
    }
    Ok(cleaned)
}

fn validate_sha256(value: &str, field: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(IwError::validation(
            field,
            format!("{field} must be a SHA-256 hex digest"),
        ));
    }
    Ok(())
}

fn decode_subject(encoded: &str) -> Result<Vec<JsonMap>> {
    let value: Value = serde_json::from_str(encoded).map_err(|_| corrupt("subject_json"))?;
    let Value::Array(items) = value else {
        return Err(corrupt("subject_json"));
    };
    let mut filters = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(map) = item else {
            return Err(corrupt("subject_json"));
        };
        filters.push(map);
    }
    Ok(filters)
}

fn corrupt(field: &str) -> IwError {
    IwError::internal(format!("memory entry row has an invalid {field} field"))
        .with_detail("field", field)
}

fn storage_error(context: &str, error: &rusqlite::Error) -> IwError {
    IwError::storage(format!("{context}: {error}"))
}

struct RawEntryRow {
    id: String,
    kind: String,
    status: String,
    origin: String,
    is_derived: i64,
    title: String,
    content: String,
    intent: Option<String>,
    subject_json: String,
    subject_hash: Option<String>,
    security_level: String,
    cloud_policy: String,
    pinned: i64,
    user_confirmed_at: Option<i64>,
    confirmed_revision: Option<i64>,
    confirmed_content_hash: Option<String>,
    confirmed_evidence_epoch: Option<i64>,
    current_revision: i64,
    content_hash: String,
    algorithm_version: Option<String>,
    evidence_state: String,
    evidence_epoch: i64,
    last_evidence_at: Option<i64>,
    last_activity_at: Option<i64>,
    created_at: i64,
    updated_at: i64,
}

fn raw_entry_row(row: &Row<'_>) -> rusqlite::Result<RawEntryRow> {
    Ok(RawEntryRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        status: row.get(2)?,
        origin: row.get(3)?,
        is_derived: row.get(4)?,
        title: row.get(5)?,
        content: row.get(6)?,
        intent: row.get(7)?,
        subject_json: row.get(8)?,
        subject_hash: row.get(9)?,
        security_level: row.get(10)?,
        cloud_policy: row.get(11)?,
        pinned: row.get(12)?,
        user_confirmed_at: row.get(13)?,
        confirmed_revision: row.get(14)?,
        confirmed_content_hash: row.get(15)?,
        confirmed_evidence_epoch: row.get(16)?,
        current_revision: row.get(17)?,
        content_hash: row.get(18)?,
        algorithm_version: row.get(19)?,
        evidence_state: row.get(20)?,
        evidence_epoch: row.get(21)?,
        last_evidence_at: row.get(22)?,
        last_activity_at: row.get(23)?,
        created_at: row.get(24)?,
        updated_at: row.get(25)?,
    })
}

impl RawEntryRow {
    fn into_snapshot(self) -> Result<EntrySnapshot> {
        Ok(EntrySnapshot {
            entry_id: self.id,
            kind: MemoryKind::parse(&self.kind)?,
            status: MemoryStatus::parse(&self.status)?,
            origin: ActorKind::parse(&self.origin, "origin")?,
            is_derived: self.is_derived != 0,
            title: self.title,
            content: self.content,
            intent: self
                .intent
                .map(|value| MemoryIntent::parse(&value))
                .transpose()?,
            subject_json: self.subject_json,
            subject_hash: self.subject_hash,
            security_level: SecurityLevel::parse(&self.security_level, "security_level")?,
            cloud_policy: CloudPolicy::parse(&self.cloud_policy, "cloud_policy")?,
            pinned: self.pinned != 0,
            user_confirmed_at: ts_from_micros_opt(self.user_confirmed_at)?,
            confirmed_revision: self
                .confirmed_revision
                .and_then(|value| u32::try_from(value).ok()),
            confirmed_content_hash: self.confirmed_content_hash,
            confirmed_evidence_epoch: self.confirmed_evidence_epoch,
            current_revision: u32::try_from(self.current_revision)
                .map_err(|_| corrupt("current_revision"))?,
            content_hash: self.content_hash,
            algorithm_version: self.algorithm_version,
            evidence_state: MemoryEvidenceState::parse(&self.evidence_state)?,
            evidence_epoch: self.evidence_epoch,
            last_evidence_at: ts_from_micros_opt(self.last_evidence_at)?,
            last_activity_at: ts_from_micros_opt(self.last_activity_at)?,
            created_at: ts_from_micros(self.created_at)?,
            updated_at: ts_from_micros(self.updated_at)?,
        })
    }
}

/// Validate and canonicalise explicit subject filters from a JSON array.
pub fn subject_filters_from_value(value: &Value) -> Result<Vec<JsonMap>> {
    let Value::Array(items) = value else {
        return Err(IwError::validation("subject", "subject must be an array"));
    };
    let mut filters = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(map) = item else {
            return Err(IwError::validation(
                "subject",
                "each subject filter must be an object",
            ));
        };
        filters.push(map.clone());
    }
    normalize_subject_filters(&filters)
}

/// Return the canonical subject JSON for decoded filters (test helper).
pub fn canonical_subject(filters: &[JsonMap]) -> Result<String> {
    subject_json(filters)
}

/// Build an empty explicit subject array (`[]`).
#[must_use]
pub fn empty_subject() -> Vec<JsonMap> {
    Vec::new()
}

/// Wrap a JSON object as a subject filter (test/API helper).
#[must_use]
pub fn subject_filter(kind: &str, value: &str) -> JsonMap {
    let mut map = Map::new();
    map.insert("type".to_owned(), Value::String(kind.to_owned()));
    map.insert("value".to_owned(), Value::String(value.to_owned()));
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_collapse_whitespace_and_content_is_bounded() {
        assert_eq!(
            normalize_title("  Project \n alpha ").expect("title"),
            "Project alpha"
        );
        assert!(normalize_title("   ").is_err());
        assert!(normalize_content(&"x".repeat(MAX_MEMORY_CONTENT_CHARS + 1)).is_err());
        assert_eq!(normalize_content("  padded  ").expect("content"), "padded");
    }

    #[test]
    fn confirmation_requires_all_bindings() {
        let mut entry = EntrySnapshot {
            entry_id: Uuid::now_v7().to_string(),
            kind: MemoryKind::Preference,
            status: MemoryStatus::Active,
            origin: ActorKind::User,
            is_derived: false,
            title: "Tone".to_owned(),
            content: "Concise".to_owned(),
            intent: None,
            subject_json: "[]".to_owned(),
            subject_hash: None,
            security_level: SecurityLevel::Normal,
            cloud_policy: CloudPolicy::LocalOnly,
            pinned: false,
            user_confirmed_at: None,
            confirmed_revision: None,
            confirmed_content_hash: None,
            confirmed_evidence_epoch: None,
            current_revision: 1,
            content_hash: crate::contracts::sha256_hex("semantic"),
            algorithm_version: None,
            evidence_state: MemoryEvidenceState::Missing,
            evidence_epoch: 0,
            last_evidence_at: None,
            last_activity_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert!(!entry.confirmation_is_valid());
        entry.user_confirmed_at = Some(Utc::now());
        entry.confirmed_revision = Some(1);
        entry.confirmed_content_hash = Some(entry.content_hash.clone());
        entry.confirmed_evidence_epoch = Some(0);
        assert!(entry.confirmation_is_valid());
        entry.evidence_epoch = 1;
        assert!(!entry.confirmation_is_valid());
        entry.confirmed_evidence_epoch = Some(1);
        entry.current_revision = 2;
        assert!(!entry.confirmation_is_valid());
    }
}
