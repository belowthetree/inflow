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
//!   demands are created as `candidate`; a user entry always has `origin = user`;
//!   an agent entry (T5.2) is forced to `candidate` + `normal` + `local_only`,
//!   may only be a preference or a note, and stays invisible to context and
//!   retrieval until the user confirms it; a rule entry (T5.3b) may only be a
//!   `candidate` preference and is forced to `is_derived = true` + `normal` +
//!   `local_only`; every other origin is rejected;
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
//!   never touches items/sources/assets/documents/chunks/jobs/agent history;
//! * `clear_behavior_history` consumes one `memory_scope` token, deletes every
//!   behaviour event and every derived demand (with its revisions/evidence/
//!   windows), keeps user-authored entries and writes no suppression.
//!
//! Audit rows contain only an allow-listed metadata whitelist; titles, content,
//! queries, paths, refs and previews are never written.

mod audit;
mod clear;
mod command;
mod confirmation;
mod cursor;
mod forget;
mod query;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension, Transaction,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use inflow_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::{ts_from_micros, ts_to_micros};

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

pub use audit::{
    bump_permission_epoch, permission_epoch, record_audit, AuditRecord, MemoryAuditOutcome,
    AUDIT_DETAIL_KEYS, MEMORY_AUDIT_OPERATIONS, PERMISSION_EPOCH_KEY, PERMISSION_EPOCH_UPDATED_KEY,
};
pub use command::{EntryCreate, EntryFeedback, EntryUpdate};
pub use confirmation::{ReleaseSuppression, RequestConfirmation};
pub use cursor::{CURSOR_TTL_SECONDS, FIND_ORDER, MAX_CURSOR_SCOPE_CHARS, MAX_FIND_QUERY_CHARS};
pub use forget::ForgetRequest;
pub use query::{FindQuery, ReadQuery};

// Private sibling imports keep the submodule split invisible to `crate::entries`
// callers while letting every submodule share one namespace via `use super::*`.
use cursor::{
    cursor_expired, insert_cursor, load_cursor, parse_cursor_scope, validate_cursor_scope,
};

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
        entry_id: inflow_domain::ids::MemoryEntryId::parse(&entry.entry_id, "entry_id")?,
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
