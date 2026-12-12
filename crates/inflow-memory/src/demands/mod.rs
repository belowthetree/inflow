//! Rebuildable high-frequency demand projection (`memory_demands`).
//!
//! A derived demand entry means "the user keeps explicitly asking for this". It
//! is computed only from retained, counted behaviour events, so the rolling
//! counters can be deleted and replayed at any time:
//!
//! * the fixed 7/30/90-day windows are cut on the user's local calendar with
//!   [`crate::timezones`] (left-closed right-open, DST-correct, UTC micros);
//! * only `is_counted=1 AND promotion_eligible=1` events qualify, so a folded
//!   burst duplicate or an `open` can never push a demand over the threshold;
//! * `active_days` and `distinct_sessions` are counted in the user's zone from
//!   stable sessions only, and `decayed_score` is a *secondary* ordering hint
//!   that never replaces the deterministic thresholds;
//! * secret events, unknown security/cloud policy values, unknown event types
//!   and events whose stored subject no longer matches their hash are excluded
//!   before any count (fail closed); a demand entry is bound to exactly one
//!   `(intent, subject_hash)` identity.
//!
//! State changes follow the fixed priority `forget/suppression > reject > valid
//! confirmation > threshold evaluation > 90-day archive`. Every semantic
//! transition writes a complete revision with `actor="rule"`; a pure counter
//! refresh only updates the rolling rows and `last_activity_at` and never bumps
//! `current_revision`. `pinned` only affects ordering and retention, never
//! promotion.
//!
//! Two watermarks are kept: `event_watermark` is the row count of
//! `memory_events` at projection time, and the durable
//! [`crate::outbox::PROJECTION_DEMANDS`] checkpoint advances over consumed
//! outbox sequences. Re-applying an event batch or rebuilding from scratch is
//! idempotent because every window is recomputed from the event rows.
//!
//! The entry-write helpers in this module are the minimal demand-projection
//! vocabulary for T2; T4 owns the general `EntryStore`/feedback API and may
//! delegate to these helpers instead of duplicating the revision rules.

mod audit;
mod dto;
mod event_scan;
mod service;
mod state_machine;
mod store;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use inflow_domain::enums::{ActorKind, CloudPolicy, SecurityLevel};
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::db::{storage_error, ts_from_micros, ts_from_micros_opt, ts_to_micros};

use crate::contracts::{
    canonical_json, entry_content_hash, normalize_subject_filters, sha256_hex, subject_json,
    MemoryEventType, MemoryEvidenceState, MemoryFeedbackAction, MemoryIntent, MemoryKind,
    MemoryStatus, DEMAND_ALGORITHM_VERSION, MAX_MEMORY_TITLE_CHARS, SUPPRESSION_ALGORITHM_VERSION,
};
use crate::events::{load_or_create_suppression_key, observation_started_at, read_suppression_key};
use crate::outbox::{MemoryOutbox, OutboxAppend, PROJECTION_DEMANDS};
use crate::settings::MemorySettings;
use crate::timezones::{
    format_utc_micros, local_day, previous_window_bounds, resolve_time_zone, truncate_micros,
    window_bounds, MemoryTimeZone,
};

pub use dto::{
    demand_suppression_signature, DemandApplyFailure, DemandApplyReport, DemandEntry,
    DemandFailure, DemandIdentity, DemandItemDto, DemandListDto, DemandListQuery,
    DemandRebuildReport, DemandSuppressionSignature, DemandWindowDto, ACTIVITY_ACTIVE,
    ACTIVITY_ARCHIVED, ACTIVITY_CANDIDATE, ACTIVITY_CONFIRMED_ASSERTION, ACTIVITY_REJECTED,
    ACTIVITY_STALE, ACTIVITY_SUPPRESSED, DEFAULT_DEMAND_LIMIT, DEMAND_BACKFILL_STATUS_NONE,
    DEMAND_WINDOWS, MAX_DEMAND_LIMIT, MAX_REFRESH_LIMIT, REASON_ARCHIVE, REASON_DEMOTE,
    REASON_PROMOTION, REASON_REVIVE,
};

// Private sibling imports keep the submodule split invisible to `crate::demands`
// callers while letting every submodule share one namespace via `use super::*`.
use audit::{advance_demands_checkpoint, append_entry_outbox, record_audit};
use event_scan::{fail_outbox, find_event, pending_event_rows};
use state_machine::{
    emerging, emerging_from_windows, evaluate_transition, read_activity_state, PreparedRefresh,
};
use store::{
    apply_entry_revision, find_entry, insert_entry, insert_revision, load_demand_rows,
    select_demand_entry_ids, select_sorted_demand_entries, touch_statistics, upsert_demand_row,
    windows_for_entry, ConfirmationFields, EntryRevision,
};

const KIND_DEMAND: &str = "demand";

/// Rebuildable high-frequency demand projector.
///
/// Every method takes the caller's connection/transaction: an entry revision,
/// its rolling rows, the audit row and the outbox row are committed or rolled
/// back together. The projector never opens its own transaction.
#[derive(Debug, Clone)]
pub struct DemandProjector {
    data_dir: PathBuf,
}

// ---------------------------------------------------------------------------
// DTO construction and small helpers
// ---------------------------------------------------------------------------

fn build_item_dto(
    entry: DemandEntry,
    windows: Vec<DemandWindowDto>,
    activity_state: &str,
    emerging: bool,
) -> DemandItemDto {
    let user_confirmed = entry.user_confirmed_at.is_some();
    let confirmed_assertion = entry.confirmation_is_valid();
    let subject_hash = entry.subject_hash.clone().unwrap_or_default();
    let subject = decode_subject(&entry.subject_json);
    DemandItemDto {
        entry_id: entry.entry_id,
        kind: entry.kind.as_str().to_owned(),
        status: entry.status.as_str().to_owned(),
        origin: entry.origin.as_str().to_owned(),
        is_derived: entry.is_derived,
        title: entry.title,
        content: entry.content,
        intent: entry.intent.map(|intent| intent.as_str().to_owned()),
        subject,
        subject_hash,
        security_level: entry.security_level.as_str().to_owned(),
        cloud_policy: entry.cloud_policy.as_str().to_owned(),
        pinned: entry.pinned,
        user_confirmed,
        confirmed_assertion,
        revision: entry.current_revision,
        content_hash: entry.content_hash,
        evidence_state: entry.evidence_state.as_str().to_owned(),
        last_activity_at: entry.last_activity_at,
        updated_at: entry.updated_at,
        activity_state: activity_state.to_owned(),
        emerging,
        windows,
    }
}

fn decode_subject(value: &str) -> Vec<JsonMap> {
    match serde_json::from_str::<Value>(value) {
        Ok(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::Object(map) => Some(map),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn canonical_subject_json(raw: &str) -> Result<String> {
    let value: Value = serde_json::from_str(raw).map_err(|_| {
        IwError::validation("subject_json", "subject_json must be valid JSON")
            .with_detail("field", "subject_json")
    })?;
    let Value::Array(items) = value else {
        return Err(
            IwError::validation("subject_json", "subject_json must be a JSON array")
                .with_detail("field", "subject_json"),
        );
    };
    let mut filters = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::Object(map) => filters.push(map),
            _ => {
                return Err(IwError::validation(
                    "subject_json",
                    "subject_json must contain filter objects",
                )
                .with_detail("field", "subject_json"))
            }
        }
    }
    let normalized = normalize_subject_filters(&filters)?;
    subject_json(&normalized)
}

fn normalize_windows(values: &[u32]) -> Result<Vec<u32>> {
    if values.is_empty() {
        return Ok(DEMAND_WINDOWS.to_vec());
    }
    let mut collected = Vec::with_capacity(values.len());
    for value in values {
        if !DEMAND_WINDOWS.contains(value) {
            return Err(
                IwError::validation("windows", "windows must contain only 7, 30, or 90")
                    .with_detail("allowed", json!(DEMAND_WINDOWS)),
            );
        }
        if !collected.contains(value) {
            collected.push(*value);
        }
    }
    collected.sort_unstable();
    Ok(collected)
}

fn validate_batch_limit(limit: u32) -> Result<()> {
    if limit == 0 || limit > MAX_REFRESH_LIMIT {
        return Err(IwError::validation(
            "limit",
            format!("limit must be 1-{MAX_REFRESH_LIMIT}"),
        ));
    }
    Ok(())
}

fn canonical_entry_id(value: &str) -> Result<String> {
    inflow_domain::ids::MemoryEntryId::parse(value, "entry_id").map(|id| id.to_string())
}

fn clean_identifier(value: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() || cleaned.chars().count() > maximum {
        return Err(
            IwError::validation(field, format!("{field} must be 1-{maximum} characters"))
                .with_detail("field", field),
        );
    }
    if cleaned.chars().any(|character| (character as u32) < 0x20) {
        return Err(IwError::validation(
            field,
            format!("{field} must not contain control characters"),
        )
        .with_detail("field", field));
    }
    Ok(cleaned.to_owned())
}

fn validate_actor(actor: &str) -> Result<String> {
    let actor = actor.trim();
    if actor.is_empty() || actor.chars().count() > 64 {
        return Err(
            IwError::validation("actor", "audit actor must be 1-64 characters")
                .with_detail("field", "actor"),
        );
    }
    let _ = ActorKind::parse(actor, "actor")?;
    Ok(actor.to_owned())
}

fn truncate_chars(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

fn memory_not_found(message: &str) -> IwError {
    IwError::new(ErrorCode::MemoryNotFound, message)
}

fn only_demands_error() -> IwError {
    IwError::new(
        ErrorCode::MemoryInvalidQuery,
        "only demand entries have rolling windows",
    )
    .with_detail("field", "entry_id")
}

fn suppressed_error(subject_hash: &str) -> IwError {
    IwError::new(
        ErrorCode::MemorySuppressed,
        "the memory identity is covered by a forget suppression",
    )
    .with_detail("subject_hash_length", subject_hash.chars().count())
}

fn error_code(error: &IwError) -> String {
    error.code().as_str().to_owned()
}

fn is_validation_error(error: &IwError) -> bool {
    matches!(
        error.code(),
        ErrorCode::ValidationError | ErrorCode::MemoryInvalidQuery
    )
}

fn window_coverage(
    start: DateTime<Utc>,
    observation: Option<DateTime<Utc>>,
    horizon: Option<DateTime<Utc>>,
) -> crate::contracts::MemoryCoverage {
    let Some(observed) = observation else {
        return crate::contracts::MemoryCoverage::Partial;
    };
    if start < observed || horizon.is_some_and(|earliest| start < earliest) {
        return crate::contracts::MemoryCoverage::Partial;
    }
    crate::contracts::MemoryCoverage::Full
}

/// `memory_events` row-count watermark used in the persisted window rows.
fn event_watermark(conn: &Connection) -> Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM memory_events", [], |row| row.get(0))
        .map_err(|error| storage_error("failed to read the memory event watermark", &error))
}

// ---------------------------------------------------------------------------
// Suppression signing (demand identity only)
// ---------------------------------------------------------------------------

fn compute_demand_signature(key: &[u8], intent: &str, subject_json: &str) -> Result<String> {
    let semantic_text = format!("demand {intent} {subject_json}");
    let normalized = semantic_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let semantic_key = sha256_hex(&canonical_json(&json!({
        "kind": KIND_DEMAND,
        "intent": intent,
        "subject": subject_json,
        "semantic": normalized,
    }))?);
    let message = canonical_json(&json!({
        "algorithm_version": SUPPRESSION_ALGORITHM_VERSION,
        "kind": KIND_DEMAND,
        "intent": intent,
        "subject": subject_json,
        "semantic_key": semantic_key,
    }))?;
    Ok(hmac_sha256_hex(key, message.as_bytes()))
}

/// Hex HMAC-SHA256 over `message` using the local signing key.
fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    const BLOCK: usize = 64;
    let mut key_block = [0_u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        for (slot, byte) in key_block.iter_mut().zip(digest.iter()) {
            *slot = *byte;
        }
    } else {
        for (slot, byte) in key_block.iter_mut().zip(key.iter()) {
            *slot = *byte;
        }
    }
    let mut inner_pad = [0_u8; BLOCK];
    let mut outer_pad = [0_u8; BLOCK];
    for index in 0..BLOCK {
        inner_pad[index] = key_block[index] ^ 0x36;
        outer_pad[index] = key_block[index] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    let mut output = String::with_capacity(64);
    use std::fmt::Write as _;
    for byte in digest {
        let _ = write!(output, "{byte:02x}");
    }
    output
}
