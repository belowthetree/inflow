//! Forget-suppression matching, writing, and release.
//!
//! A forget writes a durable HMAC suppression before the entry is deleted, so a
//! later create/rebuild/context build cannot silently relearn the same semantic.
//! Suppressions are keyed by a normalised semantic identity, never by the deleted
//! `entry_id`, and they persist until an explicit, target-bound user release.
//!
//! Matching an existing suppression always uses the read-only key path and fails
//! closed when the key file is missing, unreadable, or does not match the stored
//! `key_id`/`algorithm_version`. Creating a replacement key would make the stored
//! signatures unmatchable and resurrect forgotten semantics, so the only writer
//! allowed to initialise a key is the first `forget` while the table is empty.
//!
//! Two signatures are written for a forgotten demand entry: the general semantic
//! signature (title/content) used by manual create and context eligibility, and
//! the derived-demand identity signature (`(intent, subject_hash)`) used by the
//! demand projector. Both use the exact Python HMAC wire format; writing both
//! covers every resurrection path with one forgotten semantic.
//!
//! Release only deletes the selected suppression row. It never restores deleted
//! content, revisions, or evidence; a released semantic can only be learned again
//! by future explicit user actions.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use inflow_domain::enums::ActorKind;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::storage_error;

use crate::contracts::{
    normalize_subject_filters, subject_json, MemoryIntent, MemoryKind,
    SUPPRESSION_ALGORITHM_VERSION,
};
use crate::entry_store::EntrySnapshot;
use crate::suppression_key::{
    create_suppression, delete_suppression, semantic_key_hash, signature_with_key,
    suppression_exists, verification_key, verify_stored_suppressions, ReleasedSuppression,
    SuppressionHit,
};

/// Reason code recorded on a suppression written by `forget`.
pub const FORGET_REASON_CODE: &str = "memory_forget";
/// Demand identity prefix used by the derived-demand signature (matches Python).
pub const DEMAND_SEMANTIC_PREFIX: &str = "demand";
/// Semantic-text prefix of the label-level session-preference suppression.
///
/// A session candidate is derived from a `(type, value)` label, not from one
/// generated title/content pair, so forgetting it also signs the label; the
/// proposal path checks this signature so a different turn/item count cannot
/// resurrect the forgotten label.
pub const SESSION_PREFERENCE_LABEL_PREFIX: &str = "session-preference-label";

/// The normalised semantic identity checked against suppressions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppressionIdentity {
    pub kind: MemoryKind,
    pub intent: Option<MemoryIntent>,
    pub subject_json: String,
    pub title: String,
    pub content: String,
}

impl SuppressionIdentity {
    /// Build an identity from one stored entry.
    pub fn for_entry(entry: &EntrySnapshot) -> Result<Self> {
        Self::for_fields(
            entry.kind,
            entry.intent,
            &entry.subject_json,
            &entry.title,
            &entry.content,
        )
    }

    /// Build an identity from validated field values.
    pub fn for_fields(
        kind: MemoryKind,
        intent: Option<MemoryIntent>,
        subject_json: &str,
        title: &str,
        content: &str,
    ) -> Result<Self> {
        Ok(Self {
            kind,
            intent,
            subject_json: canonical_subject(subject_json)?,
            title: title.to_owned(),
            content: content.to_owned(),
        })
    }

    /// Signed semantic text.
    ///
    /// A demand's semantic identity is `(intent, subject)`, not its generated
    /// title/content, so a forgotten demand uses the same formula as the demand
    /// projector. Every other kind signs the title/body pair.
    fn semantic_text(&self) -> String {
        if let (MemoryKind::Demand, Some(intent)) = (self.kind, self.intent) {
            if self.subject_json != "[]" {
                return format!(
                    "{DEMAND_SEMANTIC_PREFIX} {} {}",
                    intent.as_str(),
                    self.subject_json
                );
            }
        }
        format!("{}\n{}", self.title, self.content)
    }
}

/// One stored suppression row (signature required for release binding).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSuppression {
    pub suppression_id: String,
    pub signature: String,
    pub key_id: String,
    pub algorithm_version: String,
    pub forgotten_at: DateTime<Utc>,
}

/// Suppressions written by one forget call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgetSuppression {
    /// The general semantic suppression id (returned to the caller).
    pub suppression_id: String,
    /// Every suppression id written, in insertion order (demand writes two).
    pub suppression_ids: Vec<String>,
    /// Public fingerprint of the signing key.
    pub key_id: String,
    /// Algorithm version shared by every row.
    pub algorithm_version: String,
}

/// Match, write, and release forget suppressions.
#[derive(Debug, Clone)]
pub struct SuppressionStore {
    data_dir: PathBuf,
}

impl SuppressionStore {
    /// Build a store rooted at the application data directory.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// The application data directory this store was built with.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Return the matching suppression, if the semantic is suppressed.
    ///
    /// An empty suppression table short-circuits without touching the key file,
    /// so users who never forgot anything never get a key created for a read.
    pub fn check(
        &self,
        conn: &Connection,
        identity: &SuppressionIdentity,
    ) -> Result<Option<SuppressionHit>> {
        if !suppression_table_has_rows(conn)? {
            return Ok(None);
        }
        let key = verification_key(&self.data_dir)?;
        verify_stored_suppressions(conn, &key)?;
        let signature = signature_with_key(
            &key,
            identity.kind,
            identity.intent,
            &identity.subject_json,
            &identity.semantic_text(),
            SUPPRESSION_ALGORITHM_VERSION,
        )?;
        suppression_exists(conn, &signature.signature)
    }

    /// Minimal read interface for retrieval/context eligibility.
    pub fn is_suppressed(&self, conn: &Connection, identity: &SuppressionIdentity) -> Result<bool> {
        Ok(self.check(conn, identity)?.is_some())
    }

    /// Fail with `memory_suppressed` when the semantic was forgotten.
    pub fn ensure_not_suppressed(
        &self,
        conn: &Connection,
        identity: &SuppressionIdentity,
    ) -> Result<()> {
        if let Some(hit) = self.check(conn, identity)? {
            return Err(IwError::new(
                ErrorCode::MemorySuppressed,
                "this semantic memory was forgotten by the user",
            )
            .with_detail("suppression_id", hit.suppression_id));
        }
        Ok(())
    }

    /// Check the derived-demand identity (`(intent, subject_hash)`) used by the
    /// demand projector, which does not have a title/content semantic.
    pub fn check_demand_identity(
        &self,
        conn: &Connection,
        intent: MemoryIntent,
        subject_json: &str,
    ) -> Result<Option<SuppressionHit>> {
        if !suppression_table_has_rows(conn)? {
            return Ok(None);
        }
        let key = verification_key(&self.data_dir)?;
        verify_stored_suppressions(conn, &key)?;
        let encoded = canonical_subject(subject_json)?;
        let signature = signature_with_key(
            &key,
            MemoryKind::Demand,
            Some(intent),
            &encoded,
            &demand_semantic_text(intent, &encoded),
            SUPPRESSION_ALGORITHM_VERSION,
        )?;
        suppression_exists(conn, &signature.signature)
    }

    /// Check the label-level identity of a forgotten session preference
    /// candidate.
    ///
    /// The signed material is `Preference` / no intent / the canonical subject
    /// with the [`SESSION_PREFERENCE_LABEL_PREFIX`] text, matching the second
    /// row `write_forget` writes for a session candidate. Verification uses the
    /// read-only key path and an empty suppression table short-circuits without
    /// touching the key file.
    pub fn check_session_label_identity(
        &self,
        conn: &Connection,
        subject_json: &str,
    ) -> Result<Option<SuppressionHit>> {
        if !suppression_table_has_rows(conn)? {
            return Ok(None);
        }
        let key = verification_key(&self.data_dir)?;
        verify_stored_suppressions(conn, &key)?;
        let encoded = canonical_subject(subject_json)?;
        let signature = signature_with_key(
            &key,
            MemoryKind::Preference,
            None,
            &encoded,
            &session_preference_label_text(&encoded),
            SUPPRESSION_ALGORITHM_VERSION,
        )?;
        suppression_exists(conn, &signature.signature)
    }

    /// Write the durable suppression(s) for a forgotten entry.
    ///
    /// This is the only writer allowed to create a key, and only while no
    /// suppression exists yet. An existing unusable key fails the whole forget
    /// (the caller's transaction rolls back), never "deleted but relearnable".
    ///
    /// A session preference candidate (`preference` / `rule` / derived / no
    /// intent) writes a second label-level row next to the ordinary
    /// title/content one, so a future proposal for the same `(type, value)`
    /// label is suppressed regardless of its `turns`/item count. A derived
    /// demand keeps its own second row exactly as before.
    pub fn write_forget(
        &self,
        conn: &Connection,
        entry: &EntrySnapshot,
        now: DateTime<Utc>,
    ) -> Result<ForgetSuppression> {
        let key = if suppression_table_has_rows(conn)? {
            let key = verification_key(&self.data_dir)?;
            verify_stored_suppressions(conn, &key)?;
            key
        } else {
            crate::events::load_or_create_suppression_key(&self.data_dir)?
        };
        let identity = SuppressionIdentity::for_entry(entry)?;
        let signature = signature_with_key(
            &key,
            identity.kind,
            identity.intent,
            &identity.subject_json,
            &identity.semantic_text(),
            SUPPRESSION_ALGORITHM_VERSION,
        )?;
        let suppression_id = create_suppression(
            conn,
            &signature.signature,
            &signature.key_id,
            Some(FORGET_REASON_CODE),
            &signature.algorithm_version,
            now,
        )?;
        let mut suppression_ids = vec![suppression_id.clone()];
        if is_session_preference_candidate(entry) {
            let label_signature = signature_with_key(
                &key,
                MemoryKind::Preference,
                None,
                &identity.subject_json,
                &session_preference_label_text(&identity.subject_json),
                SUPPRESSION_ALGORITHM_VERSION,
            )?;
            let label_id = create_suppression(
                conn,
                &label_signature.signature,
                &label_signature.key_id,
                Some(FORGET_REASON_CODE),
                &label_signature.algorithm_version,
                now,
            )?;
            suppression_ids.push(label_id);
        }
        Ok(ForgetSuppression {
            suppression_ids,
            suppression_id,
            key_id: key.key_id().to_owned(),
            algorithm_version: SUPPRESSION_ALGORITHM_VERSION.to_owned(),
        })
    }

    /// Read one stored suppression row (used to bind the release token).
    pub fn get(
        &self,
        conn: &Connection,
        suppression_id: &str,
    ) -> Result<Option<StoredSuppression>> {
        let canonical = canonical_uuid(suppression_id)?;
        let row = conn
            .query_row(
                "SELECT id, signature, key_id, algorithm_version, forgotten_at \
                 FROM memory_suppressions WHERE id = ?1",
                [canonical.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| storage_error("failed to read a memory suppression", &error))?;
        let Some((suppression_id, signature, key_id, algorithm_version, forgotten_at)) = row else {
            return Ok(None);
        };
        Ok(Some(StoredSuppression {
            suppression_id,
            signature,
            key_id,
            algorithm_version,
            forgotten_at: inflow_storage::db::ts_from_micros(forgotten_at)?,
        }))
    }

    /// Release (delete) one suppression row by explicit user action.
    ///
    /// This deletes the suppression only; it never restores the forgotten
    /// content, revisions, or evidence.
    pub fn release(
        &self,
        conn: &Connection,
        suppression_id: &str,
    ) -> Result<Option<ReleasedSuppression>> {
        delete_suppression(conn, suppression_id)
    }

    /// Release a suppression after verifying its current key material is usable.
    pub fn release_verified(
        &self,
        conn: &Connection,
        suppression_id: &str,
    ) -> Result<Option<ReleasedSuppression>> {
        let key = verification_key(&self.data_dir)?;
        verify_stored_suppressions(conn, &key)?;
        self.release(conn, suppression_id)
    }
}

/// JSON-safe minimal suppression DTO (never includes the signature).
#[must_use]
pub fn suppression_payload(forget: &ForgetSuppression, signature_length: usize) -> Value {
    crate::suppression_key::suppression_payload(
        &forget.suppression_id,
        &forget.key_id,
        signature_length,
    )
}

/// Signed semantic text for a derived-demand identity (matches Python).
fn demand_semantic_text(intent: MemoryIntent, subject_json: &str) -> String {
    format!(
        "{DEMAND_SEMANTIC_PREFIX} {} {subject_json}",
        intent.as_str()
    )
}

/// Signed semantic text for one session-preference label identity.
fn session_preference_label_text(encoded_subject: &str) -> String {
    format!("{SESSION_PREFERENCE_LABEL_PREFIX}\n{encoded_subject}")
}

/// Whether one entry is a derived session preference candidate (T5.3b).
fn is_session_preference_candidate(entry: &EntrySnapshot) -> bool {
    entry.kind == MemoryKind::Preference
        && entry.origin == ActorKind::Rule
        && entry.is_derived
        && entry.intent.is_none()
}

/// Canonicalise one stored subject array before hashing.
pub fn canonical_subject(encoded_subject: &str) -> Result<String> {
    let value: Value = serde_json::from_str(encoded_subject)
        .map_err(|_| IwError::validation("subject_json", "subject_json must be a JSON array"))?;
    let Value::Array(items) = value else {
        return Err(IwError::validation(
            "subject_json",
            "subject_json must be a JSON array",
        ));
    };
    let mut filters = Vec::with_capacity(items.len());
    for item in items {
        let Value::Object(map) = item else {
            return Err(IwError::validation(
                "subject_json",
                "each subject filter must be an object",
            ));
        };
        filters.push(map);
    }
    subject_json(&normalize_subject_filters(&filters)?)
}

/// Semantic key hash for one identity (exposed for tests/diagnostics only).
pub fn identity_semantic_key(identity: &SuppressionIdentity) -> Result<String> {
    semantic_key_hash(
        identity.kind,
        identity.intent,
        &identity.subject_json,
        &identity.semantic_text(),
    )
}

fn suppression_table_has_rows(conn: &Connection) -> Result<bool> {
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_suppressions", [], |row| {
            row.get(0)
        })
        .map_err(|error| storage_error("failed to read memory suppressions", &error))?;
    Ok(total > 0)
}

fn canonical_uuid(value: &str) -> Result<String> {
    use inflow_domain::validate::parse_uuid;
    parse_uuid(value.trim(), "suppression_id").map(|uuid| uuid.to_string())
}
